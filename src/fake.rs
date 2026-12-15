//! The test double (the PHP twin's `HealthFake` and `FakeMonitor`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::actions::internal::{Diff, Settings, owner_id, php_array};
use crate::check::{Check, CheckContext, CheckTarget, Checks, unique};
use crate::config::AlertsConfig;
use crate::contract::HealthApi;
use crate::data::{ReconfigureHealthCheck, ReportScope, ScheduleHealthCheck};
use crate::enums::Status;
use crate::error::AlertsError;
use crate::identity;
use crate::models::{AlertSilence, HealthCheck, days_ago};
use crate::options::{MUTED, MonitorOptions};
use crate::owner::Owners;
use crate::report::{CheckStatus, HealthReport};
use crate::result::CheckResult;
use crate::safe;
use crate::silences::{self, SilenceSnapshot, effective_tags};

/// One recorded call: the key it was about and the owner (`morph:id`) it was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeCall {
    /// The check key (or silence key).
    pub key: String,
    /// The owner as `morph:id`, `None` for a global call.
    pub owner: Option<String>,
}

/// Which row a monitor stands for: a schedule, or an owner's on-demand row of a key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum MonitorId {
    Schedule(i64),
    OnDemand(String),
}

/// A monitor's open alert: its status, stored message and meta, and when it was raised.
type OpenAlert = (Status, Option<String>, Map<String, Value>, Timestamp);

/// The in-memory stand-in for one monitor: the counters and the open alert the real pipeline
/// keeps in the database, driven by the same gates.
#[derive(Debug, Clone)]
struct Monitor {
    key: String,
    scope: String,
    name: String,
    tags: Vec<String>,
    row: HealthCheck,
    failures: i64,
    successes: i64,
    open: Option<OpenAlert>,
    results: Vec<(Status, Timestamp)>,
}

impl Monitor {
    fn new(key: &str, scope: &str, name: String, tags: Vec<String>, row: HealthCheck) -> Self {
        Self {
            key: key.to_owned(),
            scope: scope.to_owned(),
            name,
            tags,
            row,
            failures: 0,
            successes: 0,
            open: None,
            results: Vec::new(),
        }
    }

    /// Applies one result: `Some(true)` when an alert fired, `Some(false)` when a recovery was
    /// announced.
    fn apply(&mut self, result: &CheckResult, options: &MonitorOptions, muted: bool) -> Option<bool> {
        self.results.push((result.status, crate::now()));
        if result.status == Status::Skipped {
            return None;
        }
        if result.is_ok() {
            self.successes += 1;
            self.failures = 0;
            if self.open.is_none() || self.successes < options.recover_after() {
                return None;
            }
            self.open = None;
            self.successes = 0;
            return if muted { None } else { Some(false) };
        }
        self.failures += 1;
        self.successes = 0;
        if self.open.is_none() && self.failures < options.fail_after() {
            return None;
        }
        let mut meta = result.stored_meta();
        if muted {
            meta.insert(MUTED.to_owned(), json!(true));
        }
        // An open alert follows the latest result but keeps the time it was raised.
        let raised = self.open.as_ref().map_or_else(crate::now, |(_, _, _, raised)| *raised);
        self.open = Some((result.status, result.stored_message(), meta, raised));
        if self.failures < options.fail_after() || muted {
            return None;
        }
        Some(true)
    }

    fn status(&self, since: Option<Timestamp>, muted: bool) -> CheckStatus {
        let results: Vec<&(Status, Timestamp)> = self
            .results
            .iter()
            .filter(|(_, at)| since.is_none_or(|since| *at >= since))
            .collect();
        let healthy = results.iter().filter(|(status, _)| !status.is_alertable()).count();
        let uptime = (!results.is_empty()).then(|| {
            crate::models::percentage(
                u64::try_from(healthy).unwrap_or(0),
                u64::try_from(results.len()).unwrap_or(1),
            )
        });
        CheckStatus {
            key: self.key.clone(),
            name: self.name.clone(),
            status: self.open.as_ref().map_or(Status::Ok, |(status, _, _, _)| *status),
            last_alert_at: self.open.as_ref().map(|(_, _, _, raised)| *raised),
            message: self.open.as_ref().and_then(|(_, message, _, _)| message.clone()),
            tags: self.tags.clone(),
            uptime,
            p95_latency_ms: None,
            muted,
            meta: self.open.as_ref().map(|(_, _, meta, _)| php_array(meta.clone())),
        }
    }
}

