//! Owner-scoped and silence handles (the PHP twin's `NotifiableHealth`,
//! `PendingScheduledCheck` and `Silences`). Every call goes through [`health()`], so a
//! swapped-in fake sees it.

use std::collections::BTreeMap;

use laravel::container::Inject;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::check::CheckTarget;
use crate::contract::HealthApi;
use crate::data::{ReconfigureHealthCheck, ReportScope, ScheduleHealthCheck};
use crate::enums::{Frequency, Status};
use crate::error::AlertsError;
use crate::models::{AlertSilence, HealthCheck};
use crate::options::Escalation;
use crate::report::HealthReport;
use crate::result::CheckResult;
use crate::silences::SilenceSnapshot;

/// The application's health API (the PHP `Health` facade): the manager, or the fake a test
/// swapped in.
///
/// # Errors
///
/// [`NoApplication`](package_toolkit_for_rust_laravel::app::NoApplication) outside a running
/// application (never a panic), or when the provider isn't registered.
pub async fn health() -> Result<Inject<dyn HealthApi>, AlertsError> {
    Ok(package_toolkit_for_rust_laravel::app::resolve::<dyn HealthApi>().await?)
}

/// One owner's health checks (PHP's `Health::for($owner)`).
///
/// ```ignore
/// let result = OwnerHealth::new(ModelRef::of(&team)).run("db").await?;
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct OwnerHealth {
    owner: ModelRef,
}

impl OwnerHealth {
    /// The health checks of `owner`.
    pub fn new(owner: ModelRef) -> Self {
        Self { owner }
    }

    /// The owner.
    pub fn owner(&self) -> &ModelRef {
        &self.owner
    }

    /// Runs a check now: a row of the owner's as it is, a key or check through their oldest
    /// scheduled row, or else through an on-demand row.
    ///
    /// # Errors
    ///
    /// See [`RunHealthCheckNow`](crate::actions::RunHealthCheckNow).
    pub async fn run(&self, target: impl Into<CheckTarget>) -> Result<CheckResult, AlertsError> {
        health().await?.run_for(&self.owner, target.into()).await
    }

    /// The report of the owner's rows.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn report(&self, scope: ReportScope) -> Result<HealthReport, AlertsError> {
        health()
            .await?
            .report(ReportScope {
                owner: Some(self.owner.clone()),
                ..scope
            })
            .await
    }

    /// The overall status of the owner's rows (of `tags`).
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn status(&self, tags: Option<Vec<String>>) -> Result<Status, AlertsError> {
        let scope = ReportScope {
            tags,
            ..ReportScope::default()
        };
        Ok(self.report(scope).await?.overall())
    }

    /// A schedule of `check` to configure and [`save`](PendingMonitor::save). An inline check's
    /// monitor starts from what it was defined with.
    pub async fn monitor(&self, check: &str) -> Result<PendingMonitor, AlertsError> {
        let defaults = health()
            .await?
            .find(check)
            .and_then(|registered| registered.schedule_defaults());
        let mut data = ScheduleHealthCheck::new(check);
        if let Some(defaults) = defaults {
            data.max_attempts = defaults.max_attempts;
            data.decay_minutes = defaults.decay_minutes;
            data.fail_after = defaults.fail_after;
            data.recover_after = defaults.recover_after;
            data.timeout = defaults.timeout;
            data.notify_via = defaults.notify_via;
            data.notify_via_levels = defaults.notify_via_levels;
            data.escalation = defaults.escalation;
        }
        Ok(PendingMonitor {
            owner: self.owner.clone(),
            data,
        })
    }

    /// Schedules a check.
    ///
    /// # Errors
    ///
    /// See [`ScheduleHealthCheck`](crate::actions::ScheduleHealthCheck).
    pub async fn schedule(&self, data: ScheduleHealthCheck) -> Result<HealthCheck, AlertsError> {
        health().await?.schedule_for(&self.owner, data).await
    }

    /// Changes one of the owner's schedules.
    ///
    /// # Errors
    ///
    /// See [`ReconfigureHealthCheck`](crate::actions::ReconfigureHealthCheck).
    pub async fn reconfigure(
        &self,
        row: HealthCheck,
        changes: ReconfigureHealthCheck,
    ) -> Result<HealthCheck, AlertsError> {
        health().await?.reconfigure_for(&self.owner, row, changes).await
    }

    /// Stops monitoring a check (every schedule of it) or one row.
    ///
    /// # Errors
    ///
    /// See [`UnscheduleHealthCheck`](crate::actions::UnscheduleHealthCheck).
    pub async fn unmonitor(&self, target: impl Into<CheckTarget>) -> Result<u64, AlertsError> {
        health().await?.unschedule_for(&self.owner, target.into()).await
    }

    /// The owner's live schedules, oldest first.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn monitors(&self) -> Result<Vec<HealthCheck>, AlertsError> {
        health().await?.scheduled_for(&self.owner).await
    }
}

