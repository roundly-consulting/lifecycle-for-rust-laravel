//! Inputs and outputs of the API (the PHP DTOs).

use std::collections::BTreeMap;

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use package_toolkit_for_rust_laravel::translation;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::NAMESPACE;
use crate::enums::{DenialCode, ExpiryChange, ScheduleKind, ScheduleOutcome, ScheduleStatus, TransitionKind};
use crate::time::{Interval, iso};

/// A JSON object (a payload, a stored context).
pub type Payload = Map<String, Value>;

/// Field errors of an invalid payload: field → messages.
pub type FieldErrors = BTreeMap<String, Vec<String>>;

/// Why one check refused a transition: a stable code, a translated message, the parameters the
/// message was built from and, for time-bound denials, when retrying can succeed.
#[derive(Debug, Clone, PartialEq)]
pub struct Denial {
    /// The code: a [`DenialCode`] value or a guard's own code.
    pub code: String,
    /// The translated message.
    pub message: String,
    /// The message parameters, in order.
    pub params: Vec<(String, Value)>,
    /// When retrying can succeed.
    pub retry_after: Option<Timestamp>,
    /// Field errors of an invalid payload.
    pub errors: FieldErrors,
    /// Which pipeline row produced it (`structure`, `record`, `guard`, …).
    pub source: Option<String>,
}

impl Denial {
    /// A denial whose message is `lifecycle::denials.{code}` when that line exists, else the
    /// generic `guard_failed` text: a custom code never renders as a raw key.
    #[must_use]
    pub fn of(code: impl Into<String>, params: Vec<(String, Value)>) -> Self {
        let code = code.into();
        let message = Self::translate(&code, &params);
        Self {
            code,
            message,
            params,
            retry_after: None,
            errors: FieldErrors::new(),
            source: None,
        }
    }

    /// A package denial.
    #[must_use]
    pub fn code(code: DenialCode, params: Vec<(String, Value)>) -> Self {
        Self::of(code.as_str(), params)
    }

    /// A guard denial with an explicit message.
    #[must_use]
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = message.into();
        self
    }

    /// When retrying can succeed.
    #[must_use]
    pub const fn retry_after(mut self, at: Timestamp) -> Self {
        self.retry_after = Some(at);
        self
    }

    /// Field errors.
    #[must_use]
    pub fn errors(mut self, errors: FieldErrors) -> Self {
        self.errors = errors;
        self
    }

    /// The producing row.
    #[must_use]
    pub fn source(mut self, source: &str) -> Self {
        self.source = Some(source.to_owned());
        self
    }

    /// Whether this denial has `code`.
    #[must_use]
    pub fn is(&self, code: &str) -> bool {
        self.code == code
    }

    /// The package code, if it is one.
    #[must_use]
    pub fn denial_code(&self) -> Option<DenialCode> {
        DenialCode::from_value(&self.code)
    }

    /// Package codes are retryable per [`DenialCode::is_retryable`]; a custom guard code only
    /// when it says when.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        self.denial_code()
            .map_or(self.retry_after.is_some(), DenialCode::is_retryable)
    }

    /// A parameter.
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&Value> {
        self.params.iter().find(|(key, _)| key == name).map(|(_, value)| value)
    }

    /// The wire shape: `{code, message, params, retry_after, errors}`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "message": self.message,
            "params": object_or_list(self.params.iter().cloned()),
            "retry_after": self.retry_after.map(iso),
            "errors": object_or_list(self.errors.iter().map(|(key, messages)| (key.clone(), json!(messages)))),
        })
    }

    fn translate(code: &str, params: &[(String, Value)]) -> String {
        let replace: Vec<(String, String)> = params.iter().map(|(key, value)| (key.clone(), text(value))).collect();
        let pairs: Vec<(&str, &str)> = replace
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let key = format!("{NAMESPACE}::denials.{code}");
        let key = if translation::has(&key) {
            key
        } else {
            format!("{NAMESPACE}::denials.guard_failed")
        };
        translation::trans_with(&key, &pairs)
    }
}

impl Serialize for Denial {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(serializer)
    }
}

/// A JSON object, or `[]` when empty (PHP encodes an empty array as a list).
pub(crate) fn object_or_list(entries: impl IntoIterator<Item = (String, Value)>) -> Value {
    let map: Map<String, Value> = entries.into_iter().collect();
    if map.is_empty() {
        Value::Array(Vec::new())
    } else {
        Value::Object(map)
    }
}

/// A parameter as message text (`true`/`false` for booleans, as PHP).
pub(crate) fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The answer of a check: allowed, or every denial that applies.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Decision {
    /// Whether the transition may run.
    pub allowed: bool,
    /// Every denial.
    pub denials: Vec<Denial>,
    /// The latest instant among the denials when every one is retryable.
    pub retry_after: Option<Timestamp>,
}