#[derive(Debug, Clone)]
struct Schedule {
    scope: String,
    key: String,
    row: HealthCheck,
    identity: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    runs: Vec<String>,
    monitors: BTreeMap<MonitorId, Monitor>,
    /// Creation order of the monitors (a report lists them in it).
    order: Vec<MonitorId>,
    schedules: BTreeMap<i64, Schedule>,
    scheduled: i64,
    alerted: Vec<String>,
    recovered: Vec<String>,
    monitored: Vec<FakeCall>,
    unmonitored: Vec<FakeCall>,
    reconfigured: Vec<FakeCall>,
    silences: Vec<AlertSilence>,
    silenced: i64,
    muted: Vec<FakeCall>,
    unmuted: Vec<FakeCall>,
    due_runs: usize,
    pruned: Vec<Option<i64>>,
    pruned_silences: Vec<Option<i64>>,
}

impl State {
    fn oldest_schedule(&self, scope: &str, key: &str) -> Option<i64> {
        self.schedules
            .iter()
            .find(|(_, schedule)| schedule.scope == scope && schedule.key == key)
            .map(|(id, _)| *id)
    }

    fn holding(&self, identity: &str) -> Option<i64> {
        self.schedules
            .iter()
            .find(|(_, schedule)| schedule.identity.as_deref() == Some(identity))
            .map(|(id, _)| *id)
    }

    /// The live schedule a row returned by `schedule_for` stands for (its negative id).
    fn schedule_of(&self, row: &HealthCheck) -> Option<i64> {
        (row.id < 0 && self.schedules.contains_key(&-row.id)).then_some(-row.id)
    }

    fn insert_monitor(&mut self, id: MonitorId, monitor: Monitor) {
        if !self.monitors.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.monitors.insert(id, monitor);
    }

    fn forget(&mut self, ids: &[MonitorId]) -> u64 {
        let mut removed = 0;
        for id in ids {
            if self.monitors.remove(id).is_some() {
                removed += 1;
            }
            if let MonitorId::Schedule(seq) = id {
                self.schedules.remove(seq);
            }
            self.order.retain(|known| known != id);
        }
        removed
    }
}

/// The test double for the health API: it keeps the registered checks, runs checks without
/// queueing jobs, notifying or writing a row, answers reports and silences from memory, and
/// records every mutating call for the `assert_*` methods.
///
/// A run goes through the same gates as the real pipeline, kept in memory per monitor (each
/// schedule, plus one on-demand monitor per owner and check). Rows it returns are unsaved and
/// carry negative ids.
///
/// ```ignore
/// let fake = HealthFake::new(app.resolve::<Checks>().await?);
/// app.swap_as(Arc::clone(&fake) as Arc<dyn HealthApi>);
/// OwnerHealth::new(owner).run("db").await?;
/// fake.assert_checked("db");
/// ```
#[derive(Debug)]
pub struct HealthFake {
    checks: Arc<Checks>,
    state: Mutex<State>,
}

fn scope_of(owner: &ModelRef) -> String {
    format!("{}:{}", owner.kind, crate::keys::canonical(owner))
}

fn silence_scope(silence: &AlertSilence) -> Option<String> {
    silence.notifiable_id.map(|id| {
        format!(
            "{}:{}",
            silence.notifiable_type.clone().unwrap_or_default(),
            crate::keys::text(&id)
        )
    })
}

fn not_scheduled_for(row: &HealthCheck, owner: &ModelRef) -> AlertsError {
    AlertsError::NotScheduledFor {
        id: row.id,
        check: row.health_check.clone(),
        owner: owner.clone(),
    }
}

impl HealthFake {
    /// A fake sharing `checks`, the registry the real manager uses (so checks registered at boot
    /// carry over).
    pub fn new(checks: impl Into<Arc<Checks>>) -> Arc<Self> {
        Arc::new(Self {
            checks: checks.into(),
            state: Mutex::new(State::default()),
        })
    }

