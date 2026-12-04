//! One subject's lifecycle: who acts, why, and everything you can do with it.

use std::sync::Arc;

use laravel::model::Model;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};

use crate::data::{
    AvailableTransition, AvailableTransitionsQuery, CancelScheduleRequest, Decision, ExpiryChangeRequest,
    FreezeRequest, Payload, RollbackRequest, RollbackResult, ScheduleRequest, ScheduledTransition, TransitionAttempt,
    TransitionRecord, TransitionRequest, TransitionResult, UnfreezeRequest,
};
use crate::definition::{CompiledDefinition, IntoState};
use crate::engine::{Target, ops};
use crate::enums::{ExpiryChange, ScheduleStatus};
use crate::error::LifecycleError;
use crate::helper::lifecycle;
use crate::models::LifecycleState;
use crate::time::{self, Interval};

/// The lifecycle of `subject` (its first lifecycle; pick another with [`LifecycleHandle::on`]).
///
/// ```ignore
/// lifecycle_of(&listing).by(&user).because("Sold out").apply("close").await?;
/// ```
pub fn lifecycle_of<M>(subject: &M) -> LifecycleHandle
where
    M: Model,
    M::Key: Into<RefKey>,
{
    LifecycleHandle::new(ModelRef::of(subject))
}

/// One subject's lifecycle (the PHP `LifecycleHandle`). Writes and checks go through
/// [`lifecycle()`](crate::lifecycle), so a swapped-in fake sees them; reads query the tables.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LifecycleHandle {
    subject: Option<ModelRef>,
    lifecycle: Option<String>,
    actor: Option<ModelRef>,
    system: bool,
    reason: Option<String>,
    payload: Payload,
    expected_version: Option<i64>,
    idempotency_key: Option<String>,
}

impl LifecycleHandle {
    /// The handle of a subject reference.
    #[must_use]
    pub fn new(subject: ModelRef) -> Self {
        Self {
            subject: Some(subject),
            ..Self::default()
        }
    }

    /// The lifecycle column `attribute`.
    #[must_use]
    pub fn on(mut self, attribute: impl Into<String>) -> Self {
        self.lifecycle = Some(attribute.into());
        self
    }

    /// Acting as `actor`.
    #[must_use]
    pub fn by<A>(self, actor: &A) -> Self
    where
        A: Model,
        A::Key: Into<RefKey>,
    {
        self.by_ref(ModelRef::of(actor))
    }

    /// Acting as the actor `actor`.
    #[must_use]
    pub fn by_ref(mut self, actor: ModelRef) -> Self {
        self.actor = Some(actor);
        self.system = false;
        self
    }

    /// Acting as the system (no actor; the system-only and allow-system rules apply).
    #[must_use]
    pub fn as_system(mut self) -> Self {
        self.actor = None;
        self.system = true;
        self
    }

    /// With a reason.
    #[must_use]
    pub fn because(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// With a payload (the transition's declared fields).
    #[must_use]
    pub fn with(mut self, payload: Payload) -> Self {
        self.payload = payload;
        self
    }

    /// Only when the record still has this version.
    #[must_use]
    pub const fn expecting_version(mut self, version: i64) -> Self {
        self.expected_version = Some(version);
        self
    }

    /// Applies at most once per key: a repeat returns the first result.
    #[must_use]
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }

    /// The subject.
    ///
    /// # Panics
    ///
    /// Never: every constructor sets it.
    #[must_use]
    pub fn subject(&self) -> ModelRef {
        self.subject.clone().unwrap_or_else(|| ModelRef::new("", 0))
    }

    async fn target(&self) -> Result<Target, LifecycleError> {
        Target::of(&self.subject(), self.lifecycle.as_deref()).await
    }

    /// The lifecycle column this handle works on.
    ///
    /// # Errors
    ///
    /// For an unknown subject type or lifecycle.
    pub async fn attribute(&self) -> Result<String, LifecycleError> {
        Ok(self.target().await?.lifecycle)
    }

    /// The definition.
    ///
    /// # Errors
    ///
    /// For an unknown subject type or lifecycle.
    pub async fn definition(&self) -> Result<Arc<CompiledDefinition>, LifecycleError> {
        Ok(self.target().await?.definition)
    }

