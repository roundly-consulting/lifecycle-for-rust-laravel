//! A recording test double for the lifecycle API.

use std::collections::HashMap;
use std::sync::Mutex;

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::contract::LifecycleApi;
use crate::data::{
    AdoptAllRequest, AdoptionReport, AvailableTransition, AvailableTransitionsQuery, CancelScheduleRequest, Decision,
    Denial, ExpiryChangeRequest, FreezeRequest, PruneOptions, PruneResult, RollbackRequest, RollbackResult,
    ScheduleRequest, ScheduledTransition, SweepOptions, SweepResult, TransitionAttempt, TransitionRequest,
    TransitionResult, UnfreezeRequest,
};
use crate::engine::{Target, pipeline};
use crate::enums::{DenialCode, ExpiryChange};
use crate::error::LifecycleError;
use crate::manager::LifecycleManager;

/// One call the fake saw.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedCall {
    /// The API method (`apply`, `freeze`, `schedule`, …).
    pub method: &'static str,
    /// The subject, when the call had one.
    pub subject: Option<ModelRef>,
    /// The transition (or scheduled transition), when the call had one.
    pub transition: Option<String>,
    /// The state the subject ended in, for an applied transition.
    pub to: Option<String>,
    /// The expiry change, for `change_expiry`.
    pub expiry_change: Option<ExpiryChange>,
    /// The schedule, for `retry_schedule`.
    pub schedule_id: Option<i64>,
    /// Whether the call went through (and, for a bool answer, returned `true`).
    pub succeeded: bool,
    /// The denial, when the call was denied.
    pub denied: Option<Decision>,
}

impl RecordedCall {
    fn new(method: &'static str, subject: Option<ModelRef>) -> Self {
        Self {
            method,
            subject,
            transition: None,
            to: None,
            expiry_change: None,
            schedule_id: None,
            succeeded: false,
            denied: None,
        }
    }
}

/// A test double for [`LifecycleApi`]: records every call and runs it through the real
/// manager (the database is real in tests), except for the transitions told to be denied.
///
/// ```ignore
/// let fake = Arc::new(LifecycleFake::default());
/// app.swap_as(fake.clone() as Arc<dyn LifecycleApi>);
/// fake.deny_next("publish", DenialCode::GuardFailed, None);
/// // … run the code under test …
/// fake.assert_transition_denied(&ModelRef::of(&listing), Some("publish"), None);
/// ```
#[derive(Debug, Default)]
pub struct LifecycleFake {
    real: LifecycleManager,
    calls: Mutex<Vec<RecordedCall>>,
    sticky: Mutex<HashMap<String, Denial>>,
    once: Mutex<HashMap<String, Denial>>,
}

fn denial(transition: &str, code: DenialCode, message: Option<&str>) -> Denial {
    let params = vec![
        (
            "transition".to_owned(),
            serde_json::Value::String(transition.to_owned()),
        ),
        ("state".to_owned(), serde_json::Value::String(String::new())),
    ];
    let denial = Denial::code(code, params).source("fake");
    match message {
        Some(message) => denial.with_message(message),
        None => denial,
    }
}

impl LifecycleFake {
    /// Denies the next apply or schedule of `transition` with `code` (checks see it until then).
    /// As in PHP, the transition is resolved first (a target state counts too) and the real
    /// checks run before: a structural refusal wins and keeps the denial armed.
    pub fn deny_next(&self, transition: &str, code: DenialCode, message: Option<&str>) -> &Self {
        if let Ok(mut once) = self.once.lock() {
            once.insert(transition.to_owned(), denial(transition, code, message));
        }
        self
    }

    /// Denies every apply, schedule and check of `transition` with `code`, resolved as
    /// [`deny_next`](Self::deny_next) does.
    pub fn deny(&self, transition: &str, code: DenialCode, message: Option<&str>) -> &Self {
        if let Ok(mut sticky) = self.sticky.lock() {
            sticky.insert(transition.to_owned(), denial(transition, code, message));
        }
        self
    }

    /// Every call so far.
    pub fn recorded(&self) -> Vec<RecordedCall> {
        self.calls.lock().map_or_else(|_| Vec::new(), |calls| calls.clone())
    }

