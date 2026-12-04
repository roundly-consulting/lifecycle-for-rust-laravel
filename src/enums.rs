//! The package's closed sets, with the PHP twin's values.

use laravel::prelude::*;
use package_toolkit_for_rust_laravel::translation;
use serde::{Deserialize, Serialize};

use crate::NAMESPACE;

macro_rules! values {
    ($name:ident { $($variant:ident => $value:literal),* $(,)? }) => {
        impl $name {
            /// Every case, in declaration order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The stored / wire value (`snake_case`, as in PHP).
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value),*
                }
            }

            /// The case whose value is `value`.
            #[must_use]
            pub fn from_value(value: &str) -> Option<Self> {
                match value {
                    $($value => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

/// Why a check refused a transition: a stable code with a translated message
/// (`lifecycle::denials.<code>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum DenialCode {
    UnknownTransition,
    NoTransitionToState,
    TerminalState,
    NotFromCurrentState,
    StaleVersion,
    Frozen,
    Sealed,
    SystemOnly,
    SystemNotAllowed,
    ActorRequired,
    ActorNotAllowed,
    Unauthorized,
    ReasonRequired,
    ReasonTooLong,
    InvalidPayload,
    DeadlinePassed,
    NotYetAvailable,
    MinDwellNotReached,
    CooldownActive,
    MaxOccurrencesReached,
    GuardFailed,
    QuotaExceeded,
    RateLimited,
    NothingToRollback,
    NotOnPath,
    StateMismatch,
    Irreversible,
    NotReversible,
    RollbackWindowPassed,
    RollbackConflict,
    SubjectTrashed,
}

values!(DenialCode {
    UnknownTransition => "unknown_transition",
    NoTransitionToState => "no_transition_to_state",
    TerminalState => "terminal_state",
    NotFromCurrentState => "not_from_current_state",
    StaleVersion => "stale_version",
    Frozen => "frozen",
    Sealed => "sealed",
    SystemOnly => "system_only",
    SystemNotAllowed => "system_not_allowed",
    ActorRequired => "actor_required",
    ActorNotAllowed => "actor_not_allowed",
    Unauthorized => "unauthorized",
    ReasonRequired => "reason_required",
    ReasonTooLong => "reason_too_long",
    InvalidPayload => "invalid_payload",
    DeadlinePassed => "deadline_passed",
    NotYetAvailable => "not_yet_available",
    MinDwellNotReached => "min_dwell_not_reached",
    CooldownActive => "cooldown_active",
    MaxOccurrencesReached => "max_occurrences_reached",
    GuardFailed => "guard_failed",
    QuotaExceeded => "quota_exceeded",
    RateLimited => "rate_limited",
    NothingToRollback => "nothing_to_rollback",
    NotOnPath => "not_on_path",
    StateMismatch => "state_mismatch",
    Irreversible => "irreversible",
    NotReversible => "not_reversible",
    RollbackWindowPassed => "rollback_window_passed",
    RollbackConflict => "rollback_conflict",
    SubjectTrashed => "subject_trashed",
});

impl DenialCode {
    /// Retrying later can succeed.
    #[must_use]
    pub const fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::NotYetAvailable
                | Self::MinDwellNotReached
                | Self::CooldownActive
                | Self::QuotaExceeded
                | Self::RateLimited
                | Self::GuardFailed
        )
    }

    /// Structural denials short-circuit the pipeline: nothing else is evaluated.
    #[must_use]
    pub const fn is_structural(self) -> bool {
        matches!(
            self,
            Self::UnknownTransition
                | Self::NoTransitionToState
                | Self::TerminalState
                | Self::NotFromCurrentState
                | Self::SubjectTrashed
        )
    }
}

/// How bad a definition issue is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueSeverity {
    /// The definition can't compile.
    Error,
    /// Compiles, but probably a mistake.
    Warning,
}

values!(IssueSeverity { Error => "error", Warning => "warning" });

