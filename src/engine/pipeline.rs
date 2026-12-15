//! The guard pipeline: every check of a transition, in the PHP twin's order.

use std::fmt::Write as _;
use std::sync::Arc;

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use super::records::counters;
use super::{Mode, Target, quotas};
use crate::config::LifecycleConfig;
use crate::context::TransitionContext;
use crate::data::{Decision, Denial, FieldErrors, Payload, TransitionRequest};
use crate::definition::{CompiledDefinition, DeadlineRule, TransitionDefinition};
use crate::enums::{DenialCode, RateLimitScope};
use crate::error::LifecycleError;
use crate::models::LifecycleState;
use crate::subject::RawRow;
use crate::time;

/// Everything one check or apply looks at.
pub(crate) struct Evaluation {
    pub target: Target,
    pub row: RawRow,
    pub transition: TransitionDefinition,
    pub context: TransitionContext,
    pub mode: Mode,
    pub record: Option<LifecycleState>,
    pub expected_version: Option<i64>,
    pub reason_given: bool,
    pub payload_given: bool,
    pub payload_errors: FieldErrors,
    pub context_too_large: bool,
    pub stored_context: Payload,
}

impl Evaluation {
    pub(crate) fn definition(&self) -> &Arc<CompiledDefinition> {
        &self.target.definition
    }

    pub(crate) fn current(&self) -> &str {
        self.context.from.as_deref().unwrap_or_default()
    }

    pub(crate) fn entered_at(&self) -> Timestamp {
        match &self.record {
            Some(record) if !(self.mode == Mode::Check && record.state != self.current()) => record.entered_at,
            _ => self.context.now,
        }
    }

    pub(crate) fn params(&self) -> Vec<(String, Value)> {
        vec![
            ("transition".to_owned(), Value::String(self.transition.label())),
            (
                "state".to_owned(),
                Value::String(self.definition().state_label(self.current())),
            ),
        ]
    }
}

/// Builds an evaluation (the PHP `ContextFactory`): validates the payload.
#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluation(
    target: &Target,
    row: &RawRow,
    request: &TransitionRequest,
    transition: &TransitionDefinition,
    from: &str,
    mode: Mode,
    record: Option<LifecycleState>,
    schedule_id: Option<i64>,
) -> Result<Evaluation, LifecycleError> {
    if !request.payload.is_empty() && transition.payload_fields.is_empty() {
        let keys: Vec<&str> = request.payload.keys().map(String::as_str).collect();
        return Err(LifecycleError::usage(format!(
            "The transition [{}] declares no payload, but [{}] was given.",
            transition.name,
            keys.join(", ")
        )));
    }
    let mut errors = FieldErrors::new();
    let mut validated = Payload::new();
    if !transition.payload_fields.is_empty() {
        for (key, value) in &request.payload {
            if transition.payload_fields.contains(key) {
                validated.insert(key.clone(), value.clone());
            }
        }
        for field in &transition.required_fields {
            let missing = match validated.get(field) {
                None | Some(Value::Null) => true,
                Some(Value::String(text)) => text.trim().is_empty(),
                Some(Value::Array(items)) => items.is_empty(),
                Some(_) => false,
            };
            if missing {
                errors
                    .entry(field.clone())
                    .or_default()
                    .push(format!("The {} field is required.", field.replace('_', " ")));
            }
        }
        if errors.is_empty()
            && let Some(validator) = &transition.payload_validator
        {
            errors = validator(&validated);
        }
        if !errors.is_empty() {
            validated = Payload::new();
        }
    }
    let stored: Payload = validated
        .iter()
        .filter(|(key, _)| !transition.sensitive.contains(key))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let limit = usize::try_from(LifecycleConfig::current().history_max_context_bytes.get()).unwrap_or(usize::MAX);
    let size = serde_json::to_string(&stored).map_or(0, |json| php_json_len(&json));
    let context = TransitionContext {
        subject: target.subject(row),
        lifecycle: target.lifecycle.clone(),
        transition: transition.name.clone(),
        transition_label: transition.label(),
        from: Some(from.to_owned()),
        to: transition.to.clone(),
        actor: request.actor.clone(),
        system: request.system,
        reason: request.reason.clone(),
        payload: validated,
        now: time::now(),
        version: record.as_ref().map_or(0, |record| record.version),
        schedule_id,
    };
    Ok(Evaluation {
        target: target.clone(),
        row: row.clone(),
        transition: transition.clone(),
        context,
        mode,
        record,
        expected_version: request.expected_version,
        reason_given: request.reason.is_some(),
        payload_given: !request.payload.is_empty(),
        payload_errors: errors,
        context_too_large: size > limit,
        stored_context: stored,
    })
}

