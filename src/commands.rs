//! The `lifecycle:*` console commands, with the PHP twin's names, arguments and options.

use std::sync::Arc;

use laravel::console::{Console, command};
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::data::{AdoptAllRequest, PruneOptions, SweepOptions};
use crate::definition::{CompiledDefinition, render_graph};
use crate::engine::pipeline::{RATE_LIMIT_KEY_LIMIT, rate_limit_key_of, stored_rate_limit_key_length};
use crate::enums::GraphFormat;
use crate::error::LifecycleError;
use crate::handle::LifecycleHandle;
use crate::helper::lifecycle;
use crate::subject::{self, SubjectEntry};
use crate::time::iso;

/// A `morph` or `morph:attribute` argument: the subject type and its definition.
async fn target(argument: &str) -> Result<(Arc<SubjectEntry>, String, Arc<CompiledDefinition>), LifecycleError> {
    let (morph, attribute) = match argument.split_once(':') {
        Some((morph, attribute)) => (morph, Some(attribute).filter(|attribute| !attribute.is_empty())),
        None => (argument, None),
    };
    let entry = subject::subjects().await?.get(morph)?;
    let (attribute, definition) = entry.lifecycle(attribute)?;
    let (attribute, definition) = (attribute.to_owned(), Arc::clone(definition));
    Ok((entry, attribute, definition))
}

/// Runs the due expiries and scheduled transitions, and the expiry warnings.
#[command("lifecycle:sweep")]
pub async fn sweep(
    /// At most this many schedules (default: `LIFECYCLE_SCHEDULES_MAX_PER_RUN`).
    #[arg(long)]
    limit: Option<u64>,
    /// Dispatch one job per schedule instead of running them inline.
    #[arg(long)]
    queue: bool,
    /// Skip the expiry warnings.
    #[arg(long)]
    no_warnings: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let options = SweepOptions {
        limit,
        queue: queue.then_some(true),
        skip_warnings: no_warnings,
    };
    let result = lifecycle().await?.run_due_schedules(options).await?;
    let row = [
        result.warned,
        result.executed,
        result.deferred,
        result.failed,
        result.errored,
        result.cancelled,
        result.skipped,
        result.queued,
        result.context_missing,
    ]
    .map(|count| count.to_string());
    console.table(
        [
            "warned",
            "executed",
            "deferred",
            "failed",
            "errored",
            "cancelled",
            "skipped",
            "queued",
            "context missing",
        ],
        [row],
    );
    if result.context_missing > 0 {
        console.warn(format!(
            "{} schedule(s) put off: their subject's tenant context could not be restored (its team was deleted or is \
             missing). Each is checked again after schedules.retry_after and runs once its context is back \
             (last_denial \"context_missing\").",
            result.context_missing
        ));
    }
    Ok(0)
}

/// Deletes old history rows and finished schedules.
#[command("lifecycle:prune")]
pub async fn prune(
    /// Delete history rows older than this many days.
    #[arg(long)]
    history_days: Option<i64>,
    /// Delete finished schedule rows older than this many days.
    #[arg(long)]
    schedule_days: Option<i64>,
    /// Only count what would be deleted.
    #[arg(long)]
    dry_run: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let config = crate::config::LifecycleConfig::current();
    let configured = history_days
        .or(config.history_prune_after_days.0)
        .or(schedule_days)
        .or(config.schedules_prune_after_days.0);
    if configured.is_none() {
        console.info("Nothing to prune: no retention is configured.");
        return Ok(0);
    }
    let options = PruneOptions {
        history_older_than_days: history_days,
        schedules_older_than_days: schedule_days,
        dry_run,
    };
    match lifecycle().await?.prune(options).await {
        Ok(result) => {
            console.info(format!(
                "{} {} history row(s) and {} schedule row(s).",
                if dry_run { "Would delete" } else { "Deleted" },
                result.history_deleted,
                result.schedules_deleted
            ));
            Ok(0)
        }
        Err(error) => {
            console.error(error.to_string());
            Ok(1)
        }
    }
}

/// Adopts the states every live subject of a type holds into the history.
#[command("lifecycle:adopt")]
pub async fn adopt(
    /// The subject type (its morph name).
    model: String,
    /// The lifecycle attribute (default: the first).
    #[arg(long)]
    lifecycle: Option<String>,
    /// Rows per chunk.
    #[arg(long, default_value_t = 500)]
    chunk: u64,
    /// Do not schedule expiries for adopted states.
    #[arg(long)]
    no_expiry: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let mut request = AdoptAllRequest::new(model).chunk(chunk);
    request.lifecycle = lifecycle;
    if no_expiry {
        request = request.without_expiry();
    }
    let report = match crate::helper::lifecycle().await?.adopt_all(request).await {
        Ok(report) => report,
        Err(error) => {
            console.error(error.to_string());
            return Ok(1);
        }
    };
    for skipped in &report.skipped {
        console.warn(format!(
            "Skipped: the tenant context of {} #{} is unavailable.",
            skipped.kind, skipped.id
        ));
    }
    console.info(format!("Adopted {} subject(s).", report.adopted));
    if !report.skipped.is_empty() {
        console.warn(format!(
            "Skipped {} subject(s) whose tenant context could not be restored (their team was deleted or is missing).",
            report.skipped.len()
        ));
    }
    Ok(0)
}

