//! The smaller use cases: freeze, schedules, expiry, listing, pruning, adoption and the
//! reactions to host model writes.

use std::sync::Arc;

use laravel::db::{self, col};
use laravel::event;
use laravel::model::update;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value};

use super::history::{self, actor_key};
use super::pipeline;
use super::records;
use super::schedules::{self, EXPIRY_SLOT, NewSchedule};
use super::{Mode, Target, transaction};
use crate::config::LifecycleConfig;
use crate::data::{
    AdoptionReport, AvailableTransition, AvailableTransitionsQuery, CancelScheduleRequest, Decision,
    ExpiryChangeRequest, FreezeRequest, PruneOptions, PruneResult, ScheduleRequest, ScheduledTransition,
    TransitionRecord, TransitionRequest, UnfreezeRequest,
};
use crate::enums::{ExpiryChange, ScheduleKind, ScheduleOutcome, ScheduleStatus};
use crate::error::LifecycleError;
use crate::events::{LifecycleFrozen, LifecycleUnfrozen};
use crate::keys::{ActorKey, SubjectKey};
use crate::models::{LifecycleSchedule, LifecycleState, LifecycleTransition};
use crate::subject::{self, SubjectEntry};
use crate::time;

fn subject_of(subject: Option<&ModelRef>) -> Result<&ModelRef, LifecycleError> {
    subject.ok_or_else(|| LifecycleError::usage("The request needs a subject."))
}

/// Freezes a lifecycle: `false` when it already was, until the same end, for the same reason.
pub(crate) async fn freeze(request: &FreezeRequest) -> Result<bool, LifecycleError> {
    let max = pipeline::reason_max_length();
    if request
        .reason
        .as_deref()
        .is_some_and(|reason| reason.chars().count() > max)
    {
        return Err(LifecycleError::usage(format!(
            "A freeze reason has at most {max} characters (history.reason_max_length)."
        )));
    }
    let target = Target::of(subject_of(request.subject.as_ref())?, request.lifecycle.as_deref()).await?;
    transaction(async || {
        let mut row = target.locked(false).await?;
        let (mut record, _) = records::lock(&target, &mut row, true).await?;
        let now = time::now();
        let until = request.until.map(time::second);
        let frozen = record.is_frozen(now);
        if frozen && record.frozen_until == until && record.frozen_reason == request.reason {
            return Ok(false);
        }
        let frozen_at = if frozen { record.frozen_at } else { Some(now) };
        let (by_type, by_id) = actor_columns(request.actor.as_ref());
        update!(record {
            frozen_at: frozen_at,
            frozen_until: until,
            frozen_reason: request.reason.clone(),
            frozen_by_type: by_type,
            frozen_by_id: by_id,
        })
        .await?;
        event::dispatch(LifecycleFrozen {
            subject: target.reference(),
            lifecycle: target.lifecycle.clone(),
            until,
            reason: request.reason.clone(),
            actor: request.actor.clone(),
        })
        .await?;
        Ok(true)
    })
    .await
}

/// Lifts a freeze: `true` when one was in force.
pub(crate) async fn unfreeze(request: &UnfreezeRequest) -> Result<bool, LifecycleError> {
    let target = Target::of(subject_of(request.subject.as_ref())?, request.lifecycle.as_deref()).await?;
    transaction(async || {
        let mut row = target.locked(false).await?;
        let (mut record, _) = records::lock(&target, &mut row, true).await?;
        if record.frozen_at.is_none() {
            return Ok(false);
        }
        let frozen = record.is_frozen(time::now());
        let until = record.frozen_until;
        update!(record {
            frozen_at: None,
            frozen_until: None,
            frozen_reason: None,
            frozen_by_type: None,
            frozen_by_id: None,
        })
        .await?;
        if frozen {
            event::dispatch(LifecycleUnfrozen {
                subject: target.reference(),
                lifecycle: target.lifecycle.clone(),
                until,
                reason: request.reason.clone(),
                actor: request.actor.clone(),
            })
            .await?;
        }
        Ok(frozen)
    })
    .await
}

fn actor_columns(actor: Option<&ModelRef>) -> (Option<String>, Option<ActorKey>) {
    actor.map_or((None, None), |actor| (Some(actor.kind.clone()), actor_key(actor)))
}

