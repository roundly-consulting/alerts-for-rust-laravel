//! The `health_checks` row: one scheduled (or on-demand) check of one owner.

use laravel::db::Builder;
use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::{SignedDuration, Timestamp};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::config::AlertsConfig;
use crate::cron::CronSchedule;
use crate::enums::Status;
use crate::error::AlertsError;
use crate::models::HealthCheckRun;
use crate::options::MonitorOptions;

/// One scheduled check of one owner (its notifiable), with its flap counters. A row whose
/// `frequency` is `None` is an on-demand row seeded by a run-now: it keeps counters, history and
/// alerts, but the scheduler never queues it.
///
/// Unmonitoring trashes a row: `deleted_at` is set and the row stays. Every read of the package
/// skips trashed rows; [`HealthCheck::query()`] does not, so use [`HealthCheck::not_trashed()`].
#[model(table = "health_checks")]
pub struct HealthCheck {
    /// The key.
    pub id: i64,
    /// The owner's morph name.
    pub notifiable_type: String,
    /// The owner's key: an integer, or a UUID / ULID with the `uuid-keys` / `ulid-keys` feature.
    pub notifiable_id: crate::OwnerId,
    /// The check key.
    pub health_check: String,
    /// The cron expression, or `None` for an on-demand row.
    pub frequency: Option<String>,
    /// Notifications per recipient within `decay_minutes`.
    #[default]
    pub max_attempts: i64,
    /// The notification throttle window, in minutes.
    #[default]
    pub decay_minutes: i64,
    /// Consecutive failed (or warning) runs.
    #[default]
    pub consecutive_failures: i64,
    /// Consecutive healthy runs.
    #[default]
    pub consecutive_successes: i64,
    /// The row's own tags (a JSON list).
    pub tags: Option<Value>,
    /// Free-form meta plus the reserved option keys (see [`crate::options`]).
    pub meta: Option<Value>,
    /// The identity of a schedule of a check with a `unique_by`.
    pub identity_hash: Option<String>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it was last changed.
    pub updated_at: Option<Timestamp>,
    /// When it was trashed (unmonitored).
    pub deleted_at: Option<Timestamp>,
}

impl HealthCheck {
    /// Live (not trashed) rows.
    pub fn not_trashed() -> Builder<Self> {
        Self::query().filter(Self::deleted_at.is_null())
    }

    /// Live rows of `owner`.
    pub(crate) fn of_owner(owner: &ModelRef, id: crate::OwnerId) -> Builder<Self> {
        Self::not_trashed()
            .filter(Self::notifiable_type.eq(owner.kind.as_str()))
            .filter(Self::notifiable_id.eq(id))
    }

    /// The owner, as a morph name and key.
    pub fn owner(&self) -> ModelRef {
        ModelRef::new(self.notifiable_type.clone(), self.notifiable_id)
    }

    /// Whether it belongs to `owner`.
    pub fn is_owned_by(&self, owner: &ModelRef) -> bool {
        self.notifiable_type == owner.kind && self.notifiable_id.to_string() == owner.id.to_string()
    }

    /// Whether it was trashed.
    pub fn is_trashed(&self) -> bool {
        self.deleted_at.is_some()
    }

    /// Whether the scheduler runs it (it has a frequency).
    pub fn is_scheduled(&self) -> bool {
        self.frequency.is_some()
    }

    /// The row's own tags.
    pub fn tag_list(&self) -> Vec<String> {
        tag_list(self.tags.as_ref())
    }

    /// The meta, as an object (`None` when unset).
    pub fn meta_map(&self) -> Option<Map<String, Value>> {
        super::object(self.meta.as_ref())
    }

    /// The row's options, inheriting the configured escalation when it declares none.
    pub fn options(&self) -> MonitorOptions {
        MonitorOptions::from_meta(self.meta_map().as_ref(), AlertsConfig::current().escalation.0)
    }

    /// Whether it is due now or, with `since`, at any minute after it up to now.
    ///
    /// # Errors
    ///
    /// When the stored frequency isn't a valid cron expression.
    pub fn is_due(&self, since: Option<Timestamp>) -> Result<bool, AlertsError> {
        self.is_due_at(since, crate::now())
    }

