//! The contract's implementation: thin methods, one action each.

use std::sync::Arc;

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use package_toolkit_for_rust_laravel::{app, async_trait};

use crate::actions::internal::owner_id;
use crate::actions::{
    self, BuildHealthReport, MuteAlerts, PruneAlertSilences, PruneHealthCheckRuns, ReconfigureHealthCheck,
    RunDueHealthChecks, RunHealthCheckNow, ScheduleHealthCheck, UnmuteAlerts, UnscheduleHealthCheck,
};
use crate::check::{Check, CheckTarget, Checks};
use crate::config::AlertsConfig;
use crate::contract::HealthApi;
use crate::data::{self, ReportScope};
use crate::error::AlertsError;
use crate::models::alert_silence_scopes::reaching;
use crate::models::{AlertSilence, HealthCheck};
use crate::report::HealthReport;
use crate::result::CheckResult;
use crate::silences::SilenceSnapshot;

/// The real health API, for dependency injection. Resolve it as `dyn HealthApi` (see
/// [`health()`](crate::health)) so a test can swap in the fake.
#[derive(Debug, Clone)]
pub struct HealthManager {
    checks: Arc<Checks>,
}

impl HealthManager {
    /// A manager over the `checks` registry.
    pub fn new(checks: Arc<Checks>) -> Self {
        Self { checks }
    }
}

#[async_trait]
impl HealthApi for HealthManager {
    fn register(&self, check: Arc<dyn Check>) -> Result<(), AlertsError> {
        self.checks.register(check)
    }

    fn find(&self, key: &str) -> Option<Arc<dyn Check>> {
        self.checks.find(key)
    }

    fn all(&self) -> Vec<Arc<dyn Check>> {
        self.checks.all()
    }

    async fn report(&self, scope: ReportScope) -> Result<HealthReport, AlertsError> {
        running("HealthManager::report()")?;
        BuildHealthReport::new().await?.execute(scope).await
    }

    async fn run_due(&self) -> Result<u64, AlertsError> {
        running("HealthManager::run_due()")?;
        RunDueHealthChecks::new().execute().await
    }

    async fn prune(&self, days: Option<i64>) -> Result<u64, AlertsError> {
        running("HealthManager::prune()")?;
        PruneHealthCheckRuns::new().execute(days).await
    }

    async fn run_for(&self, owner: &ModelRef, target: CheckTarget) -> Result<CheckResult, AlertsError> {
        running("HealthManager::run_for()")?;
        RunHealthCheckNow::new().await?.execute(owner, target).await
    }

    async fn schedule_for(
        &self,
        owner: &ModelRef,
        data: data::ScheduleHealthCheck,
    ) -> Result<HealthCheck, AlertsError> {
        running("HealthManager::schedule_for()")?;
        ScheduleHealthCheck::new().await?.execute(owner, data).await
    }

    async fn reconfigure_for(
        &self,
        owner: &ModelRef,
        row: HealthCheck,
        changes: data::ReconfigureHealthCheck,
    ) -> Result<HealthCheck, AlertsError> {
        running("HealthManager::reconfigure_for()")?;
        ReconfigureHealthCheck::new().await?.execute(owner, row, changes).await
    }

    async fn unschedule_for(&self, owner: &ModelRef, target: CheckTarget) -> Result<u64, AlertsError> {
        running("HealthManager::unschedule_for()")?;
        UnscheduleHealthCheck::new().execute(owner, target).await
    }

    async fn scheduled_for(&self, owner: &ModelRef) -> Result<Vec<HealthCheck>, AlertsError> {
        running("HealthManager::scheduled_for()")?;
        Ok(HealthCheck::of_owner(owner, owner_id(owner)?)
            .filter(HealthCheck::frequency.is_not_null())
            .order_by(HealthCheck::id)
            .get()
            .await?)
    }

    async fn mute_for(
        &self,
        key: &str,
        until: Option<Timestamp>,
        owner: Option<&ModelRef>,
        reason: Option<&str>,
    ) -> Result<AlertSilence, AlertsError> {
        running("HealthManager::mute_for()")?;
        MuteAlerts::new().execute(key, until, owner, reason).await
    }

    async fn unmute_for(&self, key: &str, owner: Option<&ModelRef>) -> Result<u64, AlertsError> {
        running("HealthManager::unmute_for()")?;
        UnmuteAlerts::new().execute(key, owner).await
    }

    async fn muted_for(&self, key: &str, owner: Option<&ModelRef>) -> Result<bool, AlertsError> {
        running("HealthManager::muted_for()")?;
        if !AlertsConfig::current().silence {
            return Ok(false);
        }
        let query = AlertSilence::active(crate::now()).filter(AlertSilence::key.eq(key));
        let query = match owner {
            Some(owner) => query.filter(reaching(&owner.kind, owner_id(owner)?)),
            None => query,
        };
        Ok(query.exists().await?)
    }

    async fn silences_for(&self, owner: Option<&ModelRef>) -> Result<Vec<AlertSilence>, AlertsError> {
        running("HealthManager::silences_for()")?;
        let query = AlertSilence::active(crate::now());
        let query = match owner {
            Some(owner) => query.filter(reaching(&owner.kind, owner_id(owner)?)),
            None => query,
        };
        Ok(query.order_by(AlertSilence::id).get().await?)
    }

    async fn silence_snapshot_for(&self, at: Timestamp) -> Result<SilenceSnapshot, AlertsError> {
        running("HealthManager::silence_snapshot_for()")?;
        actions::snapshot(at).await
    }

    async fn prune_silences_for(&self, days: Option<i64>) -> Result<u64, AlertsError> {
        running("HealthManager::prune_silences_for()")?;
        PruneAlertSilences::new().execute(days).await
    }
}

/// `Ok` inside a running application: the API reads config and the database, so outside one it
/// returns an error instead of panicking.
fn running(what: &str) -> Result<(), AlertsError> {
    Ok(app::ensure_running(what)?)
}
