//! Applying a transition: lock, resolve, evaluate, write, hooks, history, schedules, events.

use laravel::db::{self, Values, col};
use laravel::event;
use laravel::model::update;
use serde_json::{Map, Value};

use super::history::{self, NewRow};
use super::pipeline::{self, Evaluation};
use super::records::{self, counters};
use super::{Mode, Target, quotas, schedules, transaction};
use crate::config::LifecycleConfig;
use crate::context::{StateHookContext, TransitionContext};
use crate::data::{Decision, Payload, TransitionRequest, TransitionResult};
use crate::enums::TransitionKind;
use crate::error::LifecycleError;
use crate::events::{LifecycleTransitionDenied, LifecycleTransitioned, LifecycleTransitioning};
use crate::models::{LifecycleState, LifecycleTransition};
use crate::subject::{self, RawRow};
use crate::time;

/// Applies a transition.
pub(crate) async fn apply(request: &TransitionRequest) -> Result<TransitionResult, LifecycleError> {
    let subject = request
        .subject
        .as_ref()
        .ok_or_else(|| LifecycleError::usage("A transition request needs a subject."))?;
    let target = Target::of(subject, request.lifecycle.as_deref()).await?;
    if let Some(key) = &request.idempotency_key {
        if key.chars().count() > 191 {
            return Err(LifecycleError::usage("An idempotency key has at most 191 characters."));
        }
        if let Some(replayed) = replay(&target, request, false).await? {
            return Ok(replayed);
        }
    }
    let outcome = Box::pin(transaction(async || {
        let mut row = target.locked(false).await?;
        let (record, _) = records::lock(&target, &mut row, true).await?;
        if request.idempotency_key.is_some()
            && let Some(replayed) = replay(&target, request, true).await?
        {
            return Ok(replayed);
        }
        let current = target.current(&row)?;
        let transition = match pipeline::resolve(
            &target.definition,
            request.transition.as_deref(),
            request.target.as_deref(),
            &current,
        )? {
            Ok(transition) => transition,
            Err(denial) => return Err(LifecycleError::TransitionDenied(Box::new(Decision::deny(vec![denial])))),
        };
        let evaluation = pipeline::evaluation(
            &target,
            &row,
            request,
            &transition,
            &current,
            Mode::Apply,
            Some(record.clone()),
            None,
        )?;
        let decision = pipeline::evaluate(&evaluation).await?;
        if decision.denied() {
            return Err(LifecycleError::TransitionDenied(Box::new(decision)));
        }
        let limited = pipeline::consume_rate_limits(&evaluation).await?;
        if limited.denied() {
            return Err(LifecycleError::TransitionDenied(Box::new(limited)));
        }
        perform(
            &evaluation,
            record,
            TransitionKind::Transition,
            request.idempotency_key.clone(),
            Map::new(),
        )
        .await
    }))
    .await;
    match outcome {
        Err(LifecycleError::TransitionDenied(decision)) => {
            event::dispatch(LifecycleTransitionDenied {
                subject: target.reference(),
                lifecycle: target.lifecycle.clone(),
                transition: request.transition.clone(),
                actor: request.actor.clone(),
                denials: decision.denials.clone(),
            })
            .await?;
            Err(LifecycleError::TransitionDenied(decision))
        }
        Err(LifecycleError::Framework(error))
            if db::is_unique_violation(&error) && request.idempotency_key.is_some() =>
        {
            match replay(&target, request, false).await? {
                Some(replayed) => Ok(replayed),
                None => Err(LifecycleError::Framework(error)),
            }
        }
        other => other,
    }
}

