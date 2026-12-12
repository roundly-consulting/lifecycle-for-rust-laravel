//! The sweep: due expiries and scheduled transitions, expiry warnings, retries.

use std::sync::Arc;

use laravel::db::{self, Values, col};
use laravel::event;
use laravel::model::update;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use super::pipeline;
use super::records;
use super::schedules::{self, advance};
use super::{Mode, Target, executor, transaction};
use crate::config::LifecycleConfig;
use crate::data::{Decision, Denial, Payload, SweepOptions, SweepResult, TransitionRequest};
use crate::enums::{DenialCode, ScheduleKind, ScheduleOutcome, ScheduleStatus, TransitionKind};
use crate::error::LifecycleError;
use crate::events::{LifecycleExpired, LifecycleExpiring, ScheduledTransitionFailed};
use crate::models::LifecycleSchedule;
use crate::subject::{self, SubjectEntry};
use crate::time;

/// What running one schedule did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScheduleRun {
    Executed,
    Deferred,
    Failed,
    Errored,
    Cancelled,
    Skipped,
    ContextMissing,
}

fn max_attempts() -> i64 {
    LifecycleConfig::current().schedules_max_attempts.get()
}

fn retry_after(now: Timestamp) -> Timestamp {
    LifecycleConfig::current().schedules_retry_after.add_to(now)
}

async fn find(id: i64) -> Result<Option<LifecycleSchedule>, LifecycleError> {
    Ok(LifecycleSchedule::query()
        .filter(LifecycleSchedule::id.eq(id))
        .first()
        .await?)
}

async fn target_of(schedule: &LifecycleSchedule) -> Result<Option<(Target, subject::RawRow)>, LifecycleError> {
    // An unregistered stored type resolves to "subject missing" (D-a; PHP: an unresolvable morph).
    let Ok(entry): Result<Arc<SubjectEntry>, _> = subject::subjects().await?.get(&schedule.subject_type) else {
        return Ok(None);
    };
    let target = Target::in_entry(entry, schedule.subject_id, Some(&schedule.lifecycle))?;
    let row = subject::read(&target.entry, target.id, false).await?;
    Ok(row.map(|row| (target, row)))
}

/// Runs one schedule (inline or from its job).
pub(crate) async fn run_scheduled(id: i64, now: Timestamp) -> ScheduleRun {
    match Box::pin(try_run(id, now)).await {
        Ok(run) => run,
        Err(LifecycleError::SubjectContextUnavailable(_)) => {
            context_missing(id, now).await.unwrap_or(ScheduleRun::Errored)
        }
        Err(error) => {
            laravel::report(laravel::Error::from(error));
            record_error(id, now).await.unwrap_or(ScheduleRun::Errored)
        }
    }
}

async fn try_run(id: i64, now: Timestamp) -> Result<ScheduleRun, LifecycleError> {
    let Some(schedule) = find(id).await? else {
        return Ok(ScheduleRun::Skipped);
    };
    if schedule.status != ScheduleStatus::Pending || schedule.due_at > now {
        return Ok(ScheduleRun::Skipped);
    }
    let Some((target, row)) = target_of(&schedule).await? else {
        transaction(async || {
            schedules::finish(
                &mut schedule.clone(),
                ScheduleStatus::Cancelled,
                ScheduleOutcome::SubjectMissing,
                now,
                None,
            )
            .await
        })
        .await?;
        return Ok(ScheduleRun::Cancelled);
    };
    if row.trashed(&target.entry) {
        schedules::pause(target.entry.morph, target.id).await?;
        return Ok(ScheduleRun::Skipped);
    }
    let context = super::subject_context().await;
    let subject = target.subject(&row);
    Box::pin(subject::within(
        context.as_ref(),
        &subject,
        transaction(async || run(&target, id, now).await),
    ))
    .await
}

