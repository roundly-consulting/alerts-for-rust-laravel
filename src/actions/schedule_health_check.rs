//! Schedules a check for an owner (the PHP twin's `ScheduleHealthCheckAction`).

use laravel::model::{create, update};
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::internal::{Diff, Registries, Settings, owner_id, php_array};
use crate::data;
use crate::error::AlertsError;
use crate::identity::{self, Discriminators};
use crate::models::HealthCheck;

/// Schedules a check for an owner. A check without a `unique_by` gets a new row every time;
/// one with a `unique_by` keeps one live row per identity, updated in place (resetting its flap
/// counters when a setting changed), race-safe through the unique `identity_hash` index.
#[derive(Clone)]
pub struct ScheduleHealthCheck {
    registries: Registries,
}

impl ScheduleHealthCheck {
    /// The action, with the registries from the container.
    pub async fn new() -> Result<Self, AlertsError> {
        Ok(Self {
            registries: Registries::resolve().await?,
        })
    }

    /// Schedules `data` for `owner`.
    ///
    /// # Errors
    ///
    /// An invalid frequency, escalation policy or identity value, or a database failure.
    pub async fn execute(&self, owner: &ModelRef, data: data::ScheduleHealthCheck) -> Result<HealthCheck, AlertsError> {
        data.validate()?;
        let id = owner_id(owner)?;
        let key = data.check.clone();
        let settings = Settings::from_data(&data, data.cron_frequency()?);
        let unique_by = self.registries.checks.find(&key).and_then(|check| check.unique_by());
        let Some(unique_by) = unique_by else {
            return insert(owner, id, &key, &settings, None).await;
        };
        let meta = data.meta_with_options();
        let discriminators = identity::discriminators(&key, &unique_by, Some(&meta))?;
        let hash = identity::schedule(owner, &key, &discriminators);
        let held = holder(&hash).await?;
        let row = match held {
            Some(row) => Some(row),
            None => adopt(owner, id, &key, &unique_by, &discriminators, &hash).await?,
        };
        if let Some(row) = row {
            return replace(row, &settings).await;
        }
        match insert_in_savepoint(owner, id, &key, &settings, &hash).await {
            Ok(row) => return Ok(row),
            // Another schedule of the same identity inserted it after this one looked.
            Err(error) if error.is_unique_violation() => {}
            Err(error) => return Err(error),
        }
        let holder = HealthCheck::query()
            .filter(HealthCheck::identity_hash.eq(hash.as_str()))
            .first()
            .await?;
        match holder {
            Some(holder) if !holder.is_trashed() => replace(holder, &settings).await,
            // Trashed without giving its identity up: release it.
            Some(holder) => {
                update!(HealthCheck::query().filter(HealthCheck::id.eq(holder.id)) { identity_hash: None::<String> })
                    .await?;
                insert_in_savepoint(owner, id, &key, &settings, &hash).await
            }
            None => insert_in_savepoint(owner, id, &key, &settings, &hash).await,
        }
    }
}

async fn holder(hash: &str) -> Result<Option<HealthCheck>, AlertsError> {
    Ok(HealthCheck::not_trashed()
        .filter(HealthCheck::identity_hash.eq(hash))
        .first()
        .await?)
}

/// Adopts the oldest live row scheduled before the check had a `unique_by` (no hash yet) with
/// the same discriminators.
async fn adopt(
    owner: &ModelRef,
    id: crate::OwnerId,
    key: &str,
    unique_by: &[String],
    discriminators: &Discriminators,
    hash: &str,
) -> Result<Option<HealthCheck>, AlertsError> {
    let legacy = HealthCheck::of_owner(owner, id)
        .filter(HealthCheck::health_check.eq(key))
        .filter(HealthCheck::frequency.is_not_null())
        .filter(HealthCheck::identity_hash.is_null())
        .order_by(HealthCheck::id)
        .get()
        .await?;
    for row in legacy {
        // A legacy row whose value is not a scalar is not this identity.
        let same = identity::discriminators(key, unique_by, row.meta_map().as_ref())
            .is_ok_and(|values| values == *discriminators);
        if !same {
            continue;
        }
        let (row_id, hash) = (row.id, hash.to_owned());
        let taken = laravel::db::transaction(async move |_| {
            update!(HealthCheck::query()
                .filter(HealthCheck::id.eq(row_id))
                .filter(HealthCheck::identity_hash.is_null()) {
                identity_hash: Some(hash.as_str()),
            })
            .await
        })
        .await
        .map_err(AlertsError::lift);
        match taken {
            Ok(1) => return Ok(HealthCheck::query().find(row.id).await?),
            Ok(_) => {}
            Err(error) if error.is_unique_violation() => return Ok(None),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

async fn replace(row: HealthCheck, settings: &Settings) -> Result<HealthCheck, AlertsError> {
    let diff = Diff::between(&row, settings);
    if diff.is_empty() {
        return Ok(row);
    }
    diff.apply(row).await
}

async fn insert(
    owner: &ModelRef,
    id: crate::OwnerId,
    key: &str,
    settings: &Settings,
    hash: Option<&str>,
) -> Result<HealthCheck, AlertsError> {
    Ok(create!(HealthCheck {
        notifiable_type: owner.kind.as_str(),
        notifiable_id: id,
        health_check: key,
        frequency: settings.frequency.clone(),
        max_attempts: settings.max_attempts,
        decay_minutes: settings.decay_minutes,
        tags: settings.tags.clone(),
        meta: Some(php_array(settings.meta.clone())),
        identity_hash: hash.map(str::to_owned),
    })
    .await?)
}

async fn insert_in_savepoint(
    owner: &ModelRef,
    id: crate::OwnerId,
    key: &str,
    settings: &Settings,
    hash: &str,
) -> Result<HealthCheck, AlertsError> {
    let (owner, key, settings, hash) = (owner.clone(), key.to_owned(), settings.clone(), hash.to_owned());
    laravel::db::transaction(async move |_| {
        insert(&owner, id, &key, &settings, Some(&hash))
            .await
            .map_err(laravel::Error::from)
    })
    .await
    .map_err(AlertsError::lift)
}