/// Shows a subject's lifecycle: state, freeze, expiry, what the system may do, the history.
#[command("lifecycle:show")]
pub async fn show(
    /// The subject type (its morph name).
    subject: String,
    /// The subject key.
    id: String,
    /// The lifecycle attribute (default: the first).
    #[arg(long)]
    lifecycle: Option<String>,
    /// How many history rows to show.
    #[arg(long, default_value_t = 10)]
    history: u64,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Some(id) = crate::keys::subject(&crate::RefKey::String(id.clone())) else {
        console.error(format!(
            "Only {} subject keys are supported, [{id}] given.",
            crate::keys::described(crate::keys::subject_key_type())
        ));
        return Ok(1);
    };
    match describe(&subject, id, lifecycle, history, console).await {
        Ok(code) => Ok(code),
        Err(error) => {
            console.error(error.to_string());
            Ok(1)
        }
    }
}

async fn describe(
    morph: &str,
    id: crate::keys::SubjectKey,
    lifecycle: Option<String>,
    history: u64,
    console: &mut Console,
) -> Result<u8, LifecycleError> {
    let entry = subject::subjects().await?.get(morph)?;
    let Some(row) = subject::read(&entry, id, false).await? else {
        console.error(format!("No [{morph}] with key [{id}]."));
        return Ok(1);
    };
    let mut handle = LifecycleHandle::new(entry.reference(id)).as_system();
    if let Some(lifecycle) = lifecycle {
        handle = handle.on(lifecycle);
    }
    let definition = handle.definition().await?;
    let attribute = handle.attribute().await?;
    let initialised = row.cell(&attribute).is_some_and(|cell| *cell != subject::Cell::Null);
    let state = if initialised {
        let key = handle.state().await?;
        format!("{} ({key})", definition.state_label(&key))
    } else {
        "not initialised — lifecycle:adopt initialises it".to_owned()
    };
    let allowed = if initialised {
        handle.allowed_transitions(false).await?
    } else {
        Vec::new()
    };
    let names: Vec<String> = allowed.into_iter().map(|transition| transition.name).collect();
    let frozen = if handle.is_frozen().await? {
        format!(
            "until {}",
            handle.frozen_until().await?.map_or_else(|| "unfrozen".to_owned(), iso)
        )
    } else {
        "no".to_owned()
    };
    console.table(
        ["", ""],
        [
            ["lifecycle".to_owned(), attribute],
            ["state".to_owned(), state],
            [
                "entered at".to_owned(),
                handle.entered_at().await?.map_or_else(|| "-".to_owned(), iso),
            ],
            ["version".to_owned(), handle.version().await?.to_string()],
            ["frozen".to_owned(), frozen],
            [
                "expires at".to_owned(),
                handle.expires_at().await?.map_or_else(|| "-".to_owned(), iso),
            ],
            [
                "system can".to_owned(),
                if names.is_empty() {
                    "-".to_owned()
                } else {
                    names.join(", ")
                },
            ],
        ],
    );
    if history > 0 {
        let rows = handle.history(history).await?;
        console.table(
            ["#", "kind", "transition", "from", "to", "at", "reverted"],
            rows.iter().map(|record| {
                [
                    record.id.to_string(),
                    record.kind.as_str().to_owned(),
                    record.transition.clone().unwrap_or_else(|| "-".to_owned()),
                    record.from.clone().unwrap_or_else(|| "-".to_owned()),
                    record.to.clone(),
                    iso(record.occurred_at),
                    if record.reverted {
                        "yes".to_owned()
                    } else {
                        String::new()
                    },
                ]
            }),
        );
    }
    Ok(0)
}

