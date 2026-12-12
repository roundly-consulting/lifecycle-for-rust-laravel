//! Checks a transition without applying it.

use crate::data::{Decision, TransitionRequest};
use crate::engine::executor;
use crate::error::LifecycleError;

/// Checks a transition without applying it.
#[derive(Debug, Clone, Copy, Default)]
pub struct CheckTransition;

impl CheckTransition {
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
    pub async fn execute(&self, mut request: TransitionRequest) -> Result<Decision, LifecycleError> {
        request.actor = crate::actor::resolve(request.actor.take(), request.system)?;
        executor::check(&request).await
    }
}