    /// Whether `owner`'s morph is a registered owner type (true when no provider registered
    /// owners, as for a fake built outside an app).
    async fn owner_type_registered(&self, owner: &ModelRef) -> bool {
        match package_toolkit_for_rust_laravel::app::resolve::<Owners>().await {
            Ok(owners) => owners.types().contains(&owner.kind),
            Err(_) => true,
        }
    }

    /// A fake over the registry in the container.
    ///
    /// # Errors
    ///
    /// When the provider isn't registered.
    pub async fn from_container() -> Result<Arc<Self>, AlertsError> {
        let checks = package_toolkit_for_rust_laravel::app::resolve::<Checks>().await?;
        Ok(Self::new(Arc::<Checks>::from(checks)))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn name_of(&self, key: &str) -> String {
        self.checks
            .find(key)
            .map_or_else(|| key.to_owned(), |check| check.name())
    }

    fn covered(&self, silences: &[AlertSilence], row: &HealthCheck, check: &dyn Check) -> bool {
        AlertsConfig::current().silence
            && silences.iter().any(|silence| {
                silence.is_active(crate::now()) && silences::covers(silence, row, &self.checks, Some(check))
            })
    }

    fn silenced(&self, keys: &[&str], owner: Option<&ModelRef>) -> bool {
        if !AlertsConfig::current().silence {
            return false;
        }
        let scope = owner.map(scope_of);
        self.state().silences.iter().any(|silence| {
            keys.contains(&silence.key.as_str())
                && silence.is_active(crate::now())
                && (scope.is_none() || silence_scope(silence).is_none() || silence_scope(silence) == scope)
        })
    }

    /// Writes `diff` into the schedule's row (and `handle`), starts its counters over and
    /// refreshes the monitor's name and tags.
    fn apply(&self, state: &mut State, id: i64, diff: &Diff, handle: &mut HealthCheck) {
        if diff.is_empty() {
            return;
        }
        let Some(schedule) = state.schedules.get_mut(&id) else {
            return;
        };
        write(diff, &mut schedule.row);
        write(diff, handle);
        let row = schedule.row.clone();
        if let Some(monitor) = state.monitors.get_mut(&MonitorId::Schedule(id)) {
            monitor.failures = 0;
            monitor.successes = 0;
            monitor.name = self.name_of(&row.health_check);
            monitor.tags = effective_tags(&row, &self.checks);
            monitor.row = row;
        }
    }

    /// The identity a reconfigured schedule moves to, refusing one another schedule holds.
    fn moved_identity(
        &self,
        state: &mut State,
        id: i64,
        row: &HealthCheck,
        settings: &Settings,
        meta_changed: bool,
    ) -> Result<Option<String>, AlertsError> {
        let current = state.schedules.get(&id).and_then(|schedule| schedule.identity.clone());
        let Some(check) = self.checks.find(&row.health_check) else {
            let kept = if meta_changed { None } else { current };
            if let Some(schedule) = state.schedules.get_mut(&id) {
                schedule.identity.clone_from(&kept);
            }
            return Ok(kept);
        };
        let unique_by = check.unique_by();
        let identity = match (&unique_by, &settings.frequency) {
            (Some(keys), Some(_)) => Some(identity::schedule(
                &row.owner(),
                &row.health_check,
                &identity::discriminators(&row.health_check, keys, Some(&settings.meta))?,
            )),
            _ => None,
        };
        if let Some(identity) = &identity
            && current.as_ref() != Some(identity)
            && state.holding(identity).is_some()
        {
            return Err(AlertsError::ScheduleConflict {
                id: row.id,
                check: row.health_check.clone(),
                meta_keys: unique_by.unwrap_or_default(),
            });
        }
        if let Some(schedule) = state.schedules.get_mut(&id) {
            schedule.identity.clone_from(&identity);
        }
        Ok(identity)
    }

    fn recorded(records: &[FakeCall], key: &str, owner: Option<&ModelRef>) -> bool {
        let scope = owner.map(scope_of);
        records
            .iter()
            .any(|record| record.key == key && (scope.is_none() || record.owner == scope))
    }

    fn against(owner: Option<&ModelRef>) -> String {
        owner.map_or_else(String::new, |owner| format!(" for [{}]", scope_of(owner)))
    }

    /// Asserts `key` was run.
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_checked(&self, key: &str) {
        assert!(
            self.state().runs.iter().any(|run| run == key),
            "The check [{key}] was not run."
        );
    }

    /// Asserts nothing was run.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_checked(&self) {
        assert!(self.state().runs.is_empty(), "Unexpected check runs were recorded.");
    }

