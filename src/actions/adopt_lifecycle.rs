//! Adopts the state a subject's column holds into the history.

use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::engine::{Target, ops};
use crate::error::LifecycleError;

/// Adopts the state a subject's column holds into the history (a state written around the
/// engine): `true` when the record changed.
#[derive(Debug, Clone, Copy, Default)]
pub struct AdoptLifecycle;

impl AdoptLifecycle {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it for the lifecycle `lifecycle` (the first one when `None`).
    ///
    /// # Errors
    ///
    /// A [`LifecycleError`] when the subject or lifecycle is unknown, the subject is trashed, its
    /// state is not declared or the database fails.
    pub async fn execute(&self, subject: &ModelRef, lifecycle: Option<&str>) -> Result<bool, LifecycleError> {
        let target = Target::of(subject, lifecycle).await?;
        ops::adopt(&target, true, false).await
    }
}
