//! Rolls back the last transition, or every one down to a history row.

use crate::data::{RollbackRequest, RollbackResult};
use crate::engine::rollback;
use crate::error::LifecycleError;

/// Rolls back the last transition, or every one down to a history row.
#[derive(Debug, Clone, Copy, Default)]
pub struct Rollback;

impl Rollback {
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
    pub async fn execute(&self, mut request: RollbackRequest) -> Result<RollbackResult, LifecycleError> {
        request.actor = crate::actor::resolve(request.actor.take(), request.system)?;
        rollback::rollback(&request).await
    }
}