/// Schedules a transition (replacing the open row of its slot).
pub(crate) async fn schedule(request: &ScheduleRequest) -> Result<ScheduledTransition, LifecycleError> {
    let target = Target::of(&request.subject, request.lifecycle.as_deref()).await?;
    transaction(async || {
        let mut row = target.locked(false).await?;
        let (record, _) = records::lock(&target, &mut row, true).await?;
        let current = target.current(&row)?;
        let transition = match pipeline::resolve(&target.definition, Some(&request.transition), None, &current)? {
            Ok(transition) => transition,
            Err(denial) => return Err(LifecycleError::TransitionDenied(Box::new(Decision::deny(vec![denial])))),
        };
        let transition_request = TransitionRequest {
            subject: Some(request.subject.clone()),
            lifecycle: Some(target.lifecycle.clone()),
            transition: Some(transition.name.clone()),
            actor: request.actor.clone(),
            system: request.system,
            reason: request.reason.clone(),
            payload: request.payload.clone(),
            ..TransitionRequest::default()
        };
        let evaluation = pipeline::evaluation(
            &target,
            &row,
            &transition_request,
            &transition,
            &current,
            Mode::Apply,
            Some(record),
            None,
        )?;
        let decision = pipeline::evaluate_schedule(&evaluation).await?;
        if decision.denied() {
            return Err(LifecycleError::TransitionDenied(Box::new(decision)));
        }
        let mut context = Map::new();
        if let Some(reason) = &request.reason {
            context.insert("reason".to_owned(), Value::String(reason.clone()));
        }
        if !evaluation.stored_context.is_empty() {
            context.insert("payload".to_owned(), Value::Object(evaluation.stored_context.clone()));
        }
        let values = NewSchedule {
            kind: ScheduleKind::Transition,
            transition: transition.name.clone(),
            for_state: current.clone(),
            due_at: time::second(request.at),
            expires_at: None,
            next_warn_at: None,
            is_override: false,
            scheduled_by: if request.system { None } else { request.actor.clone() },
            context: (!context.is_empty()).then_some(Value::Object(context)),
            created_by: None,
        };
        let schedule = schedules::replace(&target, &row, &transition.name, values, time::now()).await?;
        Ok(history::scheduled(&schedule))
    })
    .await
}

/// What [`schedule`] would decide, without writing (the fake's view): resolve, then the
/// schedule checks. An error stands for a refusal the real call reports itself.
pub(crate) async fn check_schedule(request: &ScheduleRequest) -> Result<Decision, LifecycleError> {
    let target = Target::of(&request.subject, request.lifecycle.as_deref()).await?;
    let row = target.row(false).await?;
    if row.trashed(&target.entry) {
        return Err(LifecycleError::SubjectTrashed(target.describe()));
    }
    let record = records::find(&target).await?;
    let current = target.current(&row)?;
    let transition = match pipeline::resolve(&target.definition, Some(&request.transition), None, &current)? {
        Ok(transition) => transition,
        Err(denial) => return Ok(Decision::deny(vec![denial])),
    };
    let transition_request = TransitionRequest {
        subject: Some(request.subject.clone()),
        lifecycle: Some(target.lifecycle.clone()),
        transition: Some(transition.name.clone()),
        actor: request.actor.clone(),
        system: request.system,
        reason: request.reason.clone(),
        payload: request.payload.clone(),
        ..TransitionRequest::default()
    };
    let evaluation = pipeline::evaluation(
        &target,
        &row,
        &transition_request,
        &transition,
        &current,
        Mode::Apply,
        record,
        None,
    )?;
    pipeline::evaluate_schedule(&evaluation).await
}

/// Cancels the open schedule of a transition: `false` when there is none.
pub(crate) async fn cancel_scheduled(request: &CancelScheduleRequest) -> Result<bool, LifecycleError> {
    let target = Target::of(&request.subject, request.lifecycle.as_deref()).await?;
    transaction(async || {
        let mut row = target.locked(false).await?;
        records::lock(&target, &mut row, true).await?;
        let Some(mut open) = schedules::open(&target, &request.transition).await? else {
            return Ok(false);
        };
        schedules::finish(
            &mut open,
            ScheduleStatus::Cancelled,
            ScheduleOutcome::Cancelled,
            time::now(),
            None,
        )
        .await?;
        Ok(true)
    })
    .await
}

