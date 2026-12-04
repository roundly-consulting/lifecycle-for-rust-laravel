//! Freezes a lifecycle (optionally until an instant): `false` when nothing changed.

use crate::data::FreezeRequest;
use crate::engine::ops;
use crate::error::LifecycleError;

/// Freezes a lifecycle (optionally until an instant): `false` when nothing changed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Freeze;

impl Freeze {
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
    pub async fn execute(&self, request: FreezeRequest) -> Result<bool, LifecycleError> {
        ops::freeze(&request).await
    }
}
