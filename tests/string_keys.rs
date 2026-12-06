//! Owners keyed by UUID or ULID (`ALERTS_KEY_TYPE=uuid|ulid`), built with the `uuid-keys` /
//! `ulid-keys` feature: `cargo test --features sqlite,uuid-keys --test string_keys`.

#![cfg(any(feature = "uuid-keys", feature = "ulid-keys"))]
#![allow(missing_docs)] // Host-style fixtures.

use alerts_for_rust_laravel::{
    AlertOwner, AlertsServiceProvider, CheckResult, HasHealthChecks, InlineCheck, ModelRef, OwnerId,
    ScheduleHealthCheck, async_trait, health, owner_key_type,
};
use laravel::mail::Address;
use laravel::model::{create, model};
use laravel::notification::ReceivesMail;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

laravel::db::migrations!(fn fixture_migrations = "tests/string_keys_migrations");

#[model(morph = "server")]
pub struct Server {
    pub id: OwnerId,
    #[default]
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[model(morph = "user")]
pub struct User {
    pub id: i64,
    pub email: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl ReceivesMail for User {
    fn mail_address(&self) -> Option<Address> {
        self.email.as_deref().map(Address::new)
    }
}

#[async_trait]
impl AlertOwner for Server {
    type Recipient = User;

    async fn alert_recipients(&self, _group: Option<&str>) -> laravel::Result<Vec<User>> {
        User::query().get().await
    }
}

impl HasHealthChecks for Server {}

fn configure(key_type: &str) -> Application {
    testing_for_rust_laravel::app::configure(
        env!("CARGO_MANIFEST_DIR"),
        AlertsServiceProvider::new()
            .owner::<Server>()
            .check(InlineCheck::new("db", |_| async { CheckResult::failed("down") })),
    )
    .with_envs([
        (
            "DB_CONNECTION",
            std::env::var("DB_CONNECTION").unwrap_or_else(|_| "sqlite".to_owned()),
        ),
        (
            "DATABASE_URL",
            std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned()),
        ),
        ("ALERTS_KEY_TYPE", key_type.to_owned()),
    ])
    .with_migrations(fixture_migrations())
    .refresh_database()
    .create()
}

fn keyed() -> Application {
    configure(owner_key_type())
}

#[laravel::test(app = keyed)]
async fn a_string_keyed_owner_schedules_runs_and_alerts(_app: Application) -> laravel::Result<()> {
    let server = create!(Server { name: "web-1" }).await?;
    server.monitor(ScheduleHealthCheck::new("db")).await?;
    assert_eq!(server.health_checks().count().await?, 1);

    let row = server
        .health_checks()
        .first()
        .await?
        .unwrap_or_else(|| panic!("no row"));
    assert_eq!(row.notifiable_id, server.id);
    assert_eq!(row.owner(), ModelRef::new("server", server.id));

    let owner = ModelRef::new("server", server.id.to_string());
    health().await?.run_for(&owner, "db".into()).await?;
    assert_eq!(server.alerts().count().await?, 1);

    health().await?.mute_for("db", None, Some(&owner), None).await?;
    assert!(health().await?.muted_for("db", Some(&owner)).await?);
    Ok(())
}

#[laravel::test]
async fn an_integer_key_type_is_refused_at_boot() {
    let app = configure("bigint");
    let error = app.boot().await.err().map(|error| error.to_string());
    assert!(
        error
            .as_deref()
            .is_some_and(|error| error.contains(&format!("must be \"{}\"", owner_key_type()))),
        "{error:?}"
    );
}
