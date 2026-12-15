//! The in-memory fake: it runs checks, tracks alerts and silences, and records every call.

mod common;

use std::sync::Arc;

use alerts_for_rust_laravel::{
    AlertsError, CheckResult, CheckTarget, HasHealthChecks, HealthApi, HealthFake, InlineCheck, OwnerHealth,
    ReconfigureHealthCheck, ReportScope, ScheduleHealthCheck, Silences, Status, health,
};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

async fn fake(app: &Application) -> laravel::Result<Arc<HealthFake>> {
    let fake = HealthFake::from_container().await?;
    app.swap_as(Arc::clone(&fake) as Arc<dyn HealthApi>);
    Ok(fake)
}

fn panics(assertion: impl FnOnce()) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(assertion)).is_err()
}

#[laravel::test(app = common::create)]
async fn a_fresh_fake_has_recorded_nothing(app: Application) -> laravel::Result<()> {
    let fake = fake(&app).await?;
    fake.assert_nothing_checked();
    fake.assert_nothing_alerted();
    fake.assert_nothing_recovered();
    fake.assert_nothing_monitored();
    fake.assert_nothing_unmonitored();
    fake.assert_nothing_reconfigured();
    fake.assert_nothing_muted();
    fake.assert_nothing_unmuted();
    fake.assert_nothing_ran_due();
    fake.assert_nothing_pruned();
    fake.assert_no_silences_pruned();
    assert!(panics(|| fake.assert_checked("db")));
    assert!(panics(|| fake.assert_alerted("db")));
    assert!(panics(|| fake.assert_recovered("db")));
    assert!(panics(|| fake.assert_monitored("db", None)));
    assert!(panics(|| fake.assert_unmonitored("db", None)));
    assert!(panics(|| fake.assert_reconfigured("db", None)));
    assert!(panics(|| fake.assert_muted("db", None)));
    assert!(panics(|| fake.assert_unmuted("db", None)));
    assert!(panics(|| fake.assert_ran_due(None)));
    assert!(panics(|| fake.assert_pruned(None)));
    assert!(panics(|| fake.assert_silences_pruned(None)));
    assert!(health().await?.report(ReportScope::new()).await?.is_healthy());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_tracks_alerts_through_flap_gates_and_recovery(app: Application) -> laravel::Result<()> {
    let fake = fake(&app).await?;
    let healthy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&healthy);
    fake.register(Arc::new(
        InlineCheck::new("db", move |_| {
            let healthy = flag.load(std::sync::atomic::Ordering::SeqCst);
            async move {
                if healthy {
                    CheckResult::ok("")
                } else {
                    CheckResult::failed("down")
                }
            }
        })
        .fail_after(2)
        .tags(["infra"]),
    ))?;
    let team = common::team().await?;
    let owner = common::owner(&team);
    let health = OwnerHealth::new(owner.clone());
    health.run("db").await?;
    fake.assert_checked("db");
    fake.assert_nothing_alerted();
    health.run("db").await?;
    fake.assert_alerted("db");
    assert_eq!(health.status(None).await?, Status::Failed);
    let report = health.report(ReportScope::new().tags(["infra"])).await?;
    assert_eq!(
        report.checks.first().and_then(|check| check.message.clone()),
        Some("down".to_owned())
    );
    let scheduled = health.report(ReportScope::new().scheduled_only()).await?;
    assert_eq!(scheduled.checks.len(), 0);
    healthy.store(true, std::sync::atomic::Ordering::SeqCst);
    health.run("db").await?;
    fake.assert_recovered("db");
    assert_eq!(health.status(None).await?, Status::Ok);
    assert!(matches!(health.run("nope").await, Err(AlertsError::NotRegistered(_))));
    // The real tables are untouched.
    assert_eq!(team.health_checks().count().await?, 0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_keeps_schedules_in_memory(app: Application) -> laravel::Result<()> {
    let fake = fake(&app).await?;
    fake.register(Arc::new(
        InlineCheck::new("rate", |_| async { false }).unique_by(Some(["service"])),
    ))?;
    let (team, other) = (common::team().await?, common::team().await?);
    let owner = common::owner(&team);
    let health = OwnerHealth::new(owner.clone());
    let data = |service: &str| ScheduleHealthCheck::new("rate").meta([("service", json!(service))]);
    let api = health.schedule(data("api")).await?;
    let again = health.schedule(data("api")).await?;
    assert_eq!(api.id, again.id);
    let web = health.schedule(data("web")).await?;
    assert_ne!(web.id, api.id);
    fake.assert_monitored("rate", Some(&owner));
    assert!(panics(|| fake.assert_monitored("rate", Some(&common::owner(&other)))));
    assert_eq!(health.monitors().await?.len(), 2);
    assert_eq!(
        health.report(ReportScope::new().scheduled_only()).await?.checks.len(),
        2
    );

    let conflict = health
        .reconfigure(
            web.clone(),
            ReconfigureHealthCheck::new().meta([("service", json!("api"))]),
        )
        .await;
    assert!(
        matches!(conflict, Err(AlertsError::ScheduleConflict { .. })),
        "{conflict:?}"
    );
    let moved = health
        .reconfigure(
            web.clone(),
            ReconfigureHealthCheck::new().frequency("@daily").tags(["x"]),
        )
        .await?;
    assert_eq!(moved.frequency.as_deref(), Some("@daily"));
    fake.assert_reconfigured("rate", Some(&owner));
    let refused = OwnerHealth::new(common::owner(&other))
        .reconfigure(web.clone(), ReconfigureHealthCheck::new())
        .await;
    assert!(
        matches!(refused, Err(AlertsError::NotScheduledFor { .. })),
        "{refused:?}"
    );

    health.run(CheckTarget::Row(Box::new(api.clone()))).await?;
    fake.assert_alerted("rate");
    assert_eq!(health.unmonitor(CheckTarget::Row(Box::new(api))).await?, 1);
    fake.assert_unmonitored("rate", Some(&owner));
    assert_eq!(health.unmonitor("rate").await?, 1);
    assert!(health.monitors().await?.is_empty());
    let refused = OwnerHealth::new(common::owner(&other))
        .run(CheckTarget::Row(Box::new(web)))
        .await;
    assert!(
        matches!(refused, Err(AlertsError::NotScheduledFor { .. })),
        "{refused:?}"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_mutes_prunes_and_ticks(app: Application) -> laravel::Result<()> {
    let fake = fake(&app).await?;
    fake.register(Arc::new(InlineCheck::new("db", |_| async { false }).tags(["infra"])))?;
    let team = common::team().await?;
    let owner = common::owner(&team);
    let silence = Silences
        .mute(
            "infra",
            Some(laravel::now().timestamp() + 1.hours()),
            Some(&owner),
            None,
        )
        .await?;
    assert!(silence.id < 0);
    let again = Silences.mute("infra", None, Some(&owner), Some("longer")).await?;
    assert_eq!(again.id, silence.id);
    fake.assert_muted("infra", Some(&owner));
    assert!(Silences.is_muted("infra", Some(&owner)).await?);
    assert!(
        !Silences
            .is_muted("infra", Some(&common::owner(&common::team().await?)))
            .await?
    );
    assert_eq!(Silences.active(None).await?.len(), 1);
    assert!(!Silences.snapshot(None).await?.is_empty());
    OwnerHealth::new(owner.clone()).run("db").await?;
    fake.assert_nothing_alerted();
    assert!(OwnerHealth::new(owner.clone()).report(ReportScope::new()).await?.checks[0].muted);
    assert_eq!(Silences.unmute("infra", Some(&owner)).await?, 1);
    fake.assert_unmuted("infra", Some(&owner));

    let api = health().await?;
    assert_eq!(api.run_due().await?, 0);
    api.run_due().await?;
    fake.assert_ran_due(Some(2));
    assert!(panics(|| fake.assert_ran_due(Some(1))));
    api.prune(Some(5)).await?;
    fake.assert_pruned(Some(5));
    assert!(panics(|| fake.assert_pruned(Some(6))));
    assert!(matches!(
        api.prune(Some(0)).await,
        Err(AlertsError::InvalidRetention(0))
    ));
    Silences.prune(None).await?;
    fake.assert_silences_pruned(None);
    assert!(panics(|| fake.assert_silences_pruned(Some(7))));
    assert!(matches!(
        Silences.prune(Some(0)).await,
        Err(AlertsError::InvalidSilenceRetention(0))
    ));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_reports_when_the_open_alert_was_raised(app: Application) -> laravel::Result<()> {
    let fake = fake(&app).await?;
    fake.register(Arc::new(InlineCheck::new("db", |_| async {
        CheckResult::failed("down")
    })))?;
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));
    health.run("db").await?;
    let report = health.report(ReportScope::new()).await?;
    assert!(report.checks[0].last_alert_at.is_some(), "{report:?}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_fake_refuses_a_run_for_an_unregistered_owner_type(app: Application) -> laravel::Result<()> {
    let fake = fake(&app).await?;
    fake.register(Arc::new(InlineCheck::new("db", |_| async {
        CheckResult::failed("down")
    })))?;
    let failed = health()
        .await?
        .run_for(&alerts_for_rust_laravel::ModelRef::new("server", 1), "db".into())
        .await;
    assert!(matches!(failed, Err(AlertsError::InvalidOwner(_))), "{failed:?}");
    Ok(())
}
