//! Lifecycle definitions: states, transitions and their rules, declared with builders.

mod compiled;
mod graph;
mod validator;

use std::future::Future;
use std::sync::Arc;

use enums_for_rust_laravel::{EnumValue, Helpers};
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

pub use compiled::{CompiledDefinition, Reversibility, StateDefinition, TransitionDefinition, TtlRule};
pub use graph::render as render_graph;
pub use validator::{Issue, ValidationReport};

use crate::context::{
    Authorize, ClosureAuthorize, ClosureGuard, ClosureHandler, ClosureHook, Guard, StateHook, StateHookContext,
    Subject, TransitionContext, TransitionHandler,
};
use crate::data::{FieldErrors, Payload};
use crate::enums::{IssueCode, RateLimitScope};
use crate::time::Interval;

/// A lifecycle definition, like the PHP `LifecycleDefinition` class: a unit struct with a
/// `define` method.
///
/// ```ignore
/// pub struct ListingLifecycle;
///
/// impl Definition for ListingLifecycle {
///     fn define(&self, lifecycle: &mut LifecycleBuilder) {
///         lifecycle.states(["draft", "active", "closed"]).initial("draft").terminal(["closed"]);
///         lifecycle.transition("publish").from(["draft"]).to("active");
///     }
/// }
/// ```
pub trait Definition: Send + Sync + 'static {
    /// The definition's name (the type's name by default): commands and graphs use it.
    fn name(&self) -> String {
        let full = std::any::type_name::<Self>();
        full.rsplit("::").next().unwrap_or(full).to_owned()
    }

    /// Declares the states and transitions.
    fn define(&self, lifecycle: &mut LifecycleBuilder);
}

/// An enum whose cases are a lifecycle's states (and the host column's type). Implement it for
/// an [`enums_for_rust_laravel::Helpers`] enum: `impl StateEnum for ListingStatus {}`.
pub trait StateEnum: Helpers + Send + Sync + 'static {}

/// Anything that names a state: text, an integer, or a [`StateEnum`] case.
pub trait IntoState {
    /// The state's key and, for an integer-valued state, its integer.
    fn into_state(self) -> StateValue;
}

/// A declared state value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StateValue {
    /// The key (the stored value as text).
    pub key: String,
    /// The integer, for integer-valued states (written as an integer).
    pub int: Option<i64>,
}

impl IntoState for &str {
    fn into_state(self) -> StateValue {
        StateValue {
            key: self.to_owned(),
            int: None,
        }
    }
}

impl IntoState for String {
    fn into_state(self) -> StateValue {
        StateValue { key: self, int: None }
    }
}

impl IntoState for &String {
    fn into_state(self) -> StateValue {
        StateValue {
            key: self.clone(),
            int: None,
        }
    }
}

impl IntoState for i64 {
    fn into_state(self) -> StateValue {
        StateValue {
            key: self.to_string(),
            int: Some(self),
        }
    }
}

impl<E: StateEnum> IntoState for E {
    fn into_state(self) -> StateValue {
        match self.value() {
            EnumValue::String(key) => StateValue { key, int: None },
            EnumValue::Int(int) => StateValue {
                key: int.to_string(),
                int: Some(int),
            },
        }
    }
}

pub(crate) type LabelFn = Arc<dyn Fn() -> String + Send + Sync>;
pub(crate) type SubjectInstantFn = Arc<dyn Fn(&Subject) -> Option<Timestamp> + Send + Sync>;
pub(crate) type QuotaMaxFn = Arc<dyn Fn(&Subject) -> i64 + Send + Sync>;
pub(crate) type ActorRuleFn = Arc<dyn Fn(&ModelRef, &Subject) -> bool + Send + Sync>;
pub(crate) type PayloadValidator = Arc<dyn Fn(&Payload) -> FieldErrors + Send + Sync>;

/// A declared state with an optional label provider.
#[derive(Clone)]
pub(crate) struct Declared {
    pub value: StateValue,
    pub label: Option<LabelFn>,
}

/// What a TTL resolves to.
pub enum Ttl {
    /// Expire this long after entry.
    After(Interval),
    /// Expire at this instant.
    At(Timestamp),
}

pub(crate) type TtlFn = Arc<dyn Fn(&Subject) -> Option<Ttl> + Send + Sync>;

