//! Applies a transition, or fails with the denial.

use crate::data::{TransitionRequest, TransitionResult};
use crate::engine::executor;
use crate::error::LifecycleError;

/// Applies a transition, or fails with the denial.
#[derive(Debug, Clone, Copy, Default)]
pub struct ApplyTransition;

impl ApplyTransition {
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
    pub async fn execute(&self, request: TransitionRequest) -> Result<TransitionResult, LifecycleError> {
        Box::pin(executor::apply(&request)).await
    }
}
