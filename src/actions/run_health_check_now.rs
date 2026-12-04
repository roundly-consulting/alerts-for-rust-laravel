//! Runs a check for an owner now, with the full pipeline (the PHP twin's
//! `RunHealthCheckNowAction`).

use std::sync::Arc;

use laravel::model::create;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::internal::{Registries, owner_id, php_array, stored_tags};
use crate::actions::run_health_check::RunHealthCheck as RunRow;
use crate::check::{Check, CheckTarget};
use crate::data::ScheduleHealthCheck as ScheduleData;
use crate::error::AlertsError;
use crate::models::HealthCheck;
use crate::result::CheckResult;

/// Runs a check for an owner now: a row of theirs as it is, a key or an instance through their
/// oldest scheduled row, or else through an on-demand row (frequency `None`) created on first
/// use. History, counters, alerts and notifications behave as on a scheduled run.
#[derive(Clone)]
pub struct RunHealthCheckNow {
    registries: Registries,
}

impl RunHealthCheckNow {
    /// The action, with the registries from the container.
    pub async fn new() -> Result<Self, AlertsError> {
        Ok(Self {
            registries: Registries::resolve().await?,
        })
    }

    /// Runs `target` for `owner`.
    ///
    /// # Errors
    ///
    /// [`AlertsError::NotScheduledFor`] for another owner's row, [`AlertsError::NotRegistered`]
    /// for an unknown key, or a database failure.
    pub async fn execute(&self, owner: &ModelRef, target: CheckTarget) -> Result<CheckResult, AlertsError> {
        let run = RunRow::new(self.registries.clone());
        let check: Arc<dyn Check> = match target {
            CheckTarget::Row(row) => {
                if !row.is_owned_by(owner) {
                    return Err(AlertsError::NotScheduledFor {
                        id: row.id,
                        check: row.health_check.clone(),
                        owner: owner.clone(),
                    });
                }
                return run.execute(*row, None).await;
            }
            CheckTarget::Key(key) => self
                .registries
                .checks
                .find(&key)
                .ok_or(AlertsError::NotRegistered(key))?,
            CheckTarget::Check(check) => check,
        };
        let row = row(check.as_ref(), owner).await?;
        run.execute(row, Some(check)).await
    }
}

async fn row(check: &dyn Check, owner: &ModelRef) -> Result<HealthCheck, AlertsError> {
    let id = owner_id(owner)?;
    let key = check.key();
    let rows = HealthCheck::of_owner(owner, id).filter(HealthCheck::health_check.eq(key.as_str()));
    let scheduled = rows
        .clone()
        .filter(HealthCheck::frequency.is_not_null())
        .order_by(HealthCheck::id)
        .first()
        .await?;
    if let Some(scheduled) = scheduled {
        return Ok(scheduled);
    }
    let defaults = check.schedule_defaults();
    let definition = definition(check, defaults.clone());
    let on_demand = rows
        .filter(HealthCheck::frequency.is_null())
        .order_by(HealthCheck::id)
        .first()
        .await?;
    let Some(mut row) = on_demand else {
        return Ok(create!(HealthCheck {
            notifiable_type: owner.kind.as_str(),
            notifiable_id: id,
            health_check: key.as_str(),
            frequency: None::<String>,
            max_attempts: definition.max_attempts,
            decay_minutes: definition.decay_minutes,
            tags: definition.tags.clone(),
            meta: Some(definition.meta.clone()),
        })
        .await?);
    };
    // An inline check's on-demand row mirrors its definition, so a changed throttle or tag list
    // takes effect on the next run. Any other check's row keeps what it was seeded with.
    let changed = row.max_attempts != definition.max_attempts
        || row.decay_minutes != definition.decay_minutes
        || row.tags != definition.tags
        || row.meta.as_ref() != Some(&definition.meta);
    if defaults.is_some() && changed {
        let mut update = row.update();
        update = update
            .max_attempts(definition.max_attempts)
            .decay_minutes(definition.decay_minutes)
            .tags(definition.tags.clone())
            .meta(Some(definition.meta.clone()));
        update.await?;
    }
    Ok(row)
}

struct Definition {
    max_attempts: i64,
    decay_minutes: i64,
    tags: Option<serde_json::Value>,
    meta: serde_json::Value,
}

fn definition(check: &dyn Check, defaults: Option<ScheduleData>) -> Definition {
    let data = defaults.unwrap_or_else(|| ScheduleData::new(check.key()));
    Definition {
        max_attempts: data.max_attempts,
        decay_minutes: data.decay_minutes,
        tags: stored_tags(&check.tags()),
        meta: php_array(data.meta_with_options()),
    }
}