/// Sets, extends, renews or clears the pending expiry.
pub(crate) async fn change_expiry(request: &ExpiryChangeRequest) -> Result<Option<Timestamp>, LifecycleError> {
    let target = Target::of(&request.subject, request.lifecycle.as_deref()).await?;
    transaction(async || {
        let mut row = target.locked(false).await?;
        records::lock(&target, &mut row, true).await?;
        let now = time::now();
        let state = target.current(&row)?;
        let ttl = target
            .definition
            .state(&state)?
            .ttl
            .clone()
            .ok_or_else(|| LifecycleError::Expiry(format!("The state [{state}] cannot expire: it has no TTL.")))?;
        let pending = schedules::open(&target, EXPIRY_SLOT).await?;
        let expires_at = match request.change {
            ExpiryChange::Clear => {
                schedules::clear(&target, &row, &ttl, &state, now, request.actor.clone()).await?;
                return Ok(None);
            }
            ExpiryChange::Set => time::second(
                request
                    .at
                    .ok_or_else(|| LifecycleError::usage("Setting an expiry needs an instant."))?,
            ),
            ExpiryChange::Extend => {
                let current = pending.as_ref().and_then(|pending| pending.expires_at).ok_or_else(|| {
                    LifecycleError::Expiry(format!("The state [{state}] has no pending expiry to extend."))
                })?;
                request
                    .interval
                    .ok_or_else(|| LifecycleError::usage("Extending an expiry needs an interval."))?
                    .add_to(current)
            }
            ExpiryChange::Renew => request
                .interval
                .or(ttl.interval)
                .ok_or_else(|| LifecycleError::Expiry(format!("The state [{state}] has no fixed TTL to renew by.")))?
                .add_to(now),
        };
        let created_by = pending.as_ref().and_then(|pending| pending.created_by_transition_id);
        let values = schedules::expiry_values(&ttl, &state, expires_at, created_by, true, request.actor.clone());
        schedules::replace(&target, &row, EXPIRY_SLOT, values.into(), now).await?;
        Ok(Some(expires_at))
    })
    .await
}

/// Moves the expiry after the attribute holding it changed (`changed` = the written columns).
pub(crate) async fn sync_expiry_attribute(
    entry: &Arc<SubjectEntry>,
    id: SubjectKey,
    lifecycle: &str,
    changed: &[&str],
) -> Result<(), LifecycleError> {
    let target = Target::in_entry(Arc::clone(entry), id, Some(lifecycle))?;
    let touches = target.definition.expiring_states().iter().any(|state| {
        state
            .ttl
            .as_ref()
            .and_then(|ttl| ttl.attribute.as_deref())
            .is_some_and(|attribute| changed.contains(&attribute))
    });
    if !touches {
        return Ok(());
    }
    transaction(async || {
        let mut row = target.locked(true).await?;
        let (record, _) = records::lock(&target, &mut row, true).await?;
        let ttl = target.definition.state(&record.state)?.ttl.clone();
        let Some(ttl) = ttl.filter(|ttl| {
            ttl.attribute
                .as_deref()
                .is_some_and(|attribute| changed.contains(&attribute))
        }) else {
            return Ok(());
        };
        schedules::follow_attribute(&target, &row, &record, &ttl, time::now(), None).await
    })
    .await
}

/// The transitions out of the current state, with their decisions.
pub(crate) async fn available(query: &AvailableTransitionsQuery) -> Result<Vec<AvailableTransition>, LifecycleError> {
    let target = Target::of(subject_of(query.subject.as_ref())?, query.lifecycle.as_deref()).await?;
    let row = target.row(false).await?;
    let current = target.current(&row)?;
    let record = records::find(&target).await?;
    let trashed = row.trashed(&target.entry);
    let definition = Arc::clone(&target.definition);
    let mut available = Vec::new();
    for transition in definition.transitions_from(&current) {
        let request = TransitionRequest {
            subject: query.subject.clone(),
            lifecycle: Some(target.lifecycle.clone()),
            transition: Some(transition.name.clone()),
            actor: query.actor.clone(),
            system: query.system,
            ..TransitionRequest::default()
        };
        let decision = if trashed {
            Decision::deny(vec![pipeline::trashed(
                &definition,
                Some(&current),
                Some(&transition.name),
            )])
        } else {
            let evaluation = pipeline::evaluation(
                &target,
                &row,
                &request,
                transition,
                &current,
                Mode::Check,
                record.clone(),
                None,
            )?;
            pipeline::evaluate(&evaluation).await?
        };
        if decision.denied() && !query.include_denied {
            continue;
        }
        available.push(AvailableTransition {
            name: transition.name.clone(),
            label: transition.label(),
            to: transition.to.clone(),
            to_label: definition.state_label(&transition.to),
            allowed: decision.allowed,
            denials: decision.denials.clone(),
            requires_reason: transition.requires_reason && !query.system,
            payload_fields: transition.payload_fields.clone(),
            available_at: decision.retry_after,
            meta: transition.meta.clone(),
        });
    }
    Ok(available)
}

