//! Changes a schedule in place (the PHP twin's `ReconfigureHealthCheckAction`).

use laravel::model::update;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::internal::{Diff, Registries, Settings, schedule_identity};
use crate::data;
use crate::error::AlertsError;
use crate::models::HealthCheck;

/// Changes a schedule in place, as a PATCH that merges: what the changes leave `None` stays,
/// `meta` merges key by key. Only the settings that differ are written and the flap counters
/// reset only when one did; no change is no write.
///
/// A row of another owner is refused. For a check with a `unique_by`, the identity follows the
/// new meta; moving onto the identity of another live schedule fails with
/// [`AlertsError::ScheduleConflict`] and changes nothing.
#[derive(Clone)]
pub struct ReconfigureHealthCheck {
    registries: Registries,
}

/// What the registry knows about a row's check.
enum UniqueBy {
    NotRegistered,
    Keys(Option<Vec<String>>),
}

impl ReconfigureHealthCheck {
    /// The action, with the registries from the container.
    pub async fn new() -> Result<Self, AlertsError> {
        Ok(Self {
            registries: Registries::resolve().await?,
        })
    }

    /// Applies `changes` to `row` of `owner`.
    ///
    /// # Errors
    ///
    /// [`AlertsError::NotScheduledFor`], an invalid change or identity value,
    /// [`AlertsError::ScheduleConflict`], or a database failure.
    pub async fn execute(
        &self,
        owner: &ModelRef,
        row: HealthCheck,
        changes: data::ReconfigureHealthCheck,
    ) -> Result<HealthCheck, AlertsError> {
        if !row.is_owned_by(owner) {
            return Err(AlertsError::NotScheduledFor {
                id: row.id,
                check: row.health_check.clone(),
                owner: owner.clone(),
            });
        }
        changes.validate()?;
        let settings = Settings::merged(&row, &changes)?;
        let mut diff = Diff::between(&row, &settings);
        if diff.is_empty() {
            return Ok(row);
        }
        let unique_by = match self.registries.checks.find(&row.health_check) {
            None => UniqueBy::NotRegistered,
            Some(check) => UniqueBy::Keys(check.unique_by()),
        };
        let hash = identity(&row, &unique_by, &settings, &diff)?;
        let meta_keys = match &unique_by {
            UniqueBy::Keys(Some(keys)) => keys.clone(),
            _ => Vec::new(),
        };
        if hash != row.identity_hash {
            if let Some(hash) = &hash {
                claim(&row, hash, &meta_keys).await?;
            }
            diff.identity_hash = Some(hash);
        }
        let (id, key) = (row.id, row.health_check.clone());
        let written = laravel::db::transaction(async move |_| diff.apply(row).await.map_err(laravel::Error::from))
            .await
            .map_err(AlertsError::lift);
        match written {
            Ok(row) => Ok(row),
            // Another schedule took the identity after this one looked.
            Err(error) if error.is_unique_violation() => Err(AlertsError::ScheduleConflict {
                id,
                check: key,
                meta_keys,
            }),
            Err(error) => Err(error),
        }
    }
}

/// The identity the row has after the change. For a check that isn't registered it can't be
/// recomputed: it is kept while the meta stays, and given up when the meta changes.
fn identity(
    row: &HealthCheck,
    unique_by: &UniqueBy,
    settings: &Settings,
    diff: &Diff,
) -> Result<Option<String>, AlertsError> {
    match unique_by {
        UniqueBy::NotRegistered => Ok(if diff.meta.is_some() {
            None
        } else {
            row.identity_hash.clone()
        }),
        UniqueBy::Keys(None) => Ok(None),
        UniqueBy::Keys(Some(_)) if settings.frequency.is_none() || row.is_trashed() => Ok(None),
        UniqueBy::Keys(Some(keys)) => Ok(Some(schedule_identity(
            &row.owner(),
            &row.health_check,
            keys,
            Some(&settings.meta),
        )?)),
    }
}

/// Refuses an identity another live schedule holds; releases one a trashed row kept.
async fn claim(row: &HealthCheck, hash: &str, meta_keys: &[String]) -> Result<(), AlertsError> {
    let holder = HealthCheck::query()
        .filter(HealthCheck::identity_hash.eq(hash))
        .filter(HealthCheck::id.ne(row.id))
        .first()
        .await?;
    let Some(holder) = holder else {
        return Ok(());
    };
    if !holder.is_trashed() {
        return Err(AlertsError::ScheduleConflict {
            id: row.id,
            check: row.health_check.clone(),
            meta_keys: meta_keys.to_vec(),
        });
    }
    update!(HealthCheck::query().filter(HealthCheck::id.eq(holder.id)) { identity_hash: None::<String> }).await?;
    Ok(())
}