/// The maximum of a quota.
#[derive(Clone)]
pub enum QuotaMax {
    /// A fixed maximum.
    Fixed(i64),
    /// Read from the subject.
    Dynamic(QuotaMaxFn),
}

/// A quota on entering a state.
#[derive(Clone)]
pub struct QuotaRule {
    /// The maximum.
    pub max: QuotaMax,
    /// The partition columns, sorted.
    pub scope: Vec<String>,
    /// The quota's name (≤ 64 characters).
    pub name: String,
}

/// A deadline: a subject column or a closure, plus an offset.
#[derive(Clone)]
pub struct DeadlineRule {
    /// The column, when it is one.
    pub attribute: Option<String>,
    pub(crate) resolver: Option<SubjectInstantFn>,
    /// The offset.
    pub offset: Option<Interval>,
}

/// A rate limit on a transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitRule {
    /// Attempts per window.
    pub max_attempts: u32,
    /// The window.
    pub decay: Interval,
    /// Whose attempts count.
    pub per: RateLimitScope,
}

/// Declares a lifecycle: states, the initial and terminal ones, transitions and global guards.
#[derive(Default)]
pub struct LifecycleBuilder {
    pub(crate) declared: Option<Vec<Declared>>,
    pub(crate) initial: Option<StateValue>,
    pub(crate) terminal: Vec<StateValue>,
    pub(crate) states: Vec<StateBuilder>,
    pub(crate) transitions: Vec<TransitionBuilder>,
    pub(crate) guards: Vec<Arc<dyn Guard>>,
    pub(crate) label: Option<String>,
    pub(crate) meta: Payload,
}

impl LifecycleBuilder {
    /// Declares the states, in order.
    pub fn states<S: IntoState>(&mut self, states: impl IntoIterator<Item = S>) -> &mut Self {
        self.declared = Some(
            states
                .into_iter()
                .map(|state| Declared {
                    value: state.into_state(),
                    label: None,
                })
                .collect(),
        );
        self
    }

    /// Declares every case of a [`StateEnum`] as a state, labelled by the enum.
    pub fn states_of<E: StateEnum>(&mut self) -> &mut Self {
        self.declared = Some(
            E::cases()
                .iter()
                .map(|case| {
                    let label_case = case.clone();
                    Declared {
                        value: case.clone().into_state(),
                        label: Some(Arc::new(move || label_case.label())),
                    }
                })
                .collect(),
        );
        self
    }

    /// The state a new subject starts in.
    pub fn initial(&mut self, state: impl IntoState) -> &mut Self {
        self.initial = Some(state.into_state());
        self
    }

    /// Final states: nothing leaves them.
    pub fn terminal<S: IntoState>(&mut self, states: impl IntoIterator<Item = S>) -> &mut Self {
        self.terminal.extend(states.into_iter().map(IntoState::into_state));
        self
    }

    /// The rules of one state.
    pub fn state(&mut self, state: impl IntoState) -> &mut StateBuilder {
        let value = state.into_state();
        let index = if let Some(index) = self.states.iter().position(|builder| builder.value.key == value.key) {
            index
        } else {
            self.states.push(StateBuilder::new(value));
            self.states.len() - 1
        };
        &mut self.states[index]
    }

    /// A transition.
    pub fn transition(&mut self, name: impl Into<String>) -> &mut TransitionBuilder {
        self.transitions.push(TransitionBuilder::new(name.into()));
        let last = self.transitions.len() - 1;
        &mut self.transitions[last]
    }

    /// A guard every transition must pass.
    pub fn guard(&mut self, guard: impl Guard + 'static) -> &mut Self {
        self.guards.push(Arc::new(guard));
        self
    }

    /// A closure guard every transition must pass (`false` denies with `guard_failed`).
    pub fn when(&mut self, check: impl Fn(&TransitionContext) -> bool + Send + Sync + 'static) -> &mut Self {
        self.guards.push(Arc::new(ClosureGuard {
            check: Arc::new(check),
            code: None,
            message: None,
        }));
        self
    }

    /// The lifecycle's label.
    pub fn label(&mut self, label: impl Into<String>) -> &mut Self {
        self.label = Some(label.into());
        self
    }

    /// Free-form meta.
    pub fn meta(&mut self, meta: Value) -> &mut Self {
        self.meta = match meta {
            Value::Object(map) => map,
            _ => Payload::new(),
        };
        self
    }
}