/// Deletes old history and finished schedules.
pub(crate) async fn prune(options: &PruneOptions) -> Result<PruneResult, LifecycleError> {
    let config = LifecycleConfig::current();
    let history_days = options.history_older_than_days.or(config.history_prune_after_days.0);
    let schedule_days = options
        .schedules_older_than_days
        .or(config.schedules_prune_after_days.0);
    for days in [history_days, schedule_days].into_iter().flatten() {
        if !(1..=36_500).contains(&days) {
            return Err(LifecycleError::usage(format!(
                "A prune age is 1 to 36500 days, {days} given."
            )));
        }
    }
    let now = time::now();
    let before = |days: i64| crate::time::Interval::days(days).sub_from(now);
    let history =
        history_days.map(|days| db::table("lifecycle_transitions").filter(col("occurred_at").lt(before(days))));
    let schedules = schedule_days.map(|days| {
        let stay = db::table("lifecycle_states as lifecycle_stay")
            .filter(col("lifecycle_stay.subject_type").eq(col("lifecycle_schedules.subject_type")))
            .filter(col("lifecycle_stay.subject_id").eq(col("lifecycle_schedules.subject_id")))
            .filter(col("lifecycle_stay.lifecycle").eq(col("lifecycle_schedules.lifecycle")))
            .filter(col("lifecycle_stay.state").eq(col("lifecycle_schedules.for_state")))
            .filter(col("lifecycle_stay.entered_at").le(col("lifecycle_schedules.finished_at")));
        db::table("lifecycle_schedules")
            .filter(
                col("lifecycle_schedules.status")
                    .is_not_in([ScheduleStatus::Pending.as_str(), ScheduleStatus::Paused.as_str()]),
            )
            .filter(col("lifecycle_schedules.finished_at").is_not_null())
            .filter(col("lifecycle_schedules.finished_at").lt(before(days)))
            .filter(
                col("lifecycle_schedules.is_override").eq(false)
                    | col("lifecycle_schedules.outcome").ne(ScheduleOutcome::Cancelled.as_str())
                    | !db::exists(stay),
            )
    });
    if options.dry_run {
        let history_count = match history {
            Some(query) => query.count().await?,
            None => 0,
        };
        let schedules_count = match schedules {
            Some(query) => query.count().await?,
            None => 0,
        };
        return Ok(PruneResult {
            history_deleted: history_count,
            schedules_deleted: schedules_count,
        });
    }
    let history_deleted = match history {
        Some(query) => delete_counted(query).await?,
        None => 0,
    };
    let schedules_deleted = match schedules {
        Some(query) => delete_counted(query).await?,
        None => 0,
    };
    Ok(PruneResult {
        history_deleted,
        schedules_deleted,
    })
}

/// Deletes the rows `query` finds and returns how many. SQLite reports the rows a foreign key
/// nulls (`reverts_id`, `schedule_id`) as changed too, so there the rows are counted first, in
/// the delete's own transaction (PHP's PDO reports only the deleted rows).
async fn delete_counted(query: db::Builder) -> Result<u64, LifecycleError> {
    if db::default_connection()?.driver() != db::Driver::Sqlite {
        return Ok(query.delete().await?);
    }
    transaction(async || {
        let count = query.clone().count().await?;
        query.clone().delete().await?;
        Ok(count)
    })
    .await
}