impl Decision {
    /// Allowed.
    #[must_use]
    pub const fn allow() -> Self {
        Self {
            allowed: true,
            denials: Vec::new(),
            retry_after: None,
        }
    }

    /// Denied; `retry_after` is the latest instant when every denial is retryable.
    #[must_use]
    pub fn deny(denials: Vec<Denial>) -> Self {
        let mut retry_after = None;
        for denial in &denials {
            if !denial.is_retryable() {
                return Self {
                    allowed: false,
                    denials,
                    retry_after: None,
                };
            }
            if let Some(at) = denial.retry_after
                && retry_after.is_none_or(|latest| at > latest)
            {
                retry_after = Some(at);
            }
        }
        Self {
            allowed: false,
            denials,
            retry_after,
        }
    }

    /// Allowed when `denials` is empty.
    #[must_use]
    pub fn from_denials(denials: Vec<Denial>) -> Self {
        if denials.is_empty() {
            Self::allow()
        } else {
            Self::deny(denials)
        }
    }

    /// Not allowed.
    #[must_use]
    pub const fn denied(&self) -> bool {
        !self.allowed
    }

    /// Whether a denial has `code`.
    #[must_use]
    pub fn has(&self, code: &str) -> bool {
        self.find(code).is_some()
    }

    /// The denial with `code`.
    #[must_use]
    pub fn find(&self, code: &str) -> Option<&Denial> {
        self.denials.iter().find(|denial| denial.is(code))
    }

    /// The first denial.
    #[must_use]
    pub fn first(&self) -> Option<&Denial> {
        self.denials.first()
    }

    /// Denied, and every denial is retryable.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        !self.allowed && self.denials.iter().all(Denial::is_retryable)
    }

    /// Every code.
    #[must_use]
    pub fn codes(&self) -> Vec<String> {
        self.denials.iter().map(|denial| denial.code.clone()).collect()
    }

    /// Every message.
    #[must_use]
    pub fn messages(&self) -> Vec<String> {
        self.denials.iter().map(|denial| denial.message.clone()).collect()
    }

    /// The wire shape: `{allowed, retry_after, denials}`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "allowed": self.allowed,
            "retry_after": self.retry_after.map(iso),
            "denials": self.denials.iter().map(Denial::to_json).collect::<Vec<_>>(),
        })
    }
}

impl Serialize for Decision {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(serializer)
    }
}

/// Apply or check a transition on a subject.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransitionRequest {
    /// The subject.
    pub subject: Option<ModelRef>,
    /// The lifecycle attribute; `None` is the subject's first lifecycle.
    pub lifecycle: Option<String>,
    /// The transition by name.
    pub transition: Option<String>,
    /// Or the target state (the one transition between the current state and it).
    pub target: Option<String>,
    /// Who performs it.
    pub actor: Option<ModelRef>,
    /// Performed by the system.
    pub system: bool,
    /// Why.
    pub reason: Option<String>,
    /// The transition's declared payload.
    pub payload: Payload,
    /// Refused as `stale_version` unless the record has this version.
    pub expected_version: Option<i64>,
    /// A replayed key returns the first result.
    pub idempotency_key: Option<String>,
}

impl TransitionRequest {
    /// The transition `name` on `subject`.
    #[must_use]
    pub fn new(subject: ModelRef, transition: impl Into<String>) -> Self {
        Self {
            subject: Some(subject),
            transition: Some(transition.into()),
            ..Self::default()
        }
    }

    /// The one transition to `state` on `subject`.
    #[must_use]
    pub fn to_state(subject: ModelRef, state: impl Into<String>) -> Self {
        Self {
            subject: Some(subject),
            target: Some(state.into()),
            ..Self::default()
        }
    }

    /// On the lifecycle `attribute`.
    #[must_use]
    pub fn lifecycle(mut self, attribute: impl Into<String>) -> Self {
        self.lifecycle = Some(attribute.into());
        self
    }

    /// Performed by `actor`.
    #[must_use]
    pub fn by(mut self, actor: ModelRef) -> Self {
        self.actor = Some(actor);
        self
    }

    /// Performed by the system.
    #[must_use]
    pub const fn as_system(mut self) -> Self {
        self.system = true;
        self
    }

    /// With a reason.
    #[must_use]
    pub fn because(mut self, reason: impl Into<String>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    /// With a payload.
    #[must_use]
    pub fn with(mut self, payload: Payload) -> Self {
        self.payload = payload;
        self
    }

    /// Expecting the record version.
    #[must_use]
    pub const fn expecting_version(mut self, version: i64) -> Self {
        self.expected_version = Some(version);
        self
    }

    /// With an idempotency key (≤191 characters).
    #[must_use]
    pub fn idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_key = Some(key.into());
        self
    }
}