/// Finds the transition by name or target state, or the structural denial.
pub(crate) fn resolve(
    definition: &CompiledDefinition,
    name: Option<&str>,
    target: Option<&str>,
    current: &str,
) -> Result<Result<TransitionDefinition, Denial>, LifecycleError> {
    let state = definition.state(current)?;
    if let Some(name) = name {
        let Some(transition) = definition.transition(name) else {
            return Ok(Err(structure(
                DenialCode::UnknownTransition,
                vec![("transition", name.to_owned()), ("state", state.label())],
            )));
        };
        let params = vec![("transition", transition.label()), ("state", state.label())];
        if state.terminal {
            return Ok(Err(structure(DenialCode::TerminalState, params)));
        }
        return Ok(if transition.leaves_from(current) {
            Ok(transition.clone())
        } else {
            Err(structure(DenialCode::NotFromCurrentState, params))
        });
    }
    let target = target.unwrap_or_default();
    let target_key = definition.state(target)?.key.clone();
    if state.terminal {
        return Ok(Err(structure(
            DenialCode::TerminalState,
            vec![("transition", String::new()), ("state", state.label())],
        )));
    }
    let candidates = definition.transitions_between(current, &target_key);
    if candidates.len() > 1 {
        return Err(LifecycleError::AmbiguousTransition {
            from: current.to_owned(),
            to: target_key,
            names: candidates.iter().map(|transition| transition.name.clone()).collect(),
        });
    }
    Ok(candidates
        .first()
        .map(|transition| (*transition).clone())
        .ok_or_else(|| {
            structure(
                DenialCode::NoTransitionToState,
                vec![
                    ("transition", String::new()),
                    ("state", definition.state_label(&target_key)),
                ],
            )
        }))
}

fn structure(code: DenialCode, params: Vec<(&str, String)>) -> Denial {
    Denial::code(
        code,
        params
            .into_iter()
            .map(|(key, value)| (key.to_owned(), Value::String(value)))
            .collect(),
    )
    .source("structure")
}

/// The denial of a trashed subject.
pub(crate) fn trashed(definition: &CompiledDefinition, current: Option<&str>, transition: Option<&str>) -> Denial {
    let label = transition.map_or_else(String::new, |name| {
        definition
            .transition(name)
            .map_or_else(|| name.to_owned(), TransitionDefinition::label)
    });
    structure(
        DenialCode::SubjectTrashed,
        vec![
            ("transition", label),
            (
                "state",
                current.map_or_else(String::new, |key| definition.state_label(key)),
            ),
        ],
    )
}

/// The length PHP's `strlen(json_encode($value))` gives for serde's JSON of the same value:
/// `json_encode` (default flags) escapes `/` as `\/` and writes every non-ASCII character as
/// `\uXXXX`, a surrogate pair beyond the BMP. Both escape control characters alike.
pub(crate) fn php_json_len(json: &str) -> usize {
    json.chars()
        .map(|character| match character {
            '/' => 2,
            character if character.is_ascii() => 1,
            character => 6 * character.len_utf16(),
        })
        .sum()
}

/// Every row of the pipeline.
pub(crate) async fn evaluate(evaluation: &Evaluation) -> Result<Decision, LifecycleError> {
    let mut denials = record(evaluation);
    denials.extend(context(evaluation));
    denials.extend(actor(evaluation, true).await?);
    denials.extend(input(evaluation));
    denials.extend(deadlines(evaluation)?);
    denials.extend(limits(evaluation));
    denials.extend(guards(evaluation).await?);
    let lock = evaluation.mode == Mode::Apply && denials.is_empty();
    denials.extend(quotas::check(evaluation, lock).await?);
    if denials.is_empty() && evaluation.mode == Mode::Check {
        denials = rate_limits(evaluation, false).await?;
    }
    Ok(Decision::from_denials(denials))
}