/// The rules of one state.
pub struct StateBuilder {
    pub(crate) value: StateValue,
    pub(crate) label: Option<LabelFn>,
    pub(crate) meta: Payload,
    pub(crate) ttl: Option<Interval>,
    pub(crate) ttl_resolver: Option<TtlFn>,
    pub(crate) expires_at_attribute: Option<String>,
    pub(crate) grace_declared: bool,
    pub(crate) grace: Option<Interval>,
    pub(crate) leads_declared: bool,
    pub(crate) leads: Vec<Interval>,
    pub(crate) declared_lead_count: usize,
    pub(crate) expires_via: Option<String>,
    pub(crate) min_dwell: Option<Interval>,
    pub(crate) sealed_after: Option<Interval>,
    pub(crate) quotas: Vec<QuotaRule>,
    pub(crate) stamps: Vec<String>,
    pub(crate) on_enter: Vec<Arc<dyn StateHook>>,
    pub(crate) on_exit: Vec<Arc<dyn StateHook>>,
    pub(crate) issues: Vec<Issue>,
}

impl StateBuilder {
    fn new(value: StateValue) -> Self {
        Self {
            value,
            label: None,
            meta: Payload::new(),
            ttl: None,
            ttl_resolver: None,
            expires_at_attribute: None,
            grace_declared: false,
            grace: None,
            leads_declared: false,
            leads: Vec::new(),
            declared_lead_count: 0,
            expires_via: None,
            min_dwell: None,
            sealed_after: None,
            quotas: Vec::new(),
            stamps: Vec::new(),
            on_enter: Vec::new(),
            on_exit: Vec::new(),
            issues: Vec::new(),
        }
    }

    fn path(&self) -> String {
        format!("state:{}", self.value.key)
    }

    fn duration(&mut self, value: &str, setting: &str) -> Option<Interval> {
        let parsed = Interval::parse(value).ok();
        if parsed.is_none() {
            self.issues.push(Issue::new(
                IssueCode::InvalidDuration,
                Some(self.path()),
                vec![("setting", setting.into()), ("value", value.into())],
            ));
        }
        parsed
    }

    fn column(&mut self, column: &str, setting: &str) -> Option<String> {
        if is_column(column) {
            return Some(column.to_owned());
        }
        self.issues.push(Issue::new(
            IssueCode::InvalidIdentifier,
            Some(self.path()),
            vec![("setting", setting.into()), ("value", column.into())],
        ));
        None
    }

    /// The state's label.
    pub fn label(&mut self, label: impl Into<String>) -> &mut Self {
        let label = label.into();
        self.label = Some(Arc::new(move || label.clone()));
        self
    }

    /// A label computed when rendered (in the current locale).
    pub fn label_with(&mut self, label: impl Fn() -> String + Send + Sync + 'static) -> &mut Self {
        self.label = Some(Arc::new(label));
        self
    }

    /// Free-form meta.
    pub fn meta(&mut self, meta: Value) -> &mut Self {
        self.meta = match meta {
            Value::Object(map) => map,
            _ => Payload::new(),
        };
        self
    }

    /// Expire this long after entry (`"30 days"`).
    pub fn ttl(&mut self, ttl: &str) -> &mut Self {
        self.ttl_resolver = None;
        self.ttl = self.duration(ttl, "ttl");
        self
    }

    /// Expire as the subject says (`None`: never).
    pub fn ttl_with(&mut self, ttl: impl Fn(&Subject) -> Option<Ttl> + Send + Sync + 'static) -> &mut Self {
        self.ttl = None;
        self.ttl_resolver = Some(Arc::new(ttl));
        self
    }

    /// Expire at the subject's `column` (followed when it changes).
    pub fn expires_at_attribute(&mut self, column: &str) -> &mut Self {
        self.expires_at_attribute = self.column(column, "expiresAtAttribute");
        self
    }

    /// Run the expiry this long after the state expired.
    pub fn grace(&mut self, grace: &str) -> &mut Self {
        self.grace_declared = true;
        self.grace = self.duration(grace, "grace");
        self
    }

