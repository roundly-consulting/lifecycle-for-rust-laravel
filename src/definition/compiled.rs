//! A validated, compiled definition: what the engine runs on.

use std::fmt;
use std::sync::Arc;

use package_toolkit_for_rust_laravel::translation;

use super::validator::{self, ValidationReport};
use super::{
    ActorRuleFn, DeadlineRule, Declared, LabelFn, LifecycleBuilder, PayloadValidator, QuotaRule, RateLimitRule,
    StateValue, TransitionBuilder, TtlFn,
};
use crate::context::{Authorize, Guard, StateHook, TransitionHandler};
use crate::data::Payload;
use crate::error::LifecycleError;
use crate::time::Interval;

/// A state's expiry rule.
#[derive(Clone)]
pub struct TtlRule {
    /// A fixed TTL.
    pub interval: Option<Interval>,
    pub(crate) resolver: Option<TtlFn>,
    /// The subject column holding the expiry.
    pub attribute: Option<String>,
    /// How long after the expiry the transition runs.
    pub grace: Option<Interval>,
    /// Warning leads, longest first.
    pub leads: Vec<Interval>,
    /// The expiry transition.
    pub expires_via: String,
}

/// One compiled state.
#[derive(Clone)]
pub struct StateDefinition {
    /// The key.
    pub key: String,
    /// The integer value, for integer-valued states.
    pub int: Option<i64>,
    pub(crate) label: Option<LabelFn>,
    /// Free-form meta.
    pub meta: Payload,
    /// The initial state.
    pub initial: bool,
    /// A final state.
    pub terminal: bool,
    /// The expiry rule.
    pub ttl: Option<TtlRule>,
    /// Quotas on entering it.
    pub quotas: Vec<QuotaRule>,
    /// The minimum dwell.
    pub min_dwell: Option<Interval>,
    /// Sealed after this long.
    pub sealed_after: Option<Interval>,
    /// Columns stamped on entry.
    pub stamps: Vec<String>,
    pub(crate) on_enter: Vec<Arc<dyn StateHook>>,
    pub(crate) on_exit: Vec<Arc<dyn StateHook>>,
}

impl StateDefinition {
    /// The label: the declared one, the enum's, or the key's headline (translated when the
    /// application has a line for it).
    #[must_use]
    pub fn label(&self) -> String {
        if let Some(label) = &self.label {
            return label();
        }
        headline_label(&self.key)
    }
}

impl fmt::Debug for StateDefinition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StateDefinition")
            .field("key", &self.key)
            .field("terminal", &self.terminal)
            .finish_non_exhaustive()
    }
}

pub(crate) fn headline_label(key: &str) -> String {
    let headline = enums_for_rust_laravel::headline(key);
    if translation::has(&headline) {
        translation::trans(&headline)
    } else {
        headline
    }
}

/// How a transition may be rolled back.
#[derive(Clone, Default)]
pub struct Reversibility {
    /// Never.
    pub irreversible: bool,
    /// Only within this long.
    pub window: Option<Interval>,
    /// Even though its handler can't compensate.
    pub without_compensation: bool,
    /// Its handler compensates (or it has none).
    pub compensable: bool,
    pub(crate) authorize: Option<Arc<dyn Authorize>>,
    pub(crate) guards: Vec<Arc<dyn Guard>>,
}

impl Reversibility {
    /// Can be rolled back.
    #[must_use]
    pub const fn is_reversible(&self) -> bool {
        !self.irreversible && (self.compensable || self.without_compensation)
    }

    pub(crate) fn has_actor_rules(&self) -> bool {
        self.authorize.is_some() || !self.guards.is_empty()
    }
}