    /// Asserts an alert fired for `key`.
    ///
    /// # Panics
    ///
    /// When none did.
    pub fn assert_alerted(&self, key: &str) {
        assert!(
            self.state().alerted.iter().any(|alerted| alerted == key),
            "No alert was recorded for [{key}]."
        );
    }

    /// Asserts no alert fired.
    ///
    /// # Panics
    ///
    /// When one did.
    pub fn assert_nothing_alerted(&self) {
        assert!(self.state().alerted.is_empty(), "Unexpected alerts were recorded.");
    }

    /// Asserts a recovery was announced for `key`.
    ///
    /// # Panics
    ///
    /// When none was.
    pub fn assert_recovered(&self, key: &str) {
        assert!(
            self.state().recovered.iter().any(|recovered| recovered == key),
            "No recovery was recorded for [{key}]."
        );
    }

    /// Asserts no recovery was announced.
    ///
    /// # Panics
    ///
    /// When one was.
    pub fn assert_nothing_recovered(&self) {
        assert!(
            self.state().recovered.is_empty(),
            "Unexpected recoveries were recorded."
        );
    }

    /// Asserts `check` was scheduled (for `owner` when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_monitored(&self, check: &str, owner: Option<&ModelRef>) {
        assert!(
            Self::recorded(&self.state().monitored, check, owner),
            "The check [{check}] was not scheduled{}.",
            Self::against(owner)
        );
    }

    /// Asserts nothing was scheduled.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_monitored(&self) {
        assert!(self.state().monitored.is_empty(), "Unexpected schedules were recorded.");
    }

    /// Asserts `check` was unscheduled (for `owner` when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_unmonitored(&self, check: &str, owner: Option<&ModelRef>) {
        assert!(
            Self::recorded(&self.state().unmonitored, check, owner),
            "The check [{check}] was not unscheduled{}.",
            Self::against(owner)
        );
    }

    /// Asserts nothing was unscheduled.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_unmonitored(&self) {
        assert!(
            self.state().unmonitored.is_empty(),
            "Unexpected unschedules were recorded."
        );
    }

    /// Asserts `check` was reconfigured (for `owner` when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_reconfigured(&self, check: &str, owner: Option<&ModelRef>) {
        assert!(
            Self::recorded(&self.state().reconfigured, check, owner),
            "The check [{check}] was not reconfigured{}.",
            Self::against(owner)
        );
    }

    /// Asserts nothing was reconfigured.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_reconfigured(&self) {
        assert!(
            self.state().reconfigured.is_empty(),
            "Unexpected reconfigurations were recorded."
        );
    }

    /// Asserts `key` was muted (for `owner` when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_muted(&self, key: &str, owner: Option<&ModelRef>) {
        assert!(
            Self::recorded(&self.state().muted, key, owner),
            "No mute was recorded for [{key}]{}.",
            Self::against(owner)
        );
    }

    /// Asserts nothing was muted.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_muted(&self) {
        assert!(self.state().muted.is_empty(), "Unexpected mutes were recorded.");
    }

    /// Asserts `key` was unmuted (for `owner` when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_unmuted(&self, key: &str, owner: Option<&ModelRef>) {
        assert!(
            Self::recorded(&self.state().unmuted, key, owner),
            "No unmute was recorded for [{key}]{}.",
            Self::against(owner)
        );
    }

    /// Asserts nothing was unmuted.
    ///
    /// # Panics
    ///
    /// When something was.
    pub fn assert_nothing_unmuted(&self) {
        assert!(self.state().unmuted.is_empty(), "Unexpected unmutes were recorded.");
    }

    /// Asserts the due checks ran (exactly `times` times when given).
    ///
    /// # Panics
    ///
    /// When they didn't.
    pub fn assert_ran_due(&self, times: Option<usize>) {
        let ran = self.state().due_runs;
        match times {
            None => assert!(ran > 0, "Due checks were never run."),
            Some(times) => assert_eq!(ran, times, "Due checks ran {ran} time(s), expected {times}."),
        }
    }

    /// Asserts the due checks never ran.
    ///
    /// # Panics
    ///
    /// When they did.
    pub fn assert_nothing_ran_due(&self) {
        assert_eq!(self.state().due_runs, 0, "Due checks were run unexpectedly.");
    }

    /// Asserts the run history was pruned (with `days` when given).
    ///
    /// # Panics
    ///
    /// When it wasn't.
    pub fn assert_pruned(&self, days: Option<i64>) {
        let pruned = self.state().pruned.clone();
        assert!(!pruned.is_empty(), "Run history was never pruned.");
        if let Some(days) = days {
            assert!(
                pruned.contains(&Some(days)),
                "Run history was not pruned with [{days}] day(s)."
            );
        }
    }

    /// Asserts the run history was never pruned.
    ///
    /// # Panics
    ///
    /// When it was.
    pub fn assert_nothing_pruned(&self) {
        assert!(self.state().pruned.is_empty(), "Run history was pruned unexpectedly.");
    }

    /// Asserts silences were pruned (with `days` when given).
    ///
    /// # Panics
    ///
    /// When they weren't.
    pub fn assert_silences_pruned(&self, days: Option<i64>) {
        let pruned = self.state().pruned_silences.clone();
        assert!(!pruned.is_empty(), "Silences were never pruned.");
        if let Some(days) = days {
            assert!(
                pruned.contains(&Some(days)),
                "Silences were not pruned with [{days}] day(s)."
            );
        }
    }

    /// Asserts silences were never pruned.
    ///
    /// # Panics
    ///
    /// When they were.
    pub fn assert_no_silences_pruned(&self) {
        assert!(
            self.state().pruned_silences.is_empty(),
            "Silences were pruned unexpectedly."
        );
    }
}

