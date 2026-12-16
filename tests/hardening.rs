//! Fixes from the dual review: zero throttles, the throttle counted after delivery, huge prune
//! windows, and a tick that crosses a minute boundary.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alerts_for_rust_laravel::actions::{LAST_TICK, PruneAlertSilences, PruneHealthCheckRuns};
use alerts_for_rust_laravel::{
    AlertNotice, AlertOwner, AlertsServiceProvider, CheckResult, HasHealthChecks, HealthApi, HealthCheckFailedMail,
    HealthCheckRun, HealthFake, InlineCheck, OwnerHealth, ScheduleHealthCheck, SoftDeletable, Status,
};
use common::{User, member};
use laravel::mail;
use laravel::model::{create, model};
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::reference::ModelRef;

fn failing(key: &str) -> InlineCheck {
    InlineCheck::new(key, |_| async { CheckResult::failed("down") })
}

#[laravel::test(app = common::create)]
async fn a_zero_throttle_notifies_nobody_and_never_panics(_app: Application) -> laravel::Result<()> {
    let mails = mail::fake();
    common::register(failing("db").throttle(0, 1)).await?;
    let team = common::team().await?;
    member(&team, "ana@example.com", "member").await?;
    let health = OwnerHealth::new(common::owner(&team));
    assert_eq!(health.run("db").await?.status, Status::Failed);
    assert_eq!(team.alerts().count().await?, 1);
    mails.assert_sent_times::<HealthCheckFailedMail>(0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_huge_decay_never_panics(_app: Application) -> laravel::Result<()> {
    if std::env::var("DB_CONNECTION").is_ok_and(|connection| connection != "sqlite") {
        // PostgreSQL's smallint column refuses it before any notification.
        return Ok(());
    }
    let mails = mail::fake();
    common::register(failing("db").throttle(1, i64::MAX)).await?;
    let team = common::team().await?;
    member(&team, "ana@example.com", "member").await?;
    OwnerHealth::new(common::owner(&team)).run("db").await?;
    mails.assert_sent_times::<HealthCheckFailedMail>(1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_throttle_above_u32_still_notifies(_app: Application) -> laravel::Result<()> {
    if std::env::var("DB_CONNECTION").is_ok_and(|connection| connection != "sqlite") {
        // PostgreSQL's integer column refuses it before any notification.
        return Ok(());
    }
    let mails = mail::fake();
    common::register(failing("db").throttle(5_000_000_000, 1)).await?;
    let team = common::team().await?;
    member(&team, "ana@example.com", "member").await?;
    OwnerHealth::new(common::owner(&team)).run("db").await?;
    mails.assert_sent_times::<HealthCheckFailedMail>(1);
    Ok(())
}

/// A zero decay keeps no throttle (PHP's `RateLimiter::attempt` with 0 decay seconds never
/// stores the hit), so every failing run notifies.
#[laravel::test(app = common::create)]
async fn a_zero_decay_throttles_nothing(_app: Application) -> laravel::Result<()> {
    let mails = mail::fake();
    common::register(failing("db").throttle(1, 0)).await?;
    let team = common::team().await?;
    member(&team, "ana@example.com", "member").await?;
    let health = OwnerHealth::new(common::owner(&team));
    health.run("db").await?;
    health.run("db").await?;
    mails.assert_sent_times::<HealthCheckFailedMail>(2);
    Ok(())
}

static SENT: AtomicUsize = AtomicUsize::new(0);
static FIRST_FAILS: AtomicBool = AtomicBool::new(true);

/// A team whose first alert delivery fails (a mail server blip) and later ones succeed.
#[allow(missing_docs)]
#[model(table = "teams", morph = "flaky_team")]
pub struct FlakyTeam {
    pub id: i64,
    #[default]
    pub name: String,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

#[async_trait]
impl AlertOwner for FlakyTeam {
    type Recipient = User;

    async fn alert_recipients(&self, _group: Option<&str>) -> laravel::Result<Vec<User>> {
        User::query().filter(User::team_id.eq(self.id)).get().await
    }

    async fn send_alert(&self, _recipient: &User, _notice: &AlertNotice) -> laravel::Result<()> {
        if FIRST_FAILS.swap(false, Ordering::SeqCst) {
            return Err(laravel::Error::msg("the mail server is down"));
        }
        SENT.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

impl SoftDeletable for FlakyTeam {}

fn with_flaky_owner() -> Application {
    common::configure_with(
        AlertsServiceProvider::new()
            .owner::<common::Team>()
            .owner::<FlakyTeam>(),
    )
    .create()
}

#[laravel::test(app = with_flaky_owner)]
async fn a_failed_delivery_leaves_the_throttle_unspent(_app: Application) -> laravel::Result<()> {
    common::register(failing("db").throttle(1, 60)).await?;
    let team = create!(FlakyTeam { name: "Ops" }).await?;
    create!(User {
        team_id: Some(team.id),
        email: Some("ana@example.com"),
        role: "member",
    })
    .await?;
    let health = OwnerHealth::new(ModelRef::new("flaky_team", team.id));
    health.run("db").await?;
    assert_eq!(SENT.load(Ordering::SeqCst), 0);
    health.run("db").await?;
    assert_eq!(SENT.load(Ordering::SeqCst), 1, "the next failing run delivers");
    health.run("db").await?;
    assert_eq!(SENT.load(Ordering::SeqCst), 1, "a delivered alert spends the throttle");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_huge_prune_window_prunes_nothing(app: Application) -> laravel::Result<()> {
    for days in [200_000_000_000_000, i64::MAX] {
        assert_eq!(PruneHealthCheckRuns::new().execute(Some(days)).await?, 0);
        assert_eq!(PruneAlertSilences::new().execute(Some(days)).await?, 0);
    }
    app.command("alerts:prune-runs --days=999999999999999")
        .await
        .assert_successful()
        .assert_error_output_contains("Pruned 0 health check run(s)");
    let fake = HealthFake::from_container().await?;
    app.swap_as(Arc::clone(&fake) as Arc<dyn HealthApi>);
    assert_eq!(fake.prune_silences_for(Some(i64::MAX)).await?, 0);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_tick_that_crosses_a_minute_queues_each_row_once(app: Application) -> laravel::Result<()> {
    // 08:04, with the previous tick at 08:03: `*/5` isn't due yet.
    let tick = common::contract_now() + 4.minutes();
    app.travel_to(tick);
    laravel::cache::put(LAST_TICK, (tick - 1.minutes()).as_second(), 1.days()).await?;
    let clock = app.clone();
    let travelled = Arc::new(AtomicBool::new(false));
    let once = Arc::clone(&travelled);
    // The first row's run (sync queue) takes the wall clock into the next minute.
    common::register(InlineCheck::new("slow", move |_| {
        if !once.swap(true, Ordering::SeqCst) {
            clock.travel(1.minutes());
        }
        async { CheckResult::ok("fine") }
    }))
    .await?;
    common::register(InlineCheck::new("five", |_| async { CheckResult::ok("fine") })).await?;
    let team = common::team().await?;
    let health = OwnerHealth::new(common::owner(&team));
    health
        .schedule(ScheduleHealthCheck::new("slow").frequency("* * * * *"))
        .await?;
    let five = health
        .schedule(ScheduleHealthCheck::new("five").frequency("*/5 * * * *"))
        .await?;

    alerts_for_rust_laravel::health().await?.run_due().await?;
    assert!(travelled.load(Ordering::SeqCst));
    // The next tick, at 08:05.
    alerts_for_rust_laravel::health().await?.run_due().await?;
    let runs = HealthCheckRun::query()
        .filter(HealthCheckRun::health_check_id.eq(five.id))
        .count()
        .await?;
    assert_eq!(runs, 1);
    Ok(())
}
