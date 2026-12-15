//! One run of a scheduled (or on-demand) row: the check, its history, the flap counters, the
//! alert, escalation and notifications (the PHP twin's `RunHealthCheckAction`).

use std::sync::Arc;

use laravel::model::{create, update};
use serde_json::{Map, Value, json};

use crate::actions::internal::{Registries, php_array};
use crate::check::{Check, CheckContext};
use crate::config::AlertsConfig;
use crate::enums::Status;
use crate::error::AlertsError;
use crate::events::{HealthCheckEscalated, HealthCheckFailed, HealthCheckRecovered};
use crate::models::{Alert, HealthCheck, HealthCheckRun, OPEN_SLOT};
use crate::options::{MUTED, MonitorOptions};
use crate::owner::AlertNotice;
use crate::result::CheckResult;
use crate::{safe, silences};

/// The channels of the packaged notification when a row declares none.
pub const DEFAULT_CHANNELS: [&str; 2] = ["mail", "database"];

/// Runs one row.
#[derive(Clone)]
pub(crate) struct RunHealthCheck {
    registries: Registries,
}

impl RunHealthCheck {
    /// The action, with the registries.
    pub(crate) fn new(registries: Registries) -> Self {
        Self { registries }
    }

    /// Runs `row` with its registered check, or with `check` when given.
    pub(crate) async fn execute(
        &self,
        row: HealthCheck,
        check: Option<Arc<dyn Check>>,
    ) -> Result<CheckResult, AlertsError> {
        let check = match check {
            Some(check) => check,
            None => self
                .registries
                .checks
                .find(&row.health_check)
                .ok_or_else(|| AlertsError::NotRegistered(row.health_check.clone()))?,
        };
        let options = row.options();
        let context = CheckContext { row: Some(row.clone()) };
        let (result, duration_ms) = safe::run(check.as_ref(), &context, options.timeout(), &row.health_check).await;
        record_run(&row, &result, duration_ms).await?;
        // A skipped result records a run but keeps no counters and has no alert side effects.
        if result.status == Status::Skipped {
            return Ok(result);
        }
        let row = update_counters(row, &result).await?;
        // A row unmonitored while this run was in flight: its alerts were closed with it, so this
        // run must not open (or notify about) a new one.
        if row.is_trashed() {
            return Ok(result);
        }
        let muted = self.is_muted(&row, check.as_ref()).await?;
        if result.is_ok() {
            self.handle_recovery(&row, &options, muted).await?;
        } else {
            self.handle_failure(check.as_ref(), &row, &options, &result, muted)
                .await?;
        }
        Ok(result)
    }

    async fn is_muted(&self, row: &HealthCheck, check: &dyn Check) -> Result<bool, AlertsError> {
        if !AlertsConfig::current().silence {
            return Ok(false);
        }
        Ok(silences::query(row, &self.registries.checks, Some(check), crate::now())
            .exists()
            .await?)
    }

    /// PHP resolves the owner model before it reads the open alert: a row whose owner is gone
    /// (or isn't a registered owner type) fails here.
    async fn ensure_owner(&self, row: &HealthCheck) -> Result<(), AlertsError> {
        let owner = row.owner();
        if self.registries.owners.exists(&owner).await? {
            Ok(())
        } else {
            Err(AlertsError::InvalidOwner(owner))
        }
    }

    async fn handle_recovery(
        &self,
        row: &HealthCheck,
        options: &MonitorOptions,
        muted: bool,
    ) -> Result<(), AlertsError> {
        self.ensure_owner(row).await?;
        let Some(alert) = open_alerts(row).order_by(Alert::id.desc()).first().await? else {
            return Ok(());
        };
        // Recovery gate: confirmed consecutive successes before closing.
        if row.consecutive_successes < options.recover_after() {
            return Ok(());
        }
        // A conditional close: of two overlapping healthy runs, only the one whose update still
        // finds an open row announces the recovery. It closes every open alert of the monitor.
        let closed = update!(open_alerts(row) {
            recovered_at: crate::now(),
            escalation_level: 0_i64,
            open_slot: None::<i64>,
        })
        .await?;
        if closed == 0 {
            return Ok(());
        }
        let mut stored = row.clone();
        update!(stored {
            consecutive_successes: 0_i64
        })
        .await?;
        if !muted {
            let alert = Alert::query().find(alert.id).await?.unwrap_or(alert);
            HealthCheckRecovered { alert }.dispatch().await?;
        }
        Ok(())
    }

    async fn handle_failure(
        &self,
        check: &dyn Check,
        row: &HealthCheck,
        options: &MonitorOptions,
        result: &CheckResult,
        muted: bool,
    ) -> Result<(), AlertsError> {
        self.ensure_owner(row).await?;
        let mut alert = open_alerts(row).order_by(Alert::id.desc()).first().await?;
        if let Some(open) = alert.take() {
            // An open alert describes the incident as it is now.
            alert = Some(follow(open, result, muted).await?);
        }
        // Flap gate: only open and notify once the failure has persisted long enough.
        if row.consecutive_failures < options.fail_after() {
            return Ok(());
        }
        let alert = match alert {
            Some(alert) => alert,
            None => create_alert(row, result, muted).await?,
        };
        if muted {
            return Ok(());
        }
        HealthCheckFailed { alert: alert.clone() }.dispatch().await?;
        self.escalate(check, row, options, alert, result).await
    }