/// The checks of scheduling a transition: it must allow the system; time-bound rows wait.
pub(crate) async fn evaluate_schedule(evaluation: &Evaluation) -> Result<Decision, LifecycleError> {
    let transition = &evaluation.transition;
    let params = evaluation.params();
    let mut denials = record(evaluation);
    if !transition.allows_system() {
        denials.push(Denial::code(DenialCode::SystemNotAllowed, params.clone()).source("context"));
    } else if transition.system_only && !evaluation.context.system {
        denials.push(Denial::code(DenialCode::SystemOnly, params.clone()).source("context"));
    }
    denials.extend(actor(evaluation, true).await?);
    denials.extend(input(evaluation));
    for key in &transition.sensitive {
        if transition.required_fields.contains(key) {
            let mut errors = FieldErrors::new();
            errors.insert(key.clone(), vec!["A sensitive value cannot be scheduled.".to_owned()]);
            denials.push(
                Denial::code(DenialCode::InvalidPayload, params.clone())
                    .errors(errors)
                    .source("input"),
            );
        }
    }
    Ok(Decision::from_denials(denials))
}

/// Who may roll back a row.
pub(crate) async fn rollback_actor(evaluation: &Evaluation) -> Result<Vec<Denial>, LifecycleError> {
    let context = &evaluation.context;
    let rule = &evaluation.transition.reversibility;
    if context.system {
        return Ok(Vec::new());
    }
    if !rule.has_actor_rules() {
        return if evaluation.transition.system_only {
            Ok(vec![
                Denial::code(DenialCode::SystemOnly, evaluation.params()).source("context"),
            ])
        } else {
            actor(evaluation, true).await
        };
    }
    let params = evaluation.params();
    let mut denials = Vec::new();
    if let Some(authorize) = &rule.authorize {
        if context.actor.is_none() {
            return Ok(vec![Denial::code(DenialCode::ActorRequired, params).source("actor")]);
        }
        if !authorize.allows(context).await? {
            denials.push(Denial::code(DenialCode::Unauthorized, params).source("actor"));
        }
    }
    for guard in &rule.guards {
        if let Some(denial) = guard.check(context).await? {
            denials.push(denial);
        }
    }
    Ok(denials)
}

/// Counts the rate limits of an applied transition.
pub(crate) async fn consume_rate_limits(evaluation: &Evaluation) -> Result<Decision, LifecycleError> {
    Ok(Decision::from_denials(rate_limits(evaluation, true).await?))
}

fn record(evaluation: &Evaluation) -> Vec<Denial> {
    let params = evaluation.params();
    let mut denials = Vec::new();
    let version = evaluation.record.as_ref().map_or(0, |record| record.version);
    if evaluation.expected_version.is_some_and(|expected| expected != version) {
        denials.push(Denial::code(DenialCode::StaleVersion, params.clone()).source("record"));
    }
    let Some(record) = &evaluation.record else {
        return denials;
    };
    let now = evaluation.context.now;
    if !evaluation.transition.ignores_freeze && record.is_frozen(now) {
        denials.push(Denial::code(DenialCode::Frozen, params.clone()).source("record"));
    }
    let sealed_after = evaluation
        .definition()
        .state(evaluation.current())
        .ok()
        .and_then(|state| state.sealed_after);
    if !evaluation.transition.ignores_seal
        && let Some(sealed_after) = sealed_after
        && now >= sealed_after.add_to(evaluation.entered_at())
    {
        denials.push(Denial::code(DenialCode::Sealed, params).source("record"));
    }
    denials
}