// The PHP twin's transition flags, one to one.
#[allow(clippy::struct_excessive_bools)]
/// One compiled transition.
#[derive(Clone)]
pub struct TransitionDefinition {
    /// The name.
    pub name: String,
    /// The source states, in declaration order.
    pub from: Vec<String>,
    /// The target.
    pub to: String,
    /// The declared label.
    pub declared_label: Option<String>,
    /// Free-form meta.
    pub meta: Payload,
    /// The target may be a source.
    pub allow_self: bool,
    /// Only the system.
    pub system_only: bool,
    /// The system too.
    pub allow_system: bool,
    /// An actor is required.
    pub requires_actor: bool,
    /// Allowed actor morph types.
    pub actor_types: Vec<String>,
    pub(crate) actor_rule: Option<ActorRuleFn>,
    pub(crate) authorize: Option<Arc<dyn Authorize>>,
    /// A reason is required.
    pub requires_reason: bool,
    /// Its minimum length.
    pub reason_min_length: usize,
    /// The payload fields.
    pub payload_fields: Vec<String>,
    pub(crate) payload_validator: Option<PayloadValidator>,
    /// Required payload fields.
    pub required_fields: Vec<String>,
    /// Never stored.
    pub sensitive: Vec<String>,
    pub(crate) guards: Vec<Arc<dyn Guard>>,
    /// Not before.
    pub not_before: Option<DeadlineRule>,
    /// Not after.
    pub not_after: Option<DeadlineRule>,
    /// At most this many times.
    pub max_occurrences: Option<i64>,
    /// Cooldown.
    pub cooldown: Option<Interval>,
    /// Rate limits.
    pub rate_limits: Vec<RateLimitRule>,
    /// Runs while frozen.
    pub ignores_freeze: bool,
    /// Runs from a sealed state.
    pub ignores_seal: bool,
    /// Runs before the dwell.
    pub ignores_min_dwell: bool,
    pub(crate) handler: Option<Arc<dyn TransitionHandler>>,
    /// Rollback rules.
    pub reversibility: Reversibility,
    /// Snapshotted columns.
    pub snapshots: Vec<String>,
}

impl TransitionDefinition {
    /// The label: the declared one, or the name's headline.
    #[must_use]
    pub fn label(&self) -> String {
        self.declared_label
            .clone()
            .unwrap_or_else(|| headline_label(&self.name))
    }

    /// Has actor rules.
    #[must_use]
    pub fn has_actor_rules(&self) -> bool {
        self.requires_actor || !self.actor_types.is_empty() || self.actor_rule.is_some() || self.authorize.is_some()
    }

    /// The system may perform it.
    #[must_use]
    pub const fn allows_system(&self) -> bool {
        self.system_only || self.allow_system
    }

    /// Leaves `state`.
    #[must_use]
    pub fn leaves_from(&self, state: &str) -> bool {
        self.from.iter().any(|from| from == state)
    }

    /// Has a handler.
    #[must_use]
    pub fn has_handler(&self) -> bool {
        self.handler.is_some()
    }
}

impl fmt::Debug for TransitionDefinition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TransitionDefinition")
            .field("name", &self.name)
            .field("from", &self.from)
            .field("to", &self.to)
            .finish_non_exhaustive()
    }
}

/// A compiled lifecycle.
#[derive(Clone)]
pub struct CompiledDefinition {
    /// The definition's name (`ListingLifecycle`).
    pub name: String,
    /// The states, in declaration order.
    pub states: Vec<StateDefinition>,
    /// The initial state.
    pub initial: String,
    /// The transitions, in declaration order.
    pub transitions: Vec<TransitionDefinition>,
    pub(crate) guards: Vec<Arc<dyn Guard>>,
    /// The label.
    pub label: Option<String>,
    /// Free-form meta.
    pub meta: Payload,
    /// The validation report it compiled with (its warnings).
    pub report: ValidationReport,
}

impl fmt::Debug for CompiledDefinition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompiledDefinition")
            .field("name", &self.name)
            .field("states", &self.states)
            .field("transitions", &self.transitions)
            .finish_non_exhaustive()
    }
}

impl CompiledDefinition {
    /// Validates and compiles a builder.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::InvalidDefinition`] with every issue when the definition has errors.
    pub fn compile(name: &str, builder: &LifecycleBuilder) -> Result<Self, LifecycleError> {
        let report = validator::validate(name, builder);
        if !report.is_valid() {
            return Err(LifecycleError::InvalidDefinition {
                definition: name.to_owned(),
                report: Box::new(report),
            });
        }
        let mut compiled = Self::build(name, builder);
        compiled.report = report;
        Ok(compiled)
    }

