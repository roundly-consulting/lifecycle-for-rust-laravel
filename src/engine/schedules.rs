//! The schedule book: expiries and scheduled transitions, one open row per slot.

use laravel::db::{self, Values};
use laravel::model::update;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use super::Target;
use super::history::{self, actor_key};
use crate::definition::{Ttl, TtlRule};
use crate::enums::{ScheduleKind, ScheduleOutcome, ScheduleStatus};
use crate::error::LifecycleError;
use crate::models::{LifecycleSchedule, LifecycleState};
use crate::subject::RawRow;
use crate::time::{self, Interval};

/// The slot of the pending expiry.
pub(crate) const EXPIRY_SLOT: &str = "@expiry";

const OPEN: [ScheduleStatus; 2] = [ScheduleStatus::Pending, ScheduleStatus::Paused];

/// The values of an expiry row.
pub(crate) struct ExpiryValues {
    pub transition: String,
    pub for_state: String,
    pub due_at: Timestamp,
    pub expires_at: Timestamp,
    pub next_warn_at: Option<Timestamp>,
    pub is_override: bool,
    pub scheduled_by: Option<ModelRef>,
    pub created_by: Option<i64>,
}

pub(crate) fn expiry_values(
    ttl: &TtlRule,
    state: &str,
    expires_at: Timestamp,
    history_id: Option<i64>,
    is_override: bool,
    actor: Option<ModelRef>,
) -> ExpiryValues {
    ExpiryValues {
        transition: ttl.expires_via.clone(),
        for_state: state.to_owned(),
        due_at: ttl.grace.map_or(expires_at, |grace| grace.add_to(expires_at)),
        expires_at,
        next_warn_at: first_warning(Some(expires_at), &ttl.leads),
        is_override,
        scheduled_by: actor,
        created_by: history_id,
    }
}

/// A row to insert into a slot.
pub(crate) struct NewSchedule {
    pub kind: ScheduleKind,
    pub transition: String,
    pub for_state: String,
    pub due_at: Timestamp,
    pub expires_at: Option<Timestamp>,
    pub next_warn_at: Option<Timestamp>,
    pub is_override: bool,
    pub scheduled_by: Option<ModelRef>,
    pub context: Option<Value>,
    pub created_by: Option<i64>,
}

impl From<ExpiryValues> for NewSchedule {
    fn from(values: ExpiryValues) -> Self {
        Self {
            kind: ScheduleKind::Expiry,
            transition: values.transition,
            for_state: values.for_state,
            due_at: values.due_at,
            expires_at: Some(values.expires_at),
            next_warn_at: values.next_warn_at,
            is_override: values.is_override,
            scheduled_by: values.scheduled_by,
            context: None,
            created_by: values.created_by,
        }
    }
}

/// The first warning instant: the longest lead before the expiry.
pub(crate) fn first_warning(expires_at: Option<Timestamp>, leads: &[Interval]) -> Option<Timestamp> {
    match (expires_at, leads.first()) {
        (Some(expires_at), Some(lead)) => Some(lead.sub_from(expires_at)),
        _ => None,
    }
}

/// One warning step: how many leads are now spent, the next warning, the lead that fires.
pub(crate) struct WarningStep {
    pub sent: i64,
    pub next: Option<Timestamp>,
    pub fire: Option<Interval>,
}

pub(crate) fn advance(leads: &[Interval], expires_at: Timestamp, now: Timestamp, sent: i64) -> WarningStep {
    if expires_at <= now {
        return WarningStep {
            sent,
            next: None,
            fire: None,
        };
    }
    let mut due = None;
    let mut index = usize::try_from(sent).unwrap_or(0);
    while let Some(lead) = leads.get(index) {
        if lead.sub_from(expires_at) > now {
            break;
        }
        due = Some(*lead);
        index += 1;
    }
    let next = leads.get(index).map(|lead| lead.sub_from(expires_at));
    WarningStep {
        sent: i64::try_from(index).unwrap_or(i64::MAX),
        next,
        fire: due,
    }
}

/// When the state expires, from the attribute, the TTL or the resolver.
pub(crate) fn resolve_expiry(
    target: &Target,
    row: &RawRow,
    ttl: &TtlRule,
    now: Timestamp,
) -> Result<Option<Timestamp>, LifecycleError> {
    if let Some(attribute) = &ttl.attribute {
        return Ok(match row.cell(attribute) {
            Some(cell) => cell.to_utc(attribute)?.map(time::second),
            None => None,
        });
    }
    if let Some(interval) = ttl.interval {
        return Ok(Some(interval.add_to(now)));
    }
    let Some(resolver) = ttl.resolver.as_ref() else {
        return Ok(None);
    };
    Ok(resolver(&target.subject(row)).map(|ttl| match ttl {
        Ttl::After(interval) => interval.add_to(now),
        Ttl::At(at) => time::second(at),
    }))
}