fn limits(evaluation: &Evaluation) -> Vec<Denial> {
    let context = &evaluation.context;
    let transition = &evaluation.transition;
    let params = evaluation.params();
    let zone = LifecycleConfig::current().display_timezone.0;
    let counters = evaluation.record.as_ref().and_then(|record| record.counters.as_ref());
    let mut denials = Vec::new();
    let dwell = evaluation
        .definition()
        .state(evaluation.current())
        .ok()
        .and_then(|state| state.min_dwell);
    if !context.system
        && !transition.ignores_min_dwell
        && let Some(dwell) = dwell
    {
        let until = dwell.add_to(evaluation.entered_at());
        if context.now < until {
            denials.push(timed(DenialCode::MinDwellNotReached, &params, until, &zone, "limit"));
        }
    }
    if !context.system
        && let (Some(cooldown), Some(last)) = (transition.cooldown, counters::last_at(counters, &transition.name))
    {
        let until = cooldown.add_to(last);
        if context.now < until {
            denials.push(timed(DenialCode::CooldownActive, &params, until, &zone, "limit"));
        }
    }
    if let Some(max) = transition.max_occurrences
        && counters::count(counters, &transition.name) >= max
    {
        let mut params = params;
        params.push(("max".to_owned(), Value::from(max)));
        denials.push(Denial::code(DenialCode::MaxOccurrencesReached, params).source("limit"));
    }
    denials
}

fn timed(code: DenialCode, params: &[(String, Value)], until: Timestamp, zone: &str, source: &str) -> Denial {
    let mut params = params.to_vec();
    params.push(("at".to_owned(), Value::String(time::display(until, zone))));
    Denial::code(code, params).retry_after(until).source(source)
}

async fn rate_limits(evaluation: &Evaluation, consume: bool) -> Result<Vec<Denial>, LifecycleError> {
    let context = &evaluation.context;
    if context.system || evaluation.transition.rate_limits.is_empty() {
        return Ok(Vec::new());
    }
    let zone = LifecycleConfig::current().display_timezone.0;
    let mut denials = Vec::new();
    for rule in &evaluation.transition.rate_limits {
        let key = rate_limit_key(evaluation, rule.per)?;
        let seconds = rule.decay.seconds_from(context.now).max(1);
        let exceeded = if consume {
            window::hit(&key, seconds).await? > i64::from(rule.max_attempts)
        } else {
            window::too_many_attempts(&key, i64::from(rule.max_attempts)).await?
        };
        if exceeded {
            let at = crate::time::Interval::seconds(window::available_in(&key).await?).add_to(context.now);
            denials.push(timed(
                DenialCode::RateLimited,
                &evaluation.params(),
                at,
                &zone,
                "rate_limit",
            ));
        }
    }
    Ok(denials)
}

/// Laravel's `RateLimiter`, a fixed window on the cache: it opens at the first hit, counts every
/// hit and lets attempts back in only once it closes, so the twins give the same verdicts (the
/// framework's own limiter refills a slot every `decay / max`).
mod window {
    use laravel::cache;
    use laravel::time::SignedDuration;

    use crate::error::LifecycleError;

    fn timer(key: &str) -> String {
        format!("{key}:timer")
    }

    /// Counts a hit (PHP `RateLimiter::hit`) and returns the hits in the window.
    pub(super) async fn hit(key: &str, decay: i64) -> Result<i64, LifecycleError> {
        let ttl = SignedDuration::from_secs(decay);
        cache::add(&timer(key), crate::time::now().as_second() + decay, ttl).await?;
        let added = cache::add(key, 0_i64, ttl).await?;
        let hits = cache::increment(key, 1).await?.unwrap_or_default();
        if !added && hits <= 1 {
            cache::put(key, 1_i64, ttl).await?;
            return Ok(1);
        }
        Ok(hits)
    }

    /// Whether the window is full (PHP `RateLimiter::tooManyAttempts`).
    pub(super) async fn too_many_attempts(key: &str, max: i64) -> Result<bool, LifecycleError> {
        if cache::get::<i64>(key).await?.unwrap_or_default() >= max {
            if cache::has(&timer(key)).await? {
                return Ok(true);
            }
            cache::forget(key).await?;
        }
        Ok(false)
    }

    /// Seconds until the window closes (PHP `RateLimiter::availableIn`).
    pub(super) async fn available_in(key: &str) -> Result<i64, LifecycleError> {
        let closes = cache::get::<i64>(&timer(key)).await?.unwrap_or_default();
        Ok((closes - crate::time::now().as_second()).max(0))
    }
}

