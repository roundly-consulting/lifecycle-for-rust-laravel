//! Fires the due expiry warnings: how many fired.

use crate::data::SweepOptions;
use crate::engine::sweep;
use crate::error::LifecycleError;

/// Fires the due expiry warnings: how many fired.
#[derive(Debug, Clone, Copy, Default)]
pub struct SendExpiryWarnings;

impl SendExpiryWarnings {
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
    pub async fn execute(&self, options: SweepOptions) -> Result<u64, LifecycleError> {
        sweep::send_warnings(&options).await
    }
}
