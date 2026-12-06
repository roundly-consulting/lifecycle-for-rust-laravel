//! The facade stand-in.

use laravel::container::Inject;
use laravel::time::Timestamp;

use crate::contract::LifecycleApi;
use crate::data::ScheduledTransition;
use crate::engine::ops;
use crate::error::LifecycleError;

/// The application's lifecycle API (the PHP `Lifecycles` facade): the manager, or the fake a
/// test swapped in.
///
/// # Errors
///
/// Outside a running application (never a panic), or when the provider is not registered.
pub async fn lifecycle() -> Result<Inject<dyn LifecycleApi>, LifecycleError> {
    Ok(package_toolkit_for_rust_laravel::app::resolve::<dyn LifecycleApi>().await?)
}

/// Pending schedules due by `now`, oldest first (read-only; the sweep runs them).
///
/// # Errors
///
/// Outside a running application (never a panic), or for database failures.
pub async fn due_schedules(now: Timestamp, limit: u64) -> Result<Vec<ScheduledTransition>, LifecycleError> {
    package_toolkit_for_rust_laravel::app::ensure_running("due_schedules()")?;
    ops::due(crate::time::second(now), limit).await
}

/// Failed schedules, the most recently failed first: `last_denial`, `outcome` and `finished_at`
/// say why. Retry one with [`LifecycleApi::retry_schedule`].
///
/// # Errors
///
/// Outside a running application (never a panic), or for database failures.
pub async fn failed_schedules(limit: u64) -> Result<Vec<ScheduledTransition>, LifecycleError> {
    package_toolkit_for_rust_laravel::app::ensure_running("failed_schedules()")?;
    ops::failed(limit).await
}
