//! Deletes old history rows and finished schedules.

use crate::data::{PruneOptions, PruneResult};
use crate::engine::ops;
use crate::error::LifecycleError;

/// Deletes old history rows and finished schedules.
#[derive(Debug, Clone, Copy, Default)]
pub struct Prune;

impl Prune {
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
    pub async fn execute(&self, options: PruneOptions) -> Result<PruneResult, LifecycleError> {
        ops::prune(&options).await
    }
}
