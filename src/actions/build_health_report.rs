//! The health report (the PHP twin's `BuildHealthReportAction`).

use std::collections::BTreeMap;

use laravel::db;
use laravel::time::Timestamp;

use crate::actions::internal::{Registries, owner_id};
use crate::check::Checks;
use crate::config::AlertsConfig;
use crate::data::ReportScope;
use crate::enums::Status;
use crate::error::AlertsError;
use crate::models::{Alert, AlertSilence, HealthCheck, percentage};
use crate::report::{CheckStatus, HealthReport};
use crate::silences::{SilenceSnapshot, effective_tags};

/// Row ids per `IN (…)`, well under every engine's bound-parameter limit.
pub const BATCH: usize = 1000;

/// Builds the current health report from the rows (scheduled and on-demand) and their newest
/// open alerts. A fixed number of queries whatever the number of rows or the retained history:
/// the rows, their open alerts, one run aggregate (uptime), one window-function read of the
/// nearest-rank p95 and one silence snapshot, with row ids batched by [`BATCH`].
#[derive(Clone)]
pub struct BuildHealthReport {
    registries: Registries,
}

impl BuildHealthReport {
    /// The action, with the registries from the container.
    pub async fn new() -> Result<Self, AlertsError> {
        Ok(Self {
            registries: Registries::resolve().await?,
        })
    }

    /// The report of `scope`.
    ///
    /// # Errors
    ///
    /// A database failure.
    pub async fn execute(&self, scope: ReportScope) -> Result<HealthReport, AlertsError> {
        let checks = &self.registries.checks;
        let rows = rows(&scope, checks).await?;
        if rows.is_empty() {
            return Ok(HealthReport::default());
        }
        let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
        let alerts = open_alerts(&rows, &ids).await?;
        let (uptime, p95) = if AlertsConfig::current().history_enabled {
            (uptime(&ids, scope.since).await?, p95(&ids, scope.since).await?)
        } else {
            (BTreeMap::new(), BTreeMap::new())
        };
        let silences = snapshot(crate::now()).await?;
        Ok(HealthReport::new(
            rows.iter()
                .map(|row| {
                    let alert = alerts.get(&row.id);
                    CheckStatus {
                        key: row.health_check.clone(),
                        name: checks
                            .find(&row.health_check)
                            .map_or_else(|| row.health_check.clone(), |check| check.name()),
                        status: alert.map_or(Status::Ok, |alert| alert.status),
                        last_alert_at: alert.map(|alert| alert.triggered_at),
                        message: alert.and_then(|alert| alert.message.clone()),
                        tags: effective_tags(row, checks),
                        uptime: uptime.get(&row.id).copied(),
                        p95_latency_ms: p95.get(&row.id).copied(),
                        muted: silences.covers_with(row, checks),
                        meta: alert.and_then(|alert| alert.meta.clone()),
                    }
                })
                .collect(),
        ))
    }
}

/// The silences in force at `at` (none when silences are off).
pub(crate) async fn snapshot(at: Timestamp) -> Result<SilenceSnapshot, AlertsError> {
    if !AlertsConfig::current().silence {
        return Ok(SilenceSnapshot::default());
    }
    Ok(SilenceSnapshot::new(
        AlertSilence::active(at).order_by(AlertSilence::id).get().await?,
    ))
}

async fn rows(scope: &ReportScope, checks: &Checks) -> Result<Vec<HealthCheck>, AlertsError> {
    let mut query = HealthCheck::not_trashed();
    if let Some(owner) = &scope.owner {
        query = query
            .filter(HealthCheck::notifiable_type.eq(owner.kind.as_str()))
            .filter(HealthCheck::notifiable_id.eq(owner_id(owner)?));
    }
    if scope.scheduled_only {
        query = query.filter(HealthCheck::frequency.is_not_null());
    }
    let rows = query.order_by(HealthCheck::id).get().await?;
    let tags = scope.tags.as_deref().unwrap_or_default();
    if tags.is_empty() {
        return Ok(rows);
    }
    // A row matches on its own tags or its check's (the same effective tags muting and
    // `where_tag` use). Filtered here rather than with a JSON-contains condition, which the
    // three engines spell differently.
    Ok(rows
        .into_iter()
        .filter(|row| effective_tags(row, checks).iter().any(|tag| tags.contains(tag)))
        .collect())
}

