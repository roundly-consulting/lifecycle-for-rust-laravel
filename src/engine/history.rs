//! History rows as records, and the queries over them.

use laravel::db::Values;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use super::Target;
use crate::data::{Payload, ScheduledTransition, TransitionRecord};
use crate::enums::TransitionKind;
use crate::error::LifecycleError;
use crate::keys::ActorKey;
use crate::models::{LifecycleSchedule, LifecycleState, LifecycleTransition};

/// The history rows of one subject's lifecycle.
pub(crate) fn rows(target: &Target) -> laravel::db::Builder<LifecycleTransition> {
    LifecycleTransition::query()
        .filter(LifecycleTransition::subject_type.eq(target.entry.morph))
        .filter(LifecycleTransition::subject_id.eq(target.id))
        .filter(LifecycleTransition::lifecycle.eq(target.lifecycle.as_str()))
}

/// The state records of one subject's lifecycle.
pub(crate) fn records(target: &Target) -> laravel::db::Builder<LifecycleState> {
    LifecycleState::query()
        .filter(LifecycleState::subject_type.eq(target.entry.morph))
        .filter(LifecycleState::subject_id.eq(target.id))
        .filter(LifecycleState::lifecycle.eq(target.lifecycle.as_str()))
}

/// The schedule rows of one subject's lifecycle.
pub(crate) fn schedules(target: &Target) -> laravel::db::Builder<LifecycleSchedule> {
    LifecycleSchedule::query()
        .filter(LifecycleSchedule::subject_type.eq(target.entry.morph))
        .filter(LifecycleSchedule::subject_id.eq(target.id))
        .filter(LifecycleSchedule::lifecycle.eq(target.lifecycle.as_str()))
}

/// Whether a rollback row reverts `id`.
pub(crate) async fn is_reverted(id: i64) -> Result<bool, LifecycleError> {
    Ok(LifecycleTransition::query()
        .filter(LifecycleTransition::reverts_id.eq(id))
        .exists()
        .await?)
}

/// The record of a history row.
pub(crate) fn record(row: &LifecycleTransition, reverted: bool) -> TransitionRecord {
    TransitionRecord {
        id: row.id,
        lifecycle: row.lifecycle.clone(),
        kind: row.kind,
        transition: row.transition.clone(),
        from: row.from_state.clone(),
        to: row.to_state.clone(),
        actor: actor(row.actor_type.as_ref(), row.actor_id),
        system: row.is_system,
        reason: row.reason.clone(),
        context: row
            .context
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        snapshot: row.snapshot.clone(),
        version: row.version,
        reverts_id: row.reverts_id,
        schedule_id: row.schedule_id,
        occurred_at: row.occurred_at,
        reverted,
    }
}

/// The record of a history row, asking whether it was reverted.
pub(crate) async fn record_of(row: &LifecycleTransition) -> Result<TransitionRecord, LifecycleError> {
    let reverted = row.kind != TransitionKind::Rollback && is_reverted(row.id).await?;
    Ok(record(row, reverted))
}

pub(crate) fn actor(kind: Option<&String>, id: Option<ActorKey>) -> Option<ModelRef> {
    match (kind, id) {
        (Some(kind), Some(id)) => Some(ModelRef::new(kind.clone(), crate::keys::actor_ref(&id))),
        _ => None,
    }
}

/// The DTO of a schedule row.
pub(crate) fn scheduled(row: &LifecycleSchedule) -> ScheduledTransition {
    ScheduledTransition {
        id: row.id,
        lifecycle: row.lifecycle.clone(),
        kind: row.kind,
        transition: row.transition.clone(),
        for_state: row.for_state.clone(),
        due_at: row.due_at,
        expires_at: row.expires_at,
        status: row.status,
        attempts: row.attempts,
        next_warn_at: row.next_warn_at,
        subject: ModelRef::new(row.subject_type.clone(), crate::keys::subject_ref(&row.subject_id)),
        last_denial: row.last_denial.clone(),
        outcome: row.outcome,
        finished_at: row.finished_at,
    }
}

/// A history row to insert.
pub(crate) struct NewRow<'a> {
    pub target: &'a Target,
    pub kind: TransitionKind,
    pub transition: Option<String>,
    pub from: Option<String>,
    pub to: String,
    pub actor: Option<ModelRef>,
    pub system: bool,
    pub reason: Option<String>,
    pub context: Option<Payload>,
    pub snapshot: Option<Value>,
    pub previous_entered_at: Option<laravel::time::Timestamp>,
    pub counter_before: Option<Value>,
    pub version: i64,
    pub reverts_id: Option<i64>,
    pub schedule_id: Option<i64>,
    pub idempotency_key: Option<String>,
    pub occurred_at: laravel::time::Timestamp,
}

/// Inserts a history row and returns it.
pub(crate) async fn insert(row: NewRow<'_>) -> Result<LifecycleTransition, LifecycleError> {
    let (actor_type, actor_id) = match &row.actor {
        Some(actor) => (Some(actor.kind.clone()), actor_key(actor)),
        None => (None, None),
    };
    let values = Values::new()
        .set("subject_type", row.target.entry.morph)
        .set("subject_id", row.target.id)
        .set("lifecycle", row.target.lifecycle.clone())
        .set("kind", row.kind.as_str())
        .set("transition", row.transition)
        .set("from_state", row.from)
        .set("to_state", row.to)
        .set("actor_type", actor_type)
        .set("actor_id", actor_id)
        .set("is_system", row.system)
        .set("reason", row.reason)
        .set("context", row.context.map(Value::Object))
        .set("snapshot", row.snapshot)
        .set("previous_entered_at", row.previous_entered_at)
        .set("counter_before", row.counter_before)
        .set("version", row.version)
        .set("reverts_id", row.reverts_id)
        .set("schedule_id", row.schedule_id)
        .set("idempotency_key", row.idempotency_key)
        .set("occurred_at", row.occurred_at);
    let id = laravel::db::table("lifecycle_transitions")
        .insert_get_id(values, "id")
        .await?;
    LifecycleTransition::query()
        .filter(LifecycleTransition::id.eq(id))
        .first()
        .await?
        .ok_or_else(|| LifecycleError::usage(format!("The history row #{id} vanished after its insert.")))
}

/// An actor's key as this build stores it ([`ActorKey`]); the actor was checked on the way in
/// ([`crate::actor::resolve`]), so `None` only for a key of another type given past it.
pub(crate) fn actor_key(actor: &ModelRef) -> Option<ActorKey> {
    crate::keys::actor(&actor.id)
}