/// One row of a subject's lifecycle history.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionRecord {
    /// The history row id.
    pub id: i64,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// What produced it.
    pub kind: TransitionKind,
    /// The transition name (`None` for initial/adopted rows).
    pub transition: Option<String>,
    /// The state left (`None` for initial rows).
    pub from: Option<String>,
    /// The state entered.
    pub to: String,
    /// Who performed it.
    pub actor: Option<ModelRef>,
    /// Performed by the system.
    pub system: bool,
    /// Why.
    pub reason: Option<String>,
    /// The stored payload.
    pub context: Payload,
    /// `{before, after}` of the snapshotted attributes.
    pub snapshot: Option<Value>,
    /// The record version this row produced.
    pub version: i64,
    /// The row a rollback row reverted.
    pub reverts_id: Option<i64>,
    /// The schedule that ran it.
    pub schedule_id: Option<i64>,
    /// When.
    pub occurred_at: Timestamp,
    /// Whether a rollback reverted it.
    pub reverted: bool,
}

/// What `apply` did.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionResult {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The transition.
    pub transition: Option<String>,
    /// The state left.
    pub from: Option<String>,
    /// The state entered.
    pub to: String,
    /// The history row.
    pub record: TransitionRecord,
    /// An idempotent replay of an earlier apply.
    pub replayed: bool,
}

/// What `attempt` did: the result, or the refusal.
#[derive(Debug, Clone, PartialEq)]
pub struct TransitionAttempt {
    /// Whether it ran.
    pub succeeded: bool,
    /// The result when it ran.
    pub result: Option<TransitionResult>,
    /// The decision (allowed when it ran).
    pub decision: Decision,
}

/// A transition leaving the current state, checked.
#[derive(Debug, Clone, PartialEq)]
pub struct AvailableTransition {
    /// Its name.
    pub name: String,
    /// Its label.
    pub label: String,
    /// The target state.
    pub to: String,
    /// The target's label.
    pub to_label: String,
    /// Whether it may run now.
    pub allowed: bool,
    /// Why not.
    pub denials: Vec<Denial>,
    /// A reason is required (not for the system).
    pub requires_reason: bool,
    /// The payload fields it accepts.
    pub payload_fields: Vec<String>,
    /// When it becomes available (retryable denials).
    pub available_at: Option<Timestamp>,
    /// The transition's meta.
    pub meta: Payload,
}

/// List the transitions leaving the current state.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AvailableTransitionsQuery {
    /// The subject.
    pub subject: Option<ModelRef>,
    /// The lifecycle attribute.
    pub lifecycle: Option<String>,
    /// Checked for this actor.
    pub actor: Option<ModelRef>,
    /// Checked as the system.
    pub system: bool,
    /// Refused ones too.
    pub include_denied: bool,
}

/// Undo the last transition, or every transition after a history row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RollbackRequest {
    /// The subject.
    pub subject: Option<ModelRef>,
    /// The lifecycle attribute.
    pub lifecycle: Option<String>,
    /// Roll back to the state after this history row.
    pub to_history_id: Option<i64>,
    /// Who.
    pub actor: Option<ModelRef>,
    /// The system.
    pub system: bool,
    /// Why.
    pub reason: Option<String>,
    /// Skip the snapshot conflict check.
    pub force: bool,
}

/// What a rollback did.
#[derive(Debug, Clone, PartialEq)]
pub struct RollbackResult {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// The state before.
    pub from: String,
    /// The state after.
    pub to: String,
    /// The reverted rows (marked reverted).
    pub reverted: Vec<TransitionRecord>,
    /// The rollback rows written.
    pub records: Vec<TransitionRecord>,
}

/// Freeze a subject's lifecycle.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FreezeRequest {
    /// The subject.
    pub subject: Option<ModelRef>,
    /// The lifecycle attribute.
    pub lifecycle: Option<String>,
    /// Until when (`None`: until unfrozen).
    pub until: Option<Timestamp>,
    /// Why.
    pub reason: Option<String>,
    /// Who.
    pub actor: Option<ModelRef>,
}

/// Lift a freeze.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UnfreezeRequest {
    /// The subject.
    pub subject: Option<ModelRef>,
    /// The lifecycle attribute.
    pub lifecycle: Option<String>,
    /// Why.
    pub reason: Option<String>,
    /// Who.
    pub actor: Option<ModelRef>,
}

/// Schedule a transition for later (run by the sweep as the system).
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleRequest {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: Option<String>,
    /// The transition.
    pub transition: String,
    /// When.
    pub at: Timestamp,
    /// Who scheduled it.
    pub actor: Option<ModelRef>,
    /// Scheduled by the system.
    pub system: bool,
    /// Why.
    pub reason: Option<String>,
    /// The payload.
    pub payload: Payload,
}

