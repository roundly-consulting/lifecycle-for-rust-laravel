//! The package's API as a contract, so a test can swap in [`LifecycleFake`](crate::LifecycleFake).

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::data::{
    AdoptAllRequest, AdoptionReport, AvailableTransition, AvailableTransitionsQuery, CancelScheduleRequest, Decision,
    ExpiryChangeRequest, FreezeRequest, PruneOptions, PruneResult, RollbackRequest, RollbackResult, ScheduleRequest,
    ScheduledTransition, SweepOptions, SweepResult, TransitionAttempt, TransitionRequest, TransitionResult,
    UnfreezeRequest,
};
use crate::error::LifecycleError;

/// Everything the package offers an application (the PHP `Lifecycles` facade). Most code uses
/// the subject handle instead: `lifecycle_of(&listing).by(&user).apply("publish")`.
#[async_trait]
pub trait LifecycleApi: Send + Sync {
    /// Applies a transition.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::TransitionDenied`] with the decision when a check denies it; other
    /// variants for unknown subjects, lifecycles and states, conflicts and database failures.
    async fn apply(&self, request: TransitionRequest) -> Result<TransitionResult, LifecycleError>;

    /// Applies a transition, turning a denial into an unsuccessful attempt.
    ///
    /// # Errors
    ///
    /// As [`apply`](Self::apply), minus the denial.
    async fn attempt(&self, request: TransitionRequest) -> Result<TransitionAttempt, LifecycleError>;

    /// Checks a transition without applying it.
    ///
    /// # Errors
    ///
    /// For unknown subjects, lifecycles and states, and database failures.
    async fn check(&self, request: TransitionRequest) -> Result<Decision, LifecycleError>;

    /// The transitions out of the current state.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    async fn available(&self, query: AvailableTransitionsQuery) -> Result<Vec<AvailableTransition>, LifecycleError>;

    /// Rolls back.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::RollbackDenied`] with the decision; other variants as for `apply`.
    async fn rollback(&self, request: RollbackRequest) -> Result<RollbackResult, LifecycleError>;

    /// Checks a rollback.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    async fn check_rollback(&self, request: RollbackRequest) -> Result<Decision, LifecycleError>;

    /// Deletes old history and finished schedules.
    ///
    /// # Errors
    ///
    /// For an age outside 1 to 36500 days and database failures.
    async fn prune(&self, options: PruneOptions) -> Result<PruneResult, LifecycleError>;

    /// Freezes a lifecycle.
    ///
    /// # Errors
    ///
    /// For a reason that is too long, unknown or trashed subjects and database failures.
    async fn freeze(&self, request: FreezeRequest) -> Result<bool, LifecycleError>;

    /// Lifts a freeze.
    ///
    /// # Errors
    ///
    /// For unknown or trashed subjects and database failures.
    async fn unfreeze(&self, request: UnfreezeRequest) -> Result<bool, LifecycleError>;

    /// Schedules a transition.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::TransitionDenied`] when it can't be scheduled; other variants as for
    /// `apply`.
    async fn schedule(&self, request: ScheduleRequest) -> Result<ScheduledTransition, LifecycleError>;

    /// Cancels a scheduled transition.
    ///
    /// # Errors
    ///
    /// For unknown or trashed subjects and database failures.
    async fn cancel_scheduled(&self, request: CancelScheduleRequest) -> Result<bool, LifecycleError>;

    /// Changes the pending expiry.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Expiry`] when the state can't expire or has nothing to extend.
    async fn change_expiry(&self, request: ExpiryChangeRequest) -> Result<Option<Timestamp>, LifecycleError>;

    /// Runs the due schedules.
    ///
    /// # Errors
    ///
    /// For database failures (a failing schedule is counted, not raised).
    async fn run_due_schedules(&self, options: SweepOptions) -> Result<SweepResult, LifecycleError>;

    /// Fires the due expiry warnings.
    ///
    /// # Errors
    ///
    /// For database failures.
    async fn send_expiry_warnings(&self, options: SweepOptions) -> Result<u64, LifecycleError>;

    /// Reopens a failed schedule.
    ///
    /// # Errors
    ///
    /// For database failures.
    async fn retry_schedule(&self, schedule_id: i64) -> Result<bool, LifecycleError>;

    /// Adopts the state a subject's column holds.
    ///
    /// # Errors
    ///
    /// For unknown or trashed subjects, undeclared states and database failures.
    async fn adopt(&self, subject: ModelRef, lifecycle: Option<String>) -> Result<bool, LifecycleError>;

    /// Adopts every live subject of a type.
    ///
    /// # Errors
    ///
    /// For an unknown type or lifecycle, a zero chunk and database failures.
    async fn adopt_all(&self, request: AdoptAllRequest) -> Result<AdoptionReport, LifecycleError>;

    /// Runs the due schedules and warnings (`lifecycle:sweep`).
    ///
    /// # Errors
    ///
    /// As [`run_due_schedules`](Self::run_due_schedules).
    async fn sweep(&self, limit: Option<u64>, queue: Option<bool>) -> Result<SweepResult, LifecycleError> {
        self.run_due_schedules(SweepOptions {
            limit,
            queue,
            skip_warnings: false,
        })
        .await
    }
}
