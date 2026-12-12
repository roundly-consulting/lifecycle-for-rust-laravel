//! The package settings (`LIFECYCLE_*`).

use std::fmt;
use std::str::FromStr;

use laravel::config::Section;
use package_toolkit_for_rust_laravel::config::Ranged;

use crate::enums::GraphFormat;
use crate::time::Interval;

// One switch per PHP config flag: the twin's settings, one to one.
#[allow(clippy::struct_excessive_bools)]
/// The package's settings, read from the environment (the PHP twin's `config/lifecycle.php`).
///
/// Settings the PHP twin keeps in the config file without an env variable read
/// `LIFECYCLE_<SECTION>_<KEY>` here; hosts may also change them in code with
/// `config.section_mut::<LifecycleConfig>()`.
#[derive(Clone, Debug, Section)]
pub struct LifecycleConfig {
    /// Run the package migrations (`LIFECYCLE_RUN_MIGRATIONS`); off when the host copies them.
    #[env("LIFECYCLE_RUN_MIGRATIONS", default = true)]
    pub run_migrations: bool,

    /// The subjects' key type (`LIFECYCLE_KEY_TYPE`): the build's ([`subject_key_type`](crate::subject_key_type)).
    #[env("LIFECYCLE_KEY_TYPE", default = "bigint")]
    pub key_type: String,

    /// The actors' key type (`LIFECYCLE_ACTOR_KEY_TYPE`): the build's ([`actor_key_type`](crate::actor_key_type)).
    #[env("LIFECYCLE_ACTOR_KEY_TYPE", default = "bigint")]
    pub actor_key_type: String,

    /// Without an explicit actor, act as the request's authenticated user
    /// (`LIFECYCLE_ACTOR_FROM_AUTH`); needs the [`ActorFromAuth`](crate::ActorFromAuth) middleware
    /// on the route.
    #[env("LIFECYCLE_ACTOR_FROM_AUTH", default = true)]
    pub actor_from_auth: bool,

    /// Refuse direct writes to a lifecycle attribute (`LIFECYCLE_STRICT_WRITES`).
    #[env("LIFECYCLE_STRICT_WRITES", default = true)]
    pub strict_writes: bool,

    /// How often a transaction runs again after a deadlock (`LIFECYCLE_TRANSACTION_ATTEMPTS`, 1–10).
    #[env("LIFECYCLE_TRANSACTION_ATTEMPTS", default = "3")]
    pub transaction_attempts: Ranged<1, 10>,

    /// Keep the validated payload in the history (`LIFECYCLE_HISTORY_STORE_PAYLOAD`).
    #[env("LIFECYCLE_HISTORY_STORE_PAYLOAD", default = true)]
    pub history_store_payload: bool,

    /// The cap of a history row's context JSON (`LIFECYCLE_HISTORY_MAX_CONTEXT_BYTES`).
    #[env("LIFECYCLE_HISTORY_MAX_CONTEXT_BYTES", default = "16384")]
    pub history_max_context_bytes: Ranged<1024, 1_048_576>,

    /// The cap of a reason (`LIFECYCLE_HISTORY_REASON_MAX_LENGTH`, 1–10000).
    #[env("LIFECYCLE_HISTORY_REASON_MAX_LENGTH", default = "1000")]
    pub history_reason_max_length: Ranged<1, 10_000>,

    /// Delete a subject's lifecycle rows when it is deleted for good
    /// (`LIFECYCLE_HISTORY_PURGE_ON_FORCE_DELETE`).
    #[env("LIFECYCLE_HISTORY_PURGE_ON_FORCE_DELETE", default = true)]
    pub history_purge_on_force_delete: bool,

    /// The `lifecycle:prune` default for history rows (`LIFECYCLE_HISTORY_PRUNE_AFTER_DAYS`;
    /// unset = never).
    #[env("LIFECYCLE_HISTORY_PRUNE_AFTER_DAYS", default = "")]
    pub history_prune_after_days: Days,

    /// How long a transition stays reversible without a window of its own
    /// (`LIFECYCLE_ROLLBACK_DEFAULT_WINDOW`; unset = unlimited).
    #[env("LIFECYCLE_ROLLBACK_DEFAULT_WINDOW")]
    pub rollback_default_window: Option<Interval>,

    /// How many rows one rollback reverts at most (`LIFECYCLE_ROLLBACK_MAX_STEPS`, 1–1000).
    #[env("LIFECYCLE_ROLLBACK_MAX_STEPS", default = "50")]
    pub rollback_max_steps: Ranged<1, 1000>,

    /// The sweep's keyset batch (`LIFECYCLE_SCHEDULES_BATCH_SIZE`, 1–10000).
    #[env("LIFECYCLE_SCHEDULES_BATCH_SIZE", default = "500")]
    pub schedules_batch_size: Ranged<1, 10_000>,

    /// Schedules per sweep at most (`LIFECYCLE_SCHEDULES_MAX_PER_RUN`, 1–1000000).
    #[env("LIFECYCLE_SCHEDULES_MAX_PER_RUN", default = "10000")]
    pub schedules_max_per_run: Ranged<1, 1_000_000>,