/// Writes a diff into an in-memory row, as a save would.
fn write(diff: &Diff, row: &mut HealthCheck) {
    if let Some(frequency) = &diff.frequency {
        row.frequency.clone_from(frequency);
    }
    if let Some(max_attempts) = diff.max_attempts {
        row.max_attempts = max_attempts;
    }
    if let Some(decay_minutes) = diff.decay_minutes {
        row.decay_minutes = decay_minutes;
    }
    if let Some(tags) = &diff.tags {
        row.tags.clone_from(tags);
    }
    if let Some(meta) = &diff.meta {
        row.meta = Some(php_array(meta.clone()));
    }
    if let Some(identity_hash) = &diff.identity_hash {
        row.identity_hash.clone_from(identity_hash);
    }
    row.consecutive_failures = 0;
    row.consecutive_successes = 0;
}

/// An unsaved row of `owner`.
fn unsaved_row(id: i64, owner: &ModelRef, owner_id: crate::OwnerId, key: &str) -> HealthCheck {
    HealthCheck {
        id,
        notifiable_type: owner.kind.clone(),
        notifiable_id: owner_id,
        health_check: key.to_owned(),
        frequency: None,
        max_attempts: 1,
        decay_minutes: 1,
        consecutive_failures: 0,
        consecutive_successes: 0,
        tags: None,
        meta: None,
        identity_hash: None,
        created_at: None,
        updated_at: None,
        deleted_at: None,
        // The model macro's connection slot: an unsaved row belongs to none.
        __connection: laravel::model::__Connection::default(),
    }
}

#[async_trait]
impl HealthApi for HealthFake {
    fn register(&self, check: Arc<dyn Check>) -> Result<(), AlertsError> {
        self.checks.register(check)
    }

    fn find(&self, key: &str) -> Option<Arc<dyn Check>> {
        self.checks.find(key)
    }

    fn all(&self) -> Vec<Arc<dyn Check>> {
        self.checks.all()
    }

    /// Built from the fake's monitors (every live schedule, run or not, and every on-demand
    /// monitor), never the database. There is no p95: the fake records no durations.
    async fn report(&self, scope: ReportScope) -> Result<HealthReport, AlertsError> {
        let owner = scope.owner.as_ref().map(scope_of);
        let snapshot = self.silence_snapshot_for(crate::now()).await?;
        let state = self.state();
        let tags = scope.tags.unwrap_or_default();
        let checks = state
            .order
            .iter()
            .filter_map(|id| state.monitors.get(id).map(|monitor| (id, monitor)))
            .filter(|(_, monitor)| owner.as_ref().is_none_or(|owner| monitor.scope == *owner))
            .filter(|(id, _)| {
                !scope.scheduled_only || matches!(id, MonitorId::Schedule(seq) if state.schedules.contains_key(seq))
            })
            .filter(|(_, monitor)| tags.is_empty() || monitor.tags.iter().any(|tag| tags.contains(tag)))
            .map(|(_, monitor)| monitor.status(scope.since, snapshot.covers_with(&monitor.row, &self.checks)))
            .collect();
        Ok(HealthReport::new(checks))
    }