/// A schedule being configured (PHP's `PendingScheduledCheck`).
///
/// ```ignore
/// OwnerHealth::new(owner).monitor("db").await?.every_five_minutes().fail_after(3).save().await?;
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct PendingMonitor {
    owner: ModelRef,
    data: ScheduleHealthCheck,
}

impl PendingMonitor {
    fn preset(self, frequency: Frequency) -> Self {
        self.cron(frequency.cron())
    }

    /// Every minute.
    #[must_use]
    pub fn every_minute(self) -> Self {
        self.preset(Frequency::EveryMinute)
    }

    /// Every five minutes.
    #[must_use]
    pub fn every_five_minutes(self) -> Self {
        self.preset(Frequency::EveryFiveMinutes)
    }

    /// Every ten minutes.
    #[must_use]
    pub fn every_ten_minutes(self) -> Self {
        self.preset(Frequency::EveryTenMinutes)
    }

    /// Every fifteen minutes.
    #[must_use]
    pub fn every_fifteen_minutes(self) -> Self {
        self.preset(Frequency::EveryFifteenMinutes)
    }

    /// Every thirty minutes.
    #[must_use]
    pub fn every_thirty_minutes(self) -> Self {
        self.preset(Frequency::EveryThirtyMinutes)
    }

    /// Hourly.
    #[must_use]
    pub fn hourly(self) -> Self {
        self.preset(Frequency::Hourly)
    }

    /// Daily.
    #[must_use]
    pub fn daily(self) -> Self {
        self.preset(Frequency::Daily)
    }

    /// Weekly.
    #[must_use]
    pub fn weekly(self) -> Self {
        self.preset(Frequency::Weekly)
    }

    /// Monthly.
    #[must_use]
    pub fn monthly(self) -> Self {
        self.preset(Frequency::Monthly)
    }

    /// A cron expression or preset name.
    #[must_use]
    pub fn frequency(self, frequency: &str) -> Self {
        self.cron(frequency)
    }

    /// A cron expression.
    #[must_use]
    pub fn cron(mut self, expression: &str) -> Self {
        expression.clone_into(&mut self.data.frequency);
        self
    }

    /// Notifications per recipient within `decay_minutes`.
    #[must_use]
    pub fn throttle(mut self, max_attempts: i64, decay_minutes: i64) -> Self {
        self.data = self.data.throttle(max_attempts, decay_minutes);
        self
    }

    /// Consecutive failures before an alert opens.
    #[must_use]
    pub fn fail_after(mut self, consecutive_failures: i64) -> Self {
        self.data = self.data.fail_after(consecutive_failures);
        self
    }

    /// Consecutive successes before an alert recovers.
    #[must_use]
    pub fn recover_after(mut self, consecutive_successes: i64) -> Self {
        self.data = self.data.recover_after(consecutive_successes);
        self
    }

    /// The run's timeout, in seconds.
    #[must_use]
    pub fn timeout(mut self, seconds: i64) -> Self {
        self.data = self.data.timeout(seconds);
        self
    }