// One linear pass over the PHP twin's RunScheduledTransitionAction steps; splitting it hides the order.
#[allow(clippy::too_many_lines)]
async fn run(target: &Target, id: i64, now: Timestamp) -> Result<ScheduleRun, LifecycleError> {
    let mut row = target.locked(false).await?;
    let (mut record, _) = records::lock(target, &mut row, true).await?;
    let Some(mut schedule) = LifecycleSchedule::query()
        .filter(LifecycleSchedule::id.eq(id))
        .filter(LifecycleSchedule::status.eq(ScheduleStatus::Pending))
        .lock_for_update()
        .first()
        .await?
    else {
        return Ok(ScheduleRun::Skipped);
    };
    if record.state != schedule.for_state {
        schedules::finish(
            &mut schedule,
            ScheduleStatus::Cancelled,
            ScheduleOutcome::StateLeft,
            now,
            None,
        )
        .await?;
        return Ok(ScheduleRun::Cancelled);
    }
    let resolved = pipeline::resolve(&target.definition, Some(&schedule.transition), None, &record.state)?;
    if record.frozen_at.is_some() {
        if !record.is_frozen(now) {
            update!(record {
                frozen_at: None,
                frozen_until: None,
                frozen_reason: None,
                frozen_by_type: None,
                frozen_by_id: None,
            })
            .await?;
        } else if resolved.as_ref().map_or(true, |transition| !transition.ignores_freeze) {
            let due = record.frozen_until.unwrap_or_else(|| retry_after(now));
            update!(schedule { due_at: due }).await?;
            return Ok(ScheduleRun::Deferred);
        }
    }
    let stored = schedule.context.clone().unwrap_or(Value::Null);
    let payload: Payload = stored
        .get("payload")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let reason = stored.get("reason").and_then(Value::as_str).map(ToOwned::to_owned);
    let transition = match resolved {
        Ok(transition) => transition,
        Err(denial) => return denied(target, &mut schedule, &Decision::deny(vec![denial]), now).await,
    };
    let request = TransitionRequest {
        subject: Some(target.reference()),
        lifecycle: Some(target.lifecycle.clone()),
        transition: Some(transition.name.clone()),
        system: true,
        reason,
        payload,
        ..TransitionRequest::default()
    };
    let state = record.state.clone();
    let evaluation = pipeline::evaluation(
        target,
        &row,
        &request,
        &transition,
        &state,
        Mode::Apply,
        Some(record.clone()),
        Some(schedule.id),
    )?;
    let decision = pipeline::evaluate(&evaluation).await?;
    if decision.denied() {
        return denied(target, &mut schedule, &decision, now).await;
    }
    schedules::finish(
        &mut schedule,
        ScheduleStatus::Executed,
        ScheduleOutcome::Executed,
        now,
        None,
    )
    .await?;
    let expiry = schedule.kind == ScheduleKind::Expiry;
    let mut extra = Map::new();
    extra.insert("schedule_id".to_owned(), Value::from(schedule.id));
    if let Some(kind) = &schedule.scheduled_by_type {
        let mut by = Map::new();
        by.insert("type".to_owned(), Value::String(kind.clone()));
        by.insert(
            "id".to_owned(),
            schedule.scheduled_by_id.map_or(Value::Null, |id| {
                serde_json::to_value(crate::keys::actor_ref(&id)).unwrap_or_default()
            }),
        );
        extra.insert("scheduled_by".to_owned(), Value::Object(by));
    }
    let kind = if expiry {
        TransitionKind::Expiry
    } else {
        TransitionKind::Scheduled
    };
    let result = executor::perform(&evaluation, record, kind, None, extra).await?;
    if expiry && let Some(from) = result.from.clone() {
        event::dispatch(LifecycleExpired {
            subject: target.reference(),
            lifecycle: target.lifecycle.clone(),
            from,
            to: result.to.clone(),
            history_id: result.record.id,
            expires_at: schedule.expires_at.unwrap_or(schedule.due_at),
        })
        .await?;
    }
    Ok(ScheduleRun::Executed)
}

