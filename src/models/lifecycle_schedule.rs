use laravel::model::{Draft, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;

use crate::enums::{ScheduleKind, ScheduleOutcome, ScheduleStatus};
use crate::error::LifecycleError;

/// A pending (or finished) expiry or scheduled transition (`lifecycle_schedules`).
#[model(hooks)]
pub struct LifecycleSchedule {
    /// The key.
    pub id: i64,
    /// The subject's morph name.
    pub subject_type: String,
    /// The subject's key.
    pub subject_id: crate::keys::SubjectKey,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// Expiry or transition.
    pub kind: ScheduleKind,
    /// The transition it runs.
    pub transition: String,
    /// The state it runs from.
    pub for_state: String,
    /// Where it stands.
    #[default]
    pub status: ScheduleStatus,
    /// The slot an open row holds (`@expiry` or the transition), `None` once finished.
    pub pending_slot: Option<String>,
    /// When it runs.
    pub due_at: Timestamp,
    /// When the state expires (expiries).
    pub expires_at: Option<Timestamp>,
    /// The next expiry warning.
    pub next_warn_at: Option<Timestamp>,
    /// Warnings fired.
    #[default]
    pub warnings_sent: i64,
    /// Failed attempts.
    #[default]
    pub attempts: i64,
    /// The last denial code.
    pub last_denial: Option<String>,
    /// How it ended.
    pub outcome: Option<ScheduleOutcome>,
    /// Set by an expiry change (`set`/`extend`/`renew`/`clear`).
    #[default]
    pub is_override: bool,
    /// Who scheduled it (morph name).
    pub scheduled_by_type: Option<String>,
    /// Who scheduled it (key).
    pub scheduled_by_id: Option<crate::keys::ActorKey>,
    /// `{reason, payload, is_system}` of a scheduled transition.
    pub context: Option<serde_json::Value>,
    /// The history row that created it.
    pub created_by_transition_id: Option<i64>,
    /// The history row that cancelled it.
    pub cancelled_by_transition_id: Option<i64>,
    /// When it ended.
    pub finished_at: Option<Timestamp>,
    /// Created.
    pub created_at: Option<Timestamp>,
    /// Updated.
    pub updated_at: Option<Timestamp>,
}

fn check_slot(status: ScheduleStatus, slot: Option<&String>) -> laravel::Result<()> {
    if status.is_open() == slot.is_none() {
        return Err(LifecycleError::usage(
            "Refusing to save an inconsistent lifecycle row: an open schedule holds a slot and a finished one does not.",
        )
        .into());
    }
    Ok(())
}

// `Hooks` declares its methods async.
#[allow(clippy::unused_async_trait_impl)]
impl laravel::model::Hooks for LifecycleSchedule {
    async fn creating(draft: &mut Draft<Self>) -> laravel::Result<()> {
        let status = draft.get(Self::status).copied().unwrap_or(ScheduleStatus::Pending);
        let slot = draft.get(Self::pending_slot).cloned().flatten();
        check_slot(status, slot.as_ref())
    }

    async fn updating(&mut self, _changes: &laravel::model::Changes<Self>) -> laravel::Result<()> {
        check_slot(self.status, self.pending_slot.as_ref())
    }
}

/// Builds schedule rows.
#[factory(LifecycleSchedule)]
pub struct LifecycleScheduleFactory;

impl LifecycleScheduleFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<LifecycleSchedule> {
        create!(LifecycleSchedule {
            subject_type: "subject",
            subject_id: crate::keys::fake_subject(fake),
            lifecycle: "status",
            kind: ScheduleKind::Transition,
            transition: "publish",
            for_state: "draft",
            status: ScheduleStatus::Pending,
            pending_slot: Some("publish".to_owned()),
            due_at: crate::time::Interval::days(1).add_to(crate::time::now()),
        })
    }
}