/// The newest open alert of each row (by id, not the one-second `triggered_at`), raised for the
/// row's own owner.
async fn open_alerts(rows: &[HealthCheck], ids: &[i64]) -> Result<BTreeMap<i64, Alert>, AlertsError> {
    let by_id: BTreeMap<i64, &HealthCheck> = rows.iter().map(|row| (row.id, row)).collect();
    let mut alerts = BTreeMap::new();
    for batch in ids.chunks(BATCH) {
        let open = Alert::open()
            .filter(Alert::health_check_id.is_in(batch.to_vec()))
            .order_by(Alert::id.desc())
            .get()
            .await?;
        for alert in open {
            let Some(row) = by_id.get(&alert.health_check_id) else {
                continue;
            };
            if alerts.contains_key(&alert.health_check_id)
                || alert.notifiable_type != row.notifiable_type
                || alert.notifiable_id != row.notifiable_id
            {
                continue;
            }
            alerts.insert(alert.health_check_id, alert);
        }
    }
    Ok(alerts)
}

/// The share of runs that aren't alertable (ok and skipped), per row with runs in the window.
/// `count(case …)` rather than `count(*) filter (…)`, which MySQL lacks, or `sum(…)`, which
/// MySQL returns as a decimal.
async fn uptime(ids: &[i64], since: Option<Timestamp>) -> Result<BTreeMap<i64, f64>, AlertsError> {
    let (ok, skipped) = (Status::Ok.as_str(), Status::Skipped.as_str());
    let mut uptime = BTreeMap::new();
    for batch in ids.chunks(BATCH) {
        let aggregates: Vec<(i64, i64, i64)> = match since {
            Some(since) => {
                db::query!(
                    "select health_check_id, count(*), count(case when status in ({ok}, {skipped}) then 1 end) \
                 from health_check_runs where health_check_id in ({...batch}) and ran_at >= {since} \
                 group by health_check_id"
                )
                .select_as()
                .await?
            }
            None => {
                db::query!(
                    "select health_check_id, count(*), count(case when status in ({ok}, {skipped}) then 1 end) \
                 from health_check_runs where health_check_id in ({...batch}) group by health_check_id"
                )
                .select_as()
                .await?
            }
        };
        for (id, total, healthy) in aggregates {
            uptime.insert(id, percentage(healthy.unsigned_abs(), total.unsigned_abs()));
        }
    }
    Ok(uptime)
}

/// The nearest-rank 95th-percentile duration per row with runs in the window: the row at rank
/// ceil(0.95 × n) in duration order, picked with integers only.
async fn p95(ids: &[i64], since: Option<Timestamp>) -> Result<BTreeMap<i64, i64>, AlertsError> {
    let mut p95 = BTreeMap::new();
    for batch in ids.chunks(BATCH) {
        let picked: Vec<(i64, i64)> = match since {
            Some(since) => {
                db::query!(
                    "select health_check_id, duration_ms from (select health_check_id, duration_ms, \
                 row_number() over (partition by health_check_id order by duration_ms) as run_rank, \
                 count(*) over (partition by health_check_id) as run_total \
                 from health_check_runs where health_check_id in ({...batch}) and ran_at >= {since}) ranked_runs \
                 where run_rank * 100 >= 95 * run_total and (run_rank - 1) * 100 < 95 * run_total"
                )
                .select_as()
                .await?
            }
            None => {
                db::query!(
                    "select health_check_id, duration_ms from (select health_check_id, duration_ms, \
                 row_number() over (partition by health_check_id order by duration_ms) as run_rank, \
                 count(*) over (partition by health_check_id) as run_total \
                 from health_check_runs where health_check_id in ({...batch})) ranked_runs \
                 where run_rank * 100 >= 95 * run_total and (run_rank - 1) * 100 < 95 * run_total"
                )
                .select_as()
                .await?
            }
        };
        for (id, duration) in picked {
            p95.insert(id, duration);
        }
    }
    Ok(p95)
}
