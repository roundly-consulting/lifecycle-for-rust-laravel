//! Query conditions on a subject's lifecycle (the PHP trait's `whereState`, `whereFrozen`,
//! `whereExpired`, … scopes), for the host model's own query builder.
//!
//! ```ignore
//! let scopes = lifecycle_scopes::<Listing>();
//! let live = Listing::query()
//!     .filter(scopes.where_state(["active"]).await?)
//!     .filter(!scopes.where_frozen().await?)
//!     .get()
//!     .await?;
//! ```

use std::marker::PhantomData;
use std::sync::Arc;

use laravel::db::{self, Condition, IntoExpr, col};

use crate::engine::schedules::EXPIRY_SLOT;
use crate::enums::ScheduleStatus;
use crate::error::LifecycleError;
use crate::models::{LifecycleSchedule, LifecycleState};
use crate::subject::{self, LifecycleSubject, SubjectEntry};
use crate::time::{self, Interval};

/// The lifecycle scopes of the subject type `M`: its first lifecycle, or the one
/// [`LifecycleScopes::on`] names. Every method needs `M` registered with the provider.
#[must_use]
pub fn lifecycle_scopes<M: LifecycleSubject>() -> LifecycleScopes<M> {
    LifecycleScopes {
        lifecycle: None,
        model: PhantomData,
    }
}

/// Conditions on `M`'s lifecycle; build them with [`lifecycle_scopes`].
#[derive(Debug)]
pub struct LifecycleScopes<M> {
    lifecycle: Option<String>,
    model: PhantomData<fn() -> M>,
}

impl<M> Clone for LifecycleScopes<M> {
    fn clone(&self) -> Self {
        Self {
            lifecycle: self.lifecycle.clone(),
            model: PhantomData,
        }
    }
}

impl<M: LifecycleSubject> LifecycleScopes<M> {
    /// The lifecycle `attribute` instead of the first one.
    #[must_use]
    pub fn on(mut self, attribute: impl Into<String>) -> Self {
        self.lifecycle = Some(attribute.into());
        self
    }

    /// Subjects in one of `states`.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::UnknownState`] for a state the lifecycle doesn't declare, and
    /// [`LifecycleError::UnknownLifecycle`] for an unknown lifecycle or unregistered model.
    pub async fn where_state<S: AsRef<str>>(
        &self,
        states: impl IntoIterator<Item = S>,
    ) -> Result<Condition, LifecycleError> {
        let (entry, name) = self.resolve().await?;
        let (_, definition) = entry.lifecycle(Some(&name))?;
        let mut keys = Vec::new();
        for state in states {
            // As the host column stores it: integer-valued states as integers.
            let state = definition.state(state.as_ref())?;
            keys.push(
                state
                    .int
                    .map_or_else(|| state.key.clone().into_expr(), IntoExpr::into_expr),
            );
        }
        Ok(col(format!("{}.{name}", entry.table)).is_in(keys))
    }

    /// Subjects in none of `states` (a `NULL` state matches neither scope, as in SQL and PHP).
    ///
    /// # Errors
    ///
    /// As [`where_state`](Self::where_state).
    pub async fn where_not_state<S: AsRef<str>>(
        &self,
        states: impl IntoIterator<Item = S>,
    ) -> Result<Condition, LifecycleError> {
        Ok(!self.where_state(states).await?)
    }

    /// Subjects whose lifecycle is frozen right now.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::UnknownLifecycle`] for an unknown lifecycle or unregistered model.
    pub async fn where_frozen(&self) -> Result<Condition, LifecycleError> {
        let now = time::now();
        self.record(
            col("lifecycle_states.frozen_at").is_not_null()
                & (col("lifecycle_states.frozen_until").is_null() | LifecycleState::frozen_until.gt(now)),
        )
        .await
    }

    /// Subjects that have been in their current state for at least `at_least`
    /// (`"3 days"`, `"PT2H"`).
    ///
    /// # Errors
    ///
    /// [`LifecycleError::InvalidUsage`] for an interval that doesn't parse, and
    /// [`LifecycleError::UnknownLifecycle`] as above.
    pub async fn where_in_state_for(&self, at_least: &str) -> Result<Condition, LifecycleError> {
        let cutoff = parse(at_least)?.sub_from(time::now());
        self.record(LifecycleState::entered_at.le(cutoff)).await
    }

    /// Subjects whose pending expiry has passed (in grace or not): expired before the sweep ran.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::UnknownLifecycle`] for an unknown lifecycle or unregistered model.
    pub async fn where_expired(&self) -> Result<Condition, LifecycleError> {
        self.expiry(LifecycleSchedule::expires_at.le(time::now())).await
    }

    /// Subjects without a passed pending expiry.
    ///
    /// # Errors
    ///
    /// As [`where_expired`](Self::where_expired).
    pub async fn where_not_expired(&self) -> Result<Condition, LifecycleError> {
        Ok(!self.where_expired().await?)
    }

    /// Subjects that expire after now and within `within`.
    ///
    /// # Errors
    ///
    /// As [`where_in_state_for`](Self::where_in_state_for).
    pub async fn where_expiring_within(&self, within: &str) -> Result<Condition, LifecycleError> {
        let now = time::now();
        let until = parse(within)?.add_to(now);
        self.expiry(LifecycleSchedule::expires_at.gt(now) & LifecycleSchedule::expires_at.le(until))
            .await
    }

    /// Subjects past their expiry but still within its grace period.
    ///
    /// # Errors
    ///
    /// As [`where_expired`](Self::where_expired).
    pub async fn where_in_grace(&self) -> Result<Condition, LifecycleError> {
        let now = time::now();
        self.expiry(LifecycleSchedule::expires_at.le(now) & LifecycleSchedule::due_at.gt(now))
            .await
    }

    async fn resolve(&self) -> Result<(Arc<SubjectEntry>, String), LifecycleError> {
        let entry = subject::subjects().await?.get(M::META.morph)?;
        let name = entry.lifecycle(self.lifecycle.as_deref())?.0.to_owned();
        Ok((entry, name))
    }

    /// A correlated `exists` on the subject's state record of the lifecycle.
    async fn record(&self, constraint: Condition) -> Result<Condition, LifecycleError> {
        let (entry, name) = self.resolve().await?;
        Ok(db::exists(
            LifecycleState::query()
                .filter(LifecycleState::subject_type.eq(entry.morph))
                .filter(col("lifecycle_states.subject_id").eq(col(format!("{}.{}", entry.table, entry.key))))
                .filter(LifecycleState::lifecycle.eq(name))
                .filter(constraint),
        ))
    }

    /// A correlated `exists` on the lifecycle's pending expiry row.
    async fn expiry(&self, constraint: Condition) -> Result<Condition, LifecycleError> {
        let (entry, name) = self.resolve().await?;
        Ok(db::exists(
            LifecycleSchedule::query()
                .filter(LifecycleSchedule::subject_type.eq(entry.morph))
                .filter(col("lifecycle_schedules.subject_id").eq(col(format!("{}.{}", entry.table, entry.key))))
                .filter(LifecycleSchedule::lifecycle.eq(name))
                .filter(LifecycleSchedule::pending_slot.eq(EXPIRY_SLOT))
                .filter(LifecycleSchedule::status.eq(ScheduleStatus::Pending))
                .filter(constraint),
        ))
    }
}

fn parse(interval: &str) -> Result<Interval, LifecycleError> {
    Interval::parse(interval).map_err(|error| LifecycleError::InvalidUsage(error.to_string()))
}