/// Writes the transition the evaluation allowed.
// One step after another, in the PHP `TransitionExecutor::perform` order: splitting it would
// scatter that order across helpers.
#[allow(clippy::too_many_lines)]
pub(crate) async fn perform(
    evaluation: &Evaluation,
    mut record: LifecycleState,
    kind: TransitionKind,
    idempotency_key: Option<String>,
    extra_context: Payload,
) -> Result<TransitionResult, LifecycleError> {
    let target = &evaluation.target;
    let context = &evaluation.context;
    let transition = &evaluation.transition;
    let definition = evaluation.definition();
    let from = evaluation.current().to_owned();
    let to = transition.to.clone();
    let same = from == to;
    let now = context.now;
    let state = definition.state(&to)?;
    event::dispatch(LifecycleTransitioning {
        subject: target.reference(),
        lifecycle: target.lifecycle.clone(),
        transition: transition.name.clone(),
        from: Some(from.clone()),
        to: to.clone(),
        actor: context.actor.clone(),
        system: context.system,
    })
    .await?;
    let mut captured: Vec<String> = Vec::new();
    for column in transition.snapshots.iter().chain(&state.stamps) {
        if !captured.contains(column) {
            captured.push(column.clone());
        }
    }
    let mut row = evaluation.row.clone();
    let before = capture(&row, &captured)?;
    write(target, &mut row, &from, &to, &state.stamps).await?;
    // Handlers and hooks see the subject after the compare-and-swap, as PHP syncs the model.
    let written = TransitionContext {
        subject: target.subject(&row),
        ..context.clone()
    };
    let context = &written;
    let hook_context = |state: &str| StateHookContext {
        subject: target.subject(&row),
        lifecycle: target.lifecycle.clone(),
        state: state.to_owned(),
        transition: context.clone(),
    };
    crate::subject::engine_writes(target.entry.morph, target.id, &target.lifecycle, async {
        if !same {
            for hook in &definition.state(&from)?.on_exit {
                hook.run(&hook_context(&from)).await?;
            }
        }
        if let Some(handler) = &transition.handler {
            handler.handle(context).await?;
        }
        if !same {
            for hook in &state.on_enter {
                hook.run(&hook_context(&to)).await?;
            }
        }
        Ok::<(), LifecycleError>(())
    })
    .await?;
    let fresh = target.row(true).await?;
    quotas::guard_scope(target, &to, same, &row, &fresh)?;
    if target.raw_state(&fresh).as_deref() != target.raw_state(&row).as_deref() {
        return Err(LifecycleError::DirectStateWrite {
            subject: target.describe(),
            attribute: target.lifecycle.clone(),
        });
    }
    let after = capture(&fresh, &captured)?;
    let mut stored = if LifecycleConfig::current().history_store_payload {
        evaluation.stored_context.clone()
    } else {
        Payload::new()
    };
    stored.extend(extra_context);
    let version = record.version + 1;
    let snapshot = (!captured.is_empty()).then(|| {
        let mut snapshot = Map::new();
        snapshot.insert("before".to_owned(), Value::Object(before));
        snapshot.insert("after".to_owned(), Value::Object(after));
        Value::Object(snapshot)
    });
    let history = history::insert(NewRow {
        target,
        kind,
        transition: Some(transition.name.clone()),
        from: Some(from.clone()),
        to: to.clone(),
        actor: context.actor.clone(),
        system: context.system,
        reason: context.reason.clone(),
        context: (!stored.is_empty()).then_some(stored),
        snapshot,
        previous_entered_at: Some(record.entered_at),
        counter_before: counters::entry(record.counters.as_ref(), &transition.name),
        version,
        reverts_id: None,
        schedule_id: context.schedule_id,
        idempotency_key,
        occurred_at: now,
    })
    .await?;
    let entered_at = if same { record.entered_at } else { now };
    let counters = counters::increment(record.counters.as_ref(), &transition.name, now);
    update!(record {
        state: to.clone(),
        previous_state: Some(from.clone()),
        entered_at: entered_at,
        version: version,
        counters: Some(counters),
    })
    .await?;
    if same {
        schedules::stay(target, &fresh, &record, history.id, now).await?;
    } else {
        schedules::leave(target, &from, history.id, now).await?;
        schedules::enter(target, &fresh, &to, history.id, now).await?;
    }
    event::dispatch(LifecycleTransitioned {
        subject: target.reference(),
        lifecycle: target.lifecycle.clone(),
        kind,
        transition: Some(transition.name.clone()),
        from: Some(from.clone()),
        to: to.clone(),
        actor: context.actor.clone(),
        system: context.system,
        history_id: history.id,
        version,
    })
    .await?;
    Ok(TransitionResult {
        subject: target.reference(),
        lifecycle: target.lifecycle.clone(),
        transition: Some(transition.name.clone()),
        from: Some(from),
        to,
        record: history::record(&history, false),
        replayed: false,
    })
}

/// The stored values of `columns` (missing ones as `null`).
pub(crate) fn capture(row: &RawRow, columns: &[String]) -> Result<Map<String, Value>, LifecycleError> {
    columns
        .iter()
        .map(|column| Ok((column.clone(), row.stored(column)?)))
        .collect()
}