    /// Fire `LifecycleExpiring` this long before the expiry (at most 16 leads).
    pub fn warn_before<'a>(&mut self, leads: impl IntoIterator<Item = &'a str>) -> &mut Self {
        let leads: Vec<&str> = leads.into_iter().collect();
        self.leads_declared = true;
        self.declared_lead_count = leads.len();
        self.leads = leads
            .into_iter()
            .filter_map(|lead| self.duration(lead, "warnBefore"))
            .collect();
        self
    }

    /// The system transition the expiry runs.
    pub fn expires_via(&mut self, transition: impl Into<String>) -> &mut Self {
        self.expires_via = Some(transition.into());
        self
    }

    /// Actors can't leave the state before this long.
    pub fn min_dwell(&mut self, dwell: &str) -> &mut Self {
        self.min_dwell = self.duration(dwell, "minDwell");
        self
    }

    /// The state can't be left after this long.
    pub fn sealed_after(&mut self, after: &str) -> &mut Self {
        self.sealed_after = self.duration(after, "sealedAfter");
        self
    }

    /// At most `max` subjects in this state per partition of `scope` columns.
    pub fn quota<'a>(&mut self, max: i64, scope: impl IntoIterator<Item = &'a str>) -> &mut Self {
        self.push_quota(QuotaMax::Fixed(max), scope, None)
    }

    /// A named quota.
    pub fn quota_named<'a>(&mut self, max: i64, scope: impl IntoIterator<Item = &'a str>, name: &str) -> &mut Self {
        self.push_quota(QuotaMax::Fixed(max), scope, Some(name))
    }

    /// A quota whose maximum the subject decides.
    pub fn quota_with<'a>(
        &mut self,
        max: impl Fn(&Subject) -> i64 + Send + Sync + 'static,
        scope: impl IntoIterator<Item = &'a str>,
    ) -> &mut Self {
        self.push_quota(QuotaMax::Dynamic(Arc::new(max)), scope, None)
    }

    fn push_quota<'a>(
        &mut self,
        max: QuotaMax,
        scope: impl IntoIterator<Item = &'a str>,
        name: Option<&str>,
    ) -> &mut Self {
        let mut columns: Vec<String> = scope
            .into_iter()
            .filter_map(|column| self.column(column, "quota"))
            .collect();
        columns.sort();
        let name = name.map_or_else(
            || default_quota_name(&format!("{}|{}", self.value.key, columns.join(","))),
            ToOwned::to_owned,
        );
        self.quotas.push(QuotaRule {
            max,
            scope: columns,
            name,
        });
        self
    }

    /// Columns set to now on entry.
    pub fn stamps<'a>(&mut self, columns: impl IntoIterator<Item = &'a str>) -> &mut Self {
        for column in columns {
            if let Some(column) = self.column(column, "stamps")
                && !self.stamps.contains(&column)
            {
                self.stamps.push(column);
            }
        }
        self
    }

    /// Runs when a transition enters this state: after the state write, the `on_exit` hooks of
    /// the state left and the handler, inside the transaction (never on a self-transition).
    pub fn on_enter(&mut self, hook: impl StateHook + 'static) -> &mut Self {
        self.on_enter.push(Arc::new(hook));
        self
    }

    /// A closure [`on_enter`](Self::on_enter) hook.
    pub fn on_enter_fn(
        &mut self,
        hook: impl Fn(&StateHookContext) -> laravel::Result<()> + Send + Sync + 'static,
    ) -> &mut Self {
        self.on_enter.push(Arc::new(ClosureHook(hook)));
        self
    }

    /// Runs when a transition leaves this state: as in PHP, after the state column is already
    /// written (the hook's subject holds the new state), before the handler and the `on_enter`
    /// hooks, inside the transaction (never on a self-transition). An error rolls it all back.
    pub fn on_exit(&mut self, hook: impl StateHook + 'static) -> &mut Self {
        self.on_exit.push(Arc::new(hook));
        self
    }

    /// A closure [`on_exit`](Self::on_exit) hook.
    pub fn on_exit_fn(
        &mut self,
        hook: impl Fn(&StateHookContext) -> laravel::Result<()> + Send + Sync + 'static,
    ) -> &mut Self {
        self.on_exit.push(Arc::new(ClosureHook(hook)));
        self
    }

    pub(crate) const fn has_ttl(&self) -> bool {
        self.ttl.is_some() || self.ttl_resolver.is_some() || self.expires_at_attribute.is_some()
    }
}