    /// Whether it is due at `now` or, with `since`, at any minute after it up to `now`. A tick
    /// evaluates every row against its own `now`, so a tick that runs into the next minute never
    /// queues a row the next tick queues again.
    ///
    /// # Errors
    ///
    /// When the stored frequency isn't a valid cron expression.
    pub fn is_due_at(&self, since: Option<Timestamp>, now: Timestamp) -> Result<bool, AlertsError> {
        let Some(frequency) = &self.frequency else {
            return Ok(false);
        };
        let cron = CronSchedule::parse(frequency)?;
        Ok(match since {
            Some(since) => cron.is_due_between(since, now),
            None => cron.is_due(now),
        })
    }

    /// The newest run.
    pub async fn latest_run(&self) -> Result<Option<HealthCheckRun>, AlertsError> {
        Ok(HealthCheckRun::query()
            .filter(HealthCheckRun::health_check_id.eq(self.id))
            .order_by(HealthCheckRun::ran_at.desc())
            .order_by(HealthCheckRun::id.desc())
            .first()
            .await?)
    }

    fn history(&self, since: Option<Timestamp>) -> Builder<HealthCheckRun> {
        let query = HealthCheckRun::query().filter(HealthCheckRun::health_check_id.eq(self.id));
        match since {
            Some(since) => query.filter(HealthCheckRun::ran_at.ge(since)),
            None => query,
        }
    }

    /// The share of healthy (`ok` or `skipped`) runs in percent, rounded to two decimals; 100
    /// without runs.
    pub async fn uptime_percentage(&self, since: Option<Timestamp>) -> Result<f64, AlertsError> {
        let total = self.history(since).count().await?;
        if total == 0 {
            return Ok(100.0);
        }
        let healthy = self
            .history(since)
            .filter(HealthCheckRun::status.is_in([Status::Ok, Status::Skipped]))
            .count()
            .await?;
        Ok(percentage(healthy, total))
    }

    /// The nearest-rank 95th percentile of the runs' durations; 0 without runs.
    pub async fn p95_latency_ms(&self, since: Option<Timestamp>) -> Result<i64, AlertsError> {
        let total = self.history(since).count().await?;
        if total == 0 {
            return Ok(0);
        }
        // ceil(0.95 * total), in integers.
        let rank = (total * 95).div_ceil(100);
        let durations: Vec<i64> = self
            .history(since)
            .order_by(HealthCheckRun::duration_ms)
            .offset(rank - 1)
            .limit(1)
            .pluck(HealthCheckRun::duration_ms)
            .await?;
        Ok(durations.first().copied().unwrap_or(0))
    }
}

/// `round(healthy / total * 100, 2)`.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn percentage(healthy: u64, total: u64) -> f64 {
    let ratio = healthy as f64 / total as f64 * 100.0;
    (ratio * 100.0).round() / 100.0
}

/// A `tags` column read as a list of strings.
pub(crate) fn tag_list(tags: Option<&Value>) -> Vec<String> {
    match tags {
        Some(Value::Array(items)) => items.iter().map(crate::php::strval).collect(),
        Some(Value::Object(map)) => map.values().map(crate::php::strval).collect(),
        _ => Vec::new(),
    }
}

/// `days` days before `now`, or `None` when that lies before the Unix epoch: nothing stored is
/// that old, so a prune with such a window has nothing to delete (and a cutoff no engine can
/// represent is never sent to the database).
pub(crate) fn days_ago(now: Timestamp, days: i64) -> Option<Timestamp> {
    let seconds = days.checked_mul(86_400)?;
    now.checked_sub(SignedDuration::from_secs(seconds))
        .ok()
        .filter(|cutoff| *cutoff >= Timestamp::UNIX_EPOCH)
}

/// The factory of [`HealthCheck`] rows.
#[factory(HealthCheck)]
pub struct HealthCheckFactory;

impl HealthCheckFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<HealthCheck> {
        create!(HealthCheck {
            notifiable_type: "tests",
            notifiable_id: crate::keys::fake(fake),
            health_check: fake.slug(),
            frequency: Some("* * * * *"),
            max_attempts: 1_i64,
            decay_minutes: 1_i64,
            meta: Some(json!({})),
        })
    }

    /// Owned by `owner` (a morph name and a key).
    #[must_use]
    pub fn for_owner(self, kind: &str, id: crate::OwnerId) -> Self {
        let kind = kind.to_owned();
        self.state(move |row, _| row.notifiable_type(&kind).notifiable_id(id))
    }

    /// Of the check `key`.
    #[must_use]
    pub fn check(self, key: &str) -> Self {
        let key = key.to_owned();
        self.state(move |row, _| row.health_check(&key))
    }

    /// An on-demand row (no frequency).
    #[must_use]
    pub fn on_demand(self) -> Self {
        self.state(|row, _| row.frequency(None::<String>))
    }
}
