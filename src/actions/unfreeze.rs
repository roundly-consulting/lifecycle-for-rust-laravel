//! Lifts a freeze: `true` when one was in force.

use crate::data::UnfreezeRequest;
use crate::engine::ops;
use crate::error::LifecycleError;

/// Lifts a freeze: `true` when one was in force.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unfreeze;

impl Unfreeze {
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
    pub async fn execute(&self, mut request: UnfreezeRequest) -> Result<bool, LifecycleError> {
        request.actor = crate::actor::resolve(request.actor.take(), false)?;
        ops::unfreeze(&request).await
    }
}
