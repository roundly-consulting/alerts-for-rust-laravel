//! Stops monitoring (the PHP twin's `UnscheduleHealthCheckAction`).

use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::internal::owner_id;
use crate::check::CheckTarget;
use crate::error::AlertsError;
use crate::models::{Alert, HealthCheck};

/// Stops monitoring: trashes an owner's schedules of a check, or one given row. A row of
/// another owner is refused. An alert still open on a removed row is closed with it (no run will
/// reach it again); closing isn't a recovery, so no `HealthCheckRecovered` is dispatched.
#[derive(Debug, Clone, Copy, Default)]
pub struct UnscheduleHealthCheck;

impl UnscheduleHealthCheck {
    /// The action.
    pub fn new() -> Self {
        Self
    }

    /// Removes `target` of `owner`; returns how many rows were removed.
    ///
    /// # Errors
    ///
    /// [`AlertsError::NotScheduledFor`] for another owner's row, or a database failure.
    pub async fn execute(&self, owner: &ModelRef, target: CheckTarget) -> Result<u64, AlertsError> {
        let key = match target {
            CheckTarget::Row(row) => {
                if !row.is_owned_by(owner) {
                    return Err(AlertsError::NotScheduledFor {
                        id: row.id,
                        check: row.health_check.clone(),
                        owner: owner.clone(),
                    });
                }
                return stop(vec![row.id], false).await;
            }
            CheckTarget::Key(key) => key,
            CheckTarget::Check(check) => check.key(),
        };
        let ids: Vec<i64> = HealthCheck::of_owner(owner, owner_id(owner)?)
            .filter(HealthCheck::health_check.eq(key.as_str()))
            .pluck(HealthCheck::id)
            .await?;
        stop(ids, true).await
    }
}

/// Trashes `ids` (only the live ones when `live_only`: a given row is trashed again, as PHP's
/// `delete()` on a trashed model does), gives their identities up and closes their open alerts.
async fn stop(ids: Vec<i64>, live_only: bool) -> Result<u64, AlertsError> {
    if ids.is_empty() {
        return Ok(0);
    }
    laravel::db::transaction(async move |_| {
        let now = crate::now();
        // A removed schedule gives its identity up, so the same thing can be scheduled again.
        let rows = if live_only {
            HealthCheck::not_trashed()
        } else {
            HealthCheck::query()
        };
        let removed = update!(rows.filter(HealthCheck::id.is_in(ids.clone())) {
            deleted_at: Some(now),
            identity_hash: None::<String>,
        })
        .await?;
        update!(HealthCheck::query()
            .filter(HealthCheck::id.is_in(ids.clone()))
            .filter(HealthCheck::identity_hash.is_not_null()) {
            identity_hash: None::<String>,
        })
        .await?;
        update!(Alert::open().filter(Alert::health_check_id.is_in(ids.clone())) {
            recovered_at: now,
            escalation_level: 0_i64,
            open_slot: None::<i64>,
        })
        .await?;
        Ok(removed)
    })
    .await
    .map_err(AlertsError::lift)
}