    fn record(&self, call: RecordedCall) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(call);
        }
    }

    fn forced(&self, transition: Option<&str>, consume: bool) -> Option<Denial> {
        let transition = transition?;
        if let Ok(mut once) = self.once.lock() {
            let found = if consume {
                once.remove(transition)
            } else {
                once.get(transition).cloned()
            };
            if found.is_some() {
                return found;
            }
        }
        self.sticky
            .lock()
            .ok()
            .and_then(|sticky| sticky.get(transition).cloned())
    }

    fn calls_of(&self, method: &str) -> Vec<RecordedCall> {
        self.recorded()
            .into_iter()
            .filter(|call| call.method == method)
            .collect()
    }

    fn matching(&self, method: &str, subject: Option<&ModelRef>, transition: Option<&str>) -> Vec<RecordedCall> {
        self.calls_of(method)
            .into_iter()
            .filter(|call| subject.is_none_or(|subject| call.subject.as_ref() == Some(subject)))
            .filter(|call| transition.is_none_or(|transition| call.transition.as_deref() == Some(transition)))
            .collect()
    }

    /// Asserts that `subject` went through `transition` (any transition when `None`).
    ///
    /// # Panics
    ///
    /// When it didn't.
    #[track_caller]
    pub fn assert_transitioned(&self, subject: &ModelRef, transition: Option<&str>) {
        let found = self
            .matching("apply", Some(subject), transition)
            .iter()
            .any(|call| call.succeeded);
        assert!(
            found,
            "{subject:?} did not go through {transition:?}; recorded: {:?}",
            self.recorded()
        );
    }

    /// Asserts that `subject` ended in `state` by a transition.
    ///
    /// # Panics
    ///
    /// When it didn't.
    #[track_caller]
    pub fn assert_transitioned_to(&self, subject: &ModelRef, state: &str) {
        let found = self
            .matching("apply", Some(subject), None)
            .iter()
            .any(|call| call.succeeded && call.to.as_deref() == Some(state));
        assert!(found, "{subject:?} did not transition to [{state}]");
    }

    /// Asserts that `subject` did not go through `transition` (any when `None`).
    ///
    /// # Panics
    ///
    /// When it did.
    #[track_caller]
    pub fn assert_not_transitioned(&self, subject: &ModelRef, transition: Option<&str>) {
        let found = self
            .matching("apply", Some(subject), transition)
            .iter()
            .any(|call| call.succeeded);
        assert!(!found, "{subject:?} went through {transition:?}");
    }

    /// Asserts that no transition was applied.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_nothing_transitioned(&self) {
        let applied: Vec<_> = self
            .calls_of("apply")
            .into_iter()
            .filter(|call| call.succeeded)
            .collect();
        assert!(applied.is_empty(), "transitions were applied: {applied:?}");
    }

    /// Asserts that `subject`'s `transition` was denied (with `code`, when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    #[track_caller]
    pub fn assert_transition_denied(&self, subject: &ModelRef, transition: Option<&str>, code: Option<DenialCode>) {
        let found = self.matching("apply", Some(subject), transition).iter().any(|call| {
            call.denied
                .as_ref()
                .is_some_and(|decision| code.is_none_or(|code| decision.has(code.as_str())))
        });
        assert!(found, "no denied {transition:?} of {subject:?} with {code:?}");
    }

    fn assert_called(&self, method: &str, subject: Option<&ModelRef>, transition: Option<&str>) {
        let found = self
            .matching(method, subject, transition)
            .iter()
            .any(|call| call.succeeded);
        assert!(
            found,
            "no successful `{method}` for {subject:?} {transition:?}; recorded: {:?}",
            self.recorded()
        );
    }

    fn assert_not_called(&self, method: &str) {
        let calls: Vec<_> = self
            .calls_of(method)
            .into_iter()
            .filter(|call| call.succeeded)
            .collect();
        assert!(calls.is_empty(), "`{method}` was called: {calls:?}");
    }

    /// Asserts that `subject` was frozen.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    #[track_caller]
    pub fn assert_frozen(&self, subject: &ModelRef) {
        self.assert_called("freeze", Some(subject), None);
    }

    /// Asserts that `subject` was unfrozen.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    #[track_caller]
    pub fn assert_unfrozen(&self, subject: &ModelRef) {
        self.assert_called("unfreeze", Some(subject), None);
    }

    /// Asserts that nothing was frozen.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_frozen(&self) {
        self.assert_not_called("freeze");
    }

    /// Asserts that nothing was unfrozen.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_unfrozen(&self) {
        self.assert_not_called("unfreeze");
    }

    /// Asserts that `subject` was rolled back.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    #[track_caller]
    pub fn assert_rolled_back(&self, subject: &ModelRef) {
        self.assert_called("rollback", Some(subject), None);
    }

    /// Asserts that nothing was rolled back.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_rolled_back(&self) {
        self.assert_not_called("rollback");
    }

    /// Asserts that a prune ran.
    ///
    /// # Panics
    ///
    /// When none did.
    #[track_caller]
    pub fn assert_pruned(&self) {
        self.assert_called("prune", None, None);
    }

    /// Asserts that no prune ran.
    ///
    /// # Panics
    ///
    /// When one did.
    #[track_caller]
    pub fn assert_not_pruned(&self) {
        self.assert_not_called("prune");
    }

    /// Asserts that `subject`'s `transition` was scheduled (at `at`, when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    #[track_caller]
    pub fn assert_scheduled(&self, subject: &ModelRef, transition: &str, at: Option<Timestamp>) {
        self.assert_called("schedule", Some(subject), Some(transition));
        if let Some(at) = at {
            let found = self.recorded().iter().any(|call| {
                call.method == "schedule"
                    && call.subject.as_ref() == Some(subject)
                    && call.transition.as_deref() == Some(transition)
                    && call.to.as_deref() == Some(crate::time::iso(at).as_str())
            });
            assert!(found, "[{transition}] was not scheduled at {at}");
        }
    }

    /// Asserts that nothing was scheduled.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_scheduled(&self) {
        self.assert_not_called("schedule");
    }

    /// Asserts that a schedule of `subject` was cancelled.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_schedule_cancelled(&self, subject: &ModelRef, transition: Option<&str>) {
        self.assert_called("cancel_scheduled", Some(subject), transition);
    }

    /// Asserts that no schedule was cancelled.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_nothing_cancelled(&self) {
        self.assert_not_called("cancel_scheduled");
    }

    /// Asserts that `subject`'s expiry changed (by `change`, when given).
    ///
    /// # Panics
    ///
    /// When it didn't.
    #[track_caller]
    pub fn assert_expiry_changed(&self, subject: &ModelRef, change: Option<ExpiryChange>) {
        let found = self
            .matching("change_expiry", Some(subject), None)
            .iter()
            .any(|call| call.succeeded && change.is_none_or(|change| call.expiry_change == Some(change)));
        assert!(found, "the expiry of {subject:?} did not change by {change:?}");
    }

    /// Asserts that no expiry changed.
    ///
    /// # Panics
    ///
    /// When one did.
    #[track_caller]
    pub fn assert_no_expiry_changed(&self) {
        self.assert_not_called("change_expiry");
    }

    /// Asserts that the due schedules ran (exactly `times`, when given).
    ///
    /// # Panics
    ///
    /// When they didn't.
    #[track_caller]
    pub fn assert_swept(&self, times: Option<usize>) {
        let count = self.calls_of("run_due_schedules").len();
        match times {
            Some(times) => assert_eq!(count, times, "swept {count} time(s), expected {times}"),
            None => assert!(count > 0, "the due schedules never ran"),
        }
    }

    /// Asserts that the due schedules never ran.
    ///
    /// # Panics
    ///
    /// When they did.
    #[track_caller]
    pub fn assert_not_swept(&self) {
        self.assert_not_called("run_due_schedules");
    }

    /// Asserts that expiry warnings were sent (exactly `times`, when given).
    ///
    /// # Panics
    ///
    /// When they weren't.
    #[track_caller]
    pub fn assert_warned(&self, times: Option<usize>) {
        let count = self.calls_of("send_expiry_warnings").len();
        match times {
            Some(times) => assert_eq!(count, times, "warned {count} time(s), expected {times}"),
            None => assert!(count > 0, "no expiry warnings were sent"),
        }
    }

    /// Asserts that no expiry warnings were sent.
    ///
    /// # Panics
    ///
    /// When some were.
    #[track_caller]
    pub fn assert_not_warned(&self) {
        self.assert_not_called("send_expiry_warnings");
    }

    /// Asserts that a retry of a schedule (this one, when given) was requested, as the PHP twin counts it.
    ///
    /// # Panics
    ///
    /// When none was.
    #[track_caller]
    pub fn assert_schedule_retried(&self, schedule_id: Option<i64>) {
        let found = self
            .calls_of("retry_schedule")
            .iter()
            .any(|call| schedule_id.is_none_or(|id| call.schedule_id == Some(id)));
        assert!(found, "schedule {schedule_id:?} was not retried");
    }

    /// Asserts that no schedule was retried.
    ///
    /// # Panics
    ///
    /// When one was.
    #[track_caller]
    pub fn assert_nothing_retried(&self) {
        self.assert_not_called("retry_schedule");
    }

    /// Asserts that `subject` (any subject when `None`) was adopted.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    #[track_caller]
    pub fn assert_adopted(&self, subject: Option<&ModelRef>) {
        let found = !self.matching("adopt", subject, None).is_empty()
            || (subject.is_none() && !self.calls_of("adopt_all").is_empty());
        assert!(found, "{subject:?} was not adopted");
    }

    /// Asserts that nothing was adopted.
    ///
    /// # Panics
    ///
    /// When something was.
    #[track_caller]
    pub fn assert_nothing_adopted(&self) {
        let calls = self.calls_of("adopt").len() + self.calls_of("adopt_all").len();
        assert_eq!(calls, 0, "subjects were adopted");
    }
}