    async fn run_due(&self) -> Result<u64, AlertsError> {
        self.state().due_runs += 1;
        Ok(0)
    }

    async fn prune(&self, days: Option<i64>) -> Result<u64, AlertsError> {
        if let Some(days) = days.filter(|days| *days < 1) {
            return Err(AlertsError::InvalidRetention(days));
        }
        self.state().pruned.push(days);
        Ok(0)
    }

    async fn run_for(&self, owner: &ModelRef, target: CheckTarget) -> Result<CheckResult, AlertsError> {
        let scope = scope_of(owner);
        let (instance, id, row) = {
            let state = self.state();
            match target {
                CheckTarget::Row(row) => {
                    if !row.is_owned_by(owner) {
                        return Err(not_scheduled_for(&row, owner));
                    }
                    let instance = self
                        .checks
                        .find(&row.health_check)
                        .ok_or_else(|| AlertsError::NotRegistered(row.health_check.clone()))?;
                    let id = state.schedule_of(&row).map_or_else(
                        || MonitorId::OnDemand(format!("{scope}|{}", instance.key())),
                        MonitorId::Schedule,
                    );
                    (instance, id, Some(*row))
                }
                CheckTarget::Key(key) => {
                    let instance = self.checks.find(&key).ok_or(AlertsError::NotRegistered(key))?;
                    let seq = state.oldest_schedule(&scope, &instance.key());
                    let row = seq
                        .and_then(|seq| state.schedules.get(&seq))
                        .map(|schedule| schedule.row.clone());
                    let id = seq.map_or_else(
                        || MonitorId::OnDemand(format!("{scope}|{}", instance.key())),
                        MonitorId::Schedule,
                    );
                    (instance, id, row)
                }
                CheckTarget::Check(instance) => {
                    let seq = state.oldest_schedule(&scope, &instance.key());
                    let row = seq
                        .and_then(|seq| state.schedules.get(&seq))
                        .map(|schedule| schedule.row.clone());
                    let id = seq.map_or_else(
                        || MonitorId::OnDemand(format!("{scope}|{}", instance.key())),
                        MonitorId::Schedule,
                    );
                    (instance, id, row)
                }
            }
        };
        let key = instance.key();
        let (options, tags) = if let Some(row) = &row {
            (
                row.options(),
                unique(effective_tags(row, &self.checks).into_iter().chain(instance.tags())),
            )
        } else {
            let meta = instance
                .schedule_defaults()
                .map(|defaults| defaults.meta_with_options());
            (
                MonitorOptions::from_meta(meta.as_ref(), AlertsConfig::current().escalation.0),
                instance.tags(),
            )
        };
        let context = CheckContext { row: row.clone() };
        let (result, _) = safe::run(instance.as_ref(), &context, options.timeout(), &key).await;
        // As the real pipeline's alert step: an owner whose type isn't registered fails a run that
        // isn't skipped. The fake doesn't query whether the owner's row exists.
        if result.status != Status::Skipped && !self.owner_type_registered(owner).await {
            self.state().runs.push(key.clone());
            return Err(AlertsError::InvalidOwner(owner.clone()));
        }
        let row = match row {
            Some(row) => row,
            None => unsaved_row(0, owner, owner_id(owner)?, &key),
        };
        let mut state = self.state();
        state.runs.push(key.clone());
        let silences = state.silences.clone();
        let muted = self.covered(&silences, &row, instance.as_ref());
        if !state.monitors.contains_key(&id) {
            let monitor = Monitor::new(&key, &scope, instance.name(), tags.clone(), row);
            state.insert_monitor(id.clone(), monitor);
        }
        let outcome = state.monitors.get_mut(&id).and_then(|monitor| {
            monitor.name = instance.name();
            monitor.tags = tags;
            monitor.apply(&result, &options, muted)
        });
        match outcome {
            Some(true) => state.alerted.push(key),
            Some(false) => state.recovered.push(key),
            None => {}
        }
        Ok(result)
    }

