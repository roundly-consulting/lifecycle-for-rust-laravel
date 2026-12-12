//! Lists the transitions out of the current state, with their decisions.

use crate::data::{AvailableTransition, AvailableTransitionsQuery};
use crate::engine::ops;
use crate::error::LifecycleError;

/// Lists the transitions out of the current state, with their decisions.
#[derive(Debug, Clone, Copy, Default)]
pub struct ListAvailableTransitions;

impl ListAvailableTransitions {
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
    pub async fn execute(
        &self,
        mut query: AvailableTransitionsQuery,
    ) -> Result<Vec<AvailableTransition>, LifecycleError> {
        query.actor = crate::actor::resolve(query.actor.take(), query.system)?;
        ops::available(&query).await
    }
}