/// Cancel a scheduled transition.
#[derive(Debug, Clone, PartialEq)]
pub struct CancelScheduleRequest {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: Option<String>,
    /// The transition (or the `@expiry` slot).
    pub transition: String,
}

/// Change the pending expiry.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpiryChangeRequest {
    /// The subject.
    pub subject: ModelRef,
    /// The lifecycle attribute.
    pub lifecycle: Option<String>,
    /// How.
    pub change: ExpiryChange,
    /// The instant (`Set`).
    pub at: Option<Timestamp>,
    /// The interval (`Extend`, `Renew`).
    pub interval: Option<Interval>,
    /// Who.
    pub actor: Option<ModelRef>,
}

/// A pending (or finished) future system transition.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledTransition {
    /// The schedule row id.
    pub id: i64,
    /// The lifecycle attribute.
    pub lifecycle: String,
    /// Expiry or transition.
    pub kind: ScheduleKind,
    /// The transition it runs.
    pub transition: String,
    /// The state it runs from.
    pub for_state: String,
    /// When it runs.
    pub due_at: Timestamp,
    /// When the state expires (expiries).
    pub expires_at: Option<Timestamp>,
    /// Its status.
    pub status: ScheduleStatus,
    /// Failed attempts so far.
    pub attempts: i64,
    /// The next warning.
    pub next_warn_at: Option<Timestamp>,
    /// The subject.
    pub subject: ModelRef,
    /// The last denial code.
    pub last_denial: Option<String>,
    /// How it ended.
    pub outcome: Option<ScheduleOutcome>,
    /// When it ended.
    pub finished_at: Option<Timestamp>,
}

/// Sweep options.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SweepOptions {
    /// At most this many schedules (default `schedules.max_per_run`).
    pub limit: Option<u64>,
    /// Dispatch one job per schedule (default `schedules.queue.enabled`).
    pub queue: Option<bool>,
    /// Skip the expiry warnings.
    pub skip_warnings: bool,
}

/// What a sweep did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct SweepResult {
    /// Warnings fired.
    pub warned: u64,
    /// Schedules run.
    pub executed: u64,
    /// Put off (retryable denial, freeze).
    pub deferred: u64,
    /// Given up.
    pub failed: u64,
    /// Failed with an error (retried).
    pub errored: u64,
    /// Cancelled (state left, subject missing).
    pub cancelled: u64,
    /// Skipped (not due, already run, trashed).
    pub skipped: u64,
    /// Dispatched as jobs.
    pub queued: u64,
    /// The subject's tenant context was missing.
    pub context_missing: u64,
}

impl SweepResult {
    /// Every schedule looked at.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.executed
            + self.deferred
            + self.failed
            + self.errored
            + self.cancelled
            + self.skipped
            + self.queued
            + self.context_missing
    }
}

/// Prune options.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PruneOptions {
    /// History older than this many days (default `history.prune_after_days`).
    pub history_older_than_days: Option<i64>,
    /// Finished schedules older than this many days (default `schedules.prune_after_days`).
    pub schedules_older_than_days: Option<i64>,
    /// Only count.
    pub dry_run: bool,
}

/// What a prune deleted (or would delete).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct PruneResult {
    /// History rows.
    pub history_deleted: u64,
    /// Schedule rows.
    pub schedules_deleted: u64,
}

/// What adopting every subject of a type did.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdoptionReport {
    /// How many records changed.
    pub adopted: u64,
    /// The subjects skipped because their tenant context was unavailable.
    pub skipped: Vec<ModelRef>,
}

/// Adopt every live subject of a type (`lifecycle:adopt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptAllRequest {
    /// The subject type's morph name.
    pub morph: String,
    /// The lifecycle column (the first one when `None`).
    pub lifecycle: Option<String>,
    /// Rows per chunk (at least 1).
    pub chunk: u64,
    /// Whether adopted states schedule their expiry.
    pub schedule_expiry: bool,
}

impl AdoptAllRequest {
    /// Every subject of `morph`, 500 per chunk, with expiries.
    pub fn new(morph: impl Into<String>) -> Self {
        Self {
            morph: morph.into(),
            lifecycle: None,
            chunk: 500,
            schedule_expiry: true,
        }
    }

    /// The lifecycle column.
    #[must_use]
    pub fn lifecycle(mut self, lifecycle: impl Into<String>) -> Self {
        self.lifecycle = Some(lifecycle.into());
        self
    }

    /// Rows per chunk.
    #[must_use]
    pub fn chunk(mut self, chunk: u64) -> Self {
        self.chunk = chunk;
        self
    }

    /// Adopt without scheduling expiries.
    #[must_use]
    pub fn without_expiry(mut self) -> Self {
        self.schedule_expiry = false;
        self
    }
}
