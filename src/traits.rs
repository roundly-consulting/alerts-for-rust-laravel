//! The trait for host models that own health checks (the PHP twin's `UsesHealthChecks`).

use laravel::db::Builder;
use laravel::model::Model;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::data::ScheduleHealthCheck;
use crate::error::AlertsError;
use crate::handle::{OwnerHealth, PendingMonitor};
use crate::models::{Alert, HealthCheck};

/// Health checks on a host model. Every write goes through [`health()`](crate::health), so a
/// swapped-in fake sees it.
///
/// ```ignore
/// impl HasHealthChecks for Server {}
///
/// server.monitor_check("db").await?.every_five_minutes().save().await?;
/// let rows = server.health_checks().get().await?;
/// ```
#[async_trait]
pub trait HasHealthChecks: Model<Key = crate::OwnerId> {
    /// The model's health checks, as a reference.
    fn health_owner(&self) -> ModelRef {
        ModelRef::new(Self::META.morph, *Self::META.key.get(self))
    }

    /// The model's health check rows (live ones; trashed rows stay out).
    fn health_checks(&self) -> Builder<HealthCheck> {
        HealthCheck::not_trashed()
            .filter(HealthCheck::notifiable_type.eq(Self::META.morph))
            .filter(HealthCheck::notifiable_id.eq(*Self::META.key.get(self)))
    }

    /// The model's alerts (live ones).
    fn alerts(&self) -> Builder<Alert> {
        Alert::not_trashed()
            .filter(Alert::notifiable_type.eq(Self::META.morph))
            .filter(Alert::notifiable_id.eq(*Self::META.key.get(self)))
    }

    /// The model's health API (PHP's `Health::for($model)`).
    fn health(&self) -> OwnerHealth {
        OwnerHealth::new(self.health_owner())
    }

    /// Schedules a check (PHP's `createHealthCheck()`).
    ///
    /// # Errors
    ///
    /// See [`ScheduleHealthCheck`](crate::actions::ScheduleHealthCheck).
    async fn create_health_check(
        &self,
        key: &str,
        frequency: &str,
        max_attempts: i64,
        decay_minutes: i64,
    ) -> Result<HealthCheck, AlertsError> {
        self.monitor(
            ScheduleHealthCheck::new(key)
                .frequency(frequency)
                .throttle(max_attempts, decay_minutes),
        )
        .await
    }

    /// Schedules a check from data.
    ///
    /// # Errors
    ///
    /// See [`ScheduleHealthCheck`](crate::actions::ScheduleHealthCheck).
    async fn monitor(&self, data: ScheduleHealthCheck) -> Result<HealthCheck, AlertsError> {
        self.health().schedule(data).await
    }

    /// A schedule of `check` to configure and save.
    ///
    /// # Errors
    ///
    /// When the provider isn't registered.
    async fn monitor_check(&self, check: &str) -> Result<PendingMonitor, AlertsError> {
        self.health().monitor(check).await
    }
}
