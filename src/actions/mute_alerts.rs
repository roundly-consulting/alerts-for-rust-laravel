//! Opens a maintenance window (the PHP twin's `MuteAlertsAction`).

use laravel::model::{create, update};
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::actions::internal::owner_id;
use crate::error::AlertsError;
use crate::identity;
use crate::models::AlertSilence;

/// Opens a maintenance window: notifications for a check key, a tag or `*` are suppressed until
/// `until` (or until unmuted), optionally for one owner. Muting the same key and scope again
/// updates the one silence (its reason and end) instead of stacking another; race-safe through
/// the unique `identity_hash` index.
#[derive(Debug, Clone, Copy, Default)]
pub struct MuteAlerts;

impl MuteAlerts {
    /// The action.
    pub fn new() -> Self {
        Self
    }

    /// Mutes `key`.
    ///
    /// # Errors
    ///
    /// When the owner's key isn't an integer, or on a database failure.
    pub async fn execute(
        &self,
        key: &str,
        until: Option<Timestamp>,
        owner: Option<&ModelRef>,
        reason: Option<&str>,
    ) -> Result<AlertSilence, AlertsError> {
        let hash = identity::silence(key, owner);
        let scope = owner
            .map(|owner| owner_id(owner).map(|id| (owner.kind.clone(), id)))
            .transpose()?;
        let window = Window {
            reason: reason.map(str::to_owned),
            until,
        };
        if let Some(held) = holder(&hash).await? {
            return update_window(held, &window).await;
        }
        match insert(key, scope.clone(), &window, &hash).await {
            Ok(silence) => return Ok(silence),
            // Another mute of the same identity inserted it after this one looked.
            Err(error) if error.is_unique_violation() => {}
            Err(error) => return Err(error),
        }
        match holder(&hash).await? {
            Some(held) => update_window(held, &window).await,
            // Unmuted again in between.
            None => insert(key, scope, &window, &hash).await,
        }
    }
}

struct Window {
    reason: Option<String>,
    until: Option<Timestamp>,
}

async fn holder(hash: &str) -> Result<Option<AlertSilence>, AlertsError> {
    Ok(AlertSilence::query()
        .filter(AlertSilence::identity_hash.eq(hash))
        .first()
        .await?)
}

async fn update_window(silence: AlertSilence, window: &Window) -> Result<AlertSilence, AlertsError> {
    let mut silence = silence;
    update!(silence {
        reason: window.reason.clone(),
        starts_at: None::<Timestamp>,
        ends_at: window.until,
    })
    .await?;
    Ok(silence)
}

/// In its own transaction (a savepoint inside the caller's), so a lost race on PostgreSQL rolls
/// back this insert alone.
async fn insert(
    key: &str,
    scope: Option<(String, crate::OwnerId)>,
    window: &Window,
    hash: &str,
) -> Result<AlertSilence, AlertsError> {
    let (key, hash, reason, until) = (key.to_owned(), hash.to_owned(), window.reason.clone(), window.until);
    let (kind, id) = scope.map_or((None, None), |(kind, id)| (Some(kind), Some(id)));
    laravel::db::transaction(async move |_| {
        create!(AlertSilence {
            key: key.as_str(),
            notifiable_type: kind.clone(),
            notifiable_id: id,
            reason: reason.clone(),
            starts_at: None::<Timestamp>,
            ends_at: until,
            identity_hash: Some(hash.as_str()),
        })
        .await
    })
    .await
    .map_err(AlertsError::lift)
}