// The PHP twin's transition flags, one to one.
#[allow(clippy::struct_excessive_bools)]
/// A transition and its rules.
pub struct TransitionBuilder {
    pub(crate) name: String,
    pub(crate) from: Vec<StateValue>,
    pub(crate) wildcard: bool,
    pub(crate) except: Vec<StateValue>,
    pub(crate) to: Option<StateValue>,
    pub(crate) label: Option<String>,
    pub(crate) meta: Payload,
    pub(crate) allow_self: bool,
    pub(crate) system_only: bool,
    pub(crate) allow_system: bool,
    pub(crate) requires_actor: bool,
    pub(crate) actor_types: Vec<String>,
    pub(crate) actor_rule: Option<ActorRuleFn>,
    pub(crate) authorize: Option<Arc<dyn Authorize>>,
    pub(crate) requires_reason: bool,
    pub(crate) reason_min_length: usize,
    pub(crate) payload_fields: Vec<String>,
    pub(crate) payload_validator: Option<PayloadValidator>,
    pub(crate) required_fields: Vec<String>,
    pub(crate) sensitive: Vec<String>,
    pub(crate) guards: Vec<Arc<dyn Guard>>,
    pub(crate) not_before: Option<DeadlineRule>,
    pub(crate) not_after: Option<DeadlineRule>,
    pub(crate) max_occurrences: Option<i64>,
    pub(crate) cooldown: Option<Interval>,
    pub(crate) rate_limits: Vec<RateLimitRule>,
    pub(crate) ignores_freeze: bool,
    pub(crate) ignores_seal: bool,
    pub(crate) ignores_min_dwell: bool,
    pub(crate) handler: Option<Arc<dyn TransitionHandler>>,
    pub(crate) irreversible: bool,
    pub(crate) rollback_window: Option<Interval>,
    pub(crate) without_compensation: bool,
    pub(crate) rollback_authorize: Option<Arc<dyn Authorize>>,
    pub(crate) rollback_guards: Vec<Arc<dyn Guard>>,
    pub(crate) snapshots: Vec<String>,
    pub(crate) issues: Vec<Issue>,
}

impl TransitionBuilder {
    fn new(name: String) -> Self {
        Self {
            name,
            from: Vec::new(),
            wildcard: false,
            except: Vec::new(),
            to: None,
            label: None,
            meta: Payload::new(),
            allow_self: false,
            system_only: false,
            allow_system: false,
            requires_actor: false,
            actor_types: Vec::new(),
            actor_rule: None,
            authorize: None,
            requires_reason: false,
            reason_min_length: 1,
            payload_fields: Vec::new(),
            payload_validator: None,
            required_fields: Vec::new(),
            sensitive: Vec::new(),
            guards: Vec::new(),
            not_before: None,
            not_after: None,
            max_occurrences: None,
            cooldown: None,
            rate_limits: Vec::new(),
            ignores_freeze: false,
            ignores_seal: false,
            ignores_min_dwell: false,
            handler: None,
            irreversible: false,
            rollback_window: None,
            without_compensation: false,
            rollback_authorize: None,
            rollback_guards: Vec::new(),
            snapshots: Vec::new(),
            issues: Vec::new(),
        }
    }

    fn path(&self) -> String {
        format!("transition:{}", self.name)
    }

    fn duration(&mut self, value: &str, setting: &str) -> Option<Interval> {
        let parsed = Interval::parse(value).ok();
        if parsed.is_none() {
            self.invalid_duration(value, setting);
        }
        parsed
    }

    fn invalid_duration(&mut self, value: &str, setting: &str) {
        self.issues.push(Issue::new(
            IssueCode::InvalidDuration,
            Some(self.path()),
            vec![("setting", setting.into()), ("value", value.into())],
        ));
    }

    fn invalid_identifier(&mut self, setting: &str, value: &str) {
        self.issues.push(Issue::new(
            IssueCode::InvalidIdentifier,
            Some(self.path()),
            vec![("setting", setting.into()), ("value", value.into())],
        ));
    }

    /// Source states; `"*"` is every non-terminal state (but the target unless `allow_self`).
    pub fn from<S: IntoState>(&mut self, states: impl IntoIterator<Item = S>) -> &mut Self {
        for state in states {
            let state = state.into_state();
            if state.key == "*" && state.int.is_none() {
                self.wildcard = true;
            } else {
                self.from.push(state);
            }
        }
        self
    }

    /// Every non-terminal state but these.
    pub fn from_any_except<S: IntoState>(&mut self, states: impl IntoIterator<Item = S>) -> &mut Self {
        self.wildcard = true;
        self.except.extend(states.into_iter().map(IntoState::into_state));
        self
    }