async fn denied(
    target: &Target,
    schedule: &mut LifecycleSchedule,
    decision: &Decision,
    now: Timestamp,
) -> Result<ScheduleRun, LifecycleError> {
    if decision.has(DenialCode::NotFromCurrentState.as_str()) {
        schedules::finish(
            schedule,
            ScheduleStatus::Cancelled,
            ScheduleOutcome::StateLeft,
            now,
            None,
        )
        .await?;
        return Ok(ScheduleRun::Cancelled);
    }
    let attempts = schedule.attempts + 1;
    let code = decision.first().map(|denial| denial.code.clone());
    if decision.is_retryable() && attempts < max_attempts() {
        let retry = retry_after(now);
        let due = decision.retry_after.filter(|at| *at > retry).unwrap_or(retry);
        update!(schedule {
            attempts: attempts,
            due_at: due,
            last_denial: code
        })
        .await?;
        return Ok(ScheduleRun::Deferred);
    }
    update!(schedule {
        attempts: attempts,
        last_denial: code
    })
    .await?;
    let outcome = if decision.is_retryable() {
        ScheduleOutcome::MaxAttempts
    } else {
        ScheduleOutcome::Denied
    };
    schedules::finish(schedule, ScheduleStatus::Failed, outcome, now, None).await?;
    failed(schedule, decision.denials.clone(), attempts, target.entry.morph).await?;
    Ok(ScheduleRun::Failed)
}

async fn failed(
    schedule: &LifecycleSchedule,
    denials: Vec<Denial>,
    attempts: i64,
    morph: &str,
) -> Result<(), LifecycleError> {
    event::dispatch(ScheduledTransitionFailed {
        schedule_id: schedule.id,
        subject: package_toolkit_for_rust_laravel::reference::ModelRef::new(morph, schedule.subject_id),
        lifecycle: schedule.lifecycle.clone(),
        transition: schedule.transition.clone(),
        denials,
        attempts,
        r#final: true,
    })
    .await?;
    Ok(())
}

async fn context_missing(id: i64, now: Timestamp) -> Result<ScheduleRun, LifecycleError> {
    LifecycleSchedule::query()
        .filter(LifecycleSchedule::id.eq(id))
        .filter(LifecycleSchedule::status.eq(ScheduleStatus::Pending))
        .update_values(
            Values::new()
                .set("due_at", retry_after(now))
                .set("last_denial", "context_missing"),
        )
        .await?;
    Ok(ScheduleRun::ContextMissing)
}