    /// Validates a builder.
    #[must_use]
    pub fn validate(name: &str, builder: &LifecycleBuilder) -> ValidationReport {
        validator::validate(name, builder)
    }

    fn build(name: &str, builder: &LifecycleBuilder) -> Self {
        let declared = builder.declared.clone().unwrap_or_default();
        let terminal = terminal_keys(builder, &declared);
        let initial = builder
            .initial
            .as_ref()
            .and_then(|state| resolve(&declared, state))
            .unwrap_or_default();
        let states = declared
            .iter()
            .map(|state| {
                let key = state.value.key.clone();
                let builder_state = builder.states.iter().find(|candidate| candidate.value.key == key);
                StateDefinition {
                    int: state.value.int,
                    label: builder_state
                        .and_then(|candidate| candidate.label.clone())
                        .or_else(|| state.label.clone()),
                    meta: builder_state.map_or_default(|candidate| candidate.meta.clone()),
                    initial: key == initial,
                    terminal: terminal.contains(&key),
                    ttl: builder_state
                        .filter(|candidate| candidate.has_ttl())
                        .map(|candidate| TtlRule {
                            interval: candidate.ttl,
                            resolver: candidate.ttl_resolver.clone(),
                            attribute: candidate.expires_at_attribute.clone(),
                            grace: candidate.grace,
                            leads: sort_leads(candidate.leads.clone()),
                            expires_via: candidate.expires_via.clone().unwrap_or_default(),
                        }),
                    quotas: builder_state.map_or_default(|candidate| candidate.quotas.clone()),
                    min_dwell: builder_state.and_then(|candidate| candidate.min_dwell),
                    sealed_after: builder_state.and_then(|candidate| candidate.sealed_after),
                    stamps: builder_state.map_or_default(|candidate| candidate.stamps.clone()),
                    on_enter: builder_state.map_or_default(|candidate| candidate.on_enter.clone()),
                    on_exit: builder_state.map_or_default(|candidate| candidate.on_exit.clone()),
                    key,
                }
            })
            .collect();
        let transitions = builder
            .transitions
            .iter()
            .map(|transition| TransitionDefinition {
                name: transition.name.clone(),
                from: sources(transition, &declared, &terminal),
                to: transition
                    .to
                    .as_ref()
                    .and_then(|to| resolve(&declared, to))
                    .unwrap_or_default(),
                declared_label: transition.label.clone(),
                meta: transition.meta.clone(),
                allow_self: transition.allow_self,
                system_only: transition.system_only,
                allow_system: transition.allow_system,
                requires_actor: transition.requires_actor,
                actor_types: transition.actor_types.clone(),
                actor_rule: transition.actor_rule.clone(),
                authorize: transition.authorize.clone(),
                requires_reason: transition.requires_reason,
                reason_min_length: transition.reason_min_length,
                payload_fields: transition.payload_fields.clone(),
                payload_validator: transition.payload_validator.clone(),
                required_fields: transition.required_fields.clone(),
                sensitive: transition.sensitive.clone(),
                guards: transition.guards.clone(),
                not_before: transition.not_before.clone(),
                not_after: transition.not_after.clone(),
                max_occurrences: transition.max_occurrences,
                cooldown: transition.cooldown,
                rate_limits: transition.rate_limits.clone(),
                ignores_freeze: transition.ignores_freeze,
                ignores_seal: transition.ignores_seal,
                ignores_min_dwell: transition.ignores_min_dwell,
                handler: transition.handler.clone(),
                reversibility: Reversibility {
                    irreversible: transition.irreversible,
                    window: transition.rollback_window,
                    without_compensation: transition.without_compensation,
                    compensable: transition.handler.is_none() || transition.compensates(),
                    authorize: transition.rollback_authorize.clone(),
                    guards: transition.rollback_guards.clone(),
                },
                snapshots: transition.snapshots.clone(),
            })
            .collect();
        Self {
            name: name.to_owned(),
            states,
            initial,
            transitions,
            guards: builder.guards.clone(),
            label: builder.label.clone(),
            meta: builder.meta.clone(),
            report: ValidationReport {
                definition: name.to_owned(),
                issues: Vec::new(),
            },
        }
    }

