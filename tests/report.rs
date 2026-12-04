//! The health report and the endpoint.

mod common;

use alerts_for_rust_laravel::{
    CheckResult, CheckStatus, HasHealthChecks, HealthReport, InlineCheck, OwnerHealth, ReportScope,
    ScheduleHealthCheck, Status, health,
};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

#[laravel::test(app = common::create)]
async fn a_report_scopes_by_owner_tag_window_and_schedule(app: Application) -> laravel::Result<()> {
    common::register(InlineCheck::new("db", |_| async { CheckResult::failed("down") }).tags(["infra"])).await?;
    common::register(InlineCheck::new("ping", |_| async { true })).await?;
    let (team, other) = (common::team().await?, common::team().await?);
    OwnerHealth::new(common::owner(&team)).run("db").await?;
    other.monitor(ScheduleHealthCheck::new("ping").tags(["edge"])).await?;
    OwnerHealth::new(common::owner(&other)).run("ping").await?;

    let api = health().await?;
    let all = api.report(ReportScope::new()).await?;
    assert_eq!(all.checks.len(), 2);
    assert_eq!(all.overall(), Status::Failed);
    assert!(!all.is_healthy());
    let mine = OwnerHealth::new(common::owner(&team))
        .report(ReportScope::new())
        .await?;
    assert_eq!(mine.checks.len(), 1);
    assert_eq!(OwnerHealth::new(common::owner(&other)).status(None).await?, Status::Ok);
    assert_eq!(api.report(ReportScope::new().tags(["edge"])).await?.checks.len(), 1);
    assert_eq!(api.report(ReportScope::new().scheduled_only()).await?.checks.len(), 1);
    assert_eq!(api.status(Some(vec!["infra".to_owned()])).await?, Status::Failed);
    app.travel(1.hours());
    let later = api.report(ReportScope::new().since(laravel::now().timestamp())).await?;
    assert!(
        later
            .checks
            .iter()
            .all(|check| check.uptime.is_none() && check.p95_latency_ms.is_none())
    );
    assert_eq!(all.where_tag("infra").checks.len(), 1);
    Ok(())
}

#[test]
fn a_report_reads_back_what_it_wrote() {
    let status = CheckStatus {
        key: "db".to_owned(),
        name: "Database".to_owned(),
        status: Status::Warning,
        last_alert_at: Some("2026-10-02T07:55:00Z".parse().unwrap_or_default()),
        message: Some("slow".to_owned()),
        tags: vec!["infra".to_owned()],
        uptime: Some(99.5),
        p95_latency_ms: Some(12),
        muted: false,
        meta: Some(json!({"a": 1})),
    };
    let skipped = CheckStatus {
        key: "cron".to_owned(),
        status: Status::Skipped,
        uptime: Some(100.0),
        ..status.clone()
    };
    let report = HealthReport::new(vec![status.clone(), skipped]);
    let value = report.to_value();
    assert_eq!(value["status"], "warning");
    assert_eq!(value["checks"][0]["last_alert_at"], "2026-10-02T07:55:00+00:00");
    assert_eq!(value["checks"][1]["uptime"], json!(100));
    assert_eq!(HealthReport::from_value(&value), Some(report));
    assert!(status.has_any_tag(&["infra"]) && !status.is_ok());
    for broken in [
        json!(null),
        json!({"checks": "x"}),
        json!({"checks": [{"key": "", "name": "n", "status": "ok", "muted": false}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "nope", "muted": false}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": false, "tags": [1]}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": false, "uptime": "1"}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": false, "p95_latency_ms": 1.5}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": false, "meta": "x"}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": false, "message": 1}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": false, "last_alert_at": "soon"}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": false, "tags": "x"}]}),
        json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": false, "last_alert_at": 1}]}),
    ] {
        assert_eq!(HealthReport::from_value(&broken), None, "{broken}");
    }
    let minimal = json!({"checks": [{"key": "k", "name": "n", "status": "ok", "muted": true}]});
    assert!(HealthReport::from_value(&minimal).is_some());
    assert!(HealthReport::default().is_healthy());
}

#[laravel::test(app = common::create)]
async fn the_endpoint_is_healthy_without_rows_and_narrows_by_tag(app: Application) -> laravel::Result<()> {
    let response = app.get("/health").await;
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.json(), json!({"status": "ok", "checks": []}));
    common::register(InlineCheck::new("db", |_| async { false }).tags(["infra"])).await?;
    let team = common::team().await?;
    OwnerHealth::new(common::owner(&team)).run("db").await?;
    assert_eq!(app.get("/health").await.status().as_u16(), 503);
    assert_eq!(app.get("/health?tag=edge").await.status().as_u16(), 200);
    assert_eq!(app.get("/health?tag=").await.status().as_u16(), 503);
    Ok(())
}

fn without_routes() -> Application {
    common::configure_with(alerts_for_rust_laravel::AlertsServiceProvider::new()).create()
}

#[laravel::test(app = without_routes)]
async fn the_endpoint_is_opt_in(app: Application) -> laravel::Result<()> {
    assert_eq!(app.get("/health").await.status().as_u16(), 404);
    Ok(())
}
