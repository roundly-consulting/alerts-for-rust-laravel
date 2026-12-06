//! The `alerts` row: one incident of a health check.

use laravel::db::Builder;
use laravel::model::{BelongsTo, Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::enums::Status;
use crate::models::HealthCheck;

/// The `open_slot` of the open alert: one per health check, enforced by a unique index.
pub const OPEN_SLOT: i64 = 1;

/// One incident of a health check, open until `recovered_at` is set. Its status, message and
/// meta follow the latest failing run while it is open.
#[model(table = "alerts")]
pub struct Alert {
    /// The key.
    pub id: i64,
    /// The owner's morph name.
    pub notifiable_type: String,
    /// The owner's key: an integer, or a UUID / ULID with the `uuid-keys` / `ulid-keys` feature.
    pub notifiable_id: crate::OwnerId,
    /// The health check row.
    pub health_check_id: i64,
    /// The latest failing status.
    #[default]
    pub status: Status,
    /// The escalation level reached (a failure threshold of the policy, 0 = none).
    #[default]
    pub escalation_level: i64,
    /// The stored message.
    pub message: Option<String>,
    /// The stored meta (`muted: true` while muted).
    pub meta: Option<Value>,
    /// When it opened.
    pub triggered_at: Timestamp,
    /// When it recovered.
    pub recovered_at: Option<Timestamp>,
    /// [`OPEN_SLOT`] while open, `None` once closed.
    pub open_slot: Option<i64>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it was last changed.
    pub updated_at: Option<Timestamp>,
    /// When it was trashed.
    pub deleted_at: Option<Timestamp>,

    /// The health check row.
    #[belongs_to]
    pub health_check: BelongsTo<HealthCheck>,
}

impl Alert {
    /// Live (not trashed) alerts.
    pub fn not_trashed() -> Builder<Self> {
        Self::query().filter(Self::deleted_at.is_null())
    }

    /// Live open alerts.
    pub fn open() -> Builder<Self> {
        Self::not_trashed().filter(Self::recovered_at.is_null())
    }

    /// Live recovered alerts.
    pub fn recovered() -> Builder<Self> {
        Self::not_trashed().filter(Self::recovered_at.is_not_null())
    }

    /// The owner, as a morph name and key.
    pub fn owner(&self) -> ModelRef {
        ModelRef::new(self.notifiable_type.clone(), self.notifiable_id)
    }

    /// Whether it is still open.
    pub fn is_open(&self) -> bool {
        self.recovered_at.is_none()
    }

    /// Whether it was trashed.
    pub fn is_trashed(&self) -> bool {
        self.deleted_at.is_some()
    }

    /// The meta, as an object.
    pub fn meta_map(&self) -> Option<Map<String, Value>> {
        super::object(self.meta.as_ref())
    }
}

/// The factory of [`Alert`] rows.
#[factory(Alert)]
pub struct AlertFactory;

impl AlertFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Alert> {
        create!(Alert {
            health_check: HealthCheck::factory(),
            notifiable_type: "tests",
            notifiable_id: crate::keys::fake(fake),
            status: Status::Failed,
            message: Some(fake.sentence()),
            meta: Some(json!({})),
            triggered_at: crate::now(),
            recovered_at: None::<Timestamp>,
            open_slot: Some(OPEN_SLOT),
        })
    }

    /// Raised for `row`: its key and its owner (PHP reads the owner off the check).
    #[must_use]
    pub fn for_health_check(self, row: &HealthCheck) -> Self {
        let (id, kind, owner) = (row.id, row.notifiable_type.clone(), row.notifiable_id);
        self.state(move |alert, _| alert.health_check_id(id).notifiable_type(&kind).notifiable_id(owner))
    }

    /// A warning.
    #[must_use]
    pub fn warning(self) -> Self {
        self.state(|alert, _| alert.status(Status::Warning))
    }

    /// A failure.
    #[must_use]
    pub fn failed(self) -> Self {
        self.state(|alert, _| alert.status(Status::Failed))
    }

    /// Skipped.
    #[must_use]
    pub fn skipped(self) -> Self {
        self.state(|alert, _| alert.status(Status::Skipped))
    }

    /// Recovered now.
    #[must_use]
    pub fn recovered(self) -> Self {
        self.state(|alert, _| alert.recovered_at(crate::now()).open_slot(None::<i64>))
    }
}