    /// The row's own tags.
    #[must_use]
    pub fn tags<T: Into<String>>(mut self, tags: impl IntoIterator<Item = T>) -> Self {
        self.data = self.data.tags(tags);
        self
    }

    /// The notification channels, for every level or one escalation `level`.
    #[must_use]
    pub fn notify_via<T: Into<String>>(mut self, channels: impl IntoIterator<Item = T>, level: Option<i64>) -> Self {
        self.data = self.data.notify_via(channels, level);
        self
    }

    /// The escalation policy.
    #[must_use]
    pub fn escalate(mut self, policy: Escalation) -> Self {
        self.data = self.data.escalate(policy);
        self
    }

    /// Free-form meta.
    #[must_use]
    pub fn meta<K: Into<String>>(mut self, meta: impl IntoIterator<Item = (K, Value)>) -> Self {
        self.data = self.data.meta(meta);
        self
    }

    /// The schedule as data.
    pub fn data(&self) -> &ScheduleHealthCheck {
        &self.data
    }

    /// Saves the schedule.
    ///
    /// # Errors
    ///
    /// See [`ScheduleHealthCheck`](crate::actions::ScheduleHealthCheck).
    pub async fn save(self) -> Result<HealthCheck, AlertsError> {
        health().await?.schedule_for(&self.owner, self.data).await
    }
}

/// Maintenance windows (PHP's `Health::silences()`). A key is a check key, a tag or `*`; an
/// owner scopes a silence to it. One silence per key and scope: muting again updates it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Silences;

impl Silences {
    /// Mutes `key` until `until` (open-ended when `None`), for `owner` or globally.
    ///
    /// # Errors
    ///
    /// See [`MuteAlerts`](crate::actions::MuteAlerts).
    pub async fn mute(
        &self,
        key: &str,
        until: Option<Timestamp>,
        owner: Option<&ModelRef>,
        reason: Option<&str>,
    ) -> Result<AlertSilence, AlertsError> {
        health().await?.mute_for(key, until, owner, reason).await
    }

    /// Lifts the silences on `key`: the global ones, or only `owner`'s.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn unmute(&self, key: &str, owner: Option<&ModelRef>) -> Result<u64, AlertsError> {
        health().await?.unmute_for(key, owner).await
    }

    /// Whether a silence on exactly `key` is in force now.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn is_muted(&self, key: &str, owner: Option<&ModelRef>) -> Result<bool, AlertsError> {
        health().await?.muted_for(key, owner).await
    }

    /// The silences in force now.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn active(&self, owner: Option<&ModelRef>) -> Result<Vec<AlertSilence>, AlertsError> {
        health().await?.silences_for(owner).await
    }

    /// Every silence in force at `at` (default now), read once.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn snapshot(&self, at: Option<Timestamp>) -> Result<SilenceSnapshot, AlertsError> {
        health()
            .await?
            .silence_snapshot_for(at.unwrap_or_else(crate::now))
            .await
    }

    /// Whether a silence in force now mutes `row` (its key, an effective tag or `*`).
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn covers(&self, row: &HealthCheck) -> Result<bool, AlertsError> {
        Ok(self.snapshot(None).await?.covers(row).await?)
    }

    /// Deletes silences that ended more than `days` ago.
    ///
    /// # Errors
    ///
    /// [`AlertsError::InvalidSilenceRetention`] below 1, or a database failure.
    pub async fn prune(&self, days: Option<i64>) -> Result<u64, AlertsError> {
        health().await?.prune_silences_for(days).await
    }
}

/// Escalation policy literal: `escalation([(1, "owner"), (3, "team")])`.
pub fn escalation<G: Into<String>>(policy: impl IntoIterator<Item = (i64, G)>) -> Escalation {
    policy
        .into_iter()
        .map(|(threshold, group)| (threshold, group.into()))
        .collect::<BTreeMap<_, _>>()
}
