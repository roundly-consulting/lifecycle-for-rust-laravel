//! The JSON shapes the PHP twin's `LifecycleResource` and `TransitionRecordResource` send.
//! Actors render through the toolkit's reference renderer (role `lifecycle.actor`): `{id, type}`
//! by default, never a type path.

use package_toolkit_for_rust_laravel::reference;
use serde::Serialize;
use serde_json::Value;

use crate::data::{Denial, TransitionRecord, object_or_list};
use crate::definition::CompiledDefinition;
use crate::enums::ScheduleKind;
use crate::error::LifecycleError;
use crate::handle::LifecycleHandle;
use crate::time::iso;

/// The reference role actors render with.
pub const ACTOR_ROLE: &str = "lifecycle.actor";

/// A state as the host column stores it (an integer for integer-valued states).
fn raw(definition: &CompiledDefinition, key: &str) -> Value {
    definition
        .int_of(key)
        .map_or_else(|| Value::String(key.to_owned()), Value::from)
}

/// One history row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TransitionRecordResource {
    /// The row id.
    pub id: i64,
    /// `transition`, `expiry`, `rollback`, …
    pub kind: &'static str,
    /// The transition's name.
    pub transition: Option<String>,
    /// The state left.
    pub from: Value,
    /// The state entered.
    pub to: Value,
    /// The actor, rendered.
    pub actor: Option<Value>,
    /// Performed by the system.
    pub system: bool,
    /// The reason.
    pub reason: Option<String>,
    /// When.
    pub occurred_at: String,
    /// Rolled back since.
    pub reverted: bool,
    /// The stored payload, with [`with_context`](Self::with_context).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Value>,
    /// The attribute snapshot, with [`with_context`](Self::with_context).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Option<Value>>,
}

impl TransitionRecordResource {
    /// The resource of `record` (states encoded by `definition`).
    ///
    /// # Errors
    ///
    /// When the application's reference renderer fails.
    pub async fn new(record: &TransitionRecord, definition: &CompiledDefinition) -> Result<Self, LifecycleError> {
        let actor = match &record.actor {
            Some(actor) => Some(reference::render_one(ACTOR_ROLE, actor).await?),
            None => None,
        };
        Ok(Self {
            id: record.id,
            kind: record.kind.as_str(),
            transition: record.transition.clone(),
            from: record.from.as_deref().map_or(Value::Null, |from| raw(definition, from)),
            to: raw(definition, &record.to),
            actor,
            system: record.system,
            reason: record.reason.clone(),
            occurred_at: iso(record.occurred_at),
            reverted: record.reverted,
            context: None,
            snapshot: None,
        })
    }

    /// Adds the stored payload and snapshot (they may hold personal data: opt in).
    #[must_use]
    pub fn with_context(mut self, record: &TransitionRecord) -> Self {
        self.context = Some(object_or_list(record.context.clone()));
        self.snapshot = Some(record.snapshot.clone());
        self
    }
}

/// The frozen block.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FrozenResource {
    /// Until when (`None`: until unfrozen).
    pub until: Option<String>,
    /// Why.
    pub reason: Option<String>,
}

/// The pending expiry block.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExpiryResource {
    /// When the state expires.
    pub expires_at: Option<String>,
    /// When the expiry runs (after the grace).
    pub due_at: String,
    /// Expired, but within the grace.
    pub in_grace: bool,
}

/// One transition out of the current state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AvailableTransitionResource {
    /// The transition's name.
    pub name: String,
    /// Its label.
    pub label: String,
    /// The state it leads to.
    pub to: Value,
    /// That state's label.
    pub to_label: String,
    /// Whether it's allowed now.
    pub allowed: bool,
    /// Why not.
    pub denials: Vec<Denial>,
    /// Whether it needs a reason.
    pub requires_reason: bool,
    /// The payload fields it takes.
    pub payload_fields: Vec<String>,
    /// When it may become allowed.
    pub available_at: Option<String>,
}

/// One subject's lifecycle: state, freeze, expiry, the transitions out, the last row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LifecycleResource {
    /// The lifecycle column.
    pub lifecycle: String,
    /// The state, as stored.
    pub state: Value,
    /// Its label.
    pub state_label: String,
    /// Whether it is terminal.
    pub terminal: bool,
    /// When it was entered.
    pub entered_at: Option<String>,
    /// The record version.
    pub version: i64,
    /// The freeze in force.
    pub frozen: Option<FrozenResource>,
    /// The pending expiry.
    pub expiry: Option<ExpiryResource>,
    /// Every transition out of the state, with its decision for the handle's actor.
    pub allowed_transitions: Vec<AvailableTransitionResource>,
    /// The newest history row.
    pub last_transition: Option<TransitionRecordResource>,
}

impl LifecycleResource {
    /// The resource of a handle (its actor decides `allowed_transitions`).
    ///
    /// # Errors
    ///
    /// For unknown subjects or lifecycles, a NULL state column and database failures.
    pub async fn new(handle: &LifecycleHandle) -> Result<Self, LifecycleError> {
        let definition = handle.definition().await?;
        let key = handle.state().await?;
        let expiry = handle
            .scheduled()
            .await?
            .into_iter()
            .rev()
            .find(|scheduled| scheduled.kind == ScheduleKind::Expiry);
        let expiry = match expiry {
            Some(expiry) => Some(ExpiryResource {
                expires_at: expiry.expires_at.map(iso),
                due_at: iso(expiry.due_at),
                in_grace: handle.is_in_grace().await?,
            }),
            None => None,
        };
        let frozen = if handle.is_frozen().await? {
            Some(FrozenResource {
                until: handle.frozen_until().await?.map(iso),
                reason: handle.frozen_reason().await?,
            })
        } else {
            None
        };
        let allowed_transitions = handle
            .allowed_transitions(true)
            .await?
            .into_iter()
            .map(|transition| AvailableTransitionResource {
                to: raw(&definition, &transition.to),
                name: transition.name,
                label: transition.label,
                to_label: transition.to_label,
                allowed: transition.allowed,
                denials: transition.denials,
                requires_reason: transition.requires_reason,
                payload_fields: transition.payload_fields,
                available_at: transition.available_at.map(iso),
            })
            .collect();
        let last_transition = match handle.last_transition().await? {
            Some(record) => Some(TransitionRecordResource::new(&record, &definition).await?),
            None => None,
        };
        Ok(Self {
            lifecycle: handle.attribute().await?,
            state: raw(&definition, &key),
            state_label: definition.state_label(&key),
            terminal: definition.is_terminal(&key),
            entered_at: handle.entered_at().await?.map(iso),
            version: handle.version().await?,
            frozen,
            expiry,
            allowed_transitions,
            last_transition,
        })
    }
}