    /// The target state.
    pub fn to(&mut self, state: impl IntoState) -> &mut Self {
        self.to = Some(state.into_state());
        self
    }

    /// The label.
    pub fn label(&mut self, label: impl Into<String>) -> &mut Self {
        self.label = Some(label.into());
        self
    }

    /// Free-form meta.
    pub fn meta(&mut self, meta: Value) -> &mut Self {
        self.meta = match meta {
            Value::Object(map) => map,
            _ => Payload::new(),
        };
        self
    }

    /// The target may also be a source.
    pub const fn allow_self(&mut self) -> &mut Self {
        self.allow_self = true;
        self
    }

    /// Only the system may perform it.
    pub const fn system_only(&mut self) -> &mut Self {
        self.system_only = true;
        self
    }

    /// The system may perform it too.
    pub const fn allow_system(&mut self) -> &mut Self {
        self.allow_system = true;
        self
    }

    /// An actor is required.
    pub const fn requires_actor(&mut self) -> &mut Self {
        self.requires_actor = true;
        self
    }

    /// Only actors of these morph types.
    pub fn actors<'a>(&mut self, types: impl IntoIterator<Item = &'a str>) -> &mut Self {
        self.actor_types.extend(types.into_iter().map(ToOwned::to_owned));
        self
    }

    /// Only actors the closure accepts.
    pub fn actor(&mut self, rule: impl Fn(&ModelRef, &Subject) -> bool + Send + Sync + 'static) -> &mut Self {
        self.actor_rule = Some(Arc::new(rule));
        self
    }

    /// Only actors the closure authorizes (PHP `ability()`): denies with `unauthorized`.
    pub fn authorize<F, Fut>(&mut self, check: F) -> &mut Self
    where
        F: Fn(TransitionContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        self.authorize = Some(Arc::new(ClosureAuthorize(check)));
        self
    }

    /// Only actors an [`Authorize`] implementation allows.
    pub fn authorize_with(&mut self, check: impl Authorize + 'static) -> &mut Self {
        self.authorize = Some(Arc::new(check));
        self
    }

    /// A reason is required (at least one character).
    pub fn requires_reason(&mut self) -> &mut Self {
        self.requires_reason_min(1)
    }

    /// A reason of at least `min_length` characters is required.
    pub fn requires_reason_min(&mut self, min_length: usize) -> &mut Self {
        self.requires_reason = true;
        self.reason_min_length = min_length.max(1);
        self
    }

    /// The payload fields it accepts (PHP: the keys of `rules()`).
    pub fn payload_fields<'a>(&mut self, fields: impl IntoIterator<Item = &'a str>) -> &mut Self {
        for field in fields {
            let field = field.split('.').next().unwrap_or(field).to_owned();
            if !self.payload_fields.contains(&field) {
                self.payload_fields.push(field);
            }
        }
        self
    }

    /// Payload fields that must be present (refused when scheduled as sensitive).
    pub fn required_fields<'a>(&mut self, fields: impl IntoIterator<Item = &'a str>) -> &mut Self {
        let fields: Vec<&str> = fields.into_iter().collect();
        self.payload_fields(fields.iter().copied());
        self.required_fields.extend(fields.into_iter().map(ToOwned::to_owned));
        self
    }

    /// Validates the payload: an empty map passes, field errors deny with `invalid_payload`.
    pub fn validate_payload(
        &mut self,
        validate: impl Fn(&Payload) -> FieldErrors + Send + Sync + 'static,
    ) -> &mut Self {
        self.payload_validator = Some(Arc::new(validate));
        self
    }

    /// Payload keys never stored in the history.
    pub fn sensitive<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) -> &mut Self {
        self.sensitive.extend(keys.into_iter().map(ToOwned::to_owned));
        self
    }

    /// A closure guard: `false` denies with `guard_failed`.
    pub fn when(&mut self, check: impl Fn(&TransitionContext) -> bool + Send + Sync + 'static) -> &mut Self {
        self.guards.push(Arc::new(ClosureGuard {
            check: Arc::new(check),
            code: None,
            message: None,
        }));
        self
    }

    /// A closure guard denying with `code` and an optional message.
    pub fn when_with(
        &mut self,
        check: impl Fn(&TransitionContext) -> bool + Send + Sync + 'static,
        code: &str,
        message: Option<&str>,
    ) -> &mut Self {
        self.guards.push(Arc::new(ClosureGuard {
            check: Arc::new(check),
            code: Some(code.to_owned()),
            message: message.map(ToOwned::to_owned),
        }));
        self
    }

    /// A [`Guard`].
    pub fn guard(&mut self, guard: impl Guard + 'static) -> &mut Self {
        self.guards.push(Arc::new(guard));
        self
    }

    fn deadline_column(&mut self, column: &str, offset: Option<&str>, setting: &str) -> Option<DeadlineRule> {
        if !is_column(column) {
            self.invalid_identifier(setting, column);
            return None;
        }
        let offset = self.offset(offset, setting).ok()?;
        Some(DeadlineRule {
            attribute: Some(column.to_owned()),
            resolver: None,
            offset,
        })
    }

    /// The offset, or `Err` (recorded as an issue) when it isn't one.
    fn offset(&mut self, offset: Option<&str>, setting: &str) -> Result<Option<Interval>, ()> {
        let Some(text) = offset else {
            return Ok(None);
        };
        Interval::parse_offset(text)
            .map(Some)
            .map_err(|_| self.invalid_duration(text, setting))
    }

    /// Not before the subject's `column` (+ an offset such as `"-1 day"`).
    pub fn not_before(&mut self, column: &str, offset: Option<&str>) -> &mut Self {
        self.not_before = self.deadline_column(column, offset, "notBefore");
        self
    }

    /// Not before the instant the closure reads from the subject.
    pub fn not_before_with(
        &mut self,
        instant: impl Fn(&Subject) -> Option<Timestamp> + Send + Sync + 'static,
        offset: Option<&str>,
    ) -> &mut Self {
        self.not_before = self.offset(offset, "notBefore").ok().map(|offset| DeadlineRule {
            attribute: None,
            resolver: Some(Arc::new(instant)),
            offset,
        });
        self
    }

    /// Not after the subject's `column` (+ an offset).
    pub fn not_after(&mut self, column: &str, offset: Option<&str>) -> &mut Self {
        self.not_after = self.deadline_column(column, offset, "notAfter");
        self
    }

    /// Not after the instant the closure reads from the subject.
    pub fn not_after_with(
        &mut self,
        instant: impl Fn(&Subject) -> Option<Timestamp> + Send + Sync + 'static,
        offset: Option<&str>,
    ) -> &mut Self {
        self.not_after = self.offset(offset, "notAfter").ok().map(|offset| DeadlineRule {
            attribute: None,
            resolver: Some(Arc::new(instant)),
            offset,
        });
        self
    }

    /// At most `max` times per subject.
    pub fn max_occurrences(&mut self, max: i64) -> &mut Self {
        self.max_occurrences = Some(max);
        if max < 1 {
            self.issues.push(Issue::new(
                IssueCode::InvalidMaxOccurrences,
                Some(self.path()),
                vec![("value", max.into())],
            ));
        }
        self
    }

    /// Not again within this long (actors only).
    pub fn cooldown(&mut self, cooldown: &str) -> &mut Self {
        self.cooldown = self.duration(cooldown, "cooldown");
        self
    }

    /// At most `max_attempts` per `decay` window (actors only).
    pub fn rate_limit(&mut self, max_attempts: i64, decay: &str, per: RateLimitScope) -> &mut Self {
        let interval = self.duration(decay, "rateLimit");
        let Ok(max_attempts) = u32::try_from(max_attempts) else {
            self.issues.push(Issue::new(
                IssueCode::InvalidRateLimit,
                Some(self.path()),
                vec![("value", max_attempts.into())],
            ));
            return self;
        };
        if max_attempts < 1 {
            self.issues.push(Issue::new(
                IssueCode::InvalidRateLimit,
                Some(self.path()),
                vec![("value", 0.into())],
            ));
            return self;
        }
        if let Some(decay) = interval {
            self.rate_limits.push(RateLimitRule {
                max_attempts,
                decay,
                per,
            });
        }
        self
    }

    /// Runs while the subject is frozen.
    pub const fn ignores_freeze(&mut self) -> &mut Self {
        self.ignores_freeze = true;
        self
    }

    /// Runs from a sealed state.
    pub const fn ignores_seal(&mut self) -> &mut Self {
        self.ignores_seal = true;
        self
    }

    /// Runs before the minimum dwell.
    pub const fn ignores_min_dwell(&mut self) -> &mut Self {
        self.ignores_min_dwell = true;
        self
    }

    /// Side effects inside the transaction.
    pub fn handled_by(&mut self, handler: impl TransitionHandler + 'static) -> &mut Self {
        self.handler = Some(Arc::new(handler));
        self
    }

    /// A closure handler (not compensable: mark the transition `irreversible()` or
    /// `reversible_without_compensation()`).
    pub fn handled_by_fn(
        &mut self,
        handler: impl Fn(&TransitionContext) -> laravel::Result<()> + Send + Sync + 'static,
    ) -> &mut Self {
        self.handler = Some(Arc::new(ClosureHandler(handler)));
        self
    }

    /// Can't be rolled back.
    pub const fn irreversible(&mut self) -> &mut Self {
        self.irreversible = true;
        self
    }

    /// Can be rolled back (the default).
    pub fn reversible(&mut self) -> &mut Self {
        self.irreversible = false;
        self.without_compensation = false;
        self.rollback_window = None;
        self
    }

    /// Can be rolled back within this long.
    pub fn reversible_within(&mut self, within: &str) -> &mut Self {
        self.irreversible = false;
        self.rollback_window = self.duration(within, "reversible");
        self
    }

    /// Can be rolled back though its handler can't compensate.
    pub const fn reversible_without_compensation(&mut self) -> &mut Self {
        self.irreversible = false;
        self.without_compensation = true;
        self
    }

    /// Who may roll it back (PHP `rollbackRequires()`).
    pub fn rollback_authorize<F, Fut>(&mut self, check: F) -> &mut Self
    where
        F: Fn(TransitionContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        self.rollback_authorize = Some(Arc::new(ClosureAuthorize(check)));
        self
    }

    /// A guard a rollback must pass.
    pub fn rollback_guard(&mut self, guard: impl Guard + 'static) -> &mut Self {
        self.rollback_guards.push(Arc::new(guard));
        self
    }

    /// Subject columns stored before/after, restored by a rollback, checked for conflicts.
    pub fn snapshots<'a>(&mut self, columns: impl IntoIterator<Item = &'a str>) -> &mut Self {
        for column in columns {
            if !is_column(column) {
                self.invalid_identifier("snapshots", column);
                continue;
            }
            if !self.snapshots.iter().any(|known| known == column) {
                self.snapshots.push(column.to_owned());
            }
        }
        self
    }

    pub(crate) fn has_actor_rules(&self) -> bool {
        self.requires_actor || !self.actor_types.is_empty() || self.actor_rule.is_some() || self.authorize.is_some()
    }

    pub(crate) fn compensates(&self) -> bool {
        self.handler.as_ref().is_some_and(|handler| handler.compensates())
    }
}

