//! Sets, extends, renews or clears the pending expiry: the new expiry, `None` once cleared.

use laravel::time::Timestamp;

use crate::data::ExpiryChangeRequest;
use crate::engine::ops;
use crate::error::LifecycleError;

/// Sets, extends, renews or clears the pending expiry: the new expiry, `None` once cleared.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChangeExpiry;

impl ChangeExpiry {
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
    pub async fn execute(&self, mut request: ExpiryChangeRequest) -> Result<Option<Timestamp>, LifecycleError> {
        request.actor = crate::actor::resolve(request.actor.take(), false)?;
        ops::change_expiry(&request).await
    }
}
