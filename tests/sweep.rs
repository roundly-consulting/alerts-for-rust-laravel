//! Final fleet sweep: no panics outside an app, canonical owner keys.

mod common;

use std::sync::Arc;

use alerts_for_rust_laravel::{
    AlertsError, CheckResult, Checks, HealthApi, HealthManager, InlineCheck, ModelRef, ReportScope,
    ScheduleHealthCheck, health,
};
use laravel::testing::prelude::*;

#[tokio::test]
async fn outside_an_application_the_api_is_an_error_not_a_panic() {
    let outside = |error: &AlertsError| error.to_string().contains("needs a running Laravel Rust application");
    assert!(health().await.err().is_some_and(|error| outside(&error)));
    let manager = HealthManager::new(Arc::new(Checks::default()));
    assert!(
        manager
            .report(ReportScope::default())
            .await
            .err()
            .is_some_and(|error| outside(&error))
    );
    assert!(manager.run_due().await.err().is_some_and(|error| outside(&error)));
}

#[laravel::test(app = common::create)]
async fn an_owner_key_must_be_canonical(app: Application) -> laravel::Result<()> {
    common::register(InlineCheck::new("db", |_| async { CheckResult::ok("up") })).await?;
    let team = common::team().await?;
    for alias in [
        format!("0{}", team.id),
        format!("+{}", team.id),
        format!(" {}", team.id),
    ] {
        let owner = ModelRef::new("team", alias.clone());
        let refused = health()
            .await?
            .schedule_for(&owner, ScheduleHealthCheck::new("db"))
            .await;
        assert!(refused.is_err(), "{alias:?} scheduled for team {}", team.id);
        if !alias.starts_with(' ') {
            app.command(&format!("alerts:check db --notifiable=team:{alias}"))
                .await
                .assert_exit_code(1)
                .assert_error_output_contains("No [team] found");
        }
    }
    let owner = ModelRef::new("team", team.id.to_string());
    health()
        .await?
        .schedule_for(&owner, ScheduleHealthCheck::new("db"))
        .await?;
    Ok(())
}
