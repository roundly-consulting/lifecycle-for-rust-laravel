//! Definition validation: every error and warning, never panicking on a bad definition.

use std::collections::{HashMap, HashSet, VecDeque};

use package_toolkit_for_rust_laravel::translation;
use serde_json::Value;

use super::compiled::{resolve, sources, terminal_keys};
use super::{Declared, LifecycleBuilder, QuotaMax, StateBuilder, TransitionBuilder, is_state_key, is_transition_name};
use crate::NAMESPACE;
use crate::data::text;
use crate::enums::{IssueCode, IssueSeverity};

/// One definition problem.
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    /// The code.
    pub code: IssueCode,
    /// Where (`state:active`, `transition:publish`, `initial`, …).
    pub path: Option<String>,
    /// The message parameters.
    pub params: Vec<(String, Value)>,
}

impl Issue {
    pub(crate) fn new(code: IssueCode, path: Option<String>, params: Vec<(&str, Value)>) -> Self {
        Self {
            code,
            path,
            params: params.into_iter().map(|(key, value)| (key.to_owned(), value)).collect(),
        }
    }

    /// Error or warning.
    #[must_use]
    pub const fn severity(&self) -> IssueSeverity {
        self.code.severity()
    }

    /// An error.
    #[must_use]
    pub const fn is_error(&self) -> bool {
        matches!(self.severity(), IssueSeverity::Error)
    }

    /// The translated message (`lifecycle::issues.<code>`).
    #[must_use]
    pub fn message(&self) -> String {
        let mut replace: Vec<(String, String)> = self
            .params
            .iter()
            .map(|(key, value)| (key.clone(), text(value)))
            .collect();
        replace.push(("path".to_owned(), self.path.clone().unwrap_or_default()));
        let pairs: Vec<(&str, &str)> = replace
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        translation::trans_with(&format!("{NAMESPACE}::issues.{}", self.code.as_str()), &pairs)
    }
}

/// Every issue of one definition.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationReport {
    /// The definition's name.
    pub definition: String,
    /// Every issue, in the order found.
    pub issues: Vec<Issue>,
}

impl ValidationReport {
    /// No errors.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.errors().is_empty()
    }

    /// The errors.
    #[must_use]
    pub fn errors(&self) -> Vec<&Issue> {
        self.issues.iter().filter(|issue| issue.is_error()).collect()
    }

    /// The warnings.
    #[must_use]
    pub fn warnings(&self) -> Vec<&Issue> {
        self.issues.iter().filter(|issue| !issue.is_error()).collect()
    }

    /// Whether an issue has `code`.
    #[must_use]
    pub fn has(&self, code: IssueCode) -> bool {
        self.issues.iter().any(|issue| issue.code == code)
    }
}

struct Validator {
    issues: Vec<Issue>,
}

impl Validator {
    fn issue(&mut self, code: IssueCode, path: &str, params: Vec<(&str, Value)>) {
        self.issues.push(Issue::new(code, Some(path.to_owned()), params));
    }
}

pub(crate) fn validate(name: &str, builder: &LifecycleBuilder) -> ValidationReport {
    let mut validator = Validator { issues: Vec::new() };
    let declared = declared_states(&mut validator, builder);
    let terminal = terminal(&mut validator, builder, &declared);
    let initial = initial(&mut validator, builder, &declared, &terminal);
    let mut transitions: HashMap<String, &TransitionBuilder> = HashMap::new();
    let mut ordered: Vec<&TransitionBuilder> = Vec::new();
    let mut transition_sources: HashMap<String, Vec<String>> = HashMap::new();
    for transition in &builder.transitions {
        let duplicate = transitions.contains_key(&transition.name);
        let valid = check_transition(&mut validator, transition, &declared, &terminal, duplicate);
        if !duplicate {
            transitions.insert(transition.name.clone(), transition);
            ordered.push(transition);
        }
        if valid {
            transition_sources.insert(transition.name.clone(), sources(transition, &declared, &terminal));
        }
    }
    check_states(
        &mut validator,
        builder,
        &declared,
        &terminal,
        initial.as_deref(),
        &transitions,
        &transition_sources,
    );
    if let Some(initial) = &initial {
        graph_warnings(
            &mut validator,
            &declared,
            &terminal,
            initial,
            &ordered,
            &transition_sources,
        );
    }
    ValidationReport {
        definition: name.to_owned(),
        issues: validator.issues,
    }
}

