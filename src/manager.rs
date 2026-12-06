//! The package's API: thin methods that run an action each.

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::{
    AdoptLifecycle, AdoptModelLifecycles, ApplyTransition, CancelScheduledTransition, ChangeExpiry, CheckRollback,
    CheckTransition, Freeze, ListAvailableTransitions, Prune, RetrySchedule, Rollback, RunDueSchedules,
    ScheduleTransition, SendExpiryWarnings, Unfreeze,
};
use crate::contract::LifecycleApi;
use crate::data::{
    AdoptAllRequest, AdoptionReport, AvailableTransition, AvailableTransitionsQuery, CancelScheduleRequest, Decision,
    ExpiryChangeRequest, FreezeRequest, PruneOptions, PruneResult, RollbackRequest, RollbackResult, ScheduleRequest,
    ScheduledTransition, SweepOptions, SweepResult, TransitionAttempt, TransitionRequest, TransitionResult,
    UnfreezeRequest,
};
use crate::error::LifecycleError;

/// Outside a running application every call is an error, never a panic.
fn running(method: &str) -> Result<(), LifecycleError> {
    Ok(package_toolkit_for_rust_laravel::app::ensure_running(&format!(
        "LifecycleManager::{method}()"
    ))?)
}

/// The package's API, bound as `dyn LifecycleApi` by the provider.
#[derive(Debug, Clone, Copy, Default)]
pub struct LifecycleManager;

#[async_trait]
impl LifecycleApi for LifecycleManager {
    async fn apply(&self, request: TransitionRequest) -> Result<TransitionResult, LifecycleError> {
        running("apply")?;
        Box::pin(ApplyTransition::new().execute(request)).await
    }

    async fn attempt(&self, request: TransitionRequest) -> Result<TransitionAttempt, LifecycleError> {
        running("attempt")?;
        match Box::pin(ApplyTransition::new().execute(request)).await {
            Ok(result) => Ok(TransitionAttempt {
                succeeded: true,
                result: Some(result),
                decision: Decision::allow(),
            }),
            Err(LifecycleError::TransitionDenied(decision)) => Ok(TransitionAttempt {
                succeeded: false,
                result: None,
                decision: *decision,
            }),
            Err(error) => Err(error),
        }
    }

    async fn check(&self, request: TransitionRequest) -> Result<Decision, LifecycleError> {
        running("check")?;
        CheckTransition::new().execute(request).await
    }

    async fn available(&self, query: AvailableTransitionsQuery) -> Result<Vec<AvailableTransition>, LifecycleError> {
        running("available")?;
        ListAvailableTransitions::new().execute(query).await
    }

    async fn rollback(&self, request: RollbackRequest) -> Result<RollbackResult, LifecycleError> {
        running("rollback")?;
        Rollback::new().execute(request).await
    }

    async fn check_rollback(&self, request: RollbackRequest) -> Result<Decision, LifecycleError> {
        running("check_rollback")?;
        CheckRollback::new().execute(request).await
    }

    async fn prune(&self, options: PruneOptions) -> Result<PruneResult, LifecycleError> {
        running("prune")?;
        Prune::new().execute(options).await
    }

    async fn freeze(&self, request: FreezeRequest) -> Result<bool, LifecycleError> {
        running("freeze")?;
        Freeze::new().execute(request).await
    }

    async fn unfreeze(&self, request: UnfreezeRequest) -> Result<bool, LifecycleError> {
        running("unfreeze")?;
        Unfreeze::new().execute(request).await
    }

    async fn schedule(&self, request: ScheduleRequest) -> Result<ScheduledTransition, LifecycleError> {
        running("schedule")?;
        Box::pin(ScheduleTransition::new().execute(request)).await
    }

    async fn cancel_scheduled(&self, request: CancelScheduleRequest) -> Result<bool, LifecycleError> {
        running("cancel_scheduled")?;
        CancelScheduledTransition::new().execute(request).await
    }

    async fn change_expiry(&self, request: ExpiryChangeRequest) -> Result<Option<Timestamp>, LifecycleError> {
        running("change_expiry")?;
        ChangeExpiry::new().execute(request).await
    }

    async fn run_due_schedules(&self, options: SweepOptions) -> Result<SweepResult, LifecycleError> {
        running("run_due_schedules")?;
        Box::pin(RunDueSchedules::new().execute(options)).await
    }

    async fn send_expiry_warnings(&self, options: SweepOptions) -> Result<u64, LifecycleError> {
        running("send_expiry_warnings")?;
        SendExpiryWarnings::new().execute(options).await
    }

    async fn retry_schedule(&self, schedule_id: i64) -> Result<bool, LifecycleError> {
        running("retry_schedule")?;
        RetrySchedule::new().execute(schedule_id).await
    }

    async fn adopt(&self, subject: ModelRef, lifecycle: Option<String>) -> Result<bool, LifecycleError> {
        running("adopt")?;
        AdoptLifecycle::new().execute(&subject, lifecycle.as_deref()).await
    }

    async fn adopt_all(&self, request: AdoptAllRequest) -> Result<AdoptionReport, LifecycleError> {
        running("adopt_all")?;
        AdoptModelLifecycles::new().execute(request).await
    }
}
