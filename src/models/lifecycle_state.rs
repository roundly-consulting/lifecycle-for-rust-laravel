use laravel::model::{Draft, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;

use crate::error::LifecycleError;

/// One subject's current state in one lifecycle (`lifecycle_states`).
#[model(hooks)]
pub struct LifecycleState {
    /// The key.
    pub id: i64,
    /// The subject's morph name.
    pub subject_type: String,
    /// The subject's key.
    pub subject_id: crate::keys::SubjectKey,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The current state.
    pub state: String,
    /// The state before it.
    pub previous_state: Option<String>,
    /// When the current state was entered.
    pub entered_at: Timestamp,
    /// The optimistic version, bumped by every transition.
    #[default]
    pub version: i64,
    /// `{transition: {count, last_at}}`.
    pub counters: Option<serde_json::Value>,
    /// When it was frozen.
    pub frozen_at: Option<Timestamp>,
    /// Until when.
    pub frozen_until: Option<Timestamp>,
    /// Why.
    pub frozen_reason: Option<String>,
    /// Who froze it (morph name).
    pub frozen_by_type: Option<String>,
    /// Who froze it (key).
    pub frozen_by_id: Option<crate::keys::ActorKey>,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Updated.
    pub updated_at: Option<Timestamp>,
}

impl LifecycleState {
    /// Frozen when a freeze is set and has no end, or ends after `now`.
    #[must_use]
    pub fn is_frozen(&self, now: Timestamp) -> bool {
        self.frozen_at.is_some() && self.frozen_until.is_none_or(|until| until > now)
    }
}

// `Hooks` declares its methods async.
#[allow(clippy::unused_async_trait_impl)]
impl laravel::model::Hooks for LifecycleState {
    async fn creating(draft: &mut Draft<Self>) -> laravel::Result<()> {
        if draft.get(Self::version).is_some_and(|version| *version < 0) {
            return Err(LifecycleError::usage(
                "Refusing to save an inconsistent lifecycle row: a state record version cannot be negative.",
            )
            .into());
        }
        Ok(())
    }

    async fn updating(&mut self, _changes: &laravel::model::Changes<Self>) -> laravel::Result<()> {
        if self.version < 0 {
            return Err(LifecycleError::usage(
                "Refusing to save an inconsistent lifecycle row: a state record version cannot be negative.",
            )
            .into());
        }
        Ok(())
    }
}

/// Builds state records.
#[factory(LifecycleState)]
pub struct LifecycleStateFactory;

impl LifecycleStateFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<LifecycleState> {
        create!(LifecycleState {
            subject_type: "subject",
            subject_id: crate::keys::fake_subject(fake),
            lifecycle: "status",
            state: "draft",
            entered_at: crate::time::now(),
            version: 1,
        })
    }
}
