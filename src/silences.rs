//! Which silences cover which rows (the PHP twin's `SilenceMatcher` and `SilenceSnapshot`).

use std::collections::BTreeMap;

use laravel::db::Builder;
use laravel::time::Timestamp;

use crate::check::{Check, Checks, unique};
use crate::models::alert_silence_scopes::{active, reaching};
use crate::models::{AlertSilence, GLOBAL_KEY, HealthCheck};

/// A row's tags merged with its registered check's.
pub(crate) fn effective_tags(row: &HealthCheck, checks: &Checks) -> Vec<String> {
    let check_tags = checks.find(&row.health_check).map_or_default(|check| check.tags());
    unique(row.tag_list().into_iter().chain(check_tags))
}

/// The keys a silence can name to cover `row`: its check key, its effective tags, the running
/// check's tags and `*`.
pub(crate) fn keys(row: &HealthCheck, checks: &Checks, check: Option<&dyn Check>) -> Vec<String> {
    let check_tags = check.map_or_default(Check::tags);
    unique(
        std::iter::once(row.health_check.clone())
            .chain(effective_tags(row, checks))
            .chain(check_tags)
            .chain(std::iter::once(GLOBAL_KEY.to_owned())),
    )
}

/// Whether the silence's scope reaches `row`'s owner (a global silence reaches every owner).
pub(crate) fn reaches(silence: &AlertSilence, row: &HealthCheck) -> bool {
    match silence.notifiable_id {
        None => true,
        Some(id) => silence.notifiable_type.as_deref() == Some(row.notifiable_type.as_str()) && id == row.notifiable_id,
    }
}

/// Whether the silence covers `row`.
pub(crate) fn covers(silence: &AlertSilence, row: &HealthCheck, checks: &Checks, check: Option<&dyn Check>) -> bool {
    keys(row, checks, check).contains(&silence.key) && reaches(silence, row)
}

/// The silences covering `row` and running at `at`.
pub(crate) fn query(
    row: &HealthCheck,
    checks: &Checks,
    check: Option<&dyn Check>,
    at: Timestamp,
) -> Builder<AlertSilence> {
    AlertSilence::query()
        .filter(AlertSilence::key.is_in(keys(row, checks, check)))
        .filter(reaching(&row.notifiable_type, row.notifiable_id))
        .filter(active(at))
}

/// The silences running at one moment, read once and asked about any number of rows.
#[derive(Debug, Clone, Default)]
pub struct SilenceSnapshot {
    by_key: BTreeMap<String, Vec<AlertSilence>>,
}

impl SilenceSnapshot {
    /// A snapshot of `silences`.
    pub fn new(silences: impl IntoIterator<Item = AlertSilence>) -> Self {
        let mut by_key: BTreeMap<String, Vec<AlertSilence>> = BTreeMap::new();
        for silence in silences {
            by_key.entry(silence.key.clone()).or_default().push(silence);
        }
        Self { by_key }
    }

    /// Whether a silence of the snapshot covers `row`.
    pub(crate) fn covers_with(&self, row: &HealthCheck, checks: &Checks) -> bool {
        keys(row, checks, None).iter().any(|key| {
            self.by_key
                .get(key)
                .is_some_and(|silences| silences.iter().any(|silence| reaches(silence, row)))
        })
    }

    /// Whether a silence of the snapshot covers `row` (its key, tags or `*`).
    pub async fn covers(&self, row: &HealthCheck) -> laravel::Result<bool> {
        let checks = laravel::resolve::<Checks>().await?;
        Ok(self.covers_with(row, &checks))
    }

    /// Whether it holds no silence.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// Every silence of the snapshot.
    pub fn silences(&self) -> Vec<AlertSilence> {
        self.by_key.values().flatten().cloned().collect()
    }
}