/// The transition a request resolves to from the subject's stored state, as PHP's fake resolves
/// it before its own denials: `None` when it doesn't resolve, so the real engine refuses it
/// structurally (and a one-shot denial stays armed).
async fn resolved(request: &TransitionRequest) -> Option<String> {
    let target = Target::of(request.subject.as_ref()?, request.lifecycle.as_deref())
        .await
        .ok()?;
    let row = target.row(false).await.ok()?;
    let current = target.current(&row).ok()?;
    match pipeline::resolve(
        &target.definition,
        request.transition.as_deref(),
        request.target.as_deref(),
        &current,
    ) {
        Ok(Ok(transition)) => Some(transition.name),
        _ => None,
    }
}

fn outcome<T>(call: &mut RecordedCall, result: &Result<T, LifecycleError>, succeeded: impl Fn(&T) -> bool) {
    match result {
        Ok(value) => call.succeeded = succeeded(value),
        Err(LifecycleError::TransitionDenied(decision) | LifecycleError::RollbackDenied(decision)) => {
            call.denied = Some((**decision).clone());
        }
        Err(_) => {}
    }
}

#[async_trait]
impl LifecycleApi for LifecycleFake {
    async fn apply(&self, request: TransitionRequest) -> Result<TransitionResult, LifecycleError> {
        let mut call = RecordedCall::new("apply", request.subject.clone());
        call.transition.clone_from(&request.transition);
        if let Some(name) = resolved(&request).await
            && self.forced(Some(&name), false).is_some()
            && crate::engine::executor::check_as_apply(&request).await?.allowed
            && let Some(denial) = self.forced(Some(&name), true)
        {
            let decision = Decision::deny(vec![denial]);
            call.transition = Some(name);
            call.denied = Some(decision.clone());
            self.record(call);
            return Err(LifecycleError::TransitionDenied(Box::new(decision)));
        }
        let result = self.real.apply(request).await;
        if let Ok(applied) = &result {
            call.transition.clone_from(&applied.transition);
            call.to = Some(applied.to.clone());
        }
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }

