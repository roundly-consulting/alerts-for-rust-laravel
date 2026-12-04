//! The inputs of scheduling and reconfiguring (the PHP twin's DTOs).

use std::collections::BTreeMap;

use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

use crate::cron::CronSchedule;
use crate::enums::Frequency;
use crate::error::AlertsError;
use crate::options::{
    self, ESCALATION, Escalation, FAIL_AFTER, NOTIFY_VIA, NOTIFY_VIA_LEVELS, RECOVER_AFTER, TIMEOUT,
    validate_escalation, validate_escalation_value,
};

/// A schedule of a check for an owner.
///
/// ```ignore
/// let data = ScheduleHealthCheck::new("http_ping")
///     .frequency(Frequency::EveryFiveMinutes)
///     .fail_after(3)
///     .tags(["edge"])
///     .meta([("url", json!("https://example.com"))]);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleHealthCheck {
    /// The check key.
    pub check: String,
    /// A cron expression or preset name (`everyFiveMinutes`, `hourly`, …).
    pub frequency: String,
    /// Notifications per recipient within `decay_minutes`.
    pub max_attempts: i64,
    /// The notification throttle window, in minutes.
    pub decay_minutes: i64,
    /// Consecutive failures before an alert opens.
    pub fail_after: i64,
    /// Consecutive successes before an alert recovers.
    pub recover_after: i64,
    /// The run's timeout, in seconds.
    pub timeout: Option<i64>,
    /// The row's own tags.
    pub tags: Vec<String>,
    /// The notification channels.
    pub notify_via: Option<Vec<String>>,
    /// The notification channels per escalation level.
    pub notify_via_levels: BTreeMap<i64, Vec<String>>,
    /// The escalation policy.
    pub escalation: Escalation,
    /// Free-form meta (what the check reads, and what a `unique_by` picks).
    pub meta: Map<String, Value>,
}

impl ScheduleHealthCheck {
    /// Every minute, one notification a minute, no flap gates.
    pub fn new(check: impl Into<String>) -> Self {
        Self {
            check: check.into(),
            frequency: Frequency::EveryMinute.cron().to_owned(),
            max_attempts: 1,
            decay_minutes: 1,
            fail_after: 1,
            recover_after: 1,
            timeout: None,
            tags: Vec::new(),
            notify_via: None,
            notify_via_levels: BTreeMap::new(),
            escalation: Escalation::new(),
            meta: Map::new(),
        }
    }

    /// The same settings for another check key.
    #[must_use]
    pub fn check_key(mut self, check: impl Into<String>) -> Self {
        self.check = check.into();
        self
    }

    /// A cron expression, a preset name or a [`Frequency`].
    #[must_use]
    pub fn frequency(mut self, frequency: impl Into<String>) -> Self {
        self.frequency = frequency.into();
        self
    }

    /// Notifications per recipient within `decay_minutes`.
    #[must_use]
    pub fn throttle(mut self, max_attempts: i64, decay_minutes: i64) -> Self {
        self.max_attempts = max_attempts;
        self.decay_minutes = decay_minutes;
        self
    }

    /// Consecutive failures before an alert opens.
    #[must_use]
    pub fn fail_after(mut self, consecutive_failures: i64) -> Self {
        self.fail_after = consecutive_failures;
        self
    }

    /// Consecutive successes before an alert recovers.
    #[must_use]
    pub fn recover_after(mut self, consecutive_successes: i64) -> Self {
        self.recover_after = consecutive_successes;
        self
    }

    /// The run's timeout, in seconds.
    #[must_use]
    pub fn timeout(mut self, seconds: i64) -> Self {
        self.timeout = Some(seconds);
        self
    }

    /// The row's own tags (duplicates dropped).
    #[must_use]
    pub fn tags<T: Into<String>>(mut self, tags: impl IntoIterator<Item = T>) -> Self {
        self.tags = crate::check::unique(tags.into_iter().map(Into::into));
        self
    }

    /// The notification channels, for every level or for one escalation `level`.
    #[must_use]
    pub fn notify_via<T: Into<String>>(mut self, channels: impl IntoIterator<Item = T>, level: Option<i64>) -> Self {
        let channels: Vec<String> = channels.into_iter().map(Into::into).collect();
        match level {
            Some(level) => {
                self.notify_via_levels.insert(level, channels);
            }
            None => self.notify_via = Some(channels),
        }
        self
    }

    /// The escalation policy (failure threshold => recipient group).
    #[must_use]
    pub fn escalate(mut self, policy: Escalation) -> Self {
        self.escalation = policy;
        self
    }

    /// Free-form meta (replaces what was set).
    #[must_use]
    pub fn meta<K: Into<String>>(mut self, meta: impl IntoIterator<Item = (K, Value)>) -> Self {
        self.meta = meta.into_iter().map(|(key, value)| (key.into(), value)).collect();
        self
    }

    /// The frequency as a validated cron expression.
    ///
    /// # Errors
    ///
    /// When it isn't a valid five-field schedule, alias or preset.
    pub fn cron_frequency(&self) -> Result<String, AlertsError> {
        Ok(CronSchedule::validate(&Frequency::to_cron(&self.frequency))?)
    }

    /// Validates the escalation policy.
    ///
    /// # Errors
    ///
    /// [`AlertsError::InvalidEscalationThreshold`].
    pub fn validate(&self) -> Result<(), AlertsError> {
        validate_escalation(&self.escalation)
    }