    /// Whether `key` is a declared state.
    #[must_use]
    pub fn has_state(&self, key: &str) -> bool {
        self.states.iter().any(|state| state.key == key)
    }

    /// The state `key`.
    ///
    /// # Errors
    ///
    /// [`LifecycleError::UnknownState`] for an undeclared state.
    pub fn state(&self, key: &str) -> Result<&StateDefinition, LifecycleError> {
        self.states
            .iter()
            .find(|state| state.key == key)
            .ok_or_else(|| LifecycleError::UnknownState {
                state: key.to_owned(),
                definition: self.name.clone(),
            })
    }

    /// Whether `key` is final.
    #[must_use]
    pub fn is_terminal(&self, key: &str) -> bool {
        self.state(key).is_ok_and(|state| state.terminal)
    }

    /// The label of `key` (the key itself when undeclared).
    #[must_use]
    pub fn state_label(&self, key: &str) -> String {
        self.state(key).map_or_else(|_| key.to_owned(), StateDefinition::label)
    }

    /// The transition `name`.
    #[must_use]
    pub fn transition(&self, name: &str) -> Option<&TransitionDefinition> {
        self.transitions.iter().find(|transition| transition.name == name)
    }

    /// The transitions leaving `state`, in declaration order.
    #[must_use]
    pub fn transitions_from(&self, state: &str) -> Vec<&TransitionDefinition> {
        self.transitions
            .iter()
            .filter(|transition| transition.leaves_from(state))
            .collect()
    }

    /// The transitions from `from` to `to`.
    #[must_use]
    pub fn transitions_between(&self, from: &str, to: &str) -> Vec<&TransitionDefinition> {
        self.transitions_from(from)
            .into_iter()
            .filter(|transition| transition.to == to)
            .collect()
    }

    /// Any state has quotas.
    #[must_use]
    pub fn has_quotas(&self) -> bool {
        self.states.iter().any(|state| !state.quotas.is_empty())
    }

    /// States with a TTL.
    #[must_use]
    pub fn expiring_states(&self) -> Vec<&StateDefinition> {
        self.states.iter().filter(|state| state.ttl.is_some()).collect()
    }

    /// The integer of `key` when states are integer-valued.
    #[must_use]
    pub fn int_of(&self, key: &str) -> Option<i64> {
        self.state(key).ok().and_then(|state| state.int)
    }
}

pub(crate) fn resolve(declared: &[Declared], state: &StateValue) -> Option<String> {
    declared
        .iter()
        .find(|candidate| candidate.value.key == state.key)
        .map(|candidate| candidate.value.key.clone())
}

pub(crate) fn terminal_keys(builder: &LifecycleBuilder, declared: &[Declared]) -> Vec<String> {
    let mut keys = Vec::new();
    for state in &builder.terminal {
        if let Some(key) = resolve(declared, state)
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }
    keys
}

/// The compiled sources: the wildcard (every non-terminal state but the excepted ones and the
/// target unless `allow_self`) plus the explicit non-terminal sources, in declaration order.
pub(crate) fn sources(transition: &TransitionBuilder, declared: &[Declared], terminal: &[String]) -> Vec<String> {
    let to = transition.to.as_ref().and_then(|to| resolve(declared, to));
    let mut sources: Vec<String> = Vec::new();
    if transition.wildcard {
        let except: Vec<Option<String>> = transition.except.iter().map(|state| resolve(declared, state)).collect();
        for state in declared {
            let key = &state.value.key;
            if terminal.contains(key) || except.iter().any(|excepted| excepted.as_ref() == Some(key)) {
                continue;
            }
            if to.as_ref() == Some(key) && !transition.allow_self {
                continue;
            }
            sources.push(key.clone());
        }
    }
    for state in &transition.from {
        if let Some(key) = resolve(declared, state)
            && !sources.contains(&key)
            && !terminal.contains(&key)
        {
            sources.push(key);
        }
    }
    declared
        .iter()
        .map(|state| state.value.key.clone())
        .filter(|key| sources.contains(key))
        .collect()
}

pub(crate) fn sort_leads(mut leads: Vec<Interval>) -> Vec<Interval> {
    leads.sort_by_key(|lead| std::cmp::Reverse(lead.lead_seconds()));
    leads
}
