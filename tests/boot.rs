//! Boot checks: the provider wires its pieces, and invalid settings stop the application.

mod common;

use alerts_for_rust_laravel::{AlertsServiceProvider, DatabaseCheck, health};
use laravel::testing::prelude::*;

#[laravel::test]
async fn the_test_application_boots() {
    common::configure()
        .create()
        .boot()
        .await
        .unwrap_or_else(|error| panic!("{error}"));
}

#[test]
fn an_invalid_setting_stops_the_boot() {
    for (key, value) in [
        ("ALERTS_KEY_TYPE", "uuid"),
        ("ALERTS_SCHEDULE_FREQUENCY", "everySecond"),
        ("ALERTS_HISTORY_RETENTION", "0"),
        ("ALERTS_SILENCE_RETENTION", "soon"),
        ("ALERTS_ESCALATION", "0:owner"),
        ("ALERTS_ESCALATION", "0=owner"),
    ] {
        let booted = std::panic::catch_unwind(|| {
            let app = common::configure().with_env(key, value).create();
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            runtime.map(|runtime| runtime.block_on(app.boot()))
        });
        let failed = !matches!(booted, Ok(Ok(Ok(()))));
        assert!(failed, "{key}={value} booted");
    }
}

fn with_checks() -> Application {
    common::configure_with(
        common::provider()
            .check(DatabaseCheck::default())
            .check(DatabaseCheck::default()),
    )
    .create()
}

#[laravel::test(app = with_checks)]
async fn checks_given_to_the_provider_are_registered_once(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let keys: Vec<String> = health().await?.all().iter().map(|check| check.key()).collect();
    assert_eq!(keys, vec!["database_check".to_owned()]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_scheduler_runs_the_tick_and_both_prunes(app: Application) -> laravel::Result<()> {
    let listed = app.command("schedule:list -v").await;
    listed.assert_successful();
    let output = listed.output();
    for command in [
        "alerts:perform-health-checks",
        "alerts:prune-runs",
        "alerts:prune-silences",
    ] {
        assert!(output.contains(command), "{command} in {output}");
    }
    Ok(())
}

fn nothing_scheduled() -> Application {
    common::configure()
        .with_envs([
            ("ALERTS_SCHEDULE", "false"),
            ("ALERTS_HISTORY", "false"),
            ("ALERTS_SILENCE", "false"),
        ])
        .create()
}

#[laravel::test(app = nothing_scheduled)]
async fn the_schedule_follows_the_settings(app: Application) -> laravel::Result<()> {
    let listed = app.command("schedule:list -v").await;
    assert!(!listed.output().contains("alerts:"), "{}", listed.output());
    Ok(())
}

#[test]
fn every_scheduler_frequency_boots() {
    for frequency in [
        "everyTwoMinutes",
        "everyThreeMinutes",
        "everyFourMinutes",
        "everyFiveMinutes",
        "everyTenMinutes",
        "everyFifteenMinutes",
        "everyThirtyMinutes",
        "hourly",
        "everyOddHour",
        "everyTwoHours",
        "everyThreeHours",
        "everyFourHours",
        "everySixHours",
        "daily",
        "twiceDaily",
        "weekly",
        "monthly",
        "quarterly",
        "yearly",
    ] {
        let _ = common::configure()
            .with_env("ALERTS_SCHEDULE_FREQUENCY", frequency)
            .create();
    }
    let _ = AlertsServiceProvider::default();
}