    /// Attempts of a retryable schedule (`LIFECYCLE_SCHEDULES_MAX_ATTEMPTS`, 1–100).
    #[env("LIFECYCLE_SCHEDULES_MAX_ATTEMPTS", default = "5")]
    pub schedules_max_attempts: Ranged<1, 100>,

    /// The wait before a retry (`LIFECYCLE_SCHEDULES_RETRY_AFTER`).
    #[env("LIFECYCLE_SCHEDULES_RETRY_AFTER", default = "5 minutes")]
    pub schedules_retry_after: Interval,

    /// Dispatch one job per schedule (`LIFECYCLE_QUEUE_SWEEPS`).
    #[env("LIFECYCLE_QUEUE_SWEEPS", default = false)]
    pub queue_sweeps: bool,

    /// The queue connection of those jobs (`LIFECYCLE_QUEUE_CONNECTION`).
    #[env("LIFECYCLE_QUEUE_CONNECTION")]
    pub queue_connection: Option<String>,

    /// The queue of those jobs (`LIFECYCLE_QUEUE`).
    #[env("LIFECYCLE_QUEUE")]
    pub queue: Option<String>,

    /// The `lifecycle:prune` default for finished schedules
    /// (`LIFECYCLE_SCHEDULES_PRUNE_AFTER_DAYS`; `never` = never).
    #[env("LIFECYCLE_SCHEDULES_PRUNE_AFTER_DAYS", default = "30")]
    pub schedules_prune_after_days: Days,

    /// The rate limiter key prefix (`LIFECYCLE_RATE_LIMITS_PREFIX`).
    #[env("LIFECYCLE_RATE_LIMITS_PREFIX", default = "lifecycle")]
    pub rate_limits_prefix: String,

    /// The default graph format (`LIFECYCLE_GRAPH_DEFAULT_FORMAT`: `mermaid` or `dot`).
    #[env("LIFECYCLE_GRAPH_DEFAULT_FORMAT", default = "mermaid")]
    pub graph_default_format: GraphFormat,

    /// The time zone of instants in messages (`LIFECYCLE_DISPLAY_TIMEZONE`; PHP uses
    /// `app.timezone`, which Laravel Rust doesn't have).
    #[env("LIFECYCLE_DISPLAY_TIMEZONE", default = "UTC")]
    pub display_timezone: DisplayZone,
}

/// A number of days (1–36500), or never (`never`; the framework reads `null` as unset, which
/// keeps the default).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Days(pub Option<i64>);

impl FromStr for Days {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let value = value.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("never") {
            return Ok(Self(None));
        }
        match value.parse::<i64>() {
            Ok(days) if (1..=36_500).contains(&days) => Ok(Self(Some(days))),
            _ => Err(format!("expected a number of days between 1 and 36500, got [{value}]")),
        }
    }
}

impl From<&str> for Days {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// Panics on an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        match value.parse() {
            Ok(days) => days,
            Err(error) => panic!("the default `{value}` is invalid: {error}"),
        }
    }
}

impl fmt::Display for Days {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(days) => write!(formatter, "{days}"),
            None => Ok(()),
        }
    }
}

/// An IANA time zone name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayZone(pub String);

impl FromStr for DisplayZone {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        laravel::time::tz::TimeZone::get(value).map_err(|error| format!("unknown time zone [{value}]: {error}"))?;
        Ok(Self(value.to_owned()))
    }
}

impl From<&str> for DisplayZone {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// Panics on an unknown zone: a bug in the package.
    fn from(value: &str) -> Self {
        match value.parse() {
            Ok(zone) => zone,
            Err(error) => panic!("{error}"),
        }
    }
}

impl fmt::Display for DisplayZone {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl LifecycleConfig {
    /// The current settings.
    #[must_use]
    pub fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }

    /// The key types must be the ones this build stores ([`subject_key_type`](crate::subject_key_type),
    /// [`actor_key_type`](crate::actor_key_type)): the morph id columns' types are fixed at compile
    /// time.
    ///
    /// # Errors
    ///
    /// A message naming the setting otherwise.
    pub fn validate(&self) -> Result<(), String> {
        for (key, value, built, features) in [
            (
                "LIFECYCLE_KEY_TYPE",
                &self.key_type,
                crate::keys::subject_key_type(),
                "`uuid-keys` or `ulid-keys`",
            ),
            (
                "LIFECYCLE_ACTOR_KEY_TYPE",
                &self.actor_key_type,
                crate::keys::actor_key_type(),
                "`uuid-actor-keys` or `ulid-actor-keys`",
            ),
        ] {
            if !["bigint", "uuid", "ulid"].contains(&value.as_str()) {
                return Err(format!(
                    "[{key}] must be \"bigint\", \"uuid\" or \"ulid\", [{value}] given."
                ));
            }
            if value != built {
                return Err(format!(
                    "[{key}] must be \"{built}\", the type this build stores (enable the {features} feature for another), [{value}] given."
                ));
            }
        }
        Ok(())
    }
}
