//! # Lifecycle for Laravel Rust
//!
//! State machines for your models: declared states and transitions, guards, actors, reasons and
//! payloads, an append-only history, expiries with grace and warnings, scheduled transitions,
//! quotas, freezes, rate limits and rollback. The Rust twin of `lifecycle-for-laravel`: same
//! tables, same denial codes and messages, same wire shapes.
//!
//! ```ignore
//! use lifecycle_for_rust_laravel::{LifecycleServiceProvider, lifecycle_of};
//!
//! providers.add(LifecycleServiceProvider::new().subject::<Listing>());
//!
//! lifecycle_of(&listing).by(&user).apply("publish").await?;
//! ```

pub mod actions;
mod actor;
mod bridges;
/// The `lifecycle:*` console commands.
pub mod commands;
pub mod config;
pub mod context;
mod contract;
pub mod data;
pub mod definition;
mod engine;
pub mod enums;
pub mod error;
pub mod events;
mod fake;
mod handle;
mod helper;
pub mod jobs;
mod keys;
mod manager;
pub mod models;
mod provider;
pub mod resources;
mod rules;
mod scopes;
pub mod subject;
pub mod time;

pub use actor::ActorFromAuth;
pub use config::LifecycleConfig;
pub use contract::LifecycleApi;
pub use data::{
    AdoptAllRequest, AdoptionReport, AvailableTransition, AvailableTransitionsQuery, CancelScheduleRequest, Decision,
    Denial, ExpiryChangeRequest, FreezeRequest, Payload, PruneOptions, PruneResult, RollbackRequest, RollbackResult,
    ScheduleRequest, ScheduledTransition, SweepOptions, SweepResult, TransitionAttempt, TransitionRecord,
    TransitionRequest, TransitionResult, UnfreezeRequest,
};
pub use definition::{Definition, LifecycleBuilder, StateEnum};
pub use enums::{DenialCode, TransitionKind};
pub use error::LifecycleError;
pub use fake::{LifecycleFake, RecordedCall};
pub use handle::{LifecycleHandle, lifecycle_of};
pub use helper::{due_schedules, failed_schedules, lifecycle};
pub use keys::{ActorKey, SubjectKey, actor_key_type, subject_key_type};
pub use manager::LifecycleManager;
pub use provider::LifecycleServiceProvider;
pub use resources::{LifecycleResource, TransitionRecordResource};
pub use rules::{ValidState, ValidTransition};
pub use scopes::{LifecycleScopes, lifecycle_scopes};
pub use subject::{LifecycleSubject, Lifecycles, RestoresSubjectContext, SubjectWork, allow_direct_writes};
pub use time::Interval;

// Hosts pass subjects and actors (`ModelRef`) and implement the contracts such as
// `RestoresSubjectContext` (`async_trait`) without adding the toolkit themselves.
pub use package_toolkit_for_rust_laravel::async_trait;
pub use package_toolkit_for_rust_laravel::database::SoftDeletable;
pub use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};

/// The translation namespace.
pub const NAMESPACE: &str = "lifecycle";
