//! The facade surface: everything the package offers an application.

use std::sync::Arc;

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::check::{Check, CheckTarget};
use crate::data::{ReconfigureHealthCheck, ReportScope, ScheduleHealthCheck};
use crate::enums::Status;
use crate::error::AlertsError;
use crate::models::{AlertSilence, HealthCheck};
use crate::report::HealthReport;
use crate::result::CheckResult;
use crate::silences::SilenceSnapshot;

/// Everything the package offers an application (the PHP `Health` facade). [`HealthManager`]
/// runs the real thing; [`HealthFake`] answers from memory and records every call.
///
/// The owner-scoped methods (`*_for`) are what [`OwnerHealth`] and [`HasHealthChecks`] call;
/// the silence methods are what [`Silences`] calls.
///
/// [`HealthManager`]: crate::HealthManager
/// [`HealthFake`]: crate::HealthFake
/// [`OwnerHealth`]: crate::OwnerHealth
/// [`HasHealthChecks`]: crate::HasHealthChecks
/// [`Silences`]: crate::Silences
#[async_trait]
pub trait HealthApi: Send + Sync {
    /// Registers `check` under its key (replacing one registered under the same key).
    ///
    /// # Errors
    ///
    /// When its default escalation policy has a threshold below 1.
    fn register(&self, check: Arc<dyn Check>) -> Result<(), AlertsError>;

    /// The check registered under `key`.
    fn find(&self, key: &str) -> Option<Arc<dyn Check>>;

    /// Every registered check, in registration order.
    fn all(&self) -> Vec<Arc<dyn Check>>;

    /// The health report (every owner's rows unless `scope` narrows it).
    ///
    /// # Errors
    ///
    /// A database failure.
    async fn report(&self, scope: ReportScope) -> Result<HealthReport, AlertsError>;

    /// The overall status of the report of `tags` (every row when `None`).
    ///
    /// # Errors
    ///
    /// A database failure.
    async fn status(&self, tags: Option<Vec<String>>) -> Result<Status, AlertsError> {
        let scope = ReportScope {
            tags,
            ..ReportScope::default()
        };
        Ok(self.report(scope).await?.overall())
    }

    /// Queues the due checks; returns how many were queued.
    ///
    /// # Errors
    ///
    /// A database, cache or queue failure.
    async fn run_due(&self) -> Result<u64, AlertsError>;

    /// Deletes run history older than `days` (default `ALERTS_HISTORY_RETENTION`).
    ///
    /// # Errors
    ///
    /// [`AlertsError::InvalidRetention`] below 1, or a database failure.
    async fn prune(&self, days: Option<i64>) -> Result<u64, AlertsError>;

    /// Runs `target` for `owner` now, through the full pipeline.
    ///
    /// # Errors
    ///
    /// See [`RunHealthCheckNow`](crate::actions::RunHealthCheckNow).
    async fn run_for(&self, owner: &ModelRef, target: CheckTarget) -> Result<CheckResult, AlertsError>;

    /// Schedules a check for `owner`.
    ///
    /// # Errors
    ///
    /// See [`ScheduleHealthCheck`](crate::actions::ScheduleHealthCheck).
    async fn schedule_for(&self, owner: &ModelRef, data: ScheduleHealthCheck) -> Result<HealthCheck, AlertsError>;

    /// Changes `owner`'s schedule `row`.
    ///
    /// # Errors
    ///
    /// See [`ReconfigureHealthCheck`](crate::actions::ReconfigureHealthCheck).
    async fn reconfigure_for(
        &self,
        owner: &ModelRef,
        row: HealthCheck,
        changes: ReconfigureHealthCheck,
    ) -> Result<HealthCheck, AlertsError>;

    /// Stops monitoring `target` for `owner`; returns how many rows were removed.
    ///
    /// # Errors
    ///
    /// See [`UnscheduleHealthCheck`](crate::actions::UnscheduleHealthCheck).
    async fn unschedule_for(&self, owner: &ModelRef, target: CheckTarget) -> Result<u64, AlertsError>;

    /// `owner`'s live scheduled rows, oldest first (on-demand rows aren't listed).
    ///
    /// # Errors
    ///
    /// A database failure.
    async fn scheduled_for(&self, owner: &ModelRef) -> Result<Vec<HealthCheck>, AlertsError>;

    /// Mutes `key` (a check key, a tag or `*`) until `until`, for `owner` or globally.
    ///
    /// # Errors
    ///
    /// See [`MuteAlerts`](crate::actions::MuteAlerts).
    async fn mute_for(
        &self,
        key: &str,
        until: Option<Timestamp>,
        owner: Option<&ModelRef>,
        reason: Option<&str>,
    ) -> Result<AlertSilence, AlertsError>;

    /// Lifts the silences on `key` (the global ones, or `owner`'s).
    ///
    /// # Errors
    ///
    /// A database failure.
    async fn unmute_for(&self, key: &str, owner: Option<&ModelRef>) -> Result<u64, AlertsError>;

    /// Whether a silence on exactly `key` is in force now (global or `owner`'s).
    ///
    /// # Errors
    ///
    /// A database failure.
    async fn muted_for(&self, key: &str, owner: Option<&ModelRef>) -> Result<bool, AlertsError>;

    /// The silences in force now: all, or the global ones plus `owner`'s.
    ///
    /// # Errors
    ///
    /// A database failure.
    async fn silences_for(&self, owner: Option<&ModelRef>) -> Result<Vec<AlertSilence>, AlertsError>;

    /// Every silence in force at `at`, to ask of any number of rows whether they are muted.
    ///
    /// # Errors
    ///
    /// A database failure.
    async fn silence_snapshot_for(&self, at: Timestamp) -> Result<SilenceSnapshot, AlertsError>;

    /// Deletes silences that ended more than `days` ago (default `ALERTS_SILENCE_RETENTION`).
    ///
    /// # Errors
    ///
    /// [`AlertsError::InvalidSilenceRetention`] below 1, or a database failure.
    async fn prune_silences_for(&self, days: Option<i64>) -> Result<u64, AlertsError>;
}
