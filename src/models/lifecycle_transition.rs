use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;

use crate::enums::TransitionKind;
use crate::error::LifecycleError;

/// One append-only history row (`lifecycle_transitions`).
#[model(hooks)]
pub struct LifecycleTransition {
    /// The key.
    pub id: i64,
    /// The subject's morph name.
    pub subject_type: String,
    /// The subject's key.
    pub subject_id: crate::keys::SubjectKey,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// What produced it.
    pub kind: TransitionKind,
    /// The transition name.
    pub transition: Option<String>,
    /// The state left.
    pub from_state: Option<String>,
    /// The state entered.
    pub to_state: String,
    /// Who (morph name).
    pub actor_type: Option<String>,
    /// Who (key).
    pub actor_id: Option<crate::keys::ActorKey>,
    /// Performed by the system.
    #[default]
    pub is_system: bool,
    /// Why.
    pub reason: Option<String>,
    /// The stored payload.
    pub context: Option<serde_json::Value>,
    /// `{before, after}`.
    pub snapshot: Option<serde_json::Value>,
    /// When the state left was entered.
    pub previous_entered_at: Option<Timestamp>,
    /// The transition's counter before it ran.
    pub counter_before: Option<serde_json::Value>,
    /// The record version it produced.
    pub version: i64,
    /// The row a rollback row reverted.
    pub reverts_id: Option<i64>,
    /// The schedule that ran it.
    pub schedule_id: Option<i64>,
    /// The idempotency key.
    pub idempotency_key: Option<String>,
    /// When.
    pub occurred_at: Timestamp,
}

// `Hooks` declares its methods async.
#[allow(clippy::unused_async_trait_impl)]
impl laravel::model::Hooks for LifecycleTransition {
    async fn updating(&mut self, _changes: &laravel::model::Changes<Self>) -> laravel::Result<()> {
        Err(LifecycleError::HistoryIsAppendOnly(self.id).into())
    }

    async fn deleting(&self) -> laravel::Result<()> {
        Err(LifecycleError::HistoryIsAppendOnly(self.id).into())
    }
}

/// Builds history rows.
#[factory(LifecycleTransition)]
pub struct LifecycleTransitionFactory;

impl LifecycleTransitionFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<LifecycleTransition> {
        create!(LifecycleTransition {
            subject_type: "subject",
            subject_id: crate::keys::fake_subject(fake),
            lifecycle: "status",
            kind: TransitionKind::Transition,
            transition: Some("publish".to_owned()),
            from_state: Some("draft".to_owned()),
            to_state: "active",
            version: 1,
            occurred_at: crate::time::now(),
        })
    }
}