    /// The meta with the options stored under their reserved keys (only those that differ from
    /// the defaults).
    #[must_use]
    pub fn meta_with_options(&self) -> Map<String, Value> {
        let mut meta = self.meta.clone();
        if self.fail_after > 1 {
            meta.insert(FAIL_AFTER.to_owned(), json!(self.fail_after));
        }
        if self.recover_after > 1 {
            meta.insert(RECOVER_AFTER.to_owned(), json!(self.recover_after));
        }
        if let Some(timeout) = self.timeout {
            meta.insert(TIMEOUT.to_owned(), json!(timeout));
        }
        if let Some(channels) = &self.notify_via {
            meta.insert(NOTIFY_VIA.to_owned(), json!(channels));
        }
        if !self.notify_via_levels.is_empty() {
            meta.insert(NOTIFY_VIA_LEVELS.to_owned(), php_keyed(&self.notify_via_levels));
        }
        if !self.escalation.is_empty() {
            meta.insert(ESCALATION.to_owned(), php_keyed(&self.escalation));
        }
        meta
    }
}

/// An integer-keyed map as PHP's `json_encode` writes it: a list when its keys are `0..n`, an
/// object otherwise.
fn php_keyed<T: serde::Serialize>(map: &BTreeMap<i64, T>) -> Value {
    let is_list = map
        .keys()
        .enumerate()
        .all(|(index, key)| i64::try_from(index).is_ok_and(|index| index == *key));
    if is_list {
        json!(map.values().collect::<Vec<_>>())
    } else {
        Value::Object(map.iter().map(|(key, value)| (key.to_string(), json!(value))).collect())
    }
}

/// Changes to a scheduled row: `None` keeps a setting, a meta value of `null` removes its key.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReconfigureHealthCheck {
    /// A new cron expression or preset name.
    pub frequency: Option<String>,
    /// A new notification limit.
    pub max_attempts: Option<i64>,
    /// A new throttle window.
    pub decay_minutes: Option<i64>,
    /// New tags (`Some(vec![])` clears them).
    pub tags: Option<Vec<String>>,
    /// A new fail-after (1 removes it).
    pub fail_after: Option<i64>,
    /// A new recover-after (1 removes it).
    pub recover_after: Option<i64>,
    /// Meta changes, merged into the row's (`null` removes a key).
    pub meta: Map<String, Value>,
}

impl ReconfigureHealthCheck {
    /// No changes yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// A new frequency.
    #[must_use]
    pub fn frequency(mut self, frequency: impl Into<String>) -> Self {
        self.frequency = Some(frequency.into());
        self
    }

    /// A new throttle.
    #[must_use]
    pub fn throttle(mut self, max_attempts: i64, decay_minutes: i64) -> Self {
        self.max_attempts = Some(max_attempts);
        self.decay_minutes = Some(decay_minutes);
        self
    }

    /// New tags.
    #[must_use]
    pub fn tags<T: Into<String>>(mut self, tags: impl IntoIterator<Item = T>) -> Self {
        self.tags = Some(tags.into_iter().map(Into::into).collect());
        self
    }

    /// A new fail-after.
    #[must_use]
    pub fn fail_after(mut self, consecutive_failures: i64) -> Self {
        self.fail_after = Some(consecutive_failures);
        self
    }

    /// A new recover-after.
    #[must_use]
    pub fn recover_after(mut self, consecutive_successes: i64) -> Self {
        self.recover_after = Some(consecutive_successes);
        self
    }

    /// Meta changes (`Value::Null` removes a key).
    #[must_use]
    pub fn meta<K: Into<String>>(mut self, meta: impl IntoIterator<Item = (K, Value)>) -> Self {
        for (key, value) in meta {
            self.meta.insert(key.into(), value);
        }
        self
    }

    /// The new frequency as a validated cron expression.
    ///
    /// # Errors
    ///
    /// When it isn't a valid schedule.
    pub fn cron_frequency(&self) -> Result<Option<String>, AlertsError> {
        self.frequency
            .as_deref()
            .map(|frequency| Ok(CronSchedule::validate(&Frequency::to_cron(frequency))?))
            .transpose()
    }

    /// Validates the frequency and an escalation policy in the meta.
    ///
    /// # Errors
    ///
    /// When either is invalid.
    pub fn validate(&self) -> Result<(), AlertsError> {
        self.cron_frequency()?;
        if let Some(policy) = self.meta.get(options::ESCALATION) {
            validate_escalation_value(policy)?;
        }
        Ok(())
    }
}

/// What a report covers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReportScope {
    /// Only this owner's rows.
    pub owner: Option<ModelRef>,
    /// Only rows carrying one of these tags (their own or their check's); `None` or empty is all.
    pub tags: Option<Vec<String>>,
    /// Only runs at or after this moment count towards uptime and p95.
    pub since: Option<Timestamp>,
    /// Leave out the on-demand rows of run-now.
    pub scheduled_only: bool,
}

impl ReportScope {
    /// Every row.
    pub fn new() -> Self {
        Self::default()
    }

    /// Only `owner`'s rows.
    #[must_use]
    pub fn owner(mut self, owner: ModelRef) -> Self {
        self.owner = Some(owner);
        self
    }

    /// Only rows carrying one of `tags`.
    #[must_use]
    pub fn tags<T: Into<String>>(mut self, tags: impl IntoIterator<Item = T>) -> Self {
        self.tags = Some(tags.into_iter().map(Into::into).collect());
        self
    }

    /// Only runs since `since`.
    #[must_use]
    pub fn since(mut self, since: Timestamp) -> Self {
        self.since = Some(since);
        self
    }

    /// Without on-demand rows.
    #[must_use]
    pub fn scheduled_only(mut self) -> Self {
        self.scheduled_only = true;
        self
    }
}
