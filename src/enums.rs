//! The package's closed sets, with the PHP twin's values.

use enums_for_rust_laravel::Helpers;
use laravel::prelude::*;
use serde::{Deserialize, Serialize};

/// The outcome of one check run, stored on runs and alerts (`ok`, `warning`, `failed`,
/// `skipped`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Enum, Helpers)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Healthy.
    Ok,
    /// Degraded: opens an alert and notifies.
    Warning,
    /// Broken: opens an alert and notifies.
    Failed,
    /// Not applicable this time: recorded, but counts neither way.
    Skipped,
}

impl Status {
    /// Every case, in declaration order.
    pub const ALL: [Self; 4] = [Self::Ok, Self::Warning, Self::Failed, Self::Skipped];

    /// The stored value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }

    /// The case stored as `value`.
    #[must_use]
    pub fn from_value(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == value)
    }

    /// Whether this status opens an alert and notifies.
    #[must_use]
    pub const fn is_alertable(self) -> bool {
        matches!(self, Self::Warning | Self::Failed)
    }

    /// The order an overall status rolls up by (higher is worse).
    #[must_use]
    pub const fn severity(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Skipped => 1,
            Self::Warning => 2,
            Self::Failed => 3,
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Named scheduling presets and their cron expressions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Frequency {
    /// `* * * * *`
    EveryMinute,
    /// `*/5 * * * *`
    EveryFiveMinutes,
    /// `*/10 * * * *`
    EveryTenMinutes,
    /// `*/15 * * * *`
    EveryFifteenMinutes,
    /// `*/30 * * * *`
    EveryThirtyMinutes,
    /// `@hourly`
    Hourly,
    /// `@daily`
    Daily,
    /// `@weekly`
    Weekly,
    /// `@monthly`
    Monthly,
    /// `@yearly`
    Yearly,
}

impl Frequency {
    /// Every case, in declaration order.
    pub const ALL: [Self; 10] = [
        Self::EveryMinute,
        Self::EveryFiveMinutes,
        Self::EveryTenMinutes,
        Self::EveryFifteenMinutes,
        Self::EveryThirtyMinutes,
        Self::Hourly,
        Self::Daily,
        Self::Weekly,
        Self::Monthly,
        Self::Yearly,
    ];

    /// The case's name, as in PHP (`EveryFiveMinutes`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::EveryMinute => "EveryMinute",
            Self::EveryFiveMinutes => "EveryFiveMinutes",
            Self::EveryTenMinutes => "EveryTenMinutes",
            Self::EveryFifteenMinutes => "EveryFifteenMinutes",
            Self::EveryThirtyMinutes => "EveryThirtyMinutes",
            Self::Hourly => "Hourly",
            Self::Daily => "Daily",
            Self::Weekly => "Weekly",
            Self::Monthly => "Monthly",
            Self::Yearly => "Yearly",
        }
    }

    /// The cron expression.
    #[must_use]
    pub const fn cron(self) -> &'static str {
        match self {
            Self::EveryMinute => "* * * * *",
            Self::EveryFiveMinutes => "*/5 * * * *",
            Self::EveryTenMinutes => "*/10 * * * *",
            Self::EveryFifteenMinutes => "*/15 * * * *",
            Self::EveryThirtyMinutes => "*/30 * * * *",
            Self::Hourly => "@hourly",
            Self::Daily => "@daily",
            Self::Weekly => "@weekly",
            Self::Monthly => "@monthly",
            Self::Yearly => "@yearly",
        }
    }

    /// A preset name (`hourly`, `everyFiveMinutes`, any case) or a preset's cron expression to
    /// its expression; anything else comes back as given.
    #[must_use]
    pub fn to_cron(value: &str) -> String {
        let needle = value.to_lowercase();
        Self::ALL
            .into_iter()
            .find(|case| case.name().to_lowercase() == needle || case.cron() == value)
            .map_or_else(|| value.to_owned(), |case| case.cron().to_owned())
    }
}

impl From<Frequency> for String {
    fn from(frequency: Frequency) -> Self {
        frequency.cron().to_owned()
    }
}
