//! Reopens a failed schedule: `false` when it can't run any more.

use crate::engine::sweep;
use crate::error::LifecycleError;

/// Reopens a failed schedule: `false` when it can't run any more.
#[derive(Debug, Clone, Copy, Default)]
pub struct RetrySchedule;

impl RetrySchedule {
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
    pub async fn execute(&self, schedule_id: i64) -> Result<bool, LifecycleError> {
        sweep::retry(schedule_id).await
    }
}
