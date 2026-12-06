//! The package settings (`ALERTS_*`, the PHP twin's `config/alerts.php`).

use std::fmt;
use std::str::FromStr;

use laravel::config::Section;
use package_toolkit_for_rust_laravel::config::Ranged;

use crate::options::Escalation;

/// The scheduler frequencies `ALERTS_SCHEDULE_FREQUENCY` accepts (the PHP twin's list).
pub const SCHEDULE_FREQUENCIES: [&str; 20] = [
    "everyMinute",
    "everyTwoMinutes",
    "everyThreeMinutes",
    "everyFourMinutes",
    "everyFiveMinutes",
    "everyTenMinutes",
    "everyFifteenMinutes",
    "everyThirtyMinutes",
    "hourly",
    "everyOddHour",
    "everyTwoHours",
    "everyThreeHours",
    "everyFourHours",
    "everySixHours",
    "daily",
    "twiceDaily",
    "weekly",
    "monthly",
    "quarterly",
    "yearly",
];

// One switch per PHP config flag: the twin's settings, one to one.
#[allow(clippy::struct_excessive_bools)]
/// The package's settings, read from the environment.
#[derive(Clone, Debug, Section)]
pub struct AlertsConfig {
    /// Run the package migrations (`ALERTS_RUN_MIGRATIONS`); off when the host copies them.
    #[env("ALERTS_RUN_MIGRATIONS", default = true)]
    pub run_migrations: bool,

    /// The owners' key type (`ALERTS_KEY_TYPE`): `bigint`, or `uuid` / `ulid` with the `uuid-keys` /
    /// `ulid-keys` feature. It must be the type this build stores.
    #[env("ALERTS_KEY_TYPE", default = "bigint")]
    pub key_type: String,

    /// Schedule `alerts:perform-health-checks` (`ALERTS_SCHEDULE`).
    #[env("ALERTS_SCHEDULE", default = true)]
    pub schedule_enabled: bool,

    /// How often the scheduler runs it (`ALERTS_SCHEDULE_FREQUENCY`, one of
    /// [`SCHEDULE_FREQUENCIES`]).
    #[env("ALERTS_SCHEDULE_FREQUENCY", default = "everyMinute")]
    pub schedule_frequency: String,

    /// The health endpoint's path (`ALERTS_ROUTE_URI`; blank reads `health`).
    #[env("ALERTS_ROUTE_URI", default = "health")]
    pub route_uri: String,

    /// Include messages, tags, alert times and mute flags in the endpoint (`ALERTS_ROUTE_DETAILS`).
    #[env("ALERTS_ROUTE_DETAILS", default = false)]
    pub route_details: bool,

    /// Honour silences (`ALERTS_SILENCE`).
    #[env("ALERTS_SILENCE", default = true)]
    pub silence: bool,

    /// Days an ended silence is kept (`ALERTS_SILENCE_RETENTION`, at least 1).
    #[env("ALERTS_SILENCE_RETENTION", default = "7")]
    pub silence_retention: Ranged<1, 36_500>,

    /// Record every run (`ALERTS_HISTORY`).
    #[env("ALERTS_HISTORY", default = true)]
    pub history_enabled: bool,

    /// Days a run is kept (`ALERTS_HISTORY_RETENTION`, at least 1).
    #[env("ALERTS_HISTORY_RETENTION", default = "30")]
    pub history_retention: Ranged<1, 36_500>,

    /// Store exception messages and traces on runs and alerts (`ALERTS_STORE_EXCEPTION_DETAILS`).
    #[env("ALERTS_STORE_EXCEPTION_DETAILS", default = false)]
    pub store_exception_details: bool,

    /// The default escalation policy (`ALERTS_ESCALATION`, `threshold=group` pairs:
    /// `1=owner,3=team`; empty = none).
    #[env("ALERTS_ESCALATION", default = "")]
    pub escalation: EscalationPolicy,
}

/// An escalation policy written as `threshold=group` pairs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EscalationPolicy(pub Escalation);

impl FromStr for EscalationPolicy {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let mut policy = Escalation::new();
        for pair in value.split(',').map(str::trim).filter(|pair| !pair.is_empty()) {
            let parsed = pair
                .split_once('=')
                .and_then(|(threshold, group)| Some((threshold.trim().parse::<i64>().ok()?, group.trim())));
            match parsed {
                Some((threshold, group)) if threshold >= 1 && !group.is_empty() => {
                    policy.insert(threshold, group.to_owned());
                }
                _ => {
                    return Err(format!(
                        "expected `threshold=group` pairs with whole-number thresholds of at least 1, got [{pair}]"
                    ));
                }
            }
        }
        Ok(Self(policy))
    }
}

impl From<&str> for EscalationPolicy {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// Panics on an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        match value.parse() {
            Ok(policy) => policy,
            Err(error) => panic!("the default `{value}` is invalid: {error}"),
        }
    }
}

impl fmt::Display for EscalationPolicy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pairs: Vec<String> = self
            .0
            .iter()
            .map(|(threshold, group)| format!("{threshold}={group}"))
            .collect();
        formatter.write_str(&pairs.join(","))
    }
}

impl AlertsConfig {
    /// The current settings.
    #[must_use]
    pub fn current() -> Self {
        laravel::config().section::<Self>().clone()
    }

    /// The endpoint's path: `health` when blank.
    #[must_use]
    pub fn route_uri(&self) -> String {
        let uri = self.route_uri.trim();
        let uri = if uri.is_empty() { "health" } else { uri };
        format!("/{}", uri.trim_start_matches('/'))
    }

    /// Checks what the environment parser can't.
    ///
    /// # Errors
    ///
    /// A message naming the setting.
    pub fn validate(&self) -> Result<(), String> {
        if self.key_type != crate::owner_key_type() {
            return Err(format!(
                "[ALERTS_KEY_TYPE] must be \"{}\", the type this build stores (enable the `uuid-keys` or `ulid-keys` feature for another), [{}] given.",
                crate::owner_key_type(),
                self.key_type
            ));
        }
        if !SCHEDULE_FREQUENCIES.contains(&self.schedule_frequency.as_str()) {
            return Err(format!(
                "[ALERTS_SCHEDULE_FREQUENCY] must be one of {}, [{}] given.",
                SCHEDULE_FREQUENCIES.join(", "),
                self.schedule_frequency
            ));
        }
        Ok(())
    }
}
