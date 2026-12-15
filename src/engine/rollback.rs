//! Rollbacks: plan (every check), then execute (restore, compensate, history, schedules).

use std::collections::BTreeMap;

use laravel::db::Values;
use laravel::event;
use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use super::history::{self, NewRow};
use super::pipeline::{self, Evaluation};
use super::records::{self, counters};
use super::{Mode, Target, executor, quotas, schedules, transaction};
use crate::config::LifecycleConfig;
use crate::context::{RollbackContext, TransitionContext};
use crate::data::{Decision, Denial, Payload, RollbackRequest, RollbackResult};
use crate::enums::{DenialCode, TransitionKind};
use crate::error::LifecycleError;
use crate::events::{LifecycleRolledBack, LifecycleTransitioned};
use crate::models::{LifecycleState, LifecycleTransition};
use crate::subject::{self, RawRow};
use crate::time;

struct Plan {
    targets: Vec<LifecycleTransition>,
    decision: Decision,
    final_state: Option<String>,
}

/// The rows on the effective path, newest first: not rollback rows, not reverted.
async fn path(target: &Target, limit: u64) -> Result<Vec<LifecycleTransition>, LifecycleError> {
    let mut found = Vec::new();
    let mut before: Option<i64> = None;
    while u64::try_from(found.len()).unwrap_or(u64::MAX) < limit {
        let mut query = history::rows(target)
            .filter(LifecycleTransition::kind.ne(TransitionKind::Rollback))
            .order_by(LifecycleTransition::id.desc())
            .limit(limit.min(500));
        if let Some(before) = before {
            query = query.filter(LifecycleTransition::id.lt(before));
        }
        let rows = query.get().await?;
        if rows.is_empty() {
            break;
        }
        before = rows.last().map(|row| row.id);
        for row in rows {
            if !history::is_reverted(row.id).await? {
                found.push(row);
                if u64::try_from(found.len()).unwrap_or(u64::MAX) >= limit {
                    break;
                }
            }
        }
    }
    Ok(found)
}

// Every check of the PHP `RollbackPlanner`, in its order.
#[allow(clippy::too_many_lines)]
async fn plan(
    target: &Target,
    row: &RawRow,
    record: Option<&LifecycleState>,
    request: &RollbackRequest,
    lock: bool,
) -> Result<Plan, LifecycleError> {
    let now = time::now();
    let definition = &target.definition;
    let current = target.current(row)?;
    let config = LifecycleConfig::current();
    let max = u64::try_from(config.rollback_max_steps.get()).unwrap_or(50);
    let params = vec![
        ("state".to_owned(), Value::String(definition.state_label(&current))),
        ("transition".to_owned(), Value::String(String::new())),
    ];
    let deny = |code: DenialCode| Plan {
        targets: Vec::new(),
        decision: Decision::deny(vec![Denial::code(code, params.clone()).source("rollback")]),
        final_state: None,
    };
    let rows = path(target, if request.to_history_id.is_none() { 1 } else { max + 1 }).await?;
    let mut targets = rows.clone();
    if let Some(point) = request.to_history_id {
        let Some(index) = rows.iter().position(|row| row.id == point) else {
            let on_path = history::rows(target)
                .filter(LifecycleTransition::id.eq(point))
                .first()
                .await?;
            if let Some(found) = on_path
                && found.kind != TransitionKind::Rollback
                && !history::is_reverted(found.id).await?
            {
                return Err(LifecycleError::usage(format!(
                    "A rollback may revert at most {max} rows (rollback.max_steps)."
                )));
            }
            return Ok(deny(DenialCode::NotOnPath));
        };
        targets.truncate(index);
    }
    let Some(top) = targets.first() else {
        return Ok(deny(DenialCode::NothingToRollback));
    };
    let mut denials = Vec::new();
    let top_transition = top.transition.as_deref().and_then(|name| definition.transition(name));
    if top.to_state != current {
        denials.push(Denial::code(DenialCode::StateMismatch, params.clone()).source("rollback"));
    }
    let ignores_freeze = targets.iter().all(|row| {
        row.transition
            .as_deref()
            .and_then(|name| definition.transition(name))
            .is_some_and(|transition| transition.ignores_freeze)
    });
    if let Some(record) = record
        && !ignores_freeze
        && record.is_frozen(now)
    {
        denials.push(Denial::code(DenialCode::Frozen, params.clone()).source("record"));
    }
    if let Some(too_long) = pipeline::reason_too_long(request.reason.as_deref(), params.clone()) {
        denials.push(too_long);
    }
    if let (Some(record), Some(sealed_after)) = (record, definition.state(&current)?.sealed_after)
        && now >= sealed_after.add_to(record.entered_at)
    {
        denials.push(Denial::code(DenialCode::Sealed, params.clone()).source("record"));
    }
    let window = config.rollback_default_window;
    let mut simulated: BTreeMap<String, Value> = if request.force {
        BTreeMap::new()
    } else {
        let keys = snapshot_keys(&targets);
        keys.into_iter().map(|key| (key.clone(), row.json(&key))).collect()
    };
    for history_row in &targets {
        let transition = history_row
            .transition
            .as_deref()
            .and_then(|name| definition.transition(name));
        let mut row_params = params.clone();
        row_params[1].1 = Value::String(transition.map_or_else(
            || history_row.transition.clone().unwrap_or_default(),
            crate::definition::TransitionDefinition::label,
        ));
        let Some(transition) = transition.filter(|_| history_row.kind.is_reversible_kind()) else {
            denials.push(Denial::code(DenialCode::NotReversible, row_params).source("rollback"));
            continue;
        };
        if transition.reversibility.irreversible {
            denials.push(Denial::code(DenialCode::Irreversible, row_params).source("rollback"));
            continue;
        }
        if !transition.reversibility.is_reversible() {
            denials.push(Denial::code(DenialCode::NotReversible, row_params).source("rollback"));
            continue;
        }
        if let Some(within) = transition.reversibility.window.or(window)
            && now >= within.add_to(history_row.occurred_at)
        {
            denials.push(Denial::code(DenialCode::RollbackWindowPassed, row_params.clone()).source("rollback"));
        }
        let evaluation = Evaluation {
            target: target.clone(),
            row: row.clone(),
            transition: transition.clone(),
            context: TransitionContext {
                subject: target.subject(row),
                lifecycle: target.lifecycle.clone(),
                transition: transition.name.clone(),
                transition_label: transition.label(),
                from: Some(history_row.to_state.clone()),
                to: history_row.from_state.clone().unwrap_or_else(|| current.clone()),
                actor: request.actor.clone(),
                system: request.system,
                reason: request.reason.clone(),
                payload: Payload::new(),
                now,
                version: record.map_or(0, |record| record.version),
                schedule_id: None,
            },
            mode: if lock { Mode::Apply } else { Mode::Check },
            record: record.cloned(),
            expected_version: None,
            reason_given: false,
            payload_given: false,
            payload_errors: BTreeMap::new(),
            context_too_large: false,
            stored_context: Payload::new(),
        };
        denials.extend(pipeline::rollback_actor(&evaluation).await?);
        if !request.force && conflicts(history_row, &mut simulated) {
            denials.push(Denial::code(DenialCode::RollbackConflict, row_params).source("rollback"));
        }
    }
    let final_state = targets
        .last()
        .and_then(|row| row.from_state.clone())
        .unwrap_or_default();
    if denials.is_empty() && definition.has_state(&final_state) {
        let label = top_transition.map_or_default(crate::definition::TransitionDefinition::label);
        denials = quotas::entering(target, row, &current, &final_state, &label, lock, &restored(&targets)).await?;
    }
    Ok(Plan {
        targets,
        decision: Decision::from_denials(denials),
        final_state: Some(final_state),
    })
}

