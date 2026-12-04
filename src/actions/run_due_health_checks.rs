//! Queues the due checks (the PHP twin's `RunDueHealthChecksAction`).

use laravel::cache;
use laravel::time::{Timestamp, ToSpan};

use crate::error::AlertsError;
use crate::jobs::HealthCheckJob;
use crate::models::HealthCheck;

/// The cache key remembering the last tick (as a Unix timestamp).
pub const LAST_TICK: &str = "alerts:due-checks:last-tick";

/// Queues a run for every scheduled check whose cron expression is due now. The scheduler's
/// cadence may be coarser than a check's cron, so each tick remembers its minute and the next
/// one queues every check that came due at any minute since, once. A row whose expression can't
/// be read is skipped and reported, never stopping the rows after it.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunDueHealthChecks;

impl RunDueHealthChecks {
    /// The action.
    pub fn new() -> Self {
        Self
    }

    /// Queues the due checks; returns how many runs were queued.
    ///
    /// # Errors
    ///
    /// A database, cache or queue failure.
    pub async fn execute(&self) -> Result<u64, AlertsError> {
        let now = minute_start(crate::now());
        let since = previous_tick(now).await?;
        let rows = HealthCheck::not_trashed()
            .filter(HealthCheck::frequency.is_not_null())
            .order_by(HealthCheck::id)
            .get()
            .await?;
        let mut queued = 0;
        for row in rows {
            match row.is_due_at(since, now) {
                Ok(true) => {
                    HealthCheckJob {
                        health_check_id: row.id,
                    }
                    .dispatch()
                    .await?;
                    queued += 1;
                }
                Ok(false) => {}
                Err(AlertsError::InvalidCron(source)) => laravel::report(AlertsError::CronSkipped {
                    id: row.id,
                    check: row.health_check.clone(),
                    source,
                }),
                Err(error) => return Err(error),
            }
        }
        // The cache has no "forever": ten years outlives any scheduler.
        cache::put(LAST_TICK, now.as_second(), 3650.days()).await?;
        Ok(queued)
    }
}

fn minute_start(moment: Timestamp) -> Timestamp {
    Timestamp::from_second(moment.as_second() - moment.as_second().rem_euclid(60)).unwrap_or(moment)
}

async fn previous_tick(now: Timestamp) -> Result<Option<Timestamp>, AlertsError> {
    let previous: Option<i64> = cache::get(LAST_TICK).await.unwrap_or(None);
    Ok(previous
        .filter(|previous| *previous < now.as_second())
        .and_then(|previous| Timestamp::from_second(previous).ok()))
}