    /// Records the schedule and keeps it as a live monitor; returns an unsaved row (negative id)
    /// carrying what would be stored. A check with a `unique_by` upserts in memory with the real
    /// diff and counter-reset rule.
    async fn schedule_for(&self, owner: &ModelRef, data: ScheduleHealthCheck) -> Result<HealthCheck, AlertsError> {
        let frequency = data.cron_frequency()?;
        data.validate()?;
        let id = owner_id(owner)?;
        let key = data.check.clone();
        let scope = scope_of(owner);
        let settings = Settings::from_data(&data, frequency);
        let identity = match self.checks.find(&key).and_then(|check| check.unique_by()) {
            Some(keys) => Some(identity::schedule(
                owner,
                &key,
                &identity::discriminators(&key, &keys, Some(&data.meta_with_options()))?,
            )),
            None => None,
        };
        let mut state = self.state();
        state.monitored.push(FakeCall {
            key: key.clone(),
            owner: Some(scope.clone()),
        });
        if let Some(held) = identity.as_deref().and_then(|identity| state.holding(identity)) {
            let mut row = state
                .schedules
                .get(&held)
                .map_or_else(|| unsaved_row(-held, owner, id, &key), |schedule| schedule.row.clone());
            let diff = Diff::between(&row, &settings);
            self.apply(&mut state, held, &diff, &mut row);
            return Ok(row);
        }
        state.scheduled += 1;
        let seq = state.scheduled;
        let mut row = unsaved_row(-seq, owner, id, &key);
        row.frequency.clone_from(&settings.frequency);
        row.max_attempts = settings.max_attempts;
        row.decay_minutes = settings.decay_minutes;
        row.tags.clone_from(&settings.tags);
        row.meta = Some(php_array(settings.meta.clone()));
        row.identity_hash.clone_from(&identity);
        state.schedules.insert(
            seq,
            Schedule {
                scope: scope.clone(),
                key: key.clone(),
                row: row.clone(),
                identity,
            },
        );
        let monitor = Monitor::new(
            &key,
            &scope,
            self.name_of(&key),
            effective_tags(&row, &self.checks),
            row.clone(),
        );
        state.insert_monitor(MonitorId::Schedule(seq), monitor);
        Ok(row)
    }

    async fn reconfigure_for(
        &self,
        owner: &ModelRef,
        row: HealthCheck,
        changes: ReconfigureHealthCheck,
    ) -> Result<HealthCheck, AlertsError> {
        if !row.is_owned_by(owner) {
            return Err(not_scheduled_for(&row, owner));
        }
        changes.validate()?;
        let settings = Settings::merged(&row, &changes)?;
        let mut diff = Diff::between(&row, &settings);
        let mut state = self.state();
        let id = state.schedule_of(&row);
        if let Some(id) = id
            && !diff.is_empty()
        {
            diff.identity_hash = Some(self.moved_identity(&mut state, id, &row, &settings, diff.meta.is_some())?);
        }
        state.reconfigured.push(FakeCall {
            key: row.health_check.clone(),
            owner: Some(scope_of(owner)),
        });
        let mut row = row;
        if diff.is_empty() {
            return Ok(row);
        }
        match id {
            Some(id) => self.apply(&mut state, id, &diff, &mut row),
            None => write(&diff, &mut row),
        }
        Ok(row)
    }

    async fn unschedule_for(&self, owner: &ModelRef, target: CheckTarget) -> Result<u64, AlertsError> {
        if let CheckTarget::Row(row) = &target
            && !row.is_owned_by(owner)
        {
            return Err(not_scheduled_for(row, owner));
        }
        let scope = scope_of(owner);
        let key = match &target {
            CheckTarget::Row(row) => row.health_check.clone(),
            CheckTarget::Key(key) => key.clone(),
            CheckTarget::Check(check) => check.key(),
        };
        let mut state = self.state();
        state.unmonitored.push(FakeCall {
            key: key.clone(),
            owner: Some(scope.clone()),
        });
        if let CheckTarget::Row(row) = &target {
            return Ok(state
                .schedule_of(row)
                .map_or(0, |seq| state.forget(&[MonitorId::Schedule(seq)])));
        }
        let mut ids: Vec<MonitorId> = state
            .schedules
            .iter()
            .filter(|(_, schedule)| schedule.scope == scope && schedule.key == key)
            .map(|(seq, _)| MonitorId::Schedule(*seq))
            .collect();
        ids.push(MonitorId::OnDemand(format!("{scope}|{key}")));
        Ok(state.forget(&ids))
    }

