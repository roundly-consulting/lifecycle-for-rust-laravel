//! The queued run of one due schedule.

use laravel::cache;
use laravel::queue::{Queueable, job};
use laravel::time::ToSpan;

use crate::config::LifecycleConfig;
use crate::engine::sweep;
use crate::error::LifecycleError;
use crate::time;

/// Runs one due schedule on a worker (the sweep queues it when `LIFECYCLE_QUEUE_SWEEPS` is on).
/// At most one is queued per schedule at a time; it runs once and is never retried by the queue:
/// the schedule's own attempts take care of that.
#[derive(Debug, Queueable)]
pub struct RunScheduledTransitionJob {
    /// The schedule row.
    pub schedule_id: i64,
}

fn unique_key(schedule_id: i64) -> String {
    format!("lifecycle:schedule-job:{schedule_id}")
}

impl RunScheduledTransitionJob {
    /// Queues the run unless one is already queued: `false` when it was.
    pub(crate) async fn dispatch_for(schedule_id: i64) -> Result<bool, LifecycleError> {
        if !cache::add(&unique_key(schedule_id), true, 1.hours()).await? {
            return Ok(false);
        }
        let config = LifecycleConfig::current();
        let pending = Self { schedule_id }.dispatch();
        let pending = match config.queue_connection.as_deref() {
            Some(connection) => pending.on_connection(connection),
            None => pending,
        };
        let pending = match config.queue.as_deref() {
            Some(queue) => pending.on_queue(queue),
            None => pending,
        };
        pending.await?;
        Ok(true)
    }
}

#[job(name = "lifecycle.run-scheduled-transition")]
impl RunScheduledTransitionJob {
    async fn handle(self) -> laravel::Result<()> {
        Box::pin(sweep::run_scheduled(self.schedule_id, time::now())).await;
        cache::forget(&unique_key(self.schedule_id)).await?;
        Ok(())
    }
}
