//! The queued run of one scheduled row.

use laravel::queue::{Queueable, job};

use crate::actions::internal::Registries;
use crate::actions::run_health_check::RunHealthCheck;
use crate::models::HealthCheck;

/// Runs one row on a worker (queued by `alerts:perform-health-checks`).
#[derive(Debug, Clone, Queueable)]
pub struct HealthCheckJob {
    /// The row.
    pub health_check_id: i64,
}

#[job(name = "alerts.health-check")]
impl HealthCheckJob {
    async fn handle(self) -> laravel::Result<()> {
        // Unmonitored (trashed) or deleted after this job was queued: a run would record history,
        // open an alert and notify for a check nobody monitors.
        let Some(row) = HealthCheck::not_trashed().find(self.health_check_id).await? else {
            return Ok(());
        };
        let registries = Registries::resolve().await?;
        RunHealthCheck::new(registries).execute(row, None).await?;
        Ok(())
    }
}