/// Opens the expiry of a state just entered.
pub(crate) async fn enter(
    target: &Target,
    row: &RawRow,
    state: &str,
    history_id: i64,
    now: Timestamp,
) -> Result<(), LifecycleError> {
    let Some(ttl) = target.definition.state(state)?.ttl.clone() else {
        return Ok(());
    };
    let Some(expires_at) = resolve_expiry(target, row, &ttl, now)? else {
        return Ok(());
    };
    if open(target, EXPIRY_SLOT).await?.is_some() {
        return Ok(());
    }
    let values = expiry_values(&ttl, state, expires_at, Some(history_id), false, None);
    insert(target, row, EXPIRY_SLOT, values.into()).await.map(|_| ())
}

/// A self-transition keeps (or opens) the expiry.
pub(crate) async fn stay(
    target: &Target,
    row: &RawRow,
    record: &LifecycleState,
    history_id: i64,
    now: Timestamp,
) -> Result<(), LifecycleError> {
    let Some(ttl) = target.definition.state(&record.state)?.ttl.clone() else {
        return Ok(());
    };
    if ttl.attribute.is_some() {
        return follow_attribute(target, row, record, &ttl, now, Some(history_id)).await;
    }
    if open(target, EXPIRY_SLOT).await?.is_none() && !cleared_this_stay(target, record).await? {
        enter(target, row, &record.state, history_id, now).await?;
    }
    Ok(())
}

/// Moves the expiry after the attribute holding it changed.
pub(crate) async fn follow_attribute(
    target: &Target,
    row: &RawRow,
    record: &LifecycleState,
    ttl: &TtlRule,
    now: Timestamp,
    history_id: Option<i64>,
) -> Result<(), LifecycleError> {
    let pending = open(target, EXPIRY_SLOT).await?;
    if pending.as_ref().is_some_and(|pending| pending.is_override) {
        return Ok(());
    }
    if pending.is_none() && cleared_this_stay(target, record).await? {
        return Ok(());
    }
    let Some(expires_at) = resolve_expiry(target, row, ttl, now)? else {
        if let Some(mut pending) = pending {
            finish(
                &mut pending,
                ScheduleStatus::Cancelled,
                ScheduleOutcome::Cancelled,
                now,
                None,
            )
            .await?;
        }
        return Ok(());
    };
    if pending.as_ref().and_then(|pending| pending.expires_at) == Some(expires_at) {
        return Ok(());
    }
    let created_by = pending
        .as_ref()
        .and_then(|pending| pending.created_by_transition_id)
        .or(history_id);
    let values = expiry_values(ttl, &record.state, expires_at, created_by, false, None);
    replace(target, row, EXPIRY_SLOT, values.into(), now).await.map(|_| ())
}

/// Never expire during this stay: `true` when a pending expiry was cancelled.
pub(crate) async fn clear(
    target: &Target,
    row: &RawRow,
    ttl: &TtlRule,
    state: &str,
    now: Timestamp,
    actor: Option<ModelRef>,
) -> Result<bool, LifecycleError> {
    if let Some(mut pending) = open(target, EXPIRY_SLOT).await? {
        finish(
            &mut pending,
            ScheduleStatus::Cancelled,
            ScheduleOutcome::Cancelled,
            now,
            None,
        )
        .await?;
        LifecycleSchedule::query()
            .filter(LifecycleSchedule::id.eq(pending.id))
            .update_values(Values::new().set("is_override", true))
            .await?;
        return Ok(true);
    }
    let values = expiry_values(ttl, state, now, None, true, actor);
    let mut marker: NewSchedule = values.into();
    marker.expires_at = None;
    marker.next_warn_at = None;
    let id = insert_row(target, row, None, marker, ScheduleStatus::Cancelled).await?;
    db::table("lifecycle_schedules")
        .filter(db::col("id").eq(id))
        .update(
            Values::new()
                .set("outcome", ScheduleOutcome::Cancelled.as_str())
                .set("finished_at", now),
        )
        .await?;
    Ok(false)
}