async fn record_error(id: i64, now: Timestamp) -> Result<ScheduleRun, LifecycleError> {
    let Some(schedule) = find(id).await? else {
        return Ok(ScheduleRun::Errored);
    };
    if !schedule.status.is_open() {
        return Ok(ScheduleRun::Errored);
    }
    transaction(async || {
        let Some(mut locked) = LifecycleSchedule::query()
            .filter(LifecycleSchedule::id.eq(id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(());
        };
        if locked.status != ScheduleStatus::Pending {
            return Ok(());
        }
        let attempts = locked.attempts + 1;
        let due = retry_after(now);
        update!(locked {
            attempts: attempts,
            last_denial: Some("error".to_owned()),
            due_at: due
        })
        .await?;
        if attempts >= max_attempts() {
            schedules::finish(&mut locked, ScheduleStatus::Failed, ScheduleOutcome::Error, now, None).await?;
            let morph = locked.subject_type.clone();
            failed(&locked, Vec::new(), attempts, &morph).await?;
        }
        Ok(())
    })
    .await?;
    Ok(ScheduleRun::Errored)
}

/// Runs every due schedule (and the warnings first).
pub(crate) async fn run_due(options: &SweepOptions) -> Result<SweepResult, LifecycleError> {
    let config = LifecycleConfig::current();
    let limit = options
        .limit
        .unwrap_or_else(|| u64::try_from(config.schedules_max_per_run.get()).unwrap_or(10_000));
    let batch = u64::try_from(config.schedules_batch_size.get()).unwrap_or(500);
    let queue = options.queue.unwrap_or(config.queue_sweeps);
    resume_restored().await?;
    let mut result = SweepResult::default();
    if !options.skip_warnings {
        result.warned = send_warnings(options).await?;
    }
    let now = time::now();
    let mut cursor: Option<(Timestamp, i64)> = None;
    let mut done = 0_u64;
    while done < limit {
        let mut query = LifecycleSchedule::query()
            .filter(LifecycleSchedule::status.eq(ScheduleStatus::Pending))
            .filter(LifecycleSchedule::due_at.le(now))
            .order_by(LifecycleSchedule::due_at)
            .order_by(LifecycleSchedule::id)
            .limit(batch.min(limit - done));
        if let Some((due_at, id)) = cursor {
            query = query.filter(
                LifecycleSchedule::due_at.gt(due_at)
                    | (LifecycleSchedule::due_at.eq(due_at) & LifecycleSchedule::id.gt(id)),
            );
        }
        let rows = query.get().await?;
        let Some(last) = rows.last() else {
            break;
        };
        cursor = Some((last.due_at, last.id));
        done += u64::try_from(rows.len()).unwrap_or(u64::MAX);
        for row in &rows {
            if queue {
                if crate::jobs::RunScheduledTransitionJob::dispatch_for(row.id).await? {
                    result.queued += 1;
                } else {
                    result.skipped += 1;
                }
                continue;
            }
            match Box::pin(run_scheduled(row.id, now)).await {
                ScheduleRun::Executed => result.executed += 1,
                ScheduleRun::Deferred => result.deferred += 1,
                ScheduleRun::Failed => result.failed += 1,
                ScheduleRun::Errored => result.errored += 1,
                ScheduleRun::Cancelled => result.cancelled += 1,
                ScheduleRun::Skipped => result.skipped += 1,
                ScheduleRun::ContextMissing => result.context_missing += 1,
            }
        }
    }
    Ok(result)
}

/// Resumes paused rows whose subject is live again.
async fn resume_restored() -> Result<(), LifecycleError> {
    let types: Vec<String> = LifecycleSchedule::query()
        .filter(LifecycleSchedule::status.eq(ScheduleStatus::Paused))
        .distinct()
        .pluck(LifecycleSchedule::subject_type)
        .await?;
    let registry = subject::subjects().await?;
    let mut types = types;
    types.sort();
    types.dedup();
    for morph in types {
        let Ok(entry) = registry.get(&morph) else {
            continue;
        };
        let mut live = db::table(entry.table).select([col(entry.key)]);
        if let Some(deleted_at) = entry.deleted_at {
            live = live.filter(col(deleted_at).is_null());
        }
        LifecycleSchedule::query()
            .filter(LifecycleSchedule::status.eq(ScheduleStatus::Paused))
            .filter(LifecycleSchedule::subject_type.eq(morph.as_str()))
            .filter(col("subject_id").is_in(live))
            .update_values(
                Values::new()
                    .set("status", ScheduleStatus::Pending.as_str())
                    .set("updated_at", time::now()),
            )
            .await?;
    }
    Ok(())
}

/// Fires due expiry warnings.
pub(crate) async fn send_warnings(options: &SweepOptions) -> Result<u64, LifecycleError> {
    let config = LifecycleConfig::current();
    let limit = options
        .limit
        .unwrap_or_else(|| u64::try_from(config.schedules_max_per_run.get()).unwrap_or(10_000));
    let batch = u64::try_from(config.schedules_batch_size.get()).unwrap_or(500);
    let now = time::now();
    let mut fired = 0;
    let mut done = 0_u64;
    let mut cursor: Option<(Timestamp, i64)> = None;
    while done < limit {
        let mut query = LifecycleSchedule::query()
            .filter(LifecycleSchedule::status.eq(ScheduleStatus::Pending))
            .filter(LifecycleSchedule::kind.eq(ScheduleKind::Expiry))
            .filter(LifecycleSchedule::next_warn_at.is_not_null())
            .filter(LifecycleSchedule::next_warn_at.le(Some(now)))
            .order_by(LifecycleSchedule::next_warn_at)
            .order_by(LifecycleSchedule::id)
            .limit(batch.min(limit - done));
        if let Some((warn_at, id)) = cursor {
            query = query.filter(
                LifecycleSchedule::next_warn_at.gt(Some(warn_at))
                    | (LifecycleSchedule::next_warn_at.eq(Some(warn_at)) & LifecycleSchedule::id.gt(id)),
            );
        }
        let rows = query.get().await?;
        let Some(last) = rows.last() else {
            break;
        };
        cursor = Some((last.next_warn_at.unwrap_or(now), last.id));
        done += u64::try_from(rows.len()).unwrap_or(u64::MAX);
        for schedule in &rows {
            fired += isolated(schedule).await;
        }
    }
    Ok(fired)
}

async fn isolated(schedule: &LifecycleSchedule) -> u64 {
    match warn(schedule).await {
        Ok(fired) => fired,
        Err(LifecycleError::SubjectContextUnavailable(_)) => {
            let _ = set_next_warning(schedule.id, Some(retry_after(time::now()))).await;
            0
        }
        Err(error @ (LifecycleError::UnknownLifecycle(_) | LifecycleError::UnknownState { .. })) => {
            laravel::report(laravel::Error::from(error));
            let _ = set_next_warning(schedule.id, None).await;
            0
        }
        Err(error) => {
            laravel::report(laravel::Error::from(error));
            0
        }
    }
}

async fn set_next_warning(id: i64, at: Option<Timestamp>) -> Result<u64, LifecycleError> {
    Ok(LifecycleSchedule::query()
        .filter(LifecycleSchedule::id.eq(id))
        .update_values(Values::new().set("next_warn_at", at))
        .await?)
}

async fn warn(schedule: &LifecycleSchedule) -> Result<u64, LifecycleError> {
    let now = time::now();
    let found = target_of(schedule).await?;
    let (Some((target, row)), Some(expires_at)) = (found, schedule.expires_at) else {
        set_next_warning(schedule.id, None).await?;
        return Ok(0);
    };
    let leads = target
        .definition
        .state(&schedule.for_state)?
        .ttl
        .as_ref()
        .map_or_default(|ttl| ttl.leads.clone());
    let step = advance(&leads, expires_at, now, schedule.warnings_sent);
    let Some(lead) = step.fire else {
        set_next_warning(schedule.id, step.next).await?;
        return Ok(0);
    };
    let context = super::subject_context().await;
    let subject = target.subject(&row);
    let warned = transaction(async || {
        let affected = LifecycleSchedule::query()
            .filter(LifecycleSchedule::id.eq(schedule.id))
            .filter(LifecycleSchedule::warnings_sent.eq(schedule.warnings_sent))
            .filter(LifecycleSchedule::status.eq(ScheduleStatus::Pending))
            .update_values(
                Values::new()
                    .set("warnings_sent", step.sent)
                    .set("next_warn_at", step.next),
            )
            .await?;
        if affected == 1 {
            event::dispatch(LifecycleExpiring {
                subject: target.reference(),
                lifecycle: schedule.lifecycle.clone(),
                state: schedule.for_state.clone(),
                expires_at,
                lead,
                schedule_id: schedule.id,
            })
            .await?;
        }
        Ok(u64::from(affected == 1))
    });
    Box::pin(subject::within(context.as_ref(), &subject, warned)).await
}

/// Reopens a failed schedule (`false` when it can't run any more).
pub(crate) async fn retry(id: i64) -> Result<bool, LifecycleError> {
    let Some(schedule) = find(id).await? else {
        return Ok(false);
    };
    let Some((target, row)) = target_of(&schedule).await? else {
        return Ok(false);
    };
    let context = super::subject_context().await;
    let subject = target.subject(&row);
    let reopened = transaction(async || {
        let mut row = target.locked(false).await?;
        let Some(mut schedule) = LifecycleSchedule::query()
            .filter(LifecycleSchedule::id.eq(id))
            .lock_for_update()
            .first()
            .await?
        else {
            return Ok(false);
        };
        if schedule.status != ScheduleStatus::Failed {
            return Ok(false);
        }
        let (record, _) = records::lock(&target, &mut row, true).await?;
        let slot = schedules::slot_of(&schedule);
        let taken = schedules::open(&target, &slot).await?.is_some();
        if record.state != schedule.for_state || taken {
            return Ok(false);
        }
        update!(schedule {
            status: ScheduleStatus::Pending,
            pending_slot: Some(slot),
            outcome: None,
            finished_at: None,
            attempts: 0,
            last_denial: None,
        })
        .await?;
        Ok(true)
    });
    match Box::pin(subject::within(context.as_ref(), &subject, reopened)).await {
        Err(LifecycleError::SubjectContextUnavailable(_)) => Ok(false),
        outcome => outcome,
    }
}
