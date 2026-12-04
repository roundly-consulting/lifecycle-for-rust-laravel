//! Cancels the open schedule of a transition: `false` when there is none.

use crate::data::CancelScheduleRequest;
use crate::engine::ops;
use crate::error::LifecycleError;

/// Cancels the open schedule of a transition: `false` when there is none.
#[derive(Debug, Clone, Copy, Default)]
pub struct CancelScheduledTransition;

impl CancelScheduledTransition {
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
    pub async fn execute(&self, request: CancelScheduleRequest) -> Result<bool, LifecycleError> {
        ops::cancel_scheduled(&request).await
    }
}