/// A definition problem the validator reports (`lifecycle::issues.<code>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum IssueCode {
    NoStates,
    DuplicateState,
    InvalidStateValue,
    MixedStateTypes,
    MissingInitial,
    UnknownState,
    InitialIsTerminal,
    InvalidTransitionName,
    ReservedTransitionName,
    DuplicateTransition,
    TransitionWithoutSource,
    TransitionWithoutTarget,
    TerminalHasOutgoing,
    SelfTransitionNotAllowed,
    TtlOnTerminal,
    TtlWithoutExpiryTransition,
    ExpiryTransitionInvalid,
    ExpiryTransitionNotSystem,
    GraceWithoutTtl,
    WarnWithoutTtl,
    QuotaOnInitialState,
    InvalidQuota,
    DuplicateQuotaName,
    InvalidDuration,
    InvalidRateLimit,
    InvalidMaxOccurrences,
    InvalidWarningLeads,
    ExpiryBlockedBySeal,
    UninstantiableDefinition,
    InvalidIdentifier,
    ConflictingActorRules,
    UnreachableState,
    DeadEndState,
    AmbiguousTarget,
    IrreversibleByHandler,
    SealedTerminal,
}

values!(IssueCode {
    NoStates => "no_states",
    DuplicateState => "duplicate_state",
    InvalidStateValue => "invalid_state_value",
    MixedStateTypes => "mixed_state_types",
    MissingInitial => "missing_initial",
    UnknownState => "unknown_state",
    InitialIsTerminal => "initial_is_terminal",
    InvalidTransitionName => "invalid_transition_name",
    ReservedTransitionName => "reserved_transition_name",
    DuplicateTransition => "duplicate_transition",
    TransitionWithoutSource => "transition_without_source",
    TransitionWithoutTarget => "transition_without_target",
    TerminalHasOutgoing => "terminal_has_outgoing",
    SelfTransitionNotAllowed => "self_transition_not_allowed",
    TtlOnTerminal => "ttl_on_terminal",
    TtlWithoutExpiryTransition => "ttl_without_expiry_transition",
    ExpiryTransitionInvalid => "expiry_transition_invalid",
    ExpiryTransitionNotSystem => "expiry_transition_not_system",
    GraceWithoutTtl => "grace_without_ttl",
    WarnWithoutTtl => "warn_without_ttl",
    QuotaOnInitialState => "quota_on_initial_state",
    InvalidQuota => "invalid_quota",
    DuplicateQuotaName => "duplicate_quota_name",
    InvalidDuration => "invalid_duration",
    InvalidRateLimit => "invalid_rate_limit",
    InvalidMaxOccurrences => "invalid_max_occurrences",
    InvalidWarningLeads => "invalid_warning_leads",
    ExpiryBlockedBySeal => "expiry_blocked_by_seal",
    UninstantiableDefinition => "uninstantiable_definition",
    InvalidIdentifier => "invalid_identifier",
    ConflictingActorRules => "conflicting_actor_rules",
    UnreachableState => "unreachable_state",
    DeadEndState => "dead_end_state",
    AmbiguousTarget => "ambiguous_target",
    IrreversibleByHandler => "irreversible_by_handler",
    SealedTerminal => "sealed_terminal",
});

impl IssueCode {
    /// Warnings still compile; everything else is an error.
    #[must_use]
    pub const fn severity(self) -> IssueSeverity {
        match self {
            Self::UnreachableState
            | Self::DeadEndState
            | Self::AmbiguousTarget
            | Self::IrreversibleByHandler
            | Self::SealedTerminal => IssueSeverity::Warning,
            _ => IssueSeverity::Error,
        }
    }
}

/// What produced a history row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    /// The state the subject was created in.
    Initial,
    /// A transition an actor or the system applied.
    Transition,
    /// A TTL expiry the sweep ran.
    Expiry,
    /// A scheduled transition the sweep ran.
    Scheduled,
    /// One step undone by a rollback.
    Rollback,
    /// A state written outside the engine, adopted.
    Adopted,
}