    async fn escalate(
        &self,
        check: &dyn Check,
        row: &HealthCheck,
        options: &MonitorOptions,
        alert: Alert,
        result: &CheckResult,
    ) -> Result<(), AlertsError> {
        let from_level = alert.escalation_level;
        let to_level = options.level_for_failures(row.consecutive_failures);
        if options.escalation().is_empty() {
            // No policy: notify the default group.
            let channels = options.channels_for_level(0, &DEFAULT_CHANNELS);
            return self.notify(check, row, alert, result, channels, 0, None).await;
        }
        if to_level <= from_level {
            return Ok(());
        }
        // Compare-and-swap: two overlapping runs can compute the same transition, and paging a
        // tier twice is what an escalation policy exists to avoid.
        let taken = update!(Alert::query()
            .filter(Alert::id.eq(alert.id))
            .filter(Alert::escalation_level.eq(from_level)) {
            escalation_level: to_level,
        })
        .await?;
        if taken == 0 {
            return Ok(());
        }
        let mut alert = alert;
        alert.escalation_level = to_level;
        HealthCheckEscalated {
            alert: alert.clone(),
            from_level,
            to_level,
        }
        .dispatch()
        .await?;
        let channels = options.channels_for_level(to_level, &DEFAULT_CHANNELS);
        for group in options.groups_between(from_level, to_level) {
            self.notify(
                check,
                row,
                alert.clone(),
                result,
                channels.clone(),
                to_level,
                Some(group),
            )
            .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        check: &dyn Check,
        row: &HealthCheck,
        alert: Alert,
        result: &CheckResult,
        channels: Vec<String>,
        level: i64,
        group: Option<String>,
    ) -> Result<(), AlertsError> {
        let notice = AlertNotice {
            check: check.key(),
            name: check.name(),
            message: result.stored_message().unwrap_or_default(),
            channels,
            level,
            group,
            alert,
            row: row.clone(),
            result: result.clone(),
        };
        self.registries.owners.notify(notice).await
    }
}

async fn record_run(row: &HealthCheck, result: &CheckResult, duration_ms: i64) -> Result<(), AlertsError> {
    if !AlertsConfig::current().history_enabled {
        return Ok(());
    }
    create!(HealthCheckRun {
        health_check_id: row.id,
        status: result.status,
        duration_ms: duration_ms,
        message: result.stored_message(),
        meta: Some(php_array(result.stored_meta())),
        ran_at: crate::now(),
    })
    .await?;
    Ok(())
}

async fn update_counters(row: HealthCheck, result: &CheckResult) -> Result<HealthCheck, AlertsError> {
    let mut row = row;
    if result.is_ok() {
        update!(row { consecutive_successes += 1, consecutive_failures: 0_i64 }).await?;
    } else {
        update!(row { consecutive_failures += 1, consecutive_successes: 0_i64 }).await?;
    }
    Ok(HealthCheck::query().find(row.id).await?.unwrap_or(row))
}

/// The row's live open alerts, raised for its owner.
fn open_alerts(row: &HealthCheck) -> laravel::db::Builder<Alert> {
    Alert::open()
        .filter(Alert::notifiable_type.eq(row.notifiable_type.as_str()))
        .filter(Alert::notifiable_id.eq(row.notifiable_id))
        .filter(Alert::health_check_id.eq(row.id))
}

fn alert_meta(result: &CheckResult, muted: bool) -> Value {
    let mut meta: Map<String, Value> = result.stored_meta();
    if muted {
        meta.insert(MUTED.to_owned(), json!(true));
    }
    php_array(meta)
}

async fn follow(alert: Alert, result: &CheckResult, muted: bool) -> Result<Alert, AlertsError> {
    let mut alert = alert;
    update!(alert {
        status: result.status,
        message: result.stored_message(),
        meta: Some(alert_meta(result, muted)),
    })
    .await?;
    Ok(alert)
}

async fn create_alert(row: &HealthCheck, result: &CheckResult, muted: bool) -> Result<Alert, AlertsError> {
    match insert_alert(row, result, muted).await {
        Ok(alert) => return Ok(alert),
        // Another run of this monitor opened it after this run looked.
        Err(error) if error.is_unique_violation() => {}
        Err(error) => return Err(error),
    }
    let holder = slot_holder(row).first().await?;
    if let Some(holder) = holder
        && !holder.is_trashed()
        && holder.is_open()
    {
        return follow(holder, result, muted).await;
    }
    // A trashed or closed alert kept the slot: release it.
    update!(slot_holder(row) { open_slot: None::<i64> }).await?;
    insert_alert(row, result, muted).await
}

/// Inserts the open alert in a savepoint, so a refused insert leaves an outer transaction usable.
async fn insert_alert(row: &HealthCheck, result: &CheckResult, muted: bool) -> Result<Alert, AlertsError> {
    let (kind, owner, id) = (row.notifiable_type.clone(), row.notifiable_id, row.id);
    let (status, message, meta) = (result.status, result.stored_message(), alert_meta(result, muted));
    laravel::db::transaction(async move |_| {
        create!(Alert {
            notifiable_type: kind.as_str(),
            notifiable_id: owner,
            health_check_id: id,
            status: status,
            escalation_level: 0_i64,
            triggered_at: crate::now(),
            message: message.clone(),
            meta: Some(meta.clone()),
            open_slot: Some(OPEN_SLOT),
        })
        .await
    })
    .await
    .map_err(AlertsError::lift)
}

fn slot_holder(row: &HealthCheck) -> laravel::db::Builder<Alert> {
    Alert::query()
        .filter(Alert::health_check_id.eq(row.id))
        .filter(Alert::open_slot.eq(OPEN_SLOT))
}
