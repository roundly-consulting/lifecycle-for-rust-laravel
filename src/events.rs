//! The package's events, with the PHP twin's names and payloads (models as `{type, id}`).
//!
//! Every event but [`LifecycleTransitioning`] waits for the transaction to commit, as the PHP
//! events implement `ShouldDispatchAfterCommit`.

use laravel::event::Event;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::data::Denial;
use crate::enums::TransitionKind;
use crate::time::Interval;

/// A transition is about to run, inside its transaction (listeners run at dispatch).
#[derive(Debug, Clone, Event)]
#[event(at_dispatch)]
pub struct LifecycleTransitioning {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The transition.
    pub transition: String,
    /// The state left.
    pub from: Option<String>,
    /// The state entered.
    pub to: String,
    /// Who.
    pub actor: Option<ModelRef>,
    /// The system.
    pub system: bool,
}

/// A transition, an adoption or a rollback step was committed.
#[derive(Debug, Clone, Event)]
pub struct LifecycleTransitioned {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// What produced it.
    pub kind: TransitionKind,
    /// The transition (`None` for adoptions).
    pub transition: Option<String>,
    /// The state left.
    pub from: Option<String>,
    /// The state entered.
    pub to: String,
    /// Who.
    pub actor: Option<ModelRef>,
    /// The system.
    pub system: bool,
    /// The history row.
    pub history_id: i64,
    /// The record version.
    pub version: i64,
}

/// A transition was refused.
#[derive(Debug, Clone, Event)]
pub struct LifecycleTransitionDenied {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The transition asked for.
    pub transition: Option<String>,
    /// Who.
    pub actor: Option<ModelRef>,
    /// Every denial.
    pub denials: Vec<Denial>,
}

/// A state written outside the engine was adopted.
#[derive(Debug, Clone, Event)]
pub struct LifecycleAdopted {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The state the record held (`None` for a first record).
    pub recorded_state: Option<String>,
    /// The state the column holds.
    pub actual_state: String,
    /// The history row.
    pub history_id: i64,
}

/// A TTL expiry ran.
#[derive(Debug, Clone, Event)]
pub struct LifecycleExpired {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The expired state.
    pub from: String,
    /// The state entered.
    pub to: String,
    /// The history row.
    pub history_id: i64,
    /// When the state expired.
    pub expires_at: Timestamp,
}

/// A state expires soon (one event per warning lead).
#[derive(Debug, Clone, Event)]
pub struct LifecycleExpiring {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The state.
    pub state: String,
    /// When it expires.
    pub expires_at: Timestamp,
    /// The lead that fired.
    pub lead: Interval,
    /// The schedule row.
    pub schedule_id: i64,
}

/// A lifecycle was frozen (or its freeze changed).
#[derive(Debug, Clone, Event)]
pub struct LifecycleFrozen {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// Until when.
    pub until: Option<Timestamp>,
    /// Why.
    pub reason: Option<String>,
    /// Who.
    pub actor: Option<ModelRef>,
}

/// A freeze was lifted.
#[derive(Debug, Clone, Event)]
pub struct LifecycleUnfrozen {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The end the freeze had.
    pub until: Option<Timestamp>,
    /// Why.
    pub reason: Option<String>,
    /// Who.
    pub actor: Option<ModelRef>,
}

/// A rollback finished.
#[derive(Debug, Clone, Event)]
pub struct LifecycleRolledBack {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The state before.
    pub from: String,
    /// The state after.
    pub to: String,
    /// The reverted history rows.
    pub reverted_ids: Vec<i64>,
    /// The rollback rows written.
    pub rollback_ids: Vec<i64>,
    /// Who.
    pub actor: Option<ModelRef>,
}

/// A scheduled transition gave up.
#[derive(Debug, Clone, Event)]
pub struct ScheduledTransitionFailed {
    /// The schedule row.
    pub schedule_id: i64,
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The transition.
    pub transition: String,
    /// The last denials (empty after errors).
    pub denials: Vec<Denial>,
    /// Attempts made.
    pub attempts: i64,
    /// Always `true`: the schedule won't run again unless retried.
    pub r#final: bool,
}
