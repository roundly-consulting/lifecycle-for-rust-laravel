//! The reactions to host model writes and the queued schedule run: building blocks the
//! provider's listeners and the job call.

use std::sync::Arc;

use crate::engine::ops;
use crate::error::LifecycleError;
use crate::subject::SubjectEntry;

/// Starts the histories of a new subject (its `Created` event).
pub(crate) struct InitializeLifecycle;

impl InitializeLifecycle {
    pub(crate) async fn execute(entry: &Arc<SubjectEntry>, id: crate::keys::SubjectKey) -> Result<(), LifecycleError> {
        ops::initialize(entry, id).await
    }
}

/// Adopts a state written around the engine and follows the expiry attribute (`Updated`).
pub(crate) struct SubjectSaved;

impl SubjectSaved {
    pub(crate) async fn execute(
        entry: &Arc<SubjectEntry>,
        id: crate::keys::SubjectKey,
        changed: &[&str],
    ) -> Result<(), LifecycleError> {
        ops::subject_saved(entry, id, changed).await
    }
}

/// Pauses the schedules of a trashed subject, or purges a deleted one's rows.
pub(crate) struct SubjectDeleted;

impl SubjectDeleted {
    pub(crate) async fn execute(
        entry: &Arc<SubjectEntry>,
        id: crate::keys::SubjectKey,
        forced: bool,
    ) -> Result<(), LifecycleError> {
        ops::subject_deleted(entry, id, forced).await
    }
}

/// Resumes the schedules of a restored subject.
pub(crate) struct SubjectRestored;

impl SubjectRestored {
    pub(crate) async fn execute(entry: &Arc<SubjectEntry>, id: crate::keys::SubjectKey) -> Result<(), LifecycleError> {
        ops::subject_restored(entry, id).await
    }
}