fn declared_states(validator: &mut Validator, builder: &LifecycleBuilder) -> Vec<Declared> {
    let Some(declaration) = builder.declared.as_ref().filter(|states| !states.is_empty()) else {
        validator.issue(IssueCode::NoStates, "states", Vec::new());
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    for state in declaration {
        if !is_state_key(&state.value.key) {
            validator.issue(
                IssueCode::InvalidStateValue,
                "states",
                vec![("value", state.value.key.clone().into())],
            );
            continue;
        }
        if !seen.insert(state.value.key.clone()) {
            validator.issue(
                IssueCode::DuplicateState,
                "states",
                vec![("state", state.value.key.clone().into())],
            );
            continue;
        }
        values.push(state.clone());
    }
    values
}

fn terminal(validator: &mut Validator, builder: &LifecycleBuilder, declared: &[Declared]) -> Vec<String> {
    for state in &builder.terminal {
        if !declared.is_empty() && resolve(declared, state).is_none() {
            validator.issue(
                IssueCode::UnknownState,
                "terminal",
                vec![("state", state.key.clone().into())],
            );
        }
    }
    terminal_keys(builder, declared)
}

fn initial(
    validator: &mut Validator,
    builder: &LifecycleBuilder,
    declared: &[Declared],
    terminal: &[String],
) -> Option<String> {
    let Some(state) = &builder.initial else {
        validator.issue(IssueCode::MissingInitial, "initial", Vec::new());
        return None;
    };
    if declared.is_empty() {
        return None;
    }
    let Some(initial) = resolve(declared, state) else {
        validator.issue(
            IssueCode::UnknownState,
            "initial",
            vec![("state", state.key.clone().into())],
        );
        return None;
    };
    if terminal.contains(&initial) {
        validator.issue(
            IssueCode::InitialIsTerminal,
            "initial",
            vec![("state", initial.clone().into())],
        );
    }
    Some(initial)
}

// Every transition rule of the PHP twin's DefinitionValidator, in its order.
#[allow(clippy::too_many_lines)]
fn check_transition(
    validator: &mut Validator,
    transition: &TransitionBuilder,
    declared: &[Declared],
    terminal: &[String],
    duplicate: bool,
) -> bool {
    let path = format!("transition:{}", transition.name);
    let name: Value = transition.name.clone().into();
    let mut valid = true;
    if transition.name.starts_with('@') {
        validator.issue(
            IssueCode::ReservedTransitionName,
            &path,
            vec![("transition", name.clone())],
        );
        valid = false;
    } else if !is_transition_name(&transition.name) {
        validator.issue(
            IssueCode::InvalidTransitionName,
            &path,
            vec![("transition", name.clone())],
        );
        valid = false;
    }
    if duplicate {
        validator.issue(
            IssueCode::DuplicateTransition,
            &path,
            vec![("transition", name.clone())],
        );
        valid = false;
    }
    validator.issues.extend(transition.issues.iter().cloned());
    if transition.system_only && (transition.has_actor_rules() || transition.requires_reason) {
        validator.issue(
            IssueCode::ConflictingActorRules,
            &path,
            vec![("transition", name.clone())],
        );
    }
    if transition.handler.is_some()
        && !transition.irreversible
        && !transition.without_compensation
        && !transition.compensates()
    {
        validator.issue(
            IssueCode::IrreversibleByHandler,
            &path,
            vec![("transition", name.clone())],
        );
    }
    if declared.is_empty() {
        return false;
    }
    let mut to = None;
    match &transition.to {
        None => {
            validator.issue(
                IssueCode::TransitionWithoutTarget,
                &path,
                vec![("transition", name.clone())],
            );
            valid = false;
        }
        Some(target) => {
            to = resolve(declared, target);
            if to.is_none() {
                validator.issue(
                    IssueCode::UnknownState,
                    &path,
                    vec![("state", target.key.clone().into())],
                );
                valid = false;
            }
        }
    }
    for state in transition.from.iter().chain(&transition.except) {
        if resolve(declared, state).is_none() {
            validator.issue(
                IssueCode::UnknownState,
                &path,
                vec![("state", state.key.clone().into())],
            );
            valid = false;
        }
    }
    for state in &transition.from {
        let key = resolve(declared, state);
        if let Some(key) = &key
            && terminal.contains(key)
        {
            validator.issue(
                IssueCode::TerminalHasOutgoing,
                &path,
                vec![("state", key.clone().into())],
            );
            valid = false;
        }
        if key.is_some() && key == to && !transition.allow_self {
            validator.issue(
                IssueCode::SelfTransitionNotAllowed,
                &path,
                vec![("state", key.unwrap_or_default().into())],
            );
            valid = false;
        }
    }
    if to.is_some()
        && (!transition.from.is_empty() || transition.wildcard)
        && sources(transition, declared, terminal).is_empty()
        || transition.from.is_empty() && !transition.wildcard
    {
        validator.issue(IssueCode::TransitionWithoutSource, &path, vec![("transition", name)]);
        valid = false;
    }
    valid
}

fn check_states(
    validator: &mut Validator,
    builder: &LifecycleBuilder,
    declared: &[Declared],
    terminal: &[String],
    initial: Option<&str>,
    transitions: &HashMap<String, &TransitionBuilder>,
    transition_sources: &HashMap<String, Vec<String>>,
) {
    let mut quota_names: Vec<String> = Vec::new();
    for state in &builder.states {
        let path = format!("state:{}", state.value.key);
        let key: Value = state.value.key.clone().into();
        validator.issues.extend(state.issues.iter().cloned());
        if !declared.is_empty() && resolve(declared, &state.value).is_none() {
            validator.issue(IssueCode::UnknownState, &path, vec![("state", key)]);
            continue;
        }
        let is_terminal = terminal.contains(&state.value.key);
        if state.has_ttl() {
            check_expiry(validator, state, is_terminal, transitions, transition_sources);
        } else {
            if state.grace_declared {
                validator.issue(IssueCode::GraceWithoutTtl, &path, vec![("state", key.clone())]);
            }
            if state.leads_declared {
                validator.issue(IssueCode::WarnWithoutTtl, &path, vec![("state", key.clone())]);
            }
        }
        if state.leads_declared && (state.declared_lead_count > 16 || has_duplicate_leads(state)) {
            validator.issue(IssueCode::InvalidWarningLeads, &path, vec![("state", key.clone())]);
        }
        if is_terminal && state.sealed_after.is_some() {
            validator.issue(IssueCode::SealedTerminal, &path, vec![("state", key.clone())]);
        }
        for quota in &state.quotas {
            let quota_name: Value = quota.name.clone().into();
            if Some(state.value.key.as_str()) == initial {
                validator.issue(IssueCode::QuotaOnInitialState, &path, vec![("state", key.clone())]);
            }
            let negative = matches!(quota.max, QuotaMax::Fixed(max) if max < 0);
            if negative || quota.name.is_empty() || quota.name.chars().count() > 64 {
                validator.issue(IssueCode::InvalidQuota, &path, vec![("quota", quota_name.clone())]);
            }
            if quota_names.contains(&quota.name) {
                validator.issue(IssueCode::DuplicateQuotaName, &path, vec![("quota", quota_name)]);
            }
            quota_names.push(quota.name.clone());
        }
    }
}

fn check_expiry(
    validator: &mut Validator,
    state: &StateBuilder,
    is_terminal: bool,
    transitions: &HashMap<String, &TransitionBuilder>,
    transition_sources: &HashMap<String, Vec<String>>,
) {
    let path = format!("state:{}", state.value.key);
    let key: Value = state.value.key.clone().into();
    if is_terminal {
        validator.issue(IssueCode::TtlOnTerminal, &path, vec![("state", key.clone())]);
    }
    let Some(via) = &state.expires_via else {
        validator.issue(IssueCode::TtlWithoutExpiryTransition, &path, vec![("state", key)]);
        return;
    };
    let params = vec![("state", key), ("transition", via.clone().into())];
    let transition = transitions.get(via);
    let leaves = transition_sources
        .get(via)
        .is_some_and(|sources| sources.contains(&state.value.key));
    let Some(transition) = transition.filter(|_| leaves) else {
        validator.issue(IssueCode::ExpiryTransitionInvalid, &path, params);
        return;
    };
    if !transition.system_only && !transition.allow_system {
        validator.issue(IssueCode::ExpiryTransitionNotSystem, &path, params.clone());
    }
    if state.sealed_after.is_some() && !transition.ignores_seal {
        validator.issue(IssueCode::ExpiryBlockedBySeal, &path, params);
    }
}

fn graph_warnings(
    validator: &mut Validator,
    declared: &[Declared],
    terminal: &[String],
    initial: &str,
    transitions: &[&TransitionBuilder],
    transition_sources: &HashMap<String, Vec<String>>,
) {
    let mut edges: Vec<(String, String, String)> = Vec::new();
    for transition in transitions {
        let Some(to) = transition.to.as_ref().and_then(|to| resolve(declared, to)) else {
            continue;
        };
        let Some(sources) = transition_sources.get(&transition.name) else {
            continue;
        };
        for from in sources {
            edges.push((from.clone(), to.clone(), transition.name.clone()));
        }
    }
    let mut reached = vec![initial.to_owned()];
    let mut queue = VecDeque::from([initial.to_owned()]);
    while let Some(current) = queue.pop_front() {
        for (from, to, _) in &edges {
            if *from == current && !reached.contains(to) {
                reached.push(to.clone());
                queue.push_back(to.clone());
            }
        }
    }
    for state in declared {
        let key = &state.value.key;
        if !reached.contains(key) {
            validator.issue(
                IssueCode::UnreachableState,
                &format!("state:{key}"),
                vec![("state", key.clone().into())],
            );
        }
        if !edges.iter().any(|(from, _, _)| from == key) && !terminal.contains(key) {
            validator.issue(
                IssueCode::DeadEndState,
                &format!("state:{key}"),
                vec![("state", key.clone().into())],
            );
        }
    }
    let mut seen: HashMap<(String, String), String> = HashMap::new();
    for (from, to, name) in &edges {
        let pair = (from.clone(), to.clone());
        if let Some(first) = seen.get(&pair)
            && first != name
        {
            validator.issue(
                IssueCode::AmbiguousTarget,
                &format!("state:{from}"),
                vec![
                    ("state", from.clone().into()),
                    ("target", to.clone().into()),
                    ("transition", name.clone().into()),
                ],
            );
        }
        seen.entry(pair).or_insert_with(|| name.clone());
    }
}

fn has_duplicate_leads(state: &StateBuilder) -> bool {
    let seconds: Vec<i64> = state.leads.iter().map(crate::time::Interval::lead_seconds).collect();
    let unique: HashSet<&i64> = seconds.iter().collect();
    unique.len() != seconds.len()
}
