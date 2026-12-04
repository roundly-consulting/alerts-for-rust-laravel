//! Lifts silences (the PHP twin's `UnmuteAlertsAction`).

use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::internal::owner_id;
use crate::error::AlertsError;
use crate::models::AlertSilence;

/// Lifts the silences on a key: the global ones, or, given an owner, only the ones scoped to it
/// (global silences stay in force).
#[derive(Debug, Clone, Copy, Default)]
pub struct UnmuteAlerts;

impl UnmuteAlerts {
    /// The action.
    pub fn new() -> Self {
        Self
    }

    /// Unmutes `key`; returns how many silences were lifted.
    ///
    /// # Errors
    ///
    /// When the owner's key isn't an integer, or on a database failure.
    pub async fn execute(&self, key: &str, owner: Option<&ModelRef>) -> Result<u64, AlertsError> {
        let query = AlertSilence::query().filter(AlertSilence::key.eq(key));
        let query = match owner {
            Some(owner) => query
                .filter(AlertSilence::notifiable_type.eq(owner.kind.as_str()))
                .filter(AlertSilence::notifiable_id.eq(owner_id(owner)?)),
            None => query.filter(AlertSilence::notifiable_id.is_null()),
        };
        Ok(query.delete().await?)
    }
}