    async fn attempt(&self, request: TransitionRequest) -> Result<TransitionAttempt, LifecycleError> {
        match self.apply(request).await {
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
        let forced = match resolved(&request).await {
            Some(name) => self.forced(Some(&name), false),
            None => None,
        };
        let decision = self.real.check(request).await?;
        Ok(match forced {
            Some(denial) if decision.allowed => Decision::deny(vec![denial]),
            _ => decision,
        })
    }

    async fn available(&self, query: AvailableTransitionsQuery) -> Result<Vec<AvailableTransition>, LifecycleError> {
        let mut available = self.real.available(query.clone()).await?;
        for transition in &mut available {
            // PHP's fake forces a denial only where the real rows pass.
            if transition.allowed
                && let Some(denial) = self.forced(Some(&transition.name), false)
            {
                transition.allowed = false;
                transition.denials = vec![denial];
            }
        }
        if !query.include_denied {
            available.retain(|transition| transition.allowed);
        }
        Ok(available)
    }

    async fn rollback(&self, request: RollbackRequest) -> Result<RollbackResult, LifecycleError> {
        let mut call = RecordedCall::new("rollback", request.subject.clone());
        let result = self.real.rollback(request).await;
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }

    async fn check_rollback(&self, request: RollbackRequest) -> Result<Decision, LifecycleError> {
        self.real.check_rollback(request).await
    }

    async fn prune(&self, options: PruneOptions) -> Result<PruneResult, LifecycleError> {
        let mut call = RecordedCall::new("prune", None);
        let result = self.real.prune(options).await;
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }

    async fn freeze(&self, request: FreezeRequest) -> Result<bool, LifecycleError> {
        let mut call = RecordedCall::new("freeze", request.subject.clone());
        let result = self.real.freeze(request).await;
        outcome(&mut call, &result, |changed| *changed);
        self.record(call);
        result
    }

    async fn unfreeze(&self, request: UnfreezeRequest) -> Result<bool, LifecycleError> {
        let mut call = RecordedCall::new("unfreeze", request.subject.clone());
        let result = self.real.unfreeze(request).await;
        outcome(&mut call, &result, |changed| *changed);
        self.record(call);
        result
    }

    async fn schedule(&self, request: ScheduleRequest) -> Result<ScheduledTransition, LifecycleError> {
        let mut call = RecordedCall::new("schedule", Some(request.subject.clone()));
        call.transition = Some(request.transition.clone());
        call.to = Some(crate::time::iso(crate::time::second(request.at)));
        let structural = TransitionRequest {
            subject: Some(request.subject.clone()),
            lifecycle: request.lifecycle.clone(),
            transition: Some(request.transition.clone()),
            ..TransitionRequest::default()
        };
        // The real schedule checks first (PHP `scheduleDecision`): a one-shot denial stays armed
        // until the call would otherwise succeed.
        if let Some(name) = resolved(&structural).await
            && self.forced(Some(&name), false).is_some()
            && crate::engine::ops::check_schedule(&request)
                .await
                .is_ok_and(|decision| decision.allowed)
            && let Some(denial) = self.forced(Some(&name), true)
        {
            let decision = Decision::deny(vec![denial]);
            call.denied = Some(decision.clone());
            self.record(call);
            return Err(LifecycleError::TransitionDenied(Box::new(decision)));
        }
        let result = self.real.schedule(request).await;
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }

    async fn cancel_scheduled(&self, request: CancelScheduleRequest) -> Result<bool, LifecycleError> {
        let mut call = RecordedCall::new("cancel_scheduled", Some(request.subject.clone()));
        call.transition = Some(request.transition.clone());
        let result = self.real.cancel_scheduled(request).await;
        outcome(&mut call, &result, |cancelled| *cancelled);
        self.record(call);
        result
    }

    async fn change_expiry(&self, request: ExpiryChangeRequest) -> Result<Option<Timestamp>, LifecycleError> {
        let mut call = RecordedCall::new("change_expiry", Some(request.subject.clone()));
        call.expiry_change = Some(request.change);
        let result = self.real.change_expiry(request).await;
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }

    async fn run_due_schedules(&self, options: SweepOptions) -> Result<SweepResult, LifecycleError> {
        let mut call = RecordedCall::new("run_due_schedules", None);
        let result = self.real.run_due_schedules(options).await;
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }

    async fn send_expiry_warnings(&self, options: SweepOptions) -> Result<u64, LifecycleError> {
        let mut call = RecordedCall::new("send_expiry_warnings", None);
        let result = self.real.send_expiry_warnings(options).await;
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }

    async fn retry_schedule(&self, schedule_id: i64) -> Result<bool, LifecycleError> {
        let mut call = RecordedCall::new("retry_schedule", None);
        call.schedule_id = Some(schedule_id);
        let result = self.real.retry_schedule(schedule_id).await;
        outcome(&mut call, &result, |retried| *retried);
        self.record(call);
        result
    }

    async fn adopt(&self, subject: ModelRef, lifecycle: Option<String>) -> Result<bool, LifecycleError> {
        let mut call = RecordedCall::new("adopt", Some(subject.clone()));
        let result = self.real.adopt(subject, lifecycle).await;
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }

    async fn adopt_all(&self, request: AdoptAllRequest) -> Result<AdoptionReport, LifecycleError> {
        let mut call = RecordedCall::new("adopt_all", None);
        let result = self.real.adopt_all(request).await;
        outcome(&mut call, &result, |_| true);
        self.record(call);
        result
    }
}