fn before_of(row: &LifecycleTransition) -> Option<&serde_json::Map<String, Value>> {
    row.snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.get("before"))
        .and_then(Value::as_object)
}

fn after_of(row: &LifecycleTransition) -> Option<&serde_json::Map<String, Value>> {
    row.snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.get("after"))
        .and_then(Value::as_object)
}

fn restored(targets: &[LifecycleTransition]) -> BTreeMap<String, Value> {
    let mut values = BTreeMap::new();
    for row in targets {
        if let Some(before) = before_of(row) {
            for (key, value) in before {
                values.insert(key.clone(), value.clone());
            }
        }
    }
    values
}

fn snapshot_keys(targets: &[LifecycleTransition]) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for row in targets {
        if let Some(after) = after_of(row) {
            for key in after.keys() {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
    }
    keys
}

fn conflicts(row: &LifecycleTransition, simulated: &mut BTreeMap<String, Value>) -> bool {
    let mut conflict = false;
    if let Some(after) = after_of(row) {
        for (key, value) in after {
            if simulated.get(key).unwrap_or(&Value::Null) != value {
                conflict = true;
            }
        }
    }
    if let Some(before) = before_of(row) {
        for (key, value) in before {
            simulated.insert(key.clone(), value.clone());
        }
    }
    conflict
}

/// Checks a rollback without writes.
pub(crate) async fn check(request: &RollbackRequest) -> Result<Decision, LifecycleError> {
    let subject = request
        .subject
        .as_ref()
        .ok_or_else(|| LifecycleError::usage("A rollback request needs a subject."))?;
    let target = Target::of(subject, request.lifecycle.as_deref()).await?;
    let row = target.row(false).await?;
    if row.trashed(&target.entry) {
        let current = target.raw_state(&row);
        return Ok(Decision::deny(vec![pipeline::trashed(
            &target.definition,
            current.as_deref(),
            None,
        )]));
    }
    let record = records::find(&target).await?;
    Ok(plan(&target, &row, record.as_ref(), request, false).await?.decision)
}

/// Rolls back.
pub(crate) async fn rollback(request: &RollbackRequest) -> Result<RollbackResult, LifecycleError> {
    let subject = request
        .subject
        .as_ref()
        .ok_or_else(|| LifecycleError::usage("A rollback request needs a subject."))?;
    let target = Target::of(subject, request.lifecycle.as_deref()).await?;
    transaction(async || {
        let mut row = target.locked(false).await?;
        let (record, _) = records::lock(&target, &mut row, true).await?;
        let plan = plan(&target, &row, Some(&record), request, true).await?;
        if plan.decision.denied() {
            return Err(LifecycleError::RollbackDenied(Box::new(plan.decision)));
        }
        execute(&target, row, record, plan, request).await
    })
    .await
}

// The PHP `RollbackExecutor`, step by step.
#[allow(clippy::too_many_lines)]
async fn execute(
    target: &Target,
    mut row: RawRow,
    mut record: LifecycleState,
    plan: Plan,
    request: &RollbackRequest,
) -> Result<RollbackResult, LifecycleError> {
    let now = time::now();
    let definition = &target.definition;
    let start = target.current(&row)?;
    let actor: Option<ModelRef> = request.actor.clone();
    let mut reverted = Vec::new();
    let mut written = Vec::new();
    for history_row in &plan.targets {
        let from = history_row.to_state.clone();
        let to = history_row.from_state.clone().unwrap_or_default();
        let same = from == to;
        let transition = history_row
            .transition
            .as_deref()
            .and_then(|name| definition.transition(name))
            .cloned();
        executor::write(target, &mut row, &from, &to, &[]).await?;
        if let Some(before) = before_of(history_row).filter(|before| !before.is_empty()) {
            let mut values = Values::new();
            for (column, value) in before {
                values = subject::bind(values, column, value, row.kind(column));
            }
            laravel::db::table(target.entry.table)
                .filter(laravel::db::col(target.entry.key).eq(target.id))
                .update(values)
                .await?;
            for (column, value) in before {
                row.set(column, value);
            }
        }
        if let Some(handler) = transition.as_ref().and_then(|transition| transition.handler.clone())
            && handler.compensates()
        {
            let compensation = RollbackContext {
                subject: target.subject(&row),
                lifecycle: history_row.lifecycle.clone(),
                reverted: history::record(history_row, true),
                from: from.clone(),
                to: to.clone(),
                actor: actor.clone(),
                reason: request.reason.clone(),
                now,
            };
            crate::subject::engine_writes(
                target.entry.morph,
                target.id,
                &target.lifecycle,
                handler.compensate(&compensation),
            )
            .await?;
            // PHP `RollbackExecutor`'s dirty-state check, as `executor::perform` does after a
            // handler: a compensation may not move the state column itself.
            let fresh = target.row(true).await?;
            if target.raw_state(&fresh).as_deref() != target.raw_state(&row).as_deref() {
                return Err(LifecycleError::DirectStateWrite {
                    subject: target.describe(),
                    attribute: target.lifecycle.clone(),
                });
            }
        }
        let version = record.version + 1;
        let name = history_row.transition.clone().unwrap_or_default();
        let rollback_row = history::insert(NewRow {
            target,
            kind: TransitionKind::Rollback,
            transition: history_row.transition.clone(),
            from: Some(from.clone()),
            to: to.clone(),
            actor: actor.clone(),
            system: request.system,
            reason: request.reason.clone(),
            context: None,
            snapshot: None,
            previous_entered_at: Some(record.entered_at),
            counter_before: counters::entry(record.counters.as_ref(), &name),
            version,
            reverts_id: Some(history_row.id),
            schedule_id: None,
            idempotency_key: None,
            occurred_at: now,
        })
        .await?;
        let entered_at = history_row.previous_entered_at.unwrap_or(now);
        let restored_counters = counters::restore(record.counters.as_ref(), &name, history_row.counter_before.as_ref());
        update!(record {
            state: to.clone(),
            previous_state: Some(from.clone()),
            entered_at: entered_at,
            version: version,
            counters: restored_counters,
        })
        .await?;
        schedules::revert(target, history_row.id, rollback_row.id, now).await?;
        if !same {
            schedules::leave(target, &from, rollback_row.id, now).await?;
        }
        schedules::reopen(target, history_row.id).await?;
        event::dispatch(LifecycleTransitioned {
            subject: target.reference(),
            lifecycle: target.lifecycle.clone(),
            kind: TransitionKind::Rollback,
            transition: history_row.transition.clone(),
            from: Some(from),
            to,
            actor: actor.clone(),
            system: request.system,
            history_id: rollback_row.id,
            version,
        })
        .await?;
        reverted.push(history::record(history_row, true));
        written.push(history::record(&rollback_row, false));
    }
    let final_state = plan.final_state.unwrap_or_default();
    event::dispatch(LifecycleRolledBack {
        subject: target.reference(),
        lifecycle: target.lifecycle.clone(),
        from: start.clone(),
        to: final_state.clone(),
        reverted_ids: reverted.iter().map(|record| record.id).collect(),
        rollback_ids: written.iter().map(|record| record.id).collect(),
        actor,
    })
    .await?;
    Ok(RollbackResult {
        subject: target.reference(),
        lifecycle: target.lifecycle.clone(),
        from: start,
        to: final_state,
        reverted,
        records: written,
    })
}
