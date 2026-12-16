//! Host fixtures (a `Team` that owns health checks and its `User`s) and the test application.

#![allow(dead_code)]

use std::sync::Arc;

use alerts_for_rust_laravel::{AlertOwner, AlertsServiceProvider, Check, HasHealthChecks, SoftDeletable, health};
use laravel::foundation::ApplicationBuilder;
use laravel::mail::Address;
use laravel::model::{create, model};
use laravel::notification::ReceivesMail;
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

laravel::db::migrations!(fn fixture_migrations = "tests/migrations");

pub const DIR: &str = env!("CARGO_MANIFEST_DIR");

#[model(morph = "team")]
pub struct Team {
    pub id: i64,
    #[default]
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[model(morph = "user")]
pub struct User {
    pub id: i64,
    pub team_id: Option<i64>,
    pub email: Option<String>,
    #[default]
    pub role: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl ReceivesMail for User {
    fn mail_address(&self) -> Option<Address> {
        self.email.as_deref().map(Address::new)
    }
}

/// The default group is the team's members; `owner` the role "owner"; any other group the
/// users whose role names it.
#[async_trait]
impl AlertOwner for Team {
    type Recipient = User;

    async fn alert_recipients(&self, group: Option<&str>) -> laravel::Result<Vec<User>> {
        let query = User::query().filter(User::team_id.eq(self.id));
        let query = match group {
            Some(group) => query.filter(User::role.eq(group)),
            None => query,
        };
        query.order_by(User::id).get().await
    }
}

impl HasHealthChecks for Team {}

/// Soft-deleted, as a PHP model with `SoftDeletes`; the model doesn't map the column.
impl SoftDeletable for Team {
    const DELETED_AT: Option<&'static str> = Some("deleted_at");
}

pub fn provider() -> AlertsServiceProvider {
    AlertsServiceProvider::new().owner::<Team>().routes()
}

pub fn configure() -> ApplicationBuilder {
    configure_with(provider())
}

pub fn configure_with(provider: AlertsServiceProvider) -> ApplicationBuilder {
    testing_for_rust_laravel::app::configure(DIR, provider)
        .with_envs([
            (
                "DB_CONNECTION",
                std::env::var("DB_CONNECTION").unwrap_or_else(|_| "sqlite".to_owned()),
            ),
            (
                "DATABASE_URL",
                std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite::memory:".to_owned()),
            ),
        ])
        .with_migrations(fixture_migrations())
        .refresh_database()
}

pub fn create() -> Application {
    configure().create()
}

/// 2026-10-02 08:00:00 UTC, the contract scenario's clock.
pub fn contract_now() -> Timestamp {
    "2026-10-02T08:00:00Z".parse().unwrap_or_default()
}

pub async fn team() -> laravel::Result<Team> {
    create!(Team { name: "Ops" }).await
}

pub async fn member(team: &Team, email: &str, role: &str) -> laravel::Result<User> {
    create!(User {
        team_id: Some(team.id),
        email: Some(email),
        role: role,
    })
    .await
}

pub fn owner(team: &Team) -> ModelRef {
    ModelRef::new("team", team.id)
}

pub async fn register(check: impl Check) -> laravel::Result<()> {
    health().await?.register(Arc::new(check))?;
    Ok(())
}

/// Trashes `team` as PHP's `SoftDeletes` does: `deleted_at` set, the row kept.
pub async fn trash(team: &Team) -> laravel::Result<()> {
    laravel::db::default_connection()?
        .query(laravel::db::AssertSqlSafe(format!(
            "update teams set deleted_at = CURRENT_TIMESTAMP where id = {}",
            team.id
        )))
        .statement()
        .await?;
    Ok(())
}