/// A transition name: 1–64 of `[A-Za-z0-9_.:-]`, starting alphanumeric.
#[must_use]
pub fn is_transition_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 64
        && chars.next().is_some_and(|first| first.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

/// A column name: 1–64 of `[A-Za-z0-9_]`, not starting with a digit.
#[must_use]
pub fn is_column(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 64
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A state key: 1–64 characters.
#[must_use]
pub fn is_state_key(key: &str) -> bool {
    !key.is_empty() && key.chars().count() <= 64
}

fn default_quota_name(name: &str) -> String {
    if name.chars().count() <= 64 {
        return name.to_owned();
    }
    let head: String = name.chars().take(55).collect();
    format!("{head}~{:08x}", crc32(name.as_bytes()))
}

/// CRC-32 (IEEE), as PHP's `crc32()`.
pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_php() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn long_quota_names_are_truncated_with_a_checksum() {
        let long = format!("active|{}", "c".repeat(80));
        let name = default_quota_name(&long);
        assert_eq!(name.chars().count(), 64);
        assert!(name.starts_with("active|"));
        assert_eq!(&name[55..56], "~");
        assert_eq!(default_quota_name("active|user_id"), "active|user_id");
    }

    #[test]
    fn identifiers() {
        assert!(is_transition_name("publish") && is_transition_name("a.b:c-d_e"));
        assert!(!is_transition_name("@expiry") && !is_transition_name("") && !is_transition_name(&"a".repeat(65)));
        assert!(is_column("user_id") && is_column("_x") && !is_column("1x") && !is_column("a-b"));
        assert!(is_state_key("draft") && !is_state_key(""));
    }
}
