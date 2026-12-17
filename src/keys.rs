//! The key type of the owner columns (the PHP twin's `alerts.key_type`), chosen at build time
//! because a model's field types can't follow runtime config.

use laravel::model::Faker;
use package_toolkit_for_rust_laravel::reference::{ModelRef, parse_int_key};

#[cfg(all(feature = "ulid-keys", feature = "uuid-keys"))]
compile_error!("enable one of the `ulid-keys` and `uuid-keys` features, not both");

/// An owner's key as the `notifiable_id` columns store it: an integer, or a UUID / ULID with the
/// `uuid-keys` / `ulid-keys` feature (`ALERTS_KEY_TYPE`).
#[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
pub type OwnerId = i64;
/// An owner's key (the `uuid-keys` feature).
#[cfg(feature = "uuid-keys")]
pub type OwnerId = laravel::str::Uuid;
/// An owner's key (the `ulid-keys` feature), bound and stored lower case as PHP's `HasUlids`
/// writes it.
#[cfg(feature = "ulid-keys")]
pub type OwnerId = laravel::str::Ulid;

/// The owner key type this build stores: `bigint`, `uuid` or `ulid` (`ALERTS_KEY_TYPE`).
#[must_use]
pub const fn owner_key_type() -> &'static str {
    if cfg!(feature = "ulid-keys") {
        "ulid"
    } else if cfg!(feature = "uuid-keys") {
        "uuid"
    } else {
        "bigint"
    }
}

/// `owner`'s key as this build stores it, when it fits: an integer key must be canonical, so
/// `"05"` never aliases owner 5.
pub(crate) fn of(owner: &ModelRef) -> Option<OwnerId> {
    parse(&owner.id.to_string())
}

/// A key as text, in the one spelling PHP stores and hashes (`(string) $owner->getKey()`): lower
/// case for a UUID or ULID, so either spelling of one key is one owner.
pub(crate) fn text(id: impl std::fmt::Display) -> String {
    id.to_string().to_ascii_lowercase()
}

/// `owner`'s key as [`text`] spells it; the text as given when it isn't a key of this build.
pub(crate) fn canonical(owner: &ModelRef) -> String {
    of(owner).map_or_else(|| owner.id.to_string(), text)
}

/// A key from text, as [`of`] reads it.
#[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
pub(crate) fn parse(key: &str) -> Option<OwnerId> {
    parse_int_key(key)
}

/// A key from text, as [`of`] reads it.
#[cfg(feature = "uuid-keys")]
pub(crate) fn parse(key: &str) -> Option<OwnerId> {
    let _ = parse_int_key;
    key.parse().ok()
}

/// A key from text, as [`of`] reads it: all lower or all upper case, never mixed.
#[cfg(feature = "ulid-keys")]
pub(crate) fn parse(key: &str) -> Option<OwnerId> {
    let _ = parse_int_key;
    package_toolkit_for_rust_laravel::ulid::parse_one_case(key)
}

/// A fake owner key, for the factories.
#[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
pub(crate) fn fake(fake: &mut Faker) -> OwnerId {
    fake.number(1..=99_999)
}

/// A fake owner key, for the factories.
#[cfg(feature = "uuid-keys")]
pub(crate) fn fake(fake: &mut Faker) -> OwnerId {
    fake.uuid()
}

/// A fake owner key, for the factories.
#[cfg(feature = "ulid-keys")]
pub(crate) fn fake(fake: &mut Faker) -> OwnerId {
    fake.ulid()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
    #[test]
    fn integer_keys_are_canonical() {
        assert_eq!(parse("5"), Some(5));
        assert_eq!(parse("05"), None);
        assert_eq!(of(&ModelRef::new("team", 7)), Some(7));
        assert_eq!(owner_key_type(), "bigint");
    }

    #[cfg(feature = "uuid-keys")]
    #[test]
    fn uuid_keys() {
        assert!(parse("0193b6a2-6f1e-7c3a-9d2b-4c5e6f708192").is_some());
        assert!(parse("5").is_none());
        assert_eq!(owner_key_type(), "uuid");
    }

    #[cfg(feature = "ulid-keys")]
    #[test]
    fn ulid_keys() {
        assert!(parse("01HZY3M5Q8V2N4K6R9T0W1X2Y3").is_some());
        assert_eq!(parse("01hzy3m5q8v2n4k6r9t0w1x2y3"), parse("01HZY3M5Q8V2N4K6R9T0W1X2Y3"));
        assert!(parse("01HZY3M5Q8V2N4K6R9T0W1x2y3").is_none(), "mixed case");
        assert!(parse("5").is_none());
        assert_eq!(owner_key_type(), "ulid");
    }
}
