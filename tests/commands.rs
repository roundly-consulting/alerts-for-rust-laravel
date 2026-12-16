//! The `alerts:*` commands.

mod common;

use alerts_for_rust_laravel::jobs::HealthCheckJob;
use alerts_for_rust_laravel::{CheckResult, HasHealthChecks, InlineCheck, OwnerHealth, ScheduleHealthCheck, Silences};
use laravel::queue;
use laravel::testing::prelude::*;
use serde_json::json;

#[laravel::test(app = common::create)]
async fn perform_queues_the_due_checks(app: Application) -> laravel::Result<()> {
    let jobs = queue::fake();
    let team = common::team().await?;
    team.monitor(ScheduleHealthCheck::new("a")).await?;
    app.command("alerts:perform-health-checks")
        .await
        .assert_successful()
        .assert_error_output_contains("Queued 1 due health check(s).");
    jobs.assert_pushed_times::<HealthCheckJob>(1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn status_prints_the_report_and_fails_when_unhealthy(app: Application) -> laravel::Result<()> {
    app.command("alerts:status")
        .await
        .assert_successful()
        .assert_error_output_contains("No health checks are scheduled.");
    common::register(InlineCheck::new("db", |_| async { CheckResult::failed("down") }).tags(["infra"])).await?;
    common::register(InlineCheck::new("ping", |_| async { true })).await?;
    let team = common::team().await?;
    OwnerHealth::new(common::owner(&team)).run("db").await?;
    OwnerHealth::new(common::owner(&team)).run("ping").await?;
    app.command("alerts:status")
        .await
        .assert_exit_code(1)
        .assert_output_contains("Closure Check")
        .assert_output_contains("Overall: Failed");
    app.command("alerts:status --tag=nothing")
        .await
        .assert_successful()
        .assert_error_output_contains("No health checks are scheduled.");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn list_shows_every_registered_check(app: Application) -> laravel::Result<()> {
    app.command("alerts:list")
        .await
        .assert_successful()
        .assert_error_output_contains("No checks are registered.");
    common::register(InlineCheck::new("db", |_| async { CheckResult::failed("down") }).tags(["infra"])).await?;
    common::register(InlineCheck::new("ping", |_| async { true }).name("Ping")).await?;
    common::register(InlineCheck::new("idle", |_| async { true })).await?;
    let team = common::team().await?;
    team.monitor(ScheduleHealthCheck::new("ping").frequency("*/5 * * * *").tags(["edge"]))
        .await?;
    OwnerHealth::new(common::owner(&team)).run("ping").await?;
    OwnerHealth::new(common::owner(&team)).run("db").await?;
    Silences.mute("infra", None, None, None).await?;
    app.command("alerts:list")
        .await
        .assert_successful()
        .assert_output_contains("Every 5 Minutes")
        .assert_output_contains("on demand")
        .assert_output_contains("yes")
        .assert_output_contains("edge");
    app.command("alerts:list --tag=edge")
        .await
        .assert_successful()
        .assert_output_contains("Ping")
        .assert_output_missing("Closure Check");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn check_probes_a_check_with_or_without_an_owner(app: Application) -> laravel::Result<()> {
    common::register(InlineCheck::new("db", |_| async {
        CheckResult::warning("slow")
            .with("latency_ms", 12)
            .with("nested", json!({"a": true}))
            .with("ratio", 1.5)
            .with("flag", false)
    }))
    .await?;
    app.command("alerts:check nope")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("No registered check matches [nope].");
    app.command("alerts:check db")
        .await
        .assert_exit_code(1)
        .assert_output_contains("Warning")
        .assert_output_contains("meta.nested")
        .assert_output_contains("1.5");
    let team = common::team().await?;
    app.command(&format!("alerts:check db --notifiable=team:{}", team.id))
        .await
        .assert_exit_code(1);
    assert_eq!(team.health_checks().count().await?, 1);
    app.command("alerts:check db --notifiable=team")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("\"morph:id\"");
    app.command("alerts:check db --notifiable=server:1")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("is not a registered alert owner");
    app.command("alerts:check db --notifiable=team:999")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("No [team] found with id [999].");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_prune_commands_refuse_a_bad_window(app: Application) -> laravel::Result<()> {
    app.command("alerts:prune-runs")
        .await
        .assert_successful()
        .assert_error_output_contains("Pruned 0 health check run(s) older than 30 day(s).");
    app.command("alerts:prune-runs --days=5")
        .await
        .assert_successful()
        .assert_error_output_contains("older than 5 day(s)");
    for days in ["0", "-1", "abc", "1.5"] {
        app.command(&format!("alerts:prune-runs --days={days}"))
            .await
            .assert_exit_code(1)
            .assert_error_output_contains("--days must be a whole number of days, at least 1.");
        app.command(&format!("alerts:prune-silences --days={days}"))
            .await
            .assert_exit_code(1);
    }
    app.command("alerts:prune-silences")
        .await
        .assert_successful()
        .assert_error_output_contains("Pruned 0 silence(s) that ended more than 7 day(s) ago.");
    app.command("alerts:prune-silences --days=2")
        .await
        .assert_successful()
        .assert_error_output_contains("more than 2 day(s) ago");
    Ok(())
}

/// Q25: `--notifiable` doesn't find a trashed owner, as PHP's `query()->find()` under `SoftDeletes`.
#[laravel::test(app = common::create)]
async fn a_trashed_notifiable_is_not_found(app: Application) -> laravel::Result<()> {
    common::register(InlineCheck::new("db", |_| async { true })).await?;
    let team = common::team().await?;
    common::trash(&team).await?;
    app.command(&format!("alerts:check db --notifiable=team:{}", team.id))
        .await
        .assert_exit_code(1)
        .assert_error_output_contains(&format!("No [team] found with id [{}].", team.id));
    Ok(())
}
