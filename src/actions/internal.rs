//! Building blocks the actions share: the registries, the owner key, schedule settings and
//! their diff (the PHP twin's `ScheduleState`).

use laravel::container::Inject;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::check::{Checks, unique};
use crate::data::{ReconfigureHealthCheck, ScheduleHealthCheck};
use crate::error::AlertsError;
use crate::identity;
use crate::models::HealthCheck;
use crate::options::{FAIL_AFTER, RECOVER_AFTER};
use crate::owner::Owners;

/// The check and owner registries.
#[derive(Clone)]
pub(crate) struct Registries {
    pub(crate) checks: Inject<Checks>,
    pub(crate) owners: Inject<Owners>,
}

impl Registries {
    /// The registries from the container.
    pub(crate) async fn resolve() -> Result<Self, AlertsError> {
        Ok(Self {
            checks: laravel::resolve::<Checks>().await?,
            owners: laravel::resolve::<Owners>().await?,
        })
    }
}

/// The owner's integer key.
pub(crate) fn owner_id(owner: &ModelRef) -> Result<i64, AlertsError> {
    owner
        .id
        .to_string()
        .parse()
        .map_err(|_| AlertsError::UnsupportedKey(format!("{}:{}", owner.kind, owner.id)))
}

/// A map as PHP stores an array: an empty one is `[]`.
pub(crate) fn php_array(map: Map<String, Value>) -> Value {
    if map.is_empty() { json!([]) } else { Value::Object(map) }
}

/// A list of tags as stored: `null` when empty.
pub(crate) fn stored_tags(tags: &[String]) -> Option<Value> {
    (!tags.is_empty()).then(|| json!(tags))
}

/// The schedulable columns of a row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Settings {
    pub(crate) frequency: Option<String>,
    pub(crate) max_attempts: i64,
    pub(crate) decay_minutes: i64,
    pub(crate) tags: Option<Value>,
    pub(crate) meta: Map<String, Value>,
}

impl Settings {
    /// What a schedule writes.
    pub(crate) fn from_data(data: &ScheduleHealthCheck, frequency: String) -> Self {
        Self {
            frequency: Some(frequency),
            max_attempts: data.max_attempts,
            decay_minutes: data.decay_minutes,
            tags: stored_tags(&data.tags),
            meta: data.meta_with_options(),
        }
    }

    /// The row's settings with `changes` merged in.
    pub(crate) fn merged(row: &HealthCheck, changes: &ReconfigureHealthCheck) -> Result<Self, AlertsError> {
        let mut meta = row.meta_map().unwrap_or_default();
        for (key, value) in &changes.meta {
            if value.is_null() {
                meta.remove(key);
            } else {
                meta.insert(key.clone(), value.clone());
            }
        }
        for (key, value) in [(FAIL_AFTER, changes.fail_after), (RECOVER_AFTER, changes.recover_after)] {
            match value {
                // 1 is the default, so the setting is removed, as a schedule never writes it.
                Some(value) if value > 1 => {
                    meta.insert(key.to_owned(), json!(value));
                }
                Some(_) => {
                    meta.remove(key);
                }
                None => {}
            }
        }
        Ok(Self {
            frequency: changes.cron_frequency()?.or_else(|| row.frequency.clone()),
            max_attempts: changes.max_attempts.unwrap_or(row.max_attempts),
            decay_minutes: changes.decay_minutes.unwrap_or(row.decay_minutes),
            tags: match &changes.tags {
                None => row.tags.clone(),
                Some(tags) if tags.is_empty() => None,
                Some(tags) => Some(json!(unique(tags.iter().cloned()))),
            },
            meta,
        })
    }
}

/// The columns that differ from a row. A nullable column's change is `Some(None)` when it
/// becomes null, so those fields nest an option.
#[allow(clippy::option_option)]
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Diff {
    pub(crate) frequency: Option<Option<String>>,
    pub(crate) max_attempts: Option<i64>,
    pub(crate) decay_minutes: Option<i64>,
    pub(crate) tags: Option<Option<Value>>,
    pub(crate) meta: Option<Map<String, Value>>,
    pub(crate) identity_hash: Option<Option<String>>,
}

impl Diff {
    /// What `settings` change on `row`: tags compared as sets, meta ignoring key order.
    pub(crate) fn between(row: &HealthCheck, settings: &Settings) -> Self {
        let mut diff = Self::default();
        if row.frequency != settings.frequency {
            diff.frequency = Some(settings.frequency.clone());
        }
        if row.max_attempts != settings.max_attempts {
            diff.max_attempts = Some(settings.max_attempts);
        }
        if row.decay_minutes != settings.decay_minutes {
            diff.decay_minutes = Some(settings.decay_minutes);
        }
        if tag_set(row.tags.as_ref()) != tag_set(settings.tags.as_ref()) {
            diff.tags = Some(settings.tags.clone());
        }
        if row.meta_map().unwrap_or_default() != settings.meta {
            diff.meta = Some(settings.meta.clone());
        }
        diff
    }

    /// Whether nothing changes.
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Writes the changes and resets the flap counters; returns the row as stored.
    pub(crate) async fn apply(self, row: HealthCheck) -> Result<HealthCheck, AlertsError> {
        let mut row = row;
        let mut update = row.update().consecutive_failures(0_i64).consecutive_successes(0_i64);
        if let Some(frequency) = self.frequency {
            update = update.frequency(frequency);
        }
        if let Some(max_attempts) = self.max_attempts {
            update = update.max_attempts(max_attempts);
        }
        if let Some(decay_minutes) = self.decay_minutes {
            update = update.decay_minutes(decay_minutes);
        }
        if let Some(tags) = self.tags {
            update = update.tags(tags);
        }
        if let Some(meta) = self.meta {
            update = update.meta(Some(php_array(meta)));
        }
        if let Some(identity_hash) = self.identity_hash {
            update = update.identity_hash(identity_hash);
        }
        update.await?;
        Ok(row)
    }
}

fn tag_set(tags: Option<&Value>) -> Vec<String> {
    let mut set = unique(crate::models::health_check_tag_list(tags));
    set.sort();
    set
}

/// The identity hash of a schedule.
pub(crate) fn schedule_identity(
    owner: &ModelRef,
    key: &str,
    unique_by: &[String],
    meta: Option<&Map<String, Value>>,
) -> Result<String, AlertsError> {
    Ok(identity::schedule(
        owner,
        key,
        &identity::discriminators(key, unique_by, meta)?,
    ))
}
