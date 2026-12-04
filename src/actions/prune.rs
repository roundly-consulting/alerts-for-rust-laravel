//! Retention: run history and ended silences (the PHP twin's `PruneHealthCheckRunsAction` and
//! `PruneAlertSilencesAction`).

use crate::config::AlertsConfig;
use crate::error::AlertsError;
use crate::models::{AlertSilence, HealthCheckRun, days_ago};

/// Deletes run history older than the retention window.
#[derive(Debug, Clone, Copy, Default)]
pub struct PruneHealthCheckRuns;

impl PruneHealthCheckRuns {
    /// The action.
    pub fn new() -> Self {
        Self
    }

    /// Deletes runs older than `days` (default `ALERTS_HISTORY_RETENTION`); returns how many.
    ///
    /// # Errors
    ///
    /// [`AlertsError::InvalidRetention`] for `days` below 1, or a database failure.
    pub async fn execute(&self, days: Option<i64>) -> Result<u64, AlertsError> {
        let days = match days {
            Some(days) if days < 1 => return Err(AlertsError::InvalidRetention(days)),
            Some(days) => days,
            None => AlertsConfig::current().history_retention.get(),
        };
        let Some(cutoff) = days_ago(crate::now(), days) else {
            return Ok(0);
        };
        Ok(HealthCheckRun::query()
            .filter(HealthCheckRun::ran_at.lt(cutoff))
            .delete()
            .await?)
    }
}

/// Deletes silences that ended longer ago than the retention window. Open-ended, running and
/// future silences are never touched.
#[derive(Debug, Clone, Copy, Default)]
pub struct PruneAlertSilences;

impl PruneAlertSilences {
    /// The action.
    pub fn new() -> Self {
        Self
    }

    /// Deletes silences that ended more than `days` ago (default
    /// `ALERTS_SILENCE_RETENTION`); returns how many.
    ///
    /// # Errors
    ///
    /// [`AlertsError::InvalidSilenceRetention`] for `days` below 1, or a database failure.
    pub async fn execute(&self, days: Option<i64>) -> Result<u64, AlertsError> {
        let days = match days {
            Some(days) if days < 1 => return Err(AlertsError::InvalidSilenceRetention(days)),
            Some(days) => days,
            None => AlertsConfig::current().silence_retention.get(),
        };
        let Some(cutoff) = days_ago(crate::now(), days) else {
            return Ok(0);
        };
        Ok(AlertSilence::query()
            .filter(AlertSilence::ends_at.is_not_null())
            .filter(AlertSilence::ends_at.lt(cutoff))
            .delete()
            .await?)
    }
}
