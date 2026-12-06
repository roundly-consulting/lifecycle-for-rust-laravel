//! The package's errors (the PHP `LifecycleException` family).

use std::time::Duration;

use package_toolkit_for_rust_laravel::retry_after::RetryAfter;

use crate::data::Decision;
use crate::definition::ValidationReport;

/// Everything the package can fail with.
#[derive(Debug, Clone, thiserror::Error, laravel::errors::Status)]
pub enum LifecycleError {
    /// A transition was refused; the message is the first denial's.
    #[error("{}", first_message(.0))]
    #[status(409)]
    TransitionDenied(Box<Decision>),

    /// A rollback was refused; the message is the first denial's.
    #[error("{}", first_message(.0))]
    #[status(409)]
    RollbackDenied(Box<Decision>),

    /// Another transition changed the subject between the lock and the write.
    #[error("The lifecycle [{lifecycle}] of [{subject}] was changed concurrently.")]
    #[status(409)]
    ConcurrentTransition {
        /// `type #id`.
        subject: String,
        /// The lifecycle attribute.
        lifecycle: String,
    },

    /// A schedule changed while the sweep ran it.
    #[error("The lifecycle schedule #{0} was changed concurrently.")]
    #[status(409)]
    ScheduleChanged(i64),

    /// An idempotency key was replayed for another transition.
    #[error(
        "The idempotency key [{key}] was recorded for [{}], not [{}].",
        .recorded.as_deref().unwrap_or("null"),
        .requested.as_deref().unwrap_or("null")
    )]
    #[status(409)]
    IdempotencyConflict {
        /// The key.
        key: String,
        /// The recorded transition.
        recorded: Option<String>,
        /// The requested one.
        requested: Option<String>,
    },

    /// More than one transition leads from the current state to the target.
    #[error("More than one transition leads from [{from}] to [{to}]: {}. Name the transition.", .names.join(", "))]
    AmbiguousTransition {
        /// The current state.
        from: String,
        /// The target.
        to: String,
        /// The candidates.
        names: Vec<String>,
    },

    /// The state attribute was written directly.
    #[error(
        "The lifecycle attribute [{attribute}] of [{subject}] was changed directly. Apply a transition, or wrap deliberate writes in allow_direct_writes()."
    )]
    DirectStateWrite {
        /// `type #id`.
        subject: String,
        /// The attribute.
        attribute: String,
    },

    /// An expiry change the state can't take.
    #[error("{0}")]
    Expiry(String),

    /// History rows are append-only.
    #[error("Lifecycle history is append-only: row #{0} cannot be changed. Use lifecycle:prune.")]
    HistoryIsAppendOnly(i64),

    /// The configuration is invalid.
    #[error("{0}")]
    InvalidConfiguration(String),

    /// A definition has errors.
    #[error("The lifecycle definition [{definition}] is invalid: {}", report_summary(.report))]
    InvalidDefinition {
        /// The definition's name.
        definition: String,
        /// Every issue.
        report: Box<ValidationReport>,
    },

    /// The API was used wrongly.
    #[error("{0}")]
    InvalidUsage(String),

    /// A quota's scope can't be used.
    #[error("{0}")]
    QuotaScope(String),

    /// The subject's tenant context couldn't be restored.
    #[error("{0}")]
    SubjectContextUnavailable(String),

    /// The subject has no stored row.
    #[error("The subject [{0}] is not persisted.")]
    SubjectNotPersisted(String),

    /// The subject is soft-deleted.
    #[error("The subject [{0}] is trashed; restore it before transitioning.")]
    SubjectTrashed(String),

    /// The model, attribute or definition names no lifecycle.
    #[error("{0}")]
    UnknownLifecycle(String),

    /// A state value the definition doesn't declare.
    #[error("The state [{state}] is not declared by [{definition}].")]
    UnknownState {
        /// The value.
        state: String,
        /// The definition's name.
        definition: String,
    },

    /// The subject's lifecycle is not initialized.
    #[error("The lifecycle [{lifecycle}] of [{subject}] is not initialized.")]
    NotInitialized {
        /// `type #id`.
        subject: String,
        /// The lifecycle attribute.
        lifecycle: String,
    },

    /// A database or framework failure.
    #[error("{0}")]
    Framework(laravel::Error),
}

impl From<laravel::Error> for LifecycleError {
    fn from(error: laravel::Error) -> Self {
        Self::lift(error)
    }
}

fn first_message(decision: &Decision) -> String {
    decision.first().map_or_else(
        || "The transition is not allowed.".to_owned(),
        |denial| denial.message.clone(),
    )
}

fn report_summary(report: &ValidationReport) -> String {
    report
        .errors()
        .iter()
        .map(|issue| format!("[{}] {}", issue.path.as_deref().unwrap_or("-"), issue.message()))
        .collect::<Vec<_>>()
        .join("; ")
}

impl LifecycleError {
    /// The refusal, for a denied transition or rollback.
    #[must_use]
    pub fn decision(&self) -> Option<&Decision> {
        match self {
            Self::TransitionDenied(decision) | Self::RollbackDenied(decision) => Some(decision),
            _ => None,
        }
    }

    /// A denied transition or rollback as a 422 for the host's controller (the PHP
    /// `toValidationException()`): every denial message under `field` (`"transition"` or
    /// `"rollback"` by default), and an invalid payload's field errors under their own keys.
    /// `None` for any other error.
    #[must_use]
    pub fn to_validation_error(&self, field: Option<&str>) -> Option<laravel::validation::ValidationError> {
        let (decision, default) = match self {
            Self::TransitionDenied(decision) => (decision, "transition"),
            Self::RollbackDenied(decision) => (decision, "rollback"),
            _ => return None,
        };
        let field = field.unwrap_or(default);
        let mut input = laravel::validation::InvalidInput::new();
        for denial in &decision.denials {
            if denial.errors.is_empty() {
                input.add(field, denial.message.clone());
                continue;
            }
            for (key, messages) in &denial.errors {
                for message in messages {
                    input.add(key.clone(), message.clone());
                }
            }
        }
        Some(laravel::validation::ValidationError::Invalid(input))
    }

    /// The error as it is, when a framework error wraps one.
    #[must_use]
    pub fn lift(error: laravel::Error) -> Self {
        error.downcast_ref::<Self>().cloned().unwrap_or(Self::Framework(error))
    }

    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self::InvalidUsage(message.into())
    }
}

impl RetryAfter for LifecycleError {
    fn retry_after(&self) -> Option<Duration> {
        let at = self.decision()?.retry_after?;
        let now = crate::time::now();
        let seconds = at.as_second().saturating_sub(now.as_second()).max(0);
        Some(Duration::from_secs(seconds.unsigned_abs()))
    }
}

/// The package's result.
pub type Result<T, E = LifecycleError> = std::result::Result<T, E>;