/// Writes the state column (compare-and-swap on the old value), the stamps and `updated_at`.
pub(crate) async fn write(
    target: &Target,
    row: &mut RawRow,
    from: &str,
    to: &str,
    stamps: &[String],
) -> Result<(), LifecycleError> {
    let same = from == to;
    let now = time::now();
    let mut values = Values::new();
    let mut written: Vec<(String, Value)> = Vec::new();
    let encoded = target.encode(to);
    if !same {
        values = subject::bind(values, &target.lifecycle, &encoded, row.kind(&target.lifecycle));
        written.push((target.lifecycle.clone(), encoded));
    }
    for column in stamps.iter().map(String::as_str).chain(target.entry.updated_at) {
        if written.iter().any(|(name, _)| name == column) {
            continue;
        }
        values = values.set(column, now);
        written.push((column.to_owned(), Value::String(time::stored(now))));
    }
    if written.is_empty() {
        return Ok(());
    }
    let mut query = db::table(target.entry.table).filter(col(target.entry.key).eq(target.id));
    if !same {
        query = query.filter(col(target.lifecycle.as_str()).eq(quotas::bind_state(&target.encode(from))));
    }
    let affected = query.update(values).await?;
    if !same && affected != 1 {
        return Err(LifecycleError::ConcurrentTransition {
            subject: target.describe(),
            lifecycle: target.lifecycle.clone(),
        });
    }
    for (column, value) in &written {
        row.set(column, value);
    }
    Ok(())
}

async fn replay(
    target: &Target,
    request: &TransitionRequest,
    lock: bool,
) -> Result<Option<TransitionResult>, LifecycleError> {
    let Some(key) = &request.idempotency_key else {
        return Ok(None);
    };
    let query = history::rows(target).filter(LifecycleTransition::idempotency_key.eq(Some(key.clone())));
    let query = if lock { query.lock_for_update() } else { query };
    let Some(row) = query.first().await? else {
        return Ok(None);
    };
    let conflict = match &request.transition {
        Some(name) => row.transition.as_deref() != Some(name.as_str()),
        None => Some(row.to_state.as_str()) != request.target.as_deref(),
    };
    if conflict {
        return Err(LifecycleError::IdempotencyConflict {
            key: key.clone(),
            recorded: row.transition.clone(),
            requested: request.transition.clone().or_else(|| request.target.clone()),
        });
    }
    Ok(Some(TransitionResult {
        subject: target.reference(),
        lifecycle: target.lifecycle.clone(),
        transition: row.transition.clone(),
        from: row.from_state.clone(),
        to: row.to_state.clone(),
        record: history::record_of(&row).await?,
        replayed: true,
    }))
}

/// A check without writes.
pub(crate) async fn check(request: &TransitionRequest) -> Result<Decision, LifecycleError> {
    check_with(request, false).await
}

/// A check without writes, with `apply`'s input rules: a reason and the payload are checked even
/// when the request leaves them out (the fake's view of what `apply` would refuse).
pub(crate) async fn check_as_apply(request: &TransitionRequest) -> Result<Decision, LifecycleError> {
    check_with(request, true).await
}

async fn check_with(request: &TransitionRequest, apply_inputs: bool) -> Result<Decision, LifecycleError> {
    let subject = request
        .subject
        .as_ref()
        .ok_or_else(|| LifecycleError::usage("A transition request needs a subject."))?;
    let target = Target::of(subject, request.lifecycle.as_deref()).await?;
    let row = target.row(false).await?;
    let current = target.current(&row)?;
    if row.trashed(&target.entry) {
        return Ok(Decision::deny(vec![pipeline::trashed(
            &target.definition,
            Some(&current),
            request.transition.as_deref(),
        )]));
    }
    let transition = match pipeline::resolve(
        &target.definition,
        request.transition.as_deref(),
        request.target.as_deref(),
        &current,
    )? {
        Ok(transition) => transition,
        Err(denial) => return Ok(Decision::deny(vec![denial])),
    };
    let record = records::find(&target).await?;
    let mut evaluation =
        pipeline::evaluation(&target, &row, request, &transition, &current, Mode::Check, record, None)?;
    if apply_inputs {
        evaluation.reason_given = true;
        evaluation.payload_given = true;
    }
    pipeline::evaluate(&evaluation).await
}