/// The longest rate limiter key the cache accepts (the PHP twin's 250 bytes).
pub(crate) const RATE_LIMIT_KEY_LIMIT: usize = 250;

/// The length of a rate limiter key as the cache stores it (PHP `storedRateLimitKeyLength`):
/// the store's prefix (`CACHE_PREFIX`), the key and the `:timer` suffix of its window.
pub(crate) fn stored_rate_limit_key_length(key: &str) -> usize {
    let prefix = laravel::config()
        .section::<laravel::config::cache::Cache>()
        .prefix
        .len();
    prefix + key.len() + ":timer".len()
}

fn rate_limit_key(evaluation: &Evaluation, per: RateLimitScope) -> Result<String, LifecycleError> {
    let context = &evaluation.context;
    let with_actor = per != RateLimitScope::Subject && context.actor.is_some();
    let actor = context.actor.as_ref().filter(|_| with_actor);
    let subject_key = (per != RateLimitScope::Actor || !with_actor).then(|| evaluation.target.id.to_string());
    let key = rate_limit_key_of(
        &LifecycleConfig::current().rate_limits_prefix,
        evaluation.target.entry.morph,
        &evaluation.target.lifecycle,
        &evaluation.transition.name,
        actor,
        subject_key.as_deref(),
    );
    let length = stored_rate_limit_key_length(&key);
    if length > RATE_LIMIT_KEY_LIMIT {
        return Err(LifecycleError::usage(format!(
            "The rate limiter key of [{}] is {length} bytes long; at most {RATE_LIMIT_KEY_LIMIT} fit.",
            evaluation.transition.name
        )));
    }
    Ok(key)
}

/// The rate limiter key (`prefix:type:lifecycle:transition:actorType:actorId:subjectId`).
pub(crate) fn rate_limit_key_of(
    prefix: &str,
    subject_type: &str,
    lifecycle: &str,
    transition: &str,
    actor: Option<&ModelRef>,
    subject_key: Option<&str>,
) -> String {
    let actor_type = actor.map(|actor| actor.kind.clone());
    let actor_id = actor.map(|actor| actor.id.to_string());
    [
        Some(prefix.to_owned()),
        Some(subject_type.to_owned()),
        Some(lifecycle.to_owned()),
        Some(transition.to_owned()),
        actor_type,
        actor_id,
        subject_key.map(ToOwned::to_owned),
    ]
    .iter()
    .map(|part| key_part(part.as_deref()))
    .collect::<Vec<_>>()
    .join(":")
}

