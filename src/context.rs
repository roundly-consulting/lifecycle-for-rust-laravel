//! What guards, handlers and hooks receive.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::data::{Denial, Payload, TransitionRecord};

/// The subject as the engine locked it: its reference and its stored row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Subject {
    /// `{type, id}`: the morph name and key.
    pub reference: Option<ModelRef>,
    /// Every column of the stored row, as JSON values (dates as stored text).
    pub attributes: Payload,
}

impl Subject {
    /// A column's stored value.
    #[must_use]
    pub fn attribute(&self, column: &str) -> Option<&Value> {
        self.attributes.get(column).filter(|value| !value.is_null())
    }

    /// A column decoded into `T`.
    #[must_use]
    pub fn get<T: DeserializeOwned>(&self, column: &str) -> Option<T> {
        self.attribute(column)
            .and_then(|value| serde_json::from_value(value.clone()).ok())
    }

    /// The key, as this build stores it ([`SubjectKey`](crate::SubjectKey)).
    #[must_use]
    pub fn id(&self) -> Option<crate::SubjectKey> {
        self.reference
            .as_ref()
            .and_then(|reference| crate::keys::subject(&reference.id))
    }
}

/// One transition being checked or applied.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionContext {
    /// The locked subject.
    pub subject: Subject,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The transition name.
    pub transition: String,
    /// The transition label.
    pub transition_label: String,
    /// The state left.
    pub from: Option<String>,
    /// The state entered.
    pub to: String,
    /// Who performs it.
    pub actor: Option<ModelRef>,
    /// Performed by the system.
    pub system: bool,
    /// Why.
    pub reason: Option<String>,
    /// The validated payload.
    pub payload: Payload,
    /// The package clock's now.
    pub now: Timestamp,
    /// The record version before the transition.
    pub version: i64,
    /// The schedule running it, for sweeps.
    pub schedule_id: Option<i64>,
}

/// One history row being undone.
#[derive(Debug, Clone, PartialEq)]
pub struct RollbackContext {
    /// The locked subject.
    pub subject: Subject,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The reverted row.
    pub reverted: TransitionRecord,
    /// The state left.
    pub from: String,
    /// The state entered.
    pub to: String,
    /// Who.
    pub actor: Option<ModelRef>,
    /// Why.
    pub reason: Option<String>,
    /// The package clock's now.
    pub now: Timestamp,
}

/// A state being entered or left.
#[derive(Debug, Clone, PartialEq)]
pub struct StateHookContext {
    /// The locked subject.
    pub subject: Subject,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The state entered or left.
    pub state: String,
    /// The transition doing it.
    pub transition: TransitionContext,
}

/// A boxed future, for the closure-based extension points.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// A check every transition (or one transition) must pass: `None` allows it.
#[async_trait]
pub trait Guard: Send + Sync {
    /// The denial, or `None`.
    async fn check(&self, context: &TransitionContext) -> laravel::Result<Option<Denial>>;
}

/// Who may perform a transition (the PHP `ability()`).
#[async_trait]
pub trait Authorize: Send + Sync {
    /// Whether the context's actor may.
    async fn allows(&self, context: &TransitionContext) -> laravel::Result<bool>;
}

/// Side effects of a transition, inside its transaction.
#[async_trait]
pub trait TransitionHandler: Send + Sync {
    /// Runs the side effects; an error rolls the transition back.
    async fn handle(&self, context: &TransitionContext) -> laravel::Result<()>;

    /// Whether [`compensate`](Self::compensate) undoes [`handle`](Self::handle), so a rollback
    /// may revert the transition.
    fn compensates(&self) -> bool {
        false
    }

    /// Undoes the side effects during a rollback.
    async fn compensate(&self, _context: &RollbackContext) -> laravel::Result<()> {
        Ok(())
    }
}

/// Runs when a state is entered or left.
#[async_trait]
pub trait StateHook: Send + Sync {
    /// Runs the hook inside the transition's transaction.
    async fn run(&self, context: &StateHookContext) -> laravel::Result<()>;
}

pub(crate) type CheckFn = Arc<dyn Fn(&TransitionContext) -> bool + Send + Sync>;

pub(crate) struct ClosureGuard {
    pub check: CheckFn,
    pub code: Option<String>,
    pub message: Option<String>,
}

#[async_trait]
impl Guard for ClosureGuard {
    async fn check(&self, context: &TransitionContext) -> laravel::Result<Option<Denial>> {
        if (self.check)(context) {
            return Ok(None);
        }
        let code = self.code.clone().unwrap_or_else(|| "guard_failed".to_owned());
        let denial = Denial::of(code, Vec::new());
        let denial = match &self.message {
            Some(message) => denial.with_message(message.clone()),
            None => denial,
        };
        Ok(Some(denial.source("guard")))
    }
}

pub(crate) struct ClosureAuthorize<F>(pub F);

#[async_trait]
impl<F, Fut> Authorize for ClosureAuthorize<F>
where
    F: Fn(TransitionContext) -> Fut + Send + Sync,
    Fut: Future<Output = bool> + Send,
{
    async fn allows(&self, context: &TransitionContext) -> laravel::Result<bool> {
        Ok((self.0)(context.clone()).await)
    }
}

pub(crate) struct ClosureHook<F>(pub F);

#[async_trait]
impl<F> StateHook for ClosureHook<F>
where
    F: Fn(&StateHookContext) -> laravel::Result<()> + Send + Sync,
{
    async fn run(&self, context: &StateHookContext) -> laravel::Result<()> {
        (self.0)(context)
    }
}

pub(crate) struct ClosureHandler<F>(pub F);

#[async_trait]
impl<F> TransitionHandler for ClosureHandler<F>
where
    F: Fn(&TransitionContext) -> laravel::Result<()> + Send + Sync,
{
    async fn handle(&self, context: &TransitionContext) -> laravel::Result<()> {
        (self.0)(context)
    }
}
