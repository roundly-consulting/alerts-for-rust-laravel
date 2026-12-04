//! The `health_check_runs` row: one recorded run.

use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::enums::Status;
use crate::models::HealthCheck;

/// One recorded run of a health check: what uptime and p95 latency are computed from.
#[model(table = "health_check_runs")]
pub struct HealthCheckRun {
    /// The key.
    pub id: i64,
    /// The health check row.
    pub health_check_id: i64,
    /// The outcome.
    pub status: Status,
    /// How long the check took.
    #[default]
    pub duration_ms: i64,
    /// The stored message.
    pub message: Option<String>,
    /// The stored meta.
    pub meta: Option<Value>,
    /// When it ran.
    pub ran_at: Timestamp,

    /// The health check row.
    #[belongs_to]
    pub health_check: BelongsTo<HealthCheck>,
}

/// The factory of [`HealthCheckRun`] rows.
#[factory(HealthCheckRun)]
pub struct HealthCheckRunFactory;

impl HealthCheckRunFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<HealthCheckRun> {
        create!(HealthCheckRun {
            health_check: HealthCheck::factory(),
            status: Status::Ok,
            duration_ms: fake.number(1..=500),
            message: None::<String>,
            meta: Some(json!({})),
            ran_at: crate::now(),
        })
    }

    /// A run of `row`.
    #[must_use]
    pub fn for_health_check(self, row: &HealthCheck) -> Self {
        let id = row.id;
        self.state(move |run, _| run.health_check_id(id))
    }

    /// A run with `status`, taking `duration_ms`.
    #[must_use]
    pub fn outcome(self, status: Status, duration_ms: i64) -> Self {
        self.state(move |run, _| run.status(status).duration_ms(duration_ms))
    }
}