/// Whether the expiry was cleared after the current state was entered.
pub(crate) async fn cleared_this_stay(target: &Target, record: &LifecycleState) -> Result<bool, LifecycleError> {
    Ok(history::schedules(target)
        .filter(LifecycleSchedule::kind.eq(ScheduleKind::Expiry))
        .filter(LifecycleSchedule::for_state.eq(record.state.as_str()))
        .filter(LifecycleSchedule::status.eq(ScheduleStatus::Cancelled))
        .filter(LifecycleSchedule::outcome.eq(Some(ScheduleOutcome::Cancelled)))
        .filter(LifecycleSchedule::is_override.eq(true))
        .filter(LifecycleSchedule::finished_at.ge(Some(record.entered_at)))
        .exists()
        .await?)
}

/// Cancels the open rows of a state left.
pub(crate) async fn leave(target: &Target, state: &str, history_id: i64, now: Timestamp) -> Result<(), LifecycleError> {
    let ids: Vec<i64> = history::schedules(target)
        .filter(LifecycleSchedule::for_state.eq(state))
        .filter(LifecycleSchedule::status.is_in(OPEN))
        .order_by(LifecycleSchedule::id)
        .lock_for_update()
        .pluck(LifecycleSchedule::id)
        .await?;
    if ids.is_empty() {
        return Ok(());
    }
    LifecycleSchedule::query()
        .filter(LifecycleSchedule::id.is_in(&ids))
        .update_values(
            Values::new()
                .set("status", ScheduleStatus::Cancelled.as_str())
                .set("outcome", ScheduleOutcome::StateLeft.as_str())
                .set("pending_slot", Option::<String>::None)
                .set("cancelled_by_transition_id", history_id)
                .set("finished_at", now)
                .set("updated_at", time::now()),
        )
        .await?;
    Ok(())
}

/// Cancels the open rows a reverted history row created.
pub(crate) async fn revert(
    target: &Target,
    history_id: i64,
    rollback_id: i64,
    now: Timestamp,
) -> Result<(), LifecycleError> {
    let rows = history::schedules(target)
        .filter(LifecycleSchedule::created_by_transition_id.eq(Some(history_id)))
        .filter(LifecycleSchedule::status.is_in(OPEN))
        .order_by(LifecycleSchedule::id)
        .lock_for_update()
        .get()
        .await?;
    for mut row in rows {
        finish(
            &mut row,
            ScheduleStatus::Cancelled,
            ScheduleOutcome::Reverted,
            now,
            Some(rollback_id),
        )
        .await?;
    }
    Ok(())
}

/// Reopens the rows a reverted history row cancelled by leaving their state.
pub(crate) async fn reopen(target: &Target, history_id: i64) -> Result<(), LifecycleError> {
    let rows = history::schedules(target)
        .filter(LifecycleSchedule::cancelled_by_transition_id.eq(Some(history_id)))
        .filter(LifecycleSchedule::outcome.eq(Some(ScheduleOutcome::StateLeft)))
        .order_by(LifecycleSchedule::id)
        .lock_for_update()
        .get()
        .await?;
    for mut row in rows {
        let slot = slot_of(&row);
        if open(target, &slot).await?.is_some() {
            continue;
        }
        update!(row {
            status: ScheduleStatus::Pending,
            pending_slot: Some(slot),
            outcome: None,
            finished_at: None,
            cancelled_by_transition_id: None,
        })
        .await?;
    }
    Ok(())
}

/// The slot a row holds when open.
pub(crate) fn slot_of(row: &LifecycleSchedule) -> String {
    if row.kind == ScheduleKind::Expiry {
        EXPIRY_SLOT.to_owned()
    } else {
        row.transition.clone()
    }
}

/// The open row of a slot, locked.
pub(crate) async fn open(target: &Target, slot: &str) -> Result<Option<LifecycleSchedule>, LifecycleError> {
    Ok(history::schedules(target)
        .filter(LifecycleSchedule::pending_slot.eq(Some(slot.to_owned())))
        .lock_for_update()
        .first()
        .await?)
}

/// The open rows, soonest first.
pub(crate) async fn open_rows(target: &Target) -> Result<Vec<LifecycleSchedule>, LifecycleError> {
    Ok(history::schedules(target)
        .filter(LifecycleSchedule::status.is_in(OPEN))
        .order_by(LifecycleSchedule::due_at)
        .order_by(LifecycleSchedule::id)
        .get()
        .await?)
}

