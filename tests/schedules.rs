//! Scheduling, identities, reconfiguring, unscheduling, the due-check tick and pruning.

mod common;

use alerts_for_rust_laravel::actions::{LAST_TICK, RunDueHealthChecks};
use alerts_for_rust_laravel::jobs::HealthCheckJob;
use alerts_for_rust_laravel::{
    Alert, AlertsError, CheckResult, CheckTarget, HasHealthChecks, HealthCheck, HealthCheckRun, InlineCheck,
    OwnerHealth, ReconfigureHealthCheck, ScheduleHealthCheck, Status, escalation, health,
};
use laravel::model::create;
use laravel::queue;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::{Value, json};

/// A stored identity (a `char(64)` column, padded on PostgreSQL when shorter).
const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn now() -> laravel::time::Timestamp {
    laravel::now().timestamp()
}

#[laravel::test(app = common::create)]
async fn a_schedule_stores_its_settings_and_refuses_bad_input(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));
    let row = health
        .schedule(
            ScheduleHealthCheck::new("api")
                .frequency("@hourly")
                .fail_after(3)
                .notify_via(["mail"], Some(0))
                .tags(["a", "a", "b"]),
        )
        .await?;
    assert_eq!(row.frequency.as_deref(), Some("@hourly"));
    assert_eq!(row.tags, Some(json!(["a", "b"])));
    assert_eq!(
        row.meta,
        Some(json!({"fail_after": 3, "notify_via_levels": [["mail"]]}))
    );
    // A second schedule of a check without `unique_by` is another row.
    health.schedule(ScheduleHealthCheck::new("api")).await?;
    assert_eq!(health.monitors().await?.len(), 2);

    let bad_cron = health
        .schedule(ScheduleHealthCheck::new("api").frequency("61 * * * *"))
        .await;
    assert!(matches!(bad_cron, Err(AlertsError::InvalidCron(_))), "{bad_cron:?}");
    let bad_policy = health
        .schedule(ScheduleHealthCheck::new("api").escalate(escalation([(0, "owner")])))
        .await;
    assert!(
        matches!(bad_policy, Err(AlertsError::InvalidEscalationThreshold(_))),
        "{bad_policy:?}"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_unique_check_keeps_one_live_schedule_per_identity(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("error_rate", |_| async { true }).unique_by(Some(["service"]))).await?;
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));
    let data = |service: &str| ScheduleHealthCheck::new("error_rate").meta([("service", json!(service))]);

    let first = health.schedule(data("api")).await?;
    assert!(first.identity_hash.is_some());
    // Counters reset only when a setting changes.
    let mut stored = first.clone();
    laravel::model::update!(stored {
        consecutive_failures: 4_i64
    })
    .await?;
    let same = health.schedule(data("api")).await?;
    assert_eq!(same.id, first.id);
    assert_eq!(same.consecutive_failures, 4);
    let changed = health.schedule(data("api").throttle(5, 5)).await?;
    assert_eq!(changed.id, first.id);
    assert_eq!((changed.max_attempts, changed.consecutive_failures), (5, 0));
    let other = health.schedule(data("web")).await?;
    assert_ne!(other.id, first.id);

    let refused = health
        .schedule(ScheduleHealthCheck::new("error_rate").meta([("service", json!(["x"]))]))
        .await;
    assert!(
        matches!(refused, Err(AlertsError::InvalidIdentity { .. })),
        "{refused:?}"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_legacy_row_is_adopted_and_a_trashed_holder_released(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let team = common::team().await?;
    let legacy = create!(HealthCheck {
        notifiable_type: "team",
        notifiable_id: team.id,
        health_check: "error_rate",
        frequency: Some("* * * * *"),
        meta: Some(json!({"service": "api"})),
    })
    .await?;
    common::register(InlineCheck::new("error_rate", |_| async { true }).unique_by(Some(["service"]))).await?;
    let health = OwnerHealth::new(common::owner(&team));
    let adopted = health
        .schedule(ScheduleHealthCheck::new("error_rate").meta([("service", json!("api"))]))
        .await?;
    assert_eq!(adopted.id, legacy.id);
    assert!(adopted.identity_hash.is_some());

    // Trashed straight through the model, keeping its identity: the next schedule releases it.
    let mut trashed = adopted.clone();
    laravel::model::update!(trashed {
        deleted_at: Some(now())
    })
    .await?;
    let fresh = health
        .schedule(ScheduleHealthCheck::new("error_rate").meta([("service", json!("api"))]))
        .await?;
    assert_ne!(fresh.id, legacy.id);
    let released = HealthCheck::query()
        .find(legacy.id)
        .await?
        .unwrap_or_else(|| panic!("the legacy row"));
    assert_eq!(released.identity_hash, None);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_reconfigure_merges_and_guards_its_identity(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("error_rate", |_| async { true }).unique_by(Some(["service"]))).await?;
    let (team, other) = (common::team().await?, common::team().await?);
    let health = OwnerHealth::new(common::owner(&team));
    let api = health
        .schedule(ScheduleHealthCheck::new("error_rate").meta([("service", json!("api")), ("level", json!(1))]))
        .await?;
    let web = health
        .schedule(ScheduleHealthCheck::new("error_rate").meta([("service", json!("web"))]))
        .await?;

    let unchanged = health.reconfigure(api.clone(), ReconfigureHealthCheck::new()).await?;
    assert_eq!(unchanged.updated_at, api.updated_at);

    let changed = health
        .reconfigure(
            api.clone(),
            ReconfigureHealthCheck::new()
                .frequency("everyTenMinutes")
                .tags(["x"])
                .fail_after(2)
                .meta([("level", Value::Null), ("service", json!("db"))]),
        )
        .await?;
    let stored = HealthCheck::query()
        .find(changed.id)
        .await?
        .unwrap_or_else(|| panic!("the row"));
    assert_eq!(stored.frequency.as_deref(), Some("*/10 * * * *"));
    assert_eq!(stored.tags, Some(json!(["x"])));
    assert_eq!(stored.meta, Some(json!({"service": "db", "fail_after": 2})));
    assert_ne!(stored.identity_hash, api.identity_hash);

    let conflict = health
        .reconfigure(
            stored.clone(),
            ReconfigureHealthCheck::new().meta([("service", json!("web"))]),
        )
        .await;
    assert!(
        matches!(conflict, Err(AlertsError::ScheduleConflict { .. })),
        "{conflict:?}"
    );
    let _ = web;

    let refused = OwnerHealth::new(common::owner(&other))
        .reconfigure(stored.clone(), ReconfigureHealthCheck::new().tags(["y"]))
        .await;
    assert!(
        matches!(refused, Err(AlertsError::NotScheduledFor { .. })),
        "{refused:?}"
    );
    let cleared = health
        .reconfigure(
            stored,
            ReconfigureHealthCheck::new().tags(Vec::<String>::new()).fail_after(1),
        )
        .await?;
    let cleared = HealthCheck::query()
        .find(cleared.id)
        .await?
        .unwrap_or_else(|| panic!("the row"));
    assert_eq!(cleared.tags, None);
    assert_eq!(cleared.meta, Some(json!({"service": "db"})));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_unregistered_check_keeps_its_identity_until_its_meta_changes(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let team = common::team().await?;
    let row = create!(HealthCheck {
        notifiable_type: "team",
        notifiable_id: team.id,
        health_check: "gone",
        frequency: Some("* * * * *"),
        identity_hash: Some(HASH),
    })
    .await?;
    let health = OwnerHealth::new(common::owner(&team));
    let kept = health
        .reconfigure(row, ReconfigureHealthCheck::new().throttle(2, 2))
        .await?;
    assert_eq!(kept.identity_hash.as_deref(), Some(HASH));
    let kept = HealthCheck::query()
        .find(kept.id)
        .await?
        .unwrap_or_else(|| panic!("the row"));
    let dropped = health
        .reconfigure(kept, ReconfigureHealthCheck::new().meta([("a", json!(1))]))
        .await?;
    let dropped = HealthCheck::query()
        .find(dropped.id)
        .await?
        .unwrap_or_else(|| panic!("the row"));
    assert_eq!(dropped.identity_hash, None);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn unmonitoring_trashes_rows_and_closes_their_alerts(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("db", |_| async { false }).unique_by(Some(Vec::<String>::new()))).await?;
    let (team, other) = (common::team().await?, common::team().await?);
    let health = OwnerHealth::new(common::owner(&team));
    let row = health.schedule(ScheduleHealthCheck::new("db")).await?;
    health.run("db").await?;
    assert_eq!(Alert::open().count().await?, 1);

    let refused = OwnerHealth::new(common::owner(&other)).unmonitor(&row).await;
    assert!(
        matches!(refused, Err(AlertsError::NotScheduledFor { .. })),
        "{refused:?}"
    );

    assert_eq!(health.unmonitor("db").await?, 1);
    assert_eq!(Alert::open().count().await?, 0);
    let trashed = HealthCheck::query()
        .find(row.id)
        .await?
        .unwrap_or_else(|| panic!("the row"));
    assert!(trashed.is_trashed());
    assert_eq!(trashed.identity_hash, None);
    assert!(health.monitors().await?.is_empty());
    // The identity is free again.
    let again = health.schedule(ScheduleHealthCheck::new("db")).await?;
    assert_ne!(again.id, row.id);
    assert_eq!(health.unmonitor(CheckTarget::Row(Box::new(again))).await?, 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_pending_monitor_starts_from_the_inline_definition(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(
        InlineCheck::new("disk", |_| async { true })
            .throttle(4, 9)
            .fail_after(2)
            .timeout(7),
    )
    .await?;
    let team = common::team().await?;
    let row = team
        .monitor_check("disk")
        .await?
        .every_fifteen_minutes()
        .recover_after(3)
        .tags(["ops"])
        .meta([("path", json!("/"))])
        .save()
        .await?;
    assert_eq!(row.frequency.as_deref(), Some("*/15 * * * *"));
    assert_eq!((row.max_attempts, row.decay_minutes), (4, 9));
    assert_eq!(
        row.meta,
        Some(json!({"path": "/", "fail_after": 2, "recover_after": 3, "timeout": 7}))
    );
    let presets = [
        ("every_minute", "* * * * *"),
        ("every_five_minutes", "*/5 * * * *"),
        ("every_ten_minutes", "*/10 * * * *"),
        ("every_thirty_minutes", "*/30 * * * *"),
        ("hourly", "@hourly"),
        ("daily", "@daily"),
        ("weekly", "@weekly"),
        ("monthly", "@monthly"),
    ];
    for (preset, cron) in presets {
        let pending = team.monitor_check("disk").await?;
        let pending = match preset {
            "every_minute" => pending.every_minute(),
            "every_five_minutes" => pending.every_five_minutes(),
            "every_ten_minutes" => pending.every_ten_minutes(),
            "every_thirty_minutes" => pending.every_thirty_minutes(),
            "hourly" => pending.hourly(),
            "daily" => pending.daily(),
            "weekly" => pending.weekly(),
            _ => pending.monthly(),
        };
        assert_eq!(pending.data().frequency, cron, "{preset}");
    }
    let custom = team
        .monitor_check("disk")
        .await?
        .frequency("@daily")
        .throttle(1, 1)
        .notify_via(["mail"], None)
        .escalate(escalation([(2, "team")]))
        .timeout(3)
        .fail_after(1)
        .save()
        .await?;
    assert_eq!(custom.frequency.as_deref(), Some("@daily"));
    let created = team.create_health_check("disk", "@weekly", 2, 3).await?;
    assert_eq!((created.max_attempts, created.decay_minutes), (2, 3));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_tick_queues_what_came_due_since_the_last_one(app: Application) -> laravel::Result<()> {
    app.travel_to(common::contract_now());
    let jobs = queue::fake();
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));
    health
        .schedule(ScheduleHealthCheck::new("a").frequency("* * * * *"))
        .await?;
    health
        .schedule(ScheduleHealthCheck::new("b").frequency("7 * * * *"))
        .await?;
    create!(HealthCheck {
        notifiable_type: "team",
        notifiable_id: team.id,
        health_check: "broken",
        frequency: Some("nope"),
    })
    .await?;
    create!(HealthCheck {
        notifiable_type: "team",
        notifiable_id: team.id,
        health_check: "demand",
        frequency: None::<String>,
    })
    .await?;
    assert_eq!(alerts_for_rust_laravel::health().await?.run_due().await?, 1);
    jobs.assert_pushed_times::<HealthCheckJob>(1);
    let tick: Option<i64> = laravel::cache::get(LAST_TICK).await?;
    assert_eq!(tick, Some(common::contract_now().as_second()));

    // The scheduler stepped over 08:07: the next tick still queues `b`, once.
    app.travel(10.minutes());
    assert_eq!(RunDueHealthChecks::new().execute().await?, 2);
    jobs.assert_pushed_times::<HealthCheckJob>(3);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_job_runs_its_row_unless_it_was_trashed(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("ping", |_| async { CheckResult::warning("slow") })).await?;
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));
    let row = health.schedule(ScheduleHealthCheck::new("ping")).await?;
    HealthCheckJob {
        health_check_id: row.id,
    }
    .dispatch()
    .await?;
    assert_eq!(HealthCheckRun::query().count().await?, 1);
    let alert = Alert::open().first().await?.unwrap_or_else(|| panic!("an alert"));
    assert_eq!(alert.status, Status::Warning);
    health.unmonitor(&row).await?;
    HealthCheckJob {
        health_check_id: row.id,
    }
    .dispatch()
    .await?;
    assert_eq!(HealthCheckRun::query().count().await?, 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn pruning_deletes_old_runs_only(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let team = common::team().await?;
    let row = team.monitor(ScheduleHealthCheck::new("x")).await?;
    for days in [1, 29, 31, 90] {
        create!(HealthCheckRun {
            health_check_id: row.id,
            status: Status::Ok,
            duration_ms: 1_i64,
            ran_at: now() - (days * 24).hours(),
        })
        .await?;
    }
    let api = health().await?;
    assert_eq!(api.prune(None).await?, 2);
    assert_eq!(api.prune(Some(10)).await?, 1);
    assert!(matches!(
        api.prune(Some(0)).await,
        Err(AlertsError::InvalidRetention(0))
    ));
    assert_eq!(HealthCheckRun::query().count().await?, 1);
    Ok(())
}
