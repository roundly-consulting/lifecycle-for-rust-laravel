//! The engine: the PHP `Engine` namespace, type-erased over host rows.

pub(crate) mod executor;
pub(crate) mod history;
pub(crate) mod ops;
pub(crate) mod pipeline;
pub(crate) mod quotas;
pub(crate) mod records;
pub(crate) mod rollback;
pub(crate) mod schedules;
pub(crate) mod sweep;

use std::sync::Arc;

use laravel::db;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::config::LifecycleConfig;
use crate::context::Subject;
use crate::definition::CompiledDefinition;
use crate::error::LifecycleError;
use crate::keys::SubjectKey;
use crate::subject::{self, RawRow, SubjectEntry};

/// One subject's lifecycle: who, which column, which definition.
#[derive(Clone)]
pub(crate) struct Target {
    pub entry: Arc<SubjectEntry>,
    pub id: SubjectKey,
    pub lifecycle: String,
    pub definition: Arc<CompiledDefinition>,
}

impl Target {
    pub(crate) async fn of(subject: &ModelRef, lifecycle: Option<&str>) -> Result<Self, LifecycleError> {
        let (entry, id) = subject::resolve(subject).await?;
        Self::in_entry(entry, id, lifecycle)
    }

    pub(crate) fn in_entry(
        entry: Arc<SubjectEntry>,
        id: SubjectKey,
        lifecycle: Option<&str>,
    ) -> Result<Self, LifecycleError> {
        let (attribute, definition) = entry.lifecycle(lifecycle)?;
        let (lifecycle, definition) = (attribute.to_owned(), Arc::clone(definition));
        Ok(Self {
            entry,
            id,
            lifecycle,
            definition,
        })
    }

    pub(crate) fn reference(&self) -> ModelRef {
        self.entry.reference(self.id)
    }

    pub(crate) fn describe(&self) -> String {
        self.entry.describe(self.id)
    }

    /// The stored row (locked inside a transaction when `lock`).
    pub(crate) async fn row(&self, lock: bool) -> Result<RawRow, LifecycleError> {
        subject::read(&self.entry, self.id, lock)
            .await?
            .ok_or_else(|| LifecycleError::SubjectNotPersisted(self.describe()))
    }

    /// The row, refusing a trashed subject unless allowed.
    pub(crate) async fn locked(&self, allow_trashed: bool) -> Result<RawRow, LifecycleError> {
        let row = self.row(true).await?;
        if !allow_trashed && row.trashed(&self.entry) {
            return Err(LifecycleError::SubjectTrashed(self.describe()));
        }
        Ok(row)
    }

    pub(crate) fn subject(&self, row: &RawRow) -> Subject {
        row.subject(&self.entry, self.id)
    }

    /// The state key the row holds (`None` when the column is NULL).
    pub(crate) fn raw_state(&self, row: &RawRow) -> Option<String> {
        row.cell(&self.lifecycle).and_then(subject::Cell::as_text)
    }

    /// The declared state key the row holds.
    pub(crate) fn current(&self, row: &RawRow) -> Result<String, LifecycleError> {
        let raw = self.raw_state(row).ok_or_else(|| LifecycleError::NotInitialized {
            subject: self.describe(),
            lifecycle: self.lifecycle.clone(),
        })?;
        self.key(&raw)
    }

    /// A stored value as a declared key.
    pub(crate) fn key(&self, raw: &str) -> Result<String, LifecycleError> {
        if self.definition.has_state(raw) {
            Ok(raw.to_owned())
        } else {
            Err(LifecycleError::UnknownState {
                state: raw.to_owned(),
                definition: self.definition.name.clone(),
            })
        }
    }

    /// A key as the host column stores it (integer states as integers).
    pub(crate) fn encode(&self, key: &str) -> Value {
        self.definition
            .int_of(key)
            .map_or_else(|| Value::String(key.to_owned()), Value::from)
    }
}

/// Check (no writes, no lock) or apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Check,
    Apply,
}

/// Runs `work` in a transaction, again after a deadlock (`transaction_attempts`).
pub(crate) async fn transaction<T, F>(work: F) -> Result<T, LifecycleError>
where
    F: AsyncFnOnce() -> Result<T, LifecycleError> + Clone,
{
    let attempts = u32::try_from(LifecycleConfig::current().transaction_attempts.get()).unwrap_or(1);
    Box::pin(db::transaction_with_attempts(attempts, async move |_tx| {
        work().await.map_err(laravel::Error::from)
    }))
    .await
    .map_err(LifecycleError::lift)
}

/// The tenant context hook of the running application: the bound one, else the teams bridge
/// when the `teams` feature is on (PHP's default with teams-for-laravel installed), else none.
pub(crate) async fn subject_context() -> Arc<dyn subject::RestoresSubjectContext> {
    match laravel::resolve::<dyn subject::RestoresSubjectContext>().await {
        Ok(context) => Arc::from(context),
        #[cfg(feature = "teams")]
        Err(_) => Arc::new(crate::bridges::teams::TeamsSubjectContext),
        #[cfg(not(feature = "teams"))]
        Err(_) => Arc::new(subject::NoSubjectContext),
    }
}
