//! Owners keyed by UUID or ULID (`ALERTS_KEY_TYPE=uuid|ulid`), built with the `uuid-keys` /
//! `ulid-keys` feature: `cargo test --features sqlite,uuid-keys --test string_keys`.

#![cfg(any(feature = "uuid-keys", feature = "ulid-keys"))]
#![allow(missing_docs)] // Host-style fixtures.

use alerts_for_rust_laravel::{
    AlertOwner, AlertSilence, AlertsServiceProvider, CheckResult, HasHealthChecks, HealthApi, HealthFake, InlineCheck,
    ModelRef, OwnerId, ReconfigureHealthCheck, ScheduleHealthCheck, SoftDeletable, async_trait, health, owner_key_type,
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

impl SoftDeletable for Server {}

fn configure(key_type: &str) -> Application {
    testing_for_rust_laravel::app::configure(
        env!("CARGO_MANIFEST_DIR"),
        AlertsServiceProvider::new()
            .owner::<Server>()
            .check(InlineCheck::new("db", |_| async { CheckResult::failed("down") }))
            .check(InlineCheck::new("ping", |_| async { true }).unique_by(Some(["host"]))),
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

/// One owner spelled in upper and lower case (a UUID or ULID key compares case-insensitively).
fn spellings(server: &Server) -> (ModelRef, ModelRef) {
    let id = server.id.to_string();
    (
        ModelRef::new("server", id.to_lowercase()),
        ModelRef::new("server", id.to_uppercase()),
    )
}

#[laravel::test(app = keyed)]
async fn an_owner_key_in_either_case_is_one_owner(_app: Application) -> laravel::Result<()> {
    let server = create!(Server { name: "web-1" }).await?;
    let (lower, upper) = spellings(&server);
    let api = health().await?;
    api.mute_for("db", None, Some(&lower), None).await?;
    api.mute_for("db", None, Some(&upper), None).await?;
    assert_eq!(AlertSilence::query().count().await?, 1);

    let meta = [("host".to_owned(), serde_json::json!("a"))];
    let first = api
        .schedule_for(&lower, ScheduleHealthCheck::new("ping").meta(meta.clone()))
        .await?;
    let second = api
        .schedule_for(&upper, ScheduleHealthCheck::new("ping").meta(meta))
        .await?;
    assert_eq!(first.id, second.id, "one identity for both spellings");
    api.reconfigure_for(&upper, first.clone(), ReconfigureHealthCheck::default())
        .await?;
    api.reconfigure_for(&lower, first, ReconfigureHealthCheck::default())
        .await?;
    Ok(())
}

#[laravel::test(app = keyed)]
async fn the_fake_reads_an_owner_key_in_either_case_as_one_owner(_app: Application) -> laravel::Result<()> {
    let server = create!(Server { name: "web-1" }).await?;
    let (lower, upper) = spellings(&server);
    let fake = HealthFake::from_container().await?;
    fake.mute_for("db", None, Some(&lower), None).await?;
    assert!(fake.muted_for("db", Some(&upper)).await?);
    Ok(())
}

/// Q28: a ULID owner key is bound and stored lower case, as PHP's `HasUlids` writes it, so rows the
/// PHP twin wrote match.
#[cfg(feature = "ulid-keys")]
#[laravel::test(app = keyed)]
async fn ulid_owner_keys_are_stored_lower_case(_app: Application) -> laravel::Result<()> {
    let server = create!(Server { name: "web-1" }).await?;
    server.monitor(ScheduleHealthCheck::new("db")).await?;
    let owner = ModelRef::new("server", server.id.to_string().to_uppercase());
    health().await?.mute_for("db", None, Some(&owner), None).await?;

    let servers: Vec<String> = laravel::db::table("servers").select(["id"]).pluck("id").await?;
    let checks: Vec<String> = laravel::db::table("health_checks")
        .select(["notifiable_id"])
        .pluck("notifiable_id")
        .await?;
    let silences: Vec<String> = laravel::db::table("alert_silences")
        .select(["notifiable_id"])
        .pluck("notifiable_id")
        .await?;
    let lower = servers[0].to_lowercase();
    assert_eq!(servers, vec![lower.clone()]);
    assert_eq!(checks, vec![lower.clone()]);
    assert_eq!(silences, vec![lower]);
    assert_eq!(server.health_checks().count().await?, 1);
    Ok(())
}
