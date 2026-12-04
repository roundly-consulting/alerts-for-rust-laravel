//! The package's errors (the PHP twin's exception family).

use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::cron::InvalidCronExpression;

/// Everything the package can fail with.
#[derive(Debug, Clone, thiserror::Error, laravel::errors::Status)]
pub enum AlertsError {
    /// No check is registered under the key (`InvalidHealthCheck::notRegistered`).
    #[error(
        "No health check is registered for key [{0}]. Register it with the alerts service provider or health().register()."
    )]
    #[status(404)]
    NotRegistered(String),

    /// An escalation group is keyed by something other than a failure count of at least 1
    /// (`InvalidHealthCheck::invalidEscalationThreshold`).
    #[error(
        "Escalation threshold [{0}] is not a number of consecutive failures; key each group by a whole number of at least 1, e.g. [1 => 'owner', 3 => 'team']."
    )]
    #[status(422)]
    InvalidEscalationThreshold(String),

    /// A `unique_by` meta value isn't a scalar or null (`InvalidHealthCheck::invalidIdentity`).
    #[error("Health check [{check}] is unique by meta [{meta_key}], which must be a scalar or null.")]
    #[status(422)]
    InvalidIdentity {
        /// The check key.
        check: String,
        /// The meta key.
        meta_key: String,
    },

    /// The row belongs to another owner (`InvalidHealthCheck::notScheduledFor`).
    #[error("Health check #{id} [{check}] is not scheduled for [{}:{}].", owner.kind, owner.id)]
    #[status(403)]
    NotScheduledFor {
        /// The row.
        id: i64,
        /// Its check key.
        check: String,
        /// The owner asked about.
        owner: ModelRef,
    },

    /// A cron expression that isn't a valid five-field schedule.
    #[error("{0}")]
    #[status(422)]
    InvalidCron(InvalidCronExpression),

    /// A scheduled row the scheduler skipped (`InvalidCronExpression::skipped`).
    #[error("Health check #{id} [{check}] was skipped by the scheduler: {source}")]
    CronSkipped {
        /// The row.
        id: i64,
        /// Its check key.
        check: String,
        /// Why.
        source: InvalidCronExpression,
    },

    /// The row's owner type isn't a registered alert owner, or the owner is gone
    /// (`InvalidNotifiableForHealthCheck`).
    #[error("The owner [{}:{}] of a health check is not a registered alert owner, or it no longer exists.", .0.kind, .0.id)]
    InvalidOwner(ModelRef),

    /// A retention of less than a day (`InvalidRetention::days`).
    #[error(
        "Run history retention must be at least 1 day, [{0}] given: pruning with it would delete the whole history."
    )]
    #[status(422)]
    InvalidRetention(i64),

    /// A silence retention of less than a day (`InvalidRetention::silenceDays`).
    #[error(
        "Silence retention must be at least 1 day, [{0}] given: pruning with it would delete silences that are still running."
    )]
    #[status(422)]
    InvalidSilenceRetention(i64),

    /// Another live schedule holds the identity (`ScheduleConflict`).
    #[error(
        "Health check [{check}] #{id} cannot take the identity another live schedule holds (unique by notifiable, check{}).",
        if meta_keys.is_empty() { String::new() } else { format!(" and meta {}", meta_keys.join(", ")) }
    )]
    #[status(409)]
    ScheduleConflict {
        /// The row.
        id: i64,
        /// Its check key.
        check: String,
        /// The check's `unique_by` meta keys.
        meta_keys: Vec<String>,
    },

    /// A check ran past its timeout (`CheckTimedOut`).
    #[error("Health check [{key}] timed out after {seconds}s.")]
    CheckTimedOut {
        /// The check key.
        key: String,
        /// The timeout.
        seconds: u64,
    },

    /// The owner's key isn't an integer (only `bigint` owner keys are supported).
    #[error("The owner [{0}] has a key the alerts tables cannot store: only integer keys are supported.")]
    UnsupportedKey(String),

    /// The configuration is invalid.
    #[error("{0}")]
    InvalidConfiguration(String),

    /// A database or framework failure.
    #[error("{0}")]
    Framework(laravel::Error),
}

impl From<laravel::Error> for AlertsError {
    fn from(error: laravel::Error) -> Self {
        Self::lift(error)
    }
}

impl From<InvalidCronExpression> for AlertsError {
    fn from(error: InvalidCronExpression) -> Self {
        Self::InvalidCron(error)
    }
}

impl AlertsError {
    /// The error as it is, when a framework error wraps one.
    #[must_use]
    pub fn lift(error: laravel::Error) -> Self {
        error.downcast_ref::<Self>().cloned().unwrap_or(Self::Framework(error))
    }

    /// Whether a unique index refused the write.
    pub(crate) fn is_unique_violation(&self) -> bool {
        matches!(self, Self::Framework(error) if laravel::db::is_unique_violation(error))
    }
}

/// The package's result.
pub type Result<T, E = AlertsError> = std::result::Result<T, E>;
