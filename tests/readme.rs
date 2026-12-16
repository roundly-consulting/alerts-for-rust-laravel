//! The README's usage example, run as written.

mod common;

use alerts_for_rust_laravel::{
    AlertOwner, AlertsServiceProvider, DatabaseCheck, HasHealthChecks, HttpPingCheck, ReportScope, SoftDeletable,
    async_trait, health,
};
use common::User;
use laravel::foundation::ApplicationBuilder;
use laravel::http::client;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;

#[model(table = "teams", morph = "readme_team")]
struct Team {
    id: i64,
    #[default]
    name: String,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

#[async_trait]
impl AlertOwner for Team {
    type Recipient = User;

    async fn alert_recipients(&self, _group: Option<&str>) -> laravel::Result<Vec<User>> {
        User::query().filter(User::team_id.eq(self.id)).get().await
    }
}

impl HasHealthChecks for Team {}
impl SoftDeletable for Team {} // or `const DELETED_AT` for a soft-deleted model

#[rustfmt::skip]
fn configure() -> ApplicationBuilder {
    common::configure_with(
        AlertsServiceProvider::new()
            .check(DatabaseCheck::default())
            .check(HttpPingCheck::new("https://api.example.com").timeout(5).slower_than(800))
            .owner::<Team>(),
    )
}

fn create() -> Application {
    configure().create()
}

#[rustfmt::skip]
#[laravel::test(app = create)]
async fn the_readme_example_works(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let http = client::fake().with("api.example.com/*", 503);
    let team = create!(Team { name: "Ops" }).await?;

    team.monitor_check("http_ping_check").await?
        .every_five_minutes()
        .fail_after(3)                                    // open an alert only after 3 failures in a row
        .save().await?;

    let result = team.health().run("http_ping_check").await?;         // or run it now: a CheckResult
    let healthy = health().await?.report(ReportScope::new()).await?.is_healthy(); // across every scheduled check

    assert!(!result.is_ok());
    assert!(healthy, "one failure stays under the flap gate");
    assert_eq!(team.alerts().count().await?, 0);
    drop(http);
    Ok(())
}