    async fn scheduled_for(&self, owner: &ModelRef) -> Result<Vec<HealthCheck>, AlertsError> {
        let scope = scope_of(owner);
        Ok(self
            .state()
            .schedules
            .values()
            .filter(|schedule| schedule.scope == scope)
            .map(|schedule| schedule.row.clone())
            .collect())
    }

    async fn mute_for(
        &self,
        key: &str,
        until: Option<Timestamp>,
        owner: Option<&ModelRef>,
        reason: Option<&str>,
    ) -> Result<AlertSilence, AlertsError> {
        let scope = owner.map(scope_of);
        let owner_key = owner.map(owner_id).transpose()?;
        let mut state = self.state();
        state.muted.push(FakeCall {
            key: key.to_owned(),
            owner: scope.clone(),
        });
        if let Some(silence) = state
            .silences
            .iter_mut()
            .find(|silence| silence.key == key && silence.starts_at.is_none() && silence_scope(silence) == scope)
        {
            silence.reason = reason.map(str::to_owned);
            silence.ends_at = until;
            return Ok(silence.clone());
        }
        state.silenced += 1;
        let silence = AlertSilence {
            id: -state.silenced,
            key: key.to_owned(),
            notifiable_type: owner.map(|owner| owner.kind.clone()),
            notifiable_id: owner_key,
            reason: reason.map(str::to_owned),
            starts_at: None,
            ends_at: until,
            identity_hash: Some(identity::silence(key, owner)),
            created_at: None,
            updated_at: None,
            __connection: laravel::model::__Connection::default(),
        };
        state.silences.push(silence.clone());
        Ok(silence)
    }

    async fn unmute_for(&self, key: &str, owner: Option<&ModelRef>) -> Result<u64, AlertsError> {
        let scope = owner.map(scope_of);
        let mut state = self.state();
        state.unmuted.push(FakeCall {
            key: key.to_owned(),
            owner: scope.clone(),
        });
        let before = state.silences.len();
        state
            .silences
            .retain(|silence| silence.key != key || silence_scope(silence) != scope);
        Ok(u64::try_from(before - state.silences.len()).unwrap_or_default())
    }

    async fn muted_for(&self, key: &str, owner: Option<&ModelRef>) -> Result<bool, AlertsError> {
        Ok(self.silenced(&[key], owner))
    }

    async fn silences_for(&self, owner: Option<&ModelRef>) -> Result<Vec<AlertSilence>, AlertsError> {
        let scope = owner.map(scope_of);
        let now = crate::now();
        Ok(self
            .state()
            .silences
            .iter()
            .filter(|silence| silence.is_active(now))
            .filter(|silence| scope.is_none() || silence_scope(silence).is_none() || silence_scope(silence) == scope)
            .cloned()
            .collect())
    }

    async fn silence_snapshot_for(&self, at: Timestamp) -> Result<SilenceSnapshot, AlertsError> {
        if !AlertsConfig::current().silence {
            return Ok(SilenceSnapshot::default());
        }
        Ok(SilenceSnapshot::new(
            self.state()
                .silences
                .iter()
                .filter(|silence| silence.is_active(at))
                .cloned(),
        ))
    }

    async fn prune_silences_for(&self, days: Option<i64>) -> Result<u64, AlertsError> {
        if let Some(days) = days.filter(|days| *days < 1) {
            return Err(AlertsError::InvalidSilenceRetention(days));
        }
        let cutoff = days_ago(
            crate::now(),
            days.unwrap_or_else(|| AlertsConfig::current().silence_retention.get()),
        );
        let mut state = self.state();
        state.pruned_silences.push(days);
        let before = state.silences.len();
        state
            .silences
            .retain(|silence| cutoff.is_none_or(|cutoff| silence.ends_at.is_none_or(|ends_at| ends_at >= cutoff)));
        Ok(u64::try_from(before - state.silences.len()).unwrap_or_default())
    }
}