/// Adopts the state the column holds: `true` when the record changed.
pub(crate) async fn adopt(target: &Target, schedule_expiry: bool, allow_trashed: bool) -> Result<bool, LifecycleError> {
    transaction(async || {
        let mut row = target.locked(allow_trashed).await?;
        Ok(records::lock(target, &mut row, schedule_expiry).await?.1)
    })
    .await
}

/// Adopts every live subject of a type, each in its tenant context.
pub(crate) async fn adopt_all(
    morph: &str,
    lifecycle: Option<&str>,
    chunk: u64,
    schedule_expiry: bool,
) -> Result<AdoptionReport, LifecycleError> {
    if chunk < 1 {
        return Err(LifecycleError::usage("The adoption chunk size must be at least 1."));
    }
    let entry = subject::subjects().await?.get(morph)?;
    let lifecycle = entry.lifecycle(lifecycle)?.0.to_owned();
    let context = super::subject_context().await;
    let mut report = AdoptionReport::default();
    let mut after: Option<SubjectKey> = None;
    loop {
        let mut query = db::table(entry.table).order_by(col(entry.key)).limit(chunk);
        if let Some(deleted_at) = entry.deleted_at {
            query = query.filter(col(deleted_at).is_null());
        }
        if let Some(after) = after {
            query = query.filter(col(entry.key).gt(after));
        }
        let ids: Vec<SubjectKey> = query.pluck(entry.key).await?;
        // A ULID key binds lower case (PHP's `HasUlids` spelling): a table still holding
        // upper-case ULIDs (written by an earlier build) compares every such row as less than the
        // cursor, so the walk could skip or repeat rows.
        if let Some(after) = after
            && ids.iter().any(|id| *id <= after)
        {
            return Err(LifecycleError::Framework(laravel::Error::msg(format!(
                "Adopting [{}] stopped: the keys did not move past [{after}]. ULID keys must be stored lower case.",
                entry.table
            ))));
        }
        let Some(last) = ids.last() else {
            break;
        };
        after = Some(*last);
        for id in ids {
            let target = Target::in_entry(Arc::clone(&entry), id, Some(&lifecycle))?;
            let Some(row) = subject::read(&entry, id, false).await? else {
                continue;
            };
            let subject = target.subject(&row);
            let adopted = Box::pin(subject::within(
                context.as_ref(),
                &subject,
                adopt(&target, schedule_expiry, false),
            ))
            .await;
            match adopted {
                Ok(true) => report.adopted += 1,
                Ok(false) => {}
                Err(LifecycleError::SubjectContextUnavailable(_)) => report.skipped.push(target.reference()),
                Err(error) => return Err(error),
            }
        }
    }
    Ok(report)
}

/// Starts the histories of a new subject.
pub(crate) async fn initialize(entry: &Arc<SubjectEntry>, id: SubjectKey) -> Result<(), LifecycleError> {
    transaction(async || {
        for (lifecycle, _) in &entry.lifecycles {
            let target = Target::in_entry(Arc::clone(entry), id, Some(lifecycle))?;
            let Some(mut row) = subject::read(entry, id, true).await? else {
                return Ok(());
            };
            if target.raw_state(&row).is_none() {
                records::lock(&target, &mut row, true).await?;
            } else {
                records::initialize(&target, &row).await?;
            }
        }
        Ok(())
    })
    .await
}

/// A subject was deleted: pause its schedules (soft) or purge its rows (forced).
pub(crate) async fn subject_deleted(
    entry: &Arc<SubjectEntry>,
    id: SubjectKey,
    forced: bool,
) -> Result<(), LifecycleError> {
    if !forced {
        return transaction(async || schedules::pause(entry.morph, id).await).await;
    }
    if !LifecycleConfig::current().history_purge_on_force_delete {
        return Ok(());
    }
    transaction(async || {
        for (lifecycle, _) in &entry.lifecycles {
            for table in ["lifecycle_transitions", "lifecycle_schedules", "lifecycle_states"] {
                db::table(table)
                    .filter(col("subject_type").eq(entry.morph))
                    .filter(col("subject_id").eq(id))
                    .filter(col("lifecycle").eq(lifecycle.as_str()))
                    .delete()
                    .await?;
            }
        }
        Ok(())
    })
    .await
}

/// A subject was restored: resume its schedules.
pub(crate) async fn subject_restored(entry: &Arc<SubjectEntry>, id: SubjectKey) -> Result<(), LifecycleError> {
    transaction(async || schedules::resume(entry.morph, id).await).await
}