/// Validates lifecycle definitions: the definitions' warnings, the columns they name and the
/// rate limiter keys. Errors already stop the application at boot.
#[command("lifecycle:validate")]
pub async fn validate(
    /// `morph` or `morph:attribute` (default: every lifecycle of every registered subject).
    definition: Vec<String>,
    /// Fail on warnings too.
    #[arg(long)]
    strict: bool,
    console: &mut Console,
) -> laravel::Result<u8> {
    let targets = if definition.is_empty() {
        let mut targets = Vec::new();
        for entry in subject::subjects().await?.all() {
            for (attribute, _) in &entry.lifecycles {
                targets.push(format!("{}:{attribute}", entry.morph));
            }
        }
        targets
    } else {
        definition
    };
    if targets.is_empty() {
        let message = "No lifecycle subjects to validate — register them with LifecycleServiceProvider::subject().";
        if strict {
            console.error(message);
            return Ok(1);
        }
        console.info(message);
        return Ok(0);
    }
    let mut failed = false;
    for name in targets {
        let (entry, attribute, definition) = match target(&name).await {
            Ok(found) => found,
            Err(error) => {
                console.error(format!("{name}: {error}"));
                failed = true;
                continue;
            }
        };
        let mut errors: Vec<String> = definition
            .report
            .errors()
            .iter()
            .map(|issue| format!("{}: {}", issue.code.as_str(), issue.message()))
            .collect();
        errors.extend(missing_columns(&entry, &definition));
        errors.extend(oversized_rate_limit_keys(&entry, &attribute, &definition));
        let warnings: Vec<String> = definition
            .report
            .warnings()
            .iter()
            .map(|issue| format!("{}: {}", issue.code.as_str(), issue.message()))
            .collect();
        console.line(format!(
            "{name} — {} error(s), {} warning(s)",
            errors.len(),
            warnings.len()
        ));
        for error in &errors {
            console.line(format!("  error   {error}"));
        }
        for warning in &warnings {
            console.line(format!("  warning {warning}"));
        }
        failed = failed || !errors.is_empty() || (strict && !warnings.is_empty());
    }
    Ok(u8::from(failed))
}

fn missing_columns(entry: &SubjectEntry, definition: &CompiledDefinition) -> Vec<String> {
    let mut missing = Vec::new();
    for state in &definition.states {
        for quota in &state.quotas {
            for column in &quota.scope {
                if !entry.columns.contains(&column.as_str()) {
                    missing.push(format!(
                        "invalid_identifier: The quota [{}] is scoped by [{column}], which the table [{}] does not have.",
                        quota.name, entry.table
                    ));
                }
            }
        }
        let attribute = state.ttl.as_ref().and_then(|ttl| ttl.attribute.clone());
        for column in state.stamps.iter().chain(attribute.as_ref()) {
            if !entry.columns.contains(&column.as_str()) {
                missing.push(format!(
                    "invalid_identifier: The state [{}] names the column [{column}], which the table [{}] does not have.",
                    state.key, entry.table
                ));
            }
        }
    }
    missing
}

fn oversized_rate_limit_keys(entry: &SubjectEntry, attribute: &str, definition: &CompiledDefinition) -> Vec<String> {
    let prefix = crate::config::LifecycleConfig::current().rate_limits_prefix;
    // The longest key of each type (the PHP `keyLength`).
    let key = "0".repeat(crate::keys::key_length(crate::keys::subject_key_type()));
    let actor_key = "0".repeat(crate::keys::key_length(crate::keys::actor_key_type()));
    let mut oversized = Vec::new();
    for transition in &definition.transitions {
        if transition.rate_limits.is_empty() {
            continue;
        }
        let actors: Vec<Option<ModelRef>> = std::iter::once(None)
            .chain(
                transition
                    .actor_types
                    .iter()
                    .map(|kind| Some(ModelRef::new(kind.clone(), actor_key.clone()))),
            )
            .collect();
        let longest = actors
            .iter()
            .map(|actor| {
                stored_rate_limit_key_length(&rate_limit_key_of(
                    &prefix,
                    entry.morph,
                    attribute,
                    &transition.name,
                    actor.as_ref(),
                    Some(&key),
                ))
            })
            .max()
            .unwrap_or(0);
        if longest > RATE_LIMIT_KEY_LIMIT {
            oversized.push(format!(
                "rate_limit_key_too_long: The rate limiter key of [{}] is {longest} bytes long; at most \
                 {RATE_LIMIT_KEY_LIMIT} fit.",
                transition.name
            ));
        }
    }
    oversized
}

/// Renders a lifecycle as a Mermaid or Graphviz DOT graph.
#[command("lifecycle:graph")]
pub async fn graph(
    /// `morph` or `morph:attribute`.
    definition: String,
    /// `mermaid` or `dot` (default: `LIFECYCLE_GRAPH_DEFAULT_FORMAT`).
    #[arg(long)]
    format: Option<String>,
    /// Write the graph to this file instead of printing it.
    #[arg(long)]
    output: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let format = match format.as_deref().filter(|format| !format.is_empty()) {
        None => crate::config::LifecycleConfig::current().graph_default_format,
        Some(text) => {
            let Ok(format) = text.parse::<GraphFormat>() else {
                console.error(format!("Unknown format [{text}]; use mermaid or dot."));
                return Ok(1);
            };
            format
        }
    };
    let compiled = match target(&definition).await {
        Ok((_, _, compiled)) => compiled,
        Err(error) => {
            console.error(error.to_string());
            return Ok(1);
        }
    };
    let graph = render_graph(&compiled, format);
    match output.filter(|output| !output.is_empty()) {
        Some(path) => {
            if tokio::fs::write(&path, &graph).await.is_err() {
                console.error(format!("Cannot write the graph to {path}."));
                return Ok(1);
            }
            console.info(format!("Written to {path}."));
        }
        None => console.line(graph.trim_end_matches('\n')),
    }
    Ok(0)
}
