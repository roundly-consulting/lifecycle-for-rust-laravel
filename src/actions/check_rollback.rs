//! Checks a rollback without running it.

use crate::data::{Decision, RollbackRequest};
use crate::engine::rollback;
use crate::error::LifecycleError;

/// Checks a rollback without running it.
#[derive(Debug, Clone, Copy, Default)]
pub struct CheckRollback;

impl CheckRollback {
    /// The action.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    /// Runs it.
    ///
    /// # Errors
    ///
    /// A [`LifecycleError`] when the subject or lifecycle is unknown, a check denies it or the
    /// database fails.
    pub async fn execute(&self, mut request: RollbackRequest) -> Result<Decision, LifecycleError> {
        request.actor = crate::actor::resolve(request.actor.take(), request.system)?;
        rollback::check(&request).await
    }
}