/// Replaces the open row of a slot.
pub(crate) async fn replace(
    target: &Target,
    row: &RawRow,
    slot: &str,
    values: NewSchedule,
    now: Timestamp,
) -> Result<LifecycleSchedule, LifecycleError> {
    if let Some(mut old) = open(target, slot).await? {
        finish(
            &mut old,
            ScheduleStatus::Cancelled,
            ScheduleOutcome::Replaced,
            now,
            None,
        )
        .await?;
    }
    insert(target, row, slot, values).await
}

async fn insert(
    target: &Target,
    row: &RawRow,
    slot: &str,
    values: NewSchedule,
) -> Result<LifecycleSchedule, LifecycleError> {
    let status = if row.trashed(&target.entry) {
        ScheduleStatus::Paused
    } else {
        ScheduleStatus::Pending
    };
    let id = insert_row(target, row, Some(slot), values, status).await?;
    LifecycleSchedule::query()
        .filter(LifecycleSchedule::id.eq(id))
        .first()
        .await?
        .ok_or_else(|| LifecycleError::usage(format!("The schedule #{id} vanished after its insert.")))
}

async fn insert_row(
    target: &Target,
    _row: &RawRow,
    slot: Option<&str>,
    values: NewSchedule,
    status: ScheduleStatus,
) -> Result<i64, LifecycleError> {
    let now = time::now();
    let (by_type, by_id) = match &values.scheduled_by {
        Some(actor) => (Some(actor.kind.clone()), actor_key(actor)),
        None => (None, None),
    };
    let row = Values::new()
        .set("subject_type", target.entry.morph)
        .set("subject_id", target.id)
        .set("lifecycle", target.lifecycle.clone())
        .set("kind", values.kind.as_str())
        .set("transition", values.transition)
        .set("for_state", values.for_state)
        .set("status", status.as_str())
        .set("pending_slot", slot.map(ToOwned::to_owned))
        .set("due_at", values.due_at)
        .set("expires_at", values.expires_at)
        .set("next_warn_at", values.next_warn_at)
        .set("warnings_sent", 0_i64)
        .set("attempts", 0_i64)
        .set("is_override", values.is_override)
        .set("scheduled_by_type", by_type)
        .set("scheduled_by_id", by_id)
        .set("context", values.context)
        .set("created_by_transition_id", values.created_by)
        .set("created_at", now)
        .set("updated_at", now);
    Ok(db::table("lifecycle_schedules").insert_get_id(row, "id").await?)
}

/// Finishes an open row (compare-and-swap on its open status).
pub(crate) async fn finish(
    schedule: &mut LifecycleSchedule,
    status: ScheduleStatus,
    outcome: ScheduleOutcome,
    now: Timestamp,
    cancelled_by: Option<i64>,
) -> Result<(), LifecycleError> {
    let cancelled_by = cancelled_by.or(schedule.cancelled_by_transition_id);
    let affected = LifecycleSchedule::query()
        .filter(LifecycleSchedule::id.eq(schedule.id))
        .filter(LifecycleSchedule::status.is_in(OPEN))
        .update_values(
            Values::new()
                .set("status", status.as_str())
                .set("outcome", outcome.as_str())
                .set("pending_slot", Option::<String>::None)
                .set("finished_at", now)
                .set("cancelled_by_transition_id", cancelled_by)
                .set("updated_at", time::now()),
        )
        .await?;
    if affected != 1 {
        return Err(LifecycleError::ScheduleChanged(schedule.id));
    }
    schedule.status = status;
    schedule.outcome = Some(outcome);
    schedule.pending_slot = None;
    schedule.finished_at = Some(now);
    schedule.cancelled_by_transition_id = cancelled_by;
    Ok(())
}

/// Pauses every pending row of a trashed subject.
pub(crate) async fn pause(morph: &str, id: crate::keys::SubjectKey) -> Result<(), LifecycleError> {
    shift(morph, id, ScheduleStatus::Pending, ScheduleStatus::Paused).await
}

/// Resumes them after a restore.
pub(crate) async fn resume(morph: &str, id: crate::keys::SubjectKey) -> Result<(), LifecycleError> {
    shift(morph, id, ScheduleStatus::Paused, ScheduleStatus::Pending).await
}

async fn shift(
    morph: &str,
    id: crate::keys::SubjectKey,
    from: ScheduleStatus,
    to: ScheduleStatus,
) -> Result<(), LifecycleError> {
    LifecycleSchedule::query()
        .filter(LifecycleSchedule::subject_type.eq(morph))
        .filter(LifecycleSchedule::subject_id.eq(id))
        .filter(LifecycleSchedule::status.eq(from))
        .update_values(Values::new().set("status", to.as_str()).set("updated_at", time::now()))
        .await?;
    Ok(())
}
