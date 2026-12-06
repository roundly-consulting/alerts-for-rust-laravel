//! The `alert_silences` row: a mute by check key, tag or [`GLOBAL_KEY`].

use laravel::db::Builder;
use laravel::model::{Faker, IntoCreate, create, factory, model};
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::reference::ModelRef;

/// The key that mutes every check.
pub const GLOBAL_KEY: &str = "*";

/// A mute of a check key, a tag or every check ([`GLOBAL_KEY`]), for every owner or one, from
/// `starts_at` (`None` = now) until `ends_at` (`None` = until unmuted).
#[model(table = "alert_silences")]
pub struct AlertSilence {
    /// The key.
    pub id: i64,
    /// A check key, a tag or `*`.
    pub key: String,
    /// The owner's morph name, or `None` for every owner.
    pub notifiable_type: Option<String>,
    /// The owner's key, or `None` for every owner.
    pub notifiable_id: Option<crate::OwnerId>,
    /// Why.
    pub reason: Option<String>,
    /// When it starts (`None` = at once).
    pub starts_at: Option<Timestamp>,
    /// When it ends (`None` = until unmuted).
    pub ends_at: Option<Timestamp>,
    /// The identity of an immediate silence.
    pub identity_hash: Option<String>,
    /// When it was created.
    pub created_at: Option<Timestamp>,
    /// When it was last changed.
    pub updated_at: Option<Timestamp>,
}

impl AlertSilence {
    /// Silences running at `at`.
    pub fn active(at: Timestamp) -> Builder<Self> {
        Self::query().filter(scopes::active(at))
    }

    /// The owner it is scoped to, or `None` for every owner.
    pub fn owner(&self) -> Option<ModelRef> {
        let (Some(kind), Some(id)) = (&self.notifiable_type, self.notifiable_id) else {
            return None;
        };
        Some(ModelRef::new(kind.clone(), id))
    }

    /// Whether it is running at `at`.
    pub fn is_active(&self, at: Timestamp) -> bool {
        self.starts_at.is_none_or(|starts_at| starts_at <= at) && self.ends_at.is_none_or(|ends_at| ends_at >= at)
    }
}

/// Query conditions for [`AlertSilence::query()`] (the PHP scopes).
pub mod scopes {
    use laravel::db::Condition;
    use laravel::time::Timestamp;

    use super::AlertSilence;

    /// Running at `at` (the PHP `active` scope).
    pub fn active(at: Timestamp) -> Condition {
        (AlertSilence::starts_at.is_null() | AlertSilence::starts_at.le(at))
            & (AlertSilence::ends_at.is_null() | AlertSilence::ends_at.ge(at))
    }

    /// Global, or scoped to the owner `kind`/`id` (the owner part of the PHP `matching` scope).
    pub fn reaching(kind: &str, id: crate::OwnerId) -> Condition {
        AlertSilence::notifiable_id.is_null()
            | (AlertSilence::notifiable_type.eq(kind) & AlertSilence::notifiable_id.eq(id))
    }
}

/// The factory of [`AlertSilence`] rows.
#[factory(AlertSilence)]
pub struct AlertSilenceFactory;

impl AlertSilenceFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<AlertSilence> {
        create!(AlertSilence {
            key: fake.slug(),
            notifiable_type: None::<String>,
            notifiable_id: None::<crate::OwnerId>,
            reason: None::<String>,
            starts_at: None::<Timestamp>,
            ends_at: None::<Timestamp>,
        })
    }

    /// Of `key`.
    #[must_use]
    pub fn key(self, key: &str) -> Self {
        let key = key.to_owned();
        self.state(move |silence, _| silence.key(&key))
    }

    /// Scoped to one owner.
    #[must_use]
    pub fn for_owner(self, kind: &str, id: crate::OwnerId) -> Self {
        let kind = kind.to_owned();
        self.state(move |silence, _| silence.notifiable_type(Some(kind.as_str())).notifiable_id(Some(id)))
    }
}
