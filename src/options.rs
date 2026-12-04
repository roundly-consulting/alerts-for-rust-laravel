//! The per-monitor settings stored under reserved keys of a row's `meta` (the PHP twin's
//! `Support\MonitorOptions`).

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::error::AlertsError;
use crate::php;

/// Consecutive failures before an alert opens.
pub const FAIL_AFTER: &str = "fail_after";
/// Consecutive successes before an alert recovers.
pub const RECOVER_AFTER: &str = "recover_after";
/// The run's timeout, in seconds.
pub const TIMEOUT: &str = "timeout";
/// The notification channels.
pub const NOTIFY_VIA: &str = "notify_via";
/// The notification channels per escalation level.
pub const NOTIFY_VIA_LEVELS: &str = "notify_via_levels";
/// The escalation policy (failure threshold => group).
pub const ESCALATION: &str = "escalation";
/// Set on an alert's meta while it is muted.
pub const MUTED: &str = "muted";

/// The reserved meta keys, in the order PHP writes them.
pub const RESERVED: [&str; 6] = [
    FAIL_AFTER,
    RECOVER_AFTER,
    TIMEOUT,
    NOTIFY_VIA,
    NOTIFY_VIA_LEVELS,
    ESCALATION,
];

/// An escalation policy: consecutive-failure threshold => recipient group.
pub type Escalation = BTreeMap<i64, String>;

/// Typed reads over a row's `meta`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MonitorOptions {
    meta: Map<String, Value>,
    default_escalation: Escalation,
}

/// Refuses a threshold that can never be reached: the level is the consecutive-failure count,
/// and a failing run has at least one.
///
/// # Errors
///
/// [`AlertsError::InvalidEscalationThreshold`] for a threshold below 1.
pub fn validate_escalation(policy: &Escalation) -> Result<(), AlertsError> {
    match policy.keys().find(|threshold| **threshold < 1) {
        Some(threshold) => Err(AlertsError::InvalidEscalationThreshold(threshold.to_string())),
        None => Ok(()),
    }
}

/// Validates a stored-shape escalation policy (a JSON object or list): every key must be a whole
/// number of at least 1.
///
/// # Errors
///
/// [`AlertsError::InvalidEscalationThreshold`] naming the first bad key.
pub fn validate_escalation_value(policy: &Value) -> Result<(), AlertsError> {
    let Some(entries) = php::entries(policy) else {
        return Ok(());
    };
    for (threshold, _) in entries {
        // PHP keys an array by integer only when the key is a canonical decimal integer.
        let valid = threshold
            .parse::<i64>()
            .ok()
            .filter(|value| value.to_string() == threshold && *value >= 1);
        if valid.is_none() {
            return Err(AlertsError::InvalidEscalationThreshold(threshold));
        }
    }
    Ok(())
}

impl MonitorOptions {
    /// The options of `meta`, inheriting `default_escalation` when the row declares none.
    #[must_use]
    pub fn from_meta(meta: Option<&Map<String, Value>>, default_escalation: Escalation) -> Self {
        Self {
            meta: meta.cloned().unwrap_or_default(),
            default_escalation,
        }
    }

    /// Consecutive failures before an alert opens (at least 1).
    #[must_use]
    pub fn fail_after(&self) -> i64 {
        self.meta.get(FAIL_AFTER).map_or(1, php::int).max(1)
    }

    /// Consecutive successes before an alert recovers (at least 1).
    #[must_use]
    pub fn recover_after(&self) -> i64 {
        self.meta.get(RECOVER_AFTER).map_or(1, php::int).max(1)
    }

    /// The run's timeout in seconds, if any.
    #[must_use]
    pub fn timeout(&self) -> Option<i64> {
        match self.meta.get(TIMEOUT) {
            None | Some(Value::Null) => None,
            Some(value) => Some(php::int(value)),
        }
    }

    /// The notification channels, or `None` when none are declared.
    #[must_use]
    pub fn notify_via(&self) -> Option<Vec<String>> {
        let channels = php::values(self.meta.get(NOTIFY_VIA)?)?;
        (!channels.is_empty()).then(|| channels.into_iter().map(php::strval).collect())
    }

    /// The notification channels per escalation level.
    #[must_use]
    pub fn notify_via_levels(&self) -> BTreeMap<i64, Vec<String>> {
        let Some(entries) = self.meta.get(NOTIFY_VIA_LEVELS).and_then(php::entries) else {
            return BTreeMap::new();
        };
        entries
            .into_iter()
            .filter_map(|(level, channels)| {
                let channels = php::values(channels)?;
                Some((
                    php::leading_int(&level),
                    channels.into_iter().map(php::strval).collect(),
                ))
            })
            .collect()
    }

    /// The channels for `level`: the level's own, else the declared list, else `default`.
    #[must_use]
    pub fn channels_for_level(&self, level: i64, default: &[&str]) -> Vec<String> {
        self.notify_via_levels()
            .remove(&level)
            .or_else(|| self.notify_via())
            .unwrap_or_else(|| default.iter().map(|channel| (*channel).to_owned()).collect())
    }

    /// The escalation policy, sorted by threshold: the row's own, else the configured default.
    #[must_use]
    pub fn escalation(&self) -> Escalation {
        let declared = self
            .meta
            .get(ESCALATION)
            .and_then(php::entries)
            .filter(|entries| !entries.is_empty());
        match declared {
            Some(entries) => entries
                .into_iter()
                .map(|(threshold, group)| (php::leading_int(&threshold), php::strval(group)))
                .collect(),
            None => self.default_escalation.clone(),
        }
    }

    /// The highest threshold at or below `consecutive_failures`, or 0.
    #[must_use]
    pub fn level_for_failures(&self, consecutive_failures: i64) -> i64 {
        self.escalation()
            .keys()
            .filter(|threshold| **threshold <= consecutive_failures)
            .max()
            .copied()
            .unwrap_or(0)
    }

    /// The groups of every newly reached level in `(from_level, to_level]`.
    #[must_use]
    pub fn groups_between(&self, from_level: i64, to_level: i64) -> Vec<String> {
        self.escalation()
            .into_iter()
            .filter(|(threshold, _)| *threshold > from_level && *threshold <= to_level)
            .map(|(_, group)| group)
            .collect()
    }
}
