//! The run pipeline: history, flap gates, alerts, recovery, muting, escalation and delivery.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use alerts_for_rust_laravel::events::{HealthCheckEscalated, HealthCheckFailed, HealthCheckRecovered};
use alerts_for_rust_laravel::{
    Alert, AlertsError, CheckResult, CheckTarget, HasHealthChecks, HealthCheck, HealthCheckFailedMail, HealthCheckRun,
    InlineCheck, ModelRef, OwnerHealth, Owners, ScheduleHealthCheck, Silences, Status, escalation,
};
use laravel::event;
use laravel::mail;
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use serde_json::json;

/// A check whose health a test flips.
fn switch(key: &str) -> (InlineCheck, Arc<AtomicBool>) {
    let healthy = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&healthy);
    let check = InlineCheck::new(key, move |_| {
        let healthy = flag.load(Ordering::SeqCst);
        async move {
            if healthy {
                CheckResult::ok("fine")
            } else {
                CheckResult::failed("down")
            }
        }
    });
    (check, healthy)
}

async fn runs(row: i64) -> laravel::Result<u64> {
    HealthCheckRun::query()
        .filter(HealthCheckRun::health_check_id.eq(row))
        .count()
        .await
}

#[laravel::test(app = common::create)]
async fn a_run_now_seeds_one_on_demand_row_and_records_history(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(
        InlineCheck::new("ping", |_| async { true })
            .tags(["edge"])
            .throttle(2, 5),
    )
    .await?;
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));
    assert!(health.run("ping").await?.is_ok());
    assert!(health.run("ping").await?.is_ok());
    let rows = team.health_checks().get().await?;
    assert_eq!(rows.len(), 1);
    let row = rows.first().cloned().unwrap_or_else(|| panic!("a row"));
    assert_eq!(row.frequency, None);
    assert_eq!((row.max_attempts, row.decay_minutes), (2, 5));
    assert_eq!(row.tags, Some(json!(["edge"])));
    assert_eq!(runs(row.id).await?, 2);
    assert_eq!(row.consecutive_successes, 2);
    // A run-now never starts monitoring.
    assert!(health.monitors().await?.is_empty());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn failures_open_one_alert_past_the_flap_gate_and_mail_the_owner(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let events = event::fake();
    let mails = mail::fake();
    let (check, _) = switch("db");
    common::register(check.fail_after(2)).await?;
    let team = common::team().await?;
    common::member(&team, "ana@example.com", "member").await?;
    common::member(&team, "ben@example.com", "member").await?;
    let health = OwnerHealth::new(common::owner(&team));

    assert_eq!(health.run("db").await?.status, Status::Failed);
    assert_eq!(team.alerts().count().await?, 0);
    events.assert_not_dispatched::<HealthCheckFailed>();

    health.run("db").await?;
    let alerts = team.alerts().get().await?;
    assert_eq!(alerts.len(), 1);
    let alert = alerts.first().cloned().unwrap_or_else(|| panic!("an alert"));
    assert!(alert.is_open());
    assert_eq!(alert.message.as_deref(), Some("down"));
    events.assert_dispatched_times::<HealthCheckFailed>(1);
    mails.assert_sent_times::<HealthCheckFailedMail>(2);
    mails.assert_sent_where::<HealthCheckFailedMail>(|mail| {
        mail.mailable().subject == "Health check failed: Closure Check"
    });

    // The open alert follows; the throttle (one a minute) holds the mail back.
    health.run("db").await?;
    assert_eq!(team.alerts().count().await?, 1);
    events.assert_dispatched_times::<HealthCheckFailed>(2);
    mails.assert_sent_times::<HealthCheckFailedMail>(2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_open_alert_recovers_after_the_confirmed_healthy_runs(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let events = event::fake();
    let (check, healthy) = switch("api");
    common::register(check.recover_after(2)).await?;
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));
    health.run("api").await?;
    healthy.store(true, Ordering::SeqCst);
    health.run("api").await?;
    assert_eq!(Alert::open().count().await?, 1);
    events.assert_not_dispatched::<HealthCheckRecovered>();
    health.run("api").await?;
    assert_eq!(Alert::open().count().await?, 0);
    let alert = Alert::recovered()
        .first()
        .await?
        .unwrap_or_else(|| panic!("a recovered alert"));
    assert_eq!(alert.open_slot, None);
    events.assert_dispatched_times::<HealthCheckRecovered>(1);
    let row = team.health_checks().first().await?.unwrap_or_else(|| panic!("the row"));
    assert_eq!(row.consecutive_successes, 0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_silence_keeps_the_alert_quiet(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let events = event::fake();
    let mails = mail::fake();
    let (check, healthy) = switch("queue");
    common::register(check.tags(["infra"])).await?;
    let team = common::team().await?;
    common::member(&team, "ana@example.com", "member").await?;
    Silences
        .mute("infra", None, Some(&common::owner(&team)), Some("deploy"))
        .await?;
    let health = OwnerHealth::new(common::owner(&team));
    health.run("queue").await?;
    let alert = Alert::open().first().await?.unwrap_or_else(|| panic!("a muted alert"));
    assert_eq!(alert.meta, Some(json!({"muted": true})));
    events.assert_not_dispatched::<HealthCheckFailed>();
    mails.assert_nothing_sent();
    healthy.store(true, Ordering::SeqCst);
    health.run("queue").await?;
    assert_eq!(Alert::open().count().await?, 0);
    events.assert_not_dispatched::<HealthCheckRecovered>();
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_escalation_policy_pages_each_tier_once(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let events = event::fake();
    let mails = mail::fake();
    let (check, _) = switch("payments");
    common::register(
        check
            .escalate(escalation([(1, "owner"), (3, "team")]))
            .notify_via(["mail"], None),
    )
    .await?;
    let team = common::team().await?;
    common::member(&team, "lead@example.com", "owner").await?;
    common::member(&team, "crew@example.com", "team").await?;
    let health = OwnerHealth::new(common::owner(&team));

    health.run("payments").await?;
    events.assert_dispatched_where::<HealthCheckEscalated>(|event| event.from_level == 0 && event.to_level == 1);
    mails.assert_sent_times::<HealthCheckFailedMail>(1);
    mails.assert_sent_where::<HealthCheckFailedMail>(|mail| mail.mailable().check == "payments");

    health.run("payments").await?;
    events.assert_dispatched_times::<HealthCheckEscalated>(1);

    health.run("payments").await?;
    events.assert_dispatched_where::<HealthCheckEscalated>(|event| event.from_level == 1 && event.to_level == 3);
    mails.assert_sent_times::<HealthCheckFailedMail>(2);
    let alert = Alert::open().first().await?.unwrap_or_else(|| panic!("the alert"));
    assert_eq!(alert.escalation_level, 3);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn channels_without_mail_send_no_mail(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mails = mail::fake();
    let (check, _) = switch("sms");
    common::register(check.notify_via(["slack"], None)).await?;
    let team = common::team().await?;
    common::member(&team, "ana@example.com", "member").await?;
    OwnerHealth::new(common::owner(&team)).run("sms").await?;
    mails.assert_nothing_sent();
    assert_eq!(Alert::open().count().await?, 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_timeout_a_panic_and_an_error_become_failed_results(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(
        InlineCheck::new("slow", |_| async {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            true
        })
        .timeout(1),
    )
    .await?;
    common::register(InlineCheck::new("boom", |_| async {
        assert!(std::env::var_os("ALERTS_NEVER_SET").is_some(), "kaboom");
        true
    }))
    .await?;
    common::register(InlineCheck::new("broken", |_| async {
        Err::<bool, _>(std::io::Error::other("secret dsn"))
    }))
    .await?;
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));

    let slow = health.run("slow").await?;
    assert_eq!(slow.status, Status::Failed);
    assert_eq!(slow.message, "Health check [slow] timed out after 1s.");
    assert_eq!(slow.meta.get("timed_out_after"), Some(&json!(1)));
    assert_eq!(
        slow.stored_message().as_deref(),
        Some("Health check [slow] timed out after 1s.")
    );

    let boom = health.run("boom").await?;
    assert_eq!(boom.status, Status::Failed);
    assert_eq!(boom.meta.get("exception"), Some(&json!("panic")));
    assert_eq!(boom.meta.get("exception_message"), Some(&json!("kaboom")));

    let broken = health.run("broken").await?;
    assert_eq!(broken.message, "secret dsn");
    // An `io::Error` is named for its type, not for the `Custom`/`Os` variant its Debug shows.
    assert_eq!(broken.meta.get("exception"), Some(&json!("Error")));
    // The error's own text stays out of what is stored.
    let stored = broken.stored_message().unwrap_or_default();
    assert!(stored.contains("Error") && !stored.contains("secret"), "{stored}");
    let run = HealthCheckRun::query()
        .order_by(HealthCheckRun::id.desc())
        .first()
        .await?;
    let run = run.unwrap_or_else(|| panic!("a run"));
    assert_eq!(run.meta, Some(json!({"exception": "Error"})));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_skipped_result_keeps_the_counters(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("cron", |_| async {
        CheckResult::skipped("not today")
    }))
    .await?;
    let team = common::team().await?;
    OwnerHealth::new(common::owner(&team)).run("cron").await?;
    let row = team.health_checks().first().await?.unwrap_or_else(|| panic!("the row"));
    assert_eq!((row.consecutive_failures, row.consecutive_successes), (0, 0));
    assert_eq!(runs(row.id).await?, 1);
    assert_eq!(Alert::query().count().await?, 0);
    Ok(())
}

fn without_history() -> Application {
    common::configure().with_env("ALERTS_HISTORY", "false").create()
}

#[laravel::test(app = without_history)]
async fn history_can_be_turned_off(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("ping", |_| async { true })).await?;
    let team = common::team().await?;
    OwnerHealth::new(common::owner(&team)).run("ping").await?;
    assert_eq!(HealthCheckRun::query().count().await?, 0);
    let report = OwnerHealth::new(common::owner(&team))
        .report(alerts_for_rust_laravel::ReportScope::default())
        .await?;
    assert_eq!(report.checks.first().and_then(|check| check.uptime), None);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn runs_are_scoped_to_their_owner(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("ping", |_| async { true })).await?;
    let (team, other) = (common::team().await?, common::team().await?);
    let row = team.monitor(ScheduleHealthCheck::new("ping")).await?;
    let refused = OwnerHealth::new(common::owner(&other)).run(&row).await;
    assert!(
        matches!(refused, Err(AlertsError::NotScheduledFor { .. })),
        "{refused:?}"
    );
    let unknown = OwnerHealth::new(common::owner(&team)).run("nope").await;
    assert!(matches!(unknown, Err(AlertsError::NotRegistered(_))), "{unknown:?}");
    // A key runs through the owner's oldest scheduled row.
    OwnerHealth::new(common::owner(&team)).run("ping").await?;
    assert_eq!(runs(row.id).await?, 1);
    OwnerHealth::new(common::owner(&team))
        .run(CheckTarget::Row(Box::new(row.clone())))
        .await?;
    assert_eq!(runs(row.id).await?, 2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_row_of_an_unregistered_owner_type_fails_its_alert_step(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("ping", |_| async { false })).await?;
    let row = create!(HealthCheck {
        notifiable_type: "server",
        notifiable_id: 1_i64,
        health_check: "ping",
        frequency: Some("* * * * *"),
    })
    .await?;
    let owner = row.owner();
    let failed = OwnerHealth::new(owner).run(row).await;
    assert!(matches!(failed, Err(AlertsError::InvalidOwner(_))), "{failed:?}");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_trashed_or_closed_alert_gives_its_slot_up(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (check, _) = switch("db");
    common::register(check).await?;
    let team = common::team().await?;
    let row = team.monitor(ScheduleHealthCheck::new("db")).await?;
    // A closed alert that kept the slot (written some other way).
    create!(Alert {
        notifiable_type: "team",
        notifiable_id: team.id,
        health_check_id: row.id,
        status: Status::Failed,
        triggered_at: laravel::now().timestamp() - 2.hours(),
        recovered_at: Some(laravel::now().timestamp() - 1.hours()),
        open_slot: Some(1_i64),
    })
    .await?;
    OwnerHealth::new(common::owner(&team)).run("db").await?;
    assert_eq!(Alert::open().count().await?, 1);
    assert_eq!(Alert::query().count().await?, 2);
    Ok(())
}

/// A run that overlaps an unmonitor (the row was trashed while the check ran) records its run but
/// opens no alert on the removed row and mails nobody.
#[laravel::test(app = common::create)]
async fn a_run_overlapping_an_unmonitor_opens_no_alert(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mails = mail::fake();
    common::register(InlineCheck::new("db", |context| async move {
        if let Some(row) = context.row {
            let owner = row.owner();
            OwnerHealth::new(owner)
                .unmonitor(CheckTarget::Row(Box::new(row)))
                .await
                .unwrap_or_else(|error| panic!("{error}"));
        }
        CheckResult::failed("down")
    }))
    .await?;
    let team = common::team().await?;
    common::member(&team, "ana@example.com", "member").await?;
    let row = team.monitor(ScheduleHealthCheck::new("db")).await?;
    let result = OwnerHealth::new(common::owner(&team))
        .run(CheckTarget::Row(Box::new(row.clone())))
        .await?;
    assert_eq!(result.status, Status::Failed);
    assert_eq!(runs(row.id).await?, 1);
    assert_eq!(Alert::open().count().await?, 0);
    mails.assert_nothing_sent();
    Ok(())
}

/// An error whose `Debug` is its message (as `anyhow`'s is).
struct Chatty;

impl std::fmt::Debug for Chatty {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Hunter2 is the database password")
    }
}

impl std::fmt::Display for Chatty {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Hunter2 is the database password")
    }
}

impl std::error::Error for Chatty {}

#[laravel::test(app = common::create)]
async fn an_error_whose_debug_is_its_message_stores_no_word_of_it(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("chatty", |_| async { Err::<bool, _>(Chatty) })).await?;
    let team = common::team().await?;
    let result = OwnerHealth::new(common::owner(&team)).run("chatty").await?;
    assert_eq!(result.meta.get("exception"), Some(&json!("Error")));
    let stored = result.stored_message().unwrap_or_default();
    assert!(!stored.contains("Hunter2"), "{stored}");
    Ok(())
}

/// Q25: a trashed owner fails the alert step, as PHP's `$healthCheck->notifiable` (a `morphTo` under
/// the owner's `SoftDeletes` scope) is null there.
#[laravel::test(app = common::create)]
async fn a_row_of_a_trashed_owner_fails_its_alert_step(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mails = mail::fake();
    common::register(InlineCheck::new("ping", |_| async { false })).await?;
    let team = common::team().await?;
    common::member(&team, "ops@example.com", "member").await?;
    let row = team.monitor(ScheduleHealthCheck::new("ping")).await?;
    common::trash(&team).await?;
    let failed = OwnerHealth::new(common::owner(&team)).run(row).await;
    assert!(matches!(failed, Err(AlertsError::InvalidOwner(_))), "{failed:?}");
    assert_eq!(Alert::query().count().await?, 0);
    mails.assert_nothing_sent();
    Ok(())
}

/// The owner lookup another crate runs before it hands alerts an owner: a live owner of a
/// registered type exists; a trashed, missing or unregistered one, or a non-canonical key, doesn't.
#[laravel::test(app = common::create)]
async fn the_owner_registry_says_whether_an_owner_exists(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let owners = laravel::resolve::<Owners>().await?;
    let team = common::team().await?;
    assert!(owners.exists(&common::owner(&team)).await?);
    assert!(!owners.exists(&ModelRef::new("team", team.id + 1)).await?);
    assert!(!owners.exists(&ModelRef::new("server", team.id)).await?);
    assert!(!owners.exists(&ModelRef::new("team", format!("0{}", team.id))).await?);
    common::trash(&team).await?;
    assert!(!owners.exists(&common::owner(&team)).await?);
    Ok(())
}