fn key_part(value: Option<&str>) -> String {
    let Some(value) = value else {
        return "~".to_owned();
    };
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'\\' | b'-') {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn context(evaluation: &Evaluation) -> Vec<Denial> {
    let transition = &evaluation.transition;
    let system = evaluation.context.system;
    if !system && transition.system_only {
        return vec![Denial::code(DenialCode::SystemOnly, evaluation.params()).source("context")];
    }
    if system && !transition.allows_system() {
        return vec![Denial::code(DenialCode::SystemNotAllowed, evaluation.params()).source("context")];
    }
    Vec::new()
}

async fn actor(evaluation: &Evaluation, gate: bool) -> Result<Vec<Denial>, LifecycleError> {
    let context = &evaluation.context;
    let transition = &evaluation.transition;
    if context.system || !transition.has_actor_rules() {
        return Ok(Vec::new());
    }
    let params = evaluation.params();
    let Some(actor) = &context.actor else {
        return Ok(vec![Denial::code(DenialCode::ActorRequired, params).source("actor")]);
    };
    let mut denials = Vec::new();
    let type_allowed = transition.actor_types.is_empty() || transition.actor_types.contains(&actor.kind);
    let rule_allows = transition
        .actor_rule
        .as_ref()
        .is_none_or(|rule| rule(actor, &context.subject));
    if !type_allowed || !rule_allows {
        denials.push(Denial::code(DenialCode::ActorNotAllowed, params.clone()).source("actor"));
    }
    if gate
        && let Some(authorize) = &transition.authorize
        && !authorize.allows(context).await?
    {
        denials.push(Denial::code(DenialCode::Unauthorized, params).source("actor"));
    }
    Ok(denials)
}

fn input(evaluation: &Evaluation) -> Vec<Denial> {
    let context = &evaluation.context;
    let transition = &evaluation.transition;
    let apply = evaluation.mode == Mode::Apply;
    let mut denials = Vec::new();
    let reason_length = context
        .reason
        .as_deref()
        .map_or(0, |reason| reason.trim().chars().count());
    if !context.system
        && transition.requires_reason
        && (apply || evaluation.reason_given)
        && reason_length < transition.reason_min_length
    {
        denials.push(Denial::code(DenialCode::ReasonRequired, evaluation.params()).source("input"));
    }
    if let Some(too_long) = reason_too_long(context.reason.as_deref(), evaluation.params()) {
        denials.push(too_long);
    }
    if apply || evaluation.payload_given {
        if !evaluation.payload_errors.is_empty() {
            denials.push(
                Denial::code(DenialCode::InvalidPayload, evaluation.params())
                    .errors(evaluation.payload_errors.clone())
                    .source("input"),
            );
        } else if evaluation.context_too_large {
            denials.push(Denial::code(DenialCode::InvalidPayload, evaluation.params()).source("input"));
        }
    }
    denials
}

/// The longest reason (`history.reason_max_length`).
pub(crate) fn reason_max_length() -> usize {
    usize::try_from(LifecycleConfig::current().history_reason_max_length.get()).unwrap_or(1000)
}

/// `reason_too_long`, when the reason is.
pub(crate) fn reason_too_long(reason: Option<&str>, mut params: Vec<(String, Value)>) -> Option<Denial> {
    let max = reason_max_length();
    let reason = reason?;
    if reason.chars().count() <= max {
        return None;
    }
    params.push(("max".to_owned(), Value::from(max)));
    Some(Denial::code(DenialCode::ReasonTooLong, params).source("input"))
}

fn deadlines(evaluation: &Evaluation) -> Result<Vec<Denial>, LifecycleError> {
    let context = &evaluation.context;
    let transition = &evaluation.transition;
    let zone = LifecycleConfig::current().display_timezone.0;
    let mut denials = Vec::new();
    if let Some(not_before) = instant(transition.not_before.as_ref(), evaluation)?
        && context.now < not_before
    {
        denials.push(timed(
            DenialCode::NotYetAvailable,
            &evaluation.params(),
            not_before,
            &zone,
            "deadline",
        ));
    }
    if let Some(not_after) = instant(transition.not_after.as_ref(), evaluation)?
        && context.now > not_after
    {
        let mut params = evaluation.params();
        params.push(("at".to_owned(), Value::String(time::display(not_after, &zone))));
        denials.push(Denial::code(DenialCode::DeadlinePassed, params).source("deadline"));
    }
    Ok(denials)
}

fn instant(rule: Option<&DeadlineRule>, evaluation: &Evaluation) -> Result<Option<Timestamp>, LifecycleError> {
    let Some(rule) = rule else {
        return Ok(None);
    };
    let value = match (&rule.attribute, &rule.resolver) {
        (Some(attribute), _) => match evaluation.row.cell(attribute) {
            Some(cell) => cell.to_utc(attribute)?,
            None => None,
        },
        (None, Some(resolver)) => resolver(&evaluation.context.subject),
        (None, None) => None,
    };
    Ok(value.map(|value| rule.offset.map_or(value, |offset| offset.add_to(value))))
}

async fn guards(evaluation: &Evaluation) -> Result<Vec<Denial>, LifecycleError> {
    let mut denials = Vec::new();
    for guard in evaluation
        .definition()
        .guards
        .iter()
        .chain(&evaluation.transition.guards)
    {
        if let Some(denial) = guard.check(&evaluation.context).await? {
            denials.push(denial);
        }
    }
    Ok(denials)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_json_length_is_php_json_encodes() {
        // json_encode(["note" => "a/ž😀"]) === '{"note":"a\/\u017e\ud83d\ude00"}' (32 bytes).
        assert_eq!(php_json_len(r#"{"note":"a/ž😀"}"#), 32);
        assert_eq!(php_json_len(r#"{"n":"x\n"}"#), r#"{"n":"x\n"}"#.len());
    }
}
