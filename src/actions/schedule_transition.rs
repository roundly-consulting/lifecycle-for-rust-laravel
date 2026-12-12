//! Schedules a transition for later (replacing an open schedule of the same transition).

use crate::data::{ScheduleRequest, ScheduledTransition};
use crate::engine::ops;
use crate::error::LifecycleError;

/// Schedules a transition for later (replacing an open schedule of the same transition).
#[derive(Debug, Clone, Copy, Default)]
pub struct ScheduleTransition;

impl ScheduleTransition {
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
    pub async fn execute(&self, mut request: ScheduleRequest) -> Result<ScheduledTransition, LifecycleError> {
        request.actor = crate::actor::resolve(request.actor.take(), request.system)?;
        ops::schedule(&request).await
    }
}