values!(TransitionKind {
    Initial => "initial",
    Transition => "transition",
    Expiry => "expiry",
    Scheduled => "scheduled",
    Rollback => "rollback",
    Adopted => "adopted",
});

impl TransitionKind {
    /// Rows on the effective path (everything but rollback rows).
    #[must_use]
    pub const fn is_on_effective_path(self) -> bool {
        !matches!(self, Self::Rollback)
    }

    /// Rows a rollback may revert. Expiry rows are not reversible.
    #[must_use]
    pub const fn is_reversible_kind(self) -> bool {
        matches!(self, Self::Transition | Self::Scheduled)
    }

    /// The translated label (`lifecycle::labels.kinds.*`).
    #[must_use]
    pub fn label(self) -> String {
        translation::trans(&format!("{NAMESPACE}::labels.kinds.{}", self.as_str()))
    }
}

/// What a schedule row runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleKind {
    /// A TTL expiry.
    Expiry,
    /// A scheduled transition.
    Transition,
}

values!(ScheduleKind { Expiry => "expiry", Transition => "transition" });

/// Where a schedule row stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleStatus {
    /// Waits for its due time.
    Pending,
    /// The subject is soft-deleted: waits for a restore.
    Paused,
    /// Ran.
    Executed,
    /// Will never run.
    Cancelled,
    /// Gave up.
    Failed,
}

values!(ScheduleStatus {
    Pending => "pending",
    Paused => "paused",
    Executed => "executed",
    Cancelled => "cancelled",
    Failed => "failed",
});

impl ScheduleStatus {
    /// Open rows hold their slot.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::Paused)
    }

    /// The translated label (`lifecycle::labels.schedule_status.*`).
    #[must_use]
    pub fn label(self) -> String {
        translation::trans(&format!("{NAMESPACE}::labels.schedule_status.{}", self.as_str()))
    }
}

/// How a finished schedule row ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum ScheduleOutcome {
    Executed,
    StateLeft,
    Reverted,
    Replaced,
    Cancelled,
    SubjectMissing,
    Denied,
    MaxAttempts,
    Error,
}

values!(ScheduleOutcome {
    Executed => "executed",
    StateLeft => "state_left",
    Reverted => "reverted",
    Replaced => "replaced",
    Cancelled => "cancelled",
    SubjectMissing => "subject_missing",
    Denied => "denied",
    MaxAttempts => "max_attempts",
    Error => "error",
});

impl ScheduleOutcome {
    /// The translated label (`lifecycle::labels.schedule_outcome.*`).
    #[must_use]
    pub fn label(self) -> String {
        translation::trans(&format!("{NAMESPACE}::labels.schedule_outcome.{}", self.as_str()))
    }
}

/// How an expiry changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpiryChange {
    /// Expire at a given instant.
    Set,
    /// Push the pending expiry back.
    Extend,
    /// Restart the TTL from now.
    Renew,
    /// Never expire during this stay.
    Clear,
}

values!(ExpiryChange { Set => "set", Extend => "extend", Renew => "renew", Clear => "clear" });

/// Whose attempts a rate limit counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitScope {
    /// Per actor.
    #[default]
    Actor,
    /// Per subject.
    Subject,
    /// Per actor and subject.
    ActorAndSubject,
}

values!(RateLimitScope { Actor => "actor", Subject => "subject", ActorAndSubject => "actor_and_subject" });

/// A graph rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GraphFormat {
    /// Mermaid `stateDiagram-v2`.
    #[default]
    Mermaid,
    /// Graphviz DOT.
    Dot,
}

values!(GraphFormat { Mermaid => "mermaid", Dot => "dot" });

impl From<&str> for GraphFormat {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// Panics on an unknown format: a bad default is a bug in the package.
    fn from(value: &str) -> Self {
        match Self::from_value(value) {
            Some(format) => format,
            None => panic!("the default `{value}` is not a graph format"),
        }
    }
}

impl std::str::FromStr for GraphFormat {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::from_value(value).ok_or_else(|| format!("`{value}` is not a graph format (mermaid or dot)"))
    }
}