    /// The current state's key.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::NotInitialized`] while the column is NULL; others for unknown subjects.
    pub async fn state(&self) -> Result<String, LifecycleError> {
        let target = self.target().await?;
        target.current(&target.row(false).await?)
    }

    /// The state the subject is in once a passed expiry runs (the current one otherwise).
    ///
    /// # Errors
    ///
    /// As [`state`](Self::state).
    pub async fn effective_state(&self) -> Result<String, LifecycleError> {
        let state = self.state().await?;
        if !self.is_expired().await? {
            return Ok(state);
        }
        let definition = self.definition().await?;
        let via = definition
            .state(&state)?
            .ttl
            .as_ref()
            .map(|ttl| ttl.expires_via.clone());
        Ok(via
            .and_then(|name| definition.transition(&name).map(|transition| transition.to.clone()))
            .unwrap_or(state))
    }

    /// Whether the subject is in one of `states`.
    ///
    /// # Errors
    ///
    /// As [`state`](Self::state).
    pub async fn is<S: IntoState>(&self, states: impl IntoIterator<Item = S>) -> Result<bool, LifecycleError> {
        let current = self.state().await?;
        let definition = self.definition().await?;
        Ok(states.into_iter().any(|state| {
            let key = state.into_state().key;
            definition.has_state(&key) && key == current
        }))
    }

    /// Whether the current state is terminal.
    ///
    /// # Errors
    ///
    /// As [`state`](Self::state).
    pub async fn is_terminal(&self) -> Result<bool, LifecycleError> {
        let state = self.state().await?;
        Ok(self.definition().await?.is_terminal(&state))
    }

    async fn record(&self) -> Result<Option<LifecycleState>, LifecycleError> {
        ops::record(&self.target().await?).await
    }

    /// When the current state was entered.
    ///
    /// # Errors
    ///
    /// For unknown subjects and database failures.
    pub async fn entered_at(&self) -> Result<Option<Timestamp>, LifecycleError> {
        Ok(self.record().await?.map(|record| record.entered_at))
    }

    /// The record version (0 before the first history row).
    ///
    /// # Errors
    ///
    /// For unknown subjects and database failures.
    pub async fn version(&self) -> Result<i64, LifecycleError> {
        Ok(self.record().await?.map_or(0, |record| record.version))
    }

    fn request(&self, transition: Option<String>, target: Option<String>) -> TransitionRequest {
        TransitionRequest {
            subject: self.subject.clone(),
            lifecycle: self.lifecycle.clone(),
            transition,
            target,
            actor: self.actor.clone(),
            system: self.system,
            reason: self.reason.clone(),
            payload: self.payload.clone(),
            expected_version: self.expected_version,
            idempotency_key: self.idempotency_key.clone(),
        }
    }

    async fn state_key(&self, state: impl IntoState) -> Result<String, LifecycleError> {
        let definition = self.definition().await?;
        let key = state.into_state().key;
        if definition.has_state(&key) {
            Ok(key)
        } else {
            Err(LifecycleError::UnknownState {
                state: key,
                definition: definition.name.clone(),
            })
        }
    }

