//! Adopts every live subject of a type, each inside its tenant context.

use crate::data::{AdoptAllRequest, AdoptionReport};
use crate::engine::ops;
use crate::error::LifecycleError;

/// Adopts every live subject of a type, each inside its tenant context.
#[derive(Debug, Clone, Copy, Default)]
pub struct AdoptModelLifecycles;

impl AdoptModelLifecycles {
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
    pub async fn execute(&self, request: AdoptAllRequest) -> Result<AdoptionReport, LifecycleError> {
        ops::adopt_all(
            &request.morph,
            request.lifecycle.as_deref(),
            request.chunk,
            request.schedule_expiry,
        )
        .await
    }
}