/// The state record, when there is one.
pub(crate) async fn record(target: &Target) -> Result<Option<LifecycleState>, LifecycleError> {
    records::find(target).await
}

/// The newest `limit` history rows.
pub(crate) async fn history(target: &Target, limit: u64) -> Result<Vec<TransitionRecord>, LifecycleError> {
    let rows = history::rows(target)
        .order_by(LifecycleTransition::id.desc())
        .limit(limit)
        .get()
        .await?;
    let mut records = Vec::with_capacity(rows.len());
    for row in &rows {
        records.push(history::record_of(row).await?);
    }
    Ok(records)
}

/// The open schedules, soonest first.
pub(crate) async fn scheduled(target: &Target) -> Result<Vec<ScheduledTransition>, LifecycleError> {
    Ok(schedules::open_rows(target)
        .await?
        .iter()
        .map(history::scheduled)
        .collect())
}

/// The open expiry row.
pub(crate) async fn expiry(target: &Target) -> Result<Option<LifecycleSchedule>, LifecycleError> {
    Ok(history::schedules(target)
        .filter(LifecycleSchedule::pending_slot.eq(Some(EXPIRY_SLOT.to_owned())))
        .first()
        .await?)
}

/// The newest failed schedule of a transition.
pub(crate) async fn last_failed(target: &Target, transition: &str) -> Result<Option<i64>, LifecycleError> {
    Ok(history::schedules(target)
        .filter(LifecycleSchedule::transition.eq(transition))
        .filter(LifecycleSchedule::status.eq(ScheduleStatus::Failed))
        .order_by(LifecycleSchedule::finished_at.desc())
        .order_by(LifecycleSchedule::id.desc())
        .first()
        .await?
        .map(|schedule| schedule.id))
}

/// Pending schedules due by `now`, oldest first.
pub(crate) async fn due(now: Timestamp, limit: u64) -> Result<Vec<ScheduledTransition>, LifecycleError> {
    Ok(LifecycleSchedule::query()
        .filter(LifecycleSchedule::status.eq(ScheduleStatus::Pending))
        .filter(LifecycleSchedule::due_at.le(now))
        .order_by(LifecycleSchedule::due_at)
        .order_by(LifecycleSchedule::id)
        .limit(limit)
        .get()
        .await?
        .iter()
        .map(history::scheduled)
        .collect())
}

/// Failed schedules, the most recently failed first.
pub(crate) async fn failed(limit: u64) -> Result<Vec<ScheduledTransition>, LifecycleError> {
    Ok(LifecycleSchedule::query()
        .filter(LifecycleSchedule::status.eq(ScheduleStatus::Failed))
        .order_by(LifecycleSchedule::finished_at.desc())
        .order_by(LifecycleSchedule::id.desc())
        .limit(limit)
        .get()
        .await?
        .iter()
        .map(history::scheduled)
        .collect())
}

/// Rows a host wrote with the column in a state: adopt, then follow the expiry attribute.
pub(crate) async fn subject_saved(
    entry: &Arc<SubjectEntry>,
    id: SubjectKey,
    changed: &[&str],
) -> Result<(), LifecycleError> {
    for (lifecycle, _) in &entry.lifecycles {
        // A save from the engine's own handler, hook or compensation: the transition owns the row
        // (it checks the state column and follows the expiry itself), as PHP's `inEngine` skip.
        if crate::subject::in_engine(entry.morph, id, lifecycle) {
            continue;
        }
        let target = Target::in_entry(Arc::clone(entry), id, Some(lifecycle))?;
        if changed.contains(&lifecycle.as_str()) {
            // The safety net behind `guard_state_writes`: a model that doesn't call it from
            // `Hooks::updating` still has its direct write refused (inside a transaction it
            // rolls back; outside, the caller gets the error and the next transition adopts the
            // row, as PHP does for a query-builder write).
            if LifecycleConfig::current().strict_writes && !crate::subject::direct_writes_allowed() {
                return Err(LifecycleError::DirectStateWrite {
                    subject: entry.describe(id),
                    attribute: lifecycle.clone(),
                });
            }
            adopt(&target, true, true).await?;
        }
        sync_expiry_attribute(entry, id, lifecycle, changed).await?;
    }
    Ok(())
}