    /// Whether the transition `name` is allowed now.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    pub async fn can(&self, name: &str) -> Result<bool, LifecycleError> {
        Ok(self.check(name).await?.allowed)
    }

    /// Whether the transition to `state` is allowed now.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    pub async fn can_transition_to(&self, state: impl IntoState) -> Result<bool, LifecycleError> {
        Ok(self.check_transition_to(state).await?.allowed)
    }

    /// The decision on the transition `name`.
    ///
    /// # Errors
    ///
    /// For unknown subjects, lifecycles and states, and database failures.
    pub async fn check(&self, name: &str) -> Result<Decision, LifecycleError> {
        lifecycle()
            .await?
            .check(self.request(Some(name.to_owned()), None))
            .await
    }

    /// The decision on the transition to `state`.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check), and [`LifecycleError::AmbiguousTransition`].
    pub async fn check_transition_to(&self, state: impl IntoState) -> Result<Decision, LifecycleError> {
        let key = self.state_key(state).await?;
        lifecycle().await?.check(self.request(None, Some(key))).await
    }

    /// The transitions out of the current state (the allowed ones, unless `include_denied`).
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    pub async fn allowed_transitions(&self, include_denied: bool) -> Result<Vec<AvailableTransition>, LifecycleError> {
        lifecycle()
            .await?
            .available(AvailableTransitionsQuery {
                subject: self.subject.clone(),
                lifecycle: self.lifecycle.clone(),
                actor: self.actor.clone(),
                system: self.system,
                include_denied,
            })
            .await
    }

    /// The states the allowed transitions lead to.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    pub async fn allowed_states(&self) -> Result<Vec<String>, LifecycleError> {
        let mut states: Vec<String> = Vec::new();
        for transition in self.allowed_transitions(false).await? {
            if !states.contains(&transition.to) {
                states.push(transition.to);
            }
        }
        Ok(states)
    }

    /// Applies the transition `name`.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::TransitionDenied`] with the decision, and the rest of
    /// [`LifecycleApi::apply`](crate::LifecycleApi::apply).
    pub async fn apply(&self, name: &str) -> Result<TransitionResult, LifecycleError> {
        lifecycle()
            .await?
            .apply(self.request(Some(name.to_owned()), None))
            .await
    }

    /// Applies the transition `name`; a denial is an unsuccessful attempt.
    ///
    /// # Errors
    ///
    /// As [`apply`](Self::apply), minus the denial.
    pub async fn attempt(&self, name: &str) -> Result<TransitionAttempt, LifecycleError> {
        lifecycle()
            .await?
            .attempt(self.request(Some(name.to_owned()), None))
            .await
    }

    /// Applies the one transition to `state`.
    ///
    /// # Errors
    ///
    /// As [`apply`](Self::apply), and [`LifecycleError::AmbiguousTransition`].
    pub async fn transition_to(&self, state: impl IntoState) -> Result<TransitionResult, LifecycleError> {
        let key = self.state_key(state).await?;
        lifecycle().await?.apply(self.request(None, Some(key))).await
    }

    fn rollback_request(&self, to_history_id: Option<i64>, force: bool) -> RollbackRequest {
        RollbackRequest {
            subject: self.subject.clone(),
            lifecycle: self.lifecycle.clone(),
            to_history_id,
            actor: self.actor.clone(),
            system: self.system,
            reason: self.reason.clone(),
            force,
        }
    }

    /// Rolls back the last transition (`force` skips the snapshot conflict check).
    ///
    /// # Errors
    ///
    /// [`LifecycleError::RollbackDenied`] with the decision, and the rest of `apply`'s errors.
    pub async fn rollback(&self, force: bool) -> Result<RollbackResult, LifecycleError> {
        lifecycle().await?.rollback(self.rollback_request(None, force)).await
    }

    /// Rolls back every transition after the history row `history_id`.
    ///
    /// # Errors
    ///
    /// As [`rollback`](Self::rollback).
    pub async fn rollback_to(&self, history_id: i64, force: bool) -> Result<RollbackResult, LifecycleError> {
        lifecycle()
            .await?
            .rollback(self.rollback_request(Some(history_id), force))
            .await
    }

    /// The decision on rolling back the last transition.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    pub async fn can_rollback(&self) -> Result<Decision, LifecycleError> {
        lifecycle()
            .await?
            .check_rollback(self.rollback_request(None, false))
            .await
    }

    /// The decision on rolling back to the history row `history_id`.
    ///
    /// # Errors
    ///
    /// As [`check`](Self::check).
    pub async fn can_rollback_to(&self, history_id: i64) -> Result<Decision, LifecycleError> {
        lifecycle()
            .await?
            .check_rollback(self.rollback_request(Some(history_id), false))
            .await
    }

    /// The newest `limit` history rows, newest first.
    ///
    /// # Errors
    ///
    /// For unknown subjects and database failures.
    pub async fn history(&self, limit: u64) -> Result<Vec<TransitionRecord>, LifecycleError> {
        ops::history(&self.target().await?, limit).await
    }

    /// The newest history row.
    ///
    /// # Errors
    ///
    /// As [`history`](Self::history).
    pub async fn last_transition(&self) -> Result<Option<TransitionRecord>, LifecycleError> {
        Ok(self.history(1).await?.into_iter().next())
    }

    /// Freezes the lifecycle (until `until`, or until unfrozen).
    ///
    /// # Errors
    ///
    /// As [`LifecycleApi::freeze`](crate::LifecycleApi::freeze).
    pub async fn freeze(&self, until: Option<Timestamp>) -> Result<bool, LifecycleError> {
        lifecycle()
            .await?
            .freeze(FreezeRequest {
                subject: self.subject.clone(),
                lifecycle: self.lifecycle.clone(),
                until,
                reason: self.reason.clone(),
                actor: self.actor.clone(),
            })
            .await
    }

    /// Lifts the freeze.
    ///
    /// # Errors
    ///
    /// As [`LifecycleApi::unfreeze`](crate::LifecycleApi::unfreeze).
    pub async fn unfreeze(&self) -> Result<bool, LifecycleError> {
        lifecycle()
            .await?
            .unfreeze(UnfreezeRequest {
                subject: self.subject.clone(),
                lifecycle: self.lifecycle.clone(),
                reason: self.reason.clone(),
                actor: self.actor.clone(),
            })
            .await
    }

    async fn frozen_record(&self) -> Result<Option<LifecycleState>, LifecycleError> {
        Ok(self.record().await?.filter(|record| record.is_frozen(time::now())))
    }

    /// Whether a freeze is in force.
    ///
    /// # Errors
    ///
    /// For unknown subjects and database failures.
    pub async fn is_frozen(&self) -> Result<bool, LifecycleError> {
        Ok(self.frozen_record().await?.is_some())
    }

    /// Why it is frozen.
    ///
    /// # Errors
    ///
    /// As [`is_frozen`](Self::is_frozen).
    pub async fn frozen_reason(&self) -> Result<Option<String>, LifecycleError> {
        Ok(self.frozen_record().await?.and_then(|record| record.frozen_reason))
    }

    /// Until when it is frozen (`None`: until unfrozen, or not frozen).
    ///
    /// # Errors
    ///
    /// As [`is_frozen`](Self::is_frozen).
    pub async fn frozen_until(&self) -> Result<Option<Timestamp>, LifecycleError> {
        Ok(self.frozen_record().await?.and_then(|record| record.frozen_until))
    }

    /// Schedules the transition `name` at `at`.
    ///
    /// # Errors
    ///
    /// As [`LifecycleApi::schedule`](crate::LifecycleApi::schedule).
    pub async fn schedule(&self, name: &str, at: Timestamp) -> Result<ScheduledTransition, LifecycleError> {
        lifecycle()
            .await?
            .schedule(ScheduleRequest {
                subject: self.subject(),
                lifecycle: self.lifecycle.clone(),
                transition: name.to_owned(),
                at,
                actor: self.actor.clone(),
                system: self.system,
                reason: self.reason.clone(),
                payload: self.payload.clone(),
            })
            .await
    }

    /// Cancels the scheduled transition `name`.
    ///
    /// # Errors
    ///
    /// As [`LifecycleApi::cancel_scheduled`](crate::LifecycleApi::cancel_scheduled).
    pub async fn cancel_scheduled(&self, name: &str) -> Result<bool, LifecycleError> {
        lifecycle()
            .await?
            .cancel_scheduled(CancelScheduleRequest {
                subject: self.subject(),
                lifecycle: self.lifecycle.clone(),
                transition: name.to_owned(),
            })
            .await
    }

    /// Retries the most recently failed schedule of `name`.
    ///
    /// # Errors
    ///
    /// For unknown subjects and database failures.
    pub async fn retry_scheduled(&self, name: &str) -> Result<bool, LifecycleError> {
        match ops::last_failed(&self.target().await?, name).await? {
            Some(id) => lifecycle().await?.retry_schedule(id).await,
            None => Ok(false),
        }
    }

    /// The open schedules (pending or paused), soonest first.
    ///
    /// # Errors
    ///
    /// For unknown subjects and database failures.
    pub async fn scheduled(&self) -> Result<Vec<ScheduledTransition>, LifecycleError> {
        ops::scheduled(&self.target().await?).await
    }

    /// When the current state expires.
    ///
    /// # Errors
    ///
    /// For unknown subjects and database failures.
    pub async fn expires_at(&self) -> Result<Option<Timestamp>, LifecycleError> {
        Ok(ops::expiry(&self.target().await?)
            .await?
            .and_then(|expiry| expiry.expires_at))
    }

    /// Whether the expiry has passed (it runs at the next sweep, after any grace).
    ///
    /// # Errors
    ///
    /// As [`expires_at`](Self::expires_at).
    pub async fn is_expired(&self) -> Result<bool, LifecycleError> {
        let now = time::now();
        Ok(ops::expiry(&self.target().await?).await?.is_some_and(|expiry| {
            expiry.status == ScheduleStatus::Pending && expiry.expires_at.is_some_and(|at| at <= now)
        }))
    }

    /// Whether the expiry has passed but its grace has not.
    ///
    /// # Errors
    ///
    /// As [`expires_at`](Self::expires_at).
    pub async fn is_in_grace(&self) -> Result<bool, LifecycleError> {
        let now = time::now();
        Ok(ops::expiry(&self.target().await?).await?.is_some_and(|expiry| {
            expiry.status == ScheduleStatus::Pending
                && expiry.expires_at.is_some_and(|at| at <= now)
                && expiry.due_at > now
        }))
    }

    /// Whether the state expires within `within`.
    ///
    /// # Errors
    ///
    /// As [`expires_at`](Self::expires_at).
    pub async fn is_expiring_within(&self, within: Interval) -> Result<bool, LifecycleError> {
        let now = time::now();
        Ok(self
            .expires_at()
            .await?
            .is_some_and(|at| at > now && at <= within.add_to(now)))
    }

    async fn change_expiry(
        &self,
        change: ExpiryChange,
        at: Option<Timestamp>,
        interval: Option<Interval>,
    ) -> Result<Option<Timestamp>, LifecycleError> {
        lifecycle()
            .await?
            .change_expiry(ExpiryChangeRequest {
                subject: self.subject(),
                lifecycle: self.lifecycle.clone(),
                change,
                at,
                interval,
                actor: self.actor.clone(),
            })
            .await
    }

    fn expiry_set(at: Option<Timestamp>) -> Result<Timestamp, LifecycleError> {
        at.ok_or_else(|| LifecycleError::Expiry("The expiry was not set.".to_owned()))
    }

    /// Expires the state at `at`.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Expiry`] when the state can't expire.
    pub async fn expire_at(&self, at: Timestamp) -> Result<Timestamp, LifecycleError> {
        Self::expiry_set(self.change_expiry(ExpiryChange::Set, Some(at), None).await?)
    }

    /// Moves the pending expiry `by` later.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Expiry`] when there is no pending expiry.
    pub async fn extend(&self, by: Interval) -> Result<Timestamp, LifecycleError> {
        Self::expiry_set(self.change_expiry(ExpiryChange::Extend, None, Some(by)).await?)
    }

    /// Expires the state `for_` from now (the state's TTL when `None`).
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Expiry`] when the state has no fixed TTL and none is given.
    pub async fn renew(&self, for_: Option<Interval>) -> Result<Timestamp, LifecycleError> {
        Self::expiry_set(self.change_expiry(ExpiryChange::Renew, None, for_).await?)
    }

    /// Never expires during this stay: `true` when an expiry was pending.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::Expiry`] when the state can't expire.
    pub async fn never_expire(&self) -> Result<bool, LifecycleError> {
        let had = ops::expiry(&self.target().await?).await?.is_some();
        self.change_expiry(ExpiryChange::Clear, None, None).await?;
        Ok(had)
    }

    /// Adopts the state the column holds into the history.
    ///
    /// # Errors
    ///
    /// As [`LifecycleApi::adopt`](crate::LifecycleApi::adopt).
    pub async fn adopt(&self) -> Result<bool, LifecycleError> {
        lifecycle().await?.adopt(self.subject(), self.lifecycle.clone()).await
    }
}
