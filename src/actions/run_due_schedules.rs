//! Runs every due expiry and scheduled transition (the warnings first, unless skipped).

use crate::data::{SweepOptions, SweepResult};
use crate::engine::sweep;
use crate::error::LifecycleError;

/// Runs every due expiry and scheduled transition (the warnings first, unless skipped).
#[derive(Debug, Clone, Copy, Default)]
pub struct RunDueSchedules;

impl RunDueSchedules {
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
    pub async fn execute(&self, options: SweepOptions) -> Result<SweepResult, LifecycleError> {
        Box::pin(sweep::run_due(&options)).await
    }
}
