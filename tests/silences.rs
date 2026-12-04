//! Maintenance windows: one silence per key and scope, what they cover, and their retention.

mod common;

use alerts_for_rust_laravel::{AlertsError, HasHealthChecks, InlineCheck, ScheduleHealthCheck, Silences, health};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;

fn now() -> laravel::time::Timestamp {
    laravel::now().timestamp()
}

#[laravel::test(app = common::create)]
async fn muting_again_updates_the_one_silence_of_a_scope(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let team = common::team().await?;
    let owner = common::owner(&team);
    let first = Silences.mute("db", None, None, Some("upgrade")).await?;
    let again = Silences
        .mute("db", Some(now() + 1.hours()), None, Some("longer"))
        .await?;
    assert_eq!(first.id, again.id);
    assert_eq!(again.reason.as_deref(), Some("longer"));
    let scoped = Silences.mute("db", None, Some(&owner), None).await?;
    assert_ne!(scoped.id, first.id);
    assert_eq!(scoped.owner(), Some(owner.clone()));
    assert_eq!(Silences.active(None).await?.len(), 2);
    assert_eq!(Silences.active(Some(&owner)).await?.len(), 2);
    let other = common::owner(&common::team().await?);
    assert_eq!(Silences.active(Some(&other)).await?.len(), 1);
    assert!(Silences.is_muted("db", None).await?);
    assert!(Silences.is_muted("db", Some(&other)).await?);
    assert!(!Silences.is_muted("cache", None).await?);

    assert_eq!(Silences.unmute("db", Some(&owner)).await?, 1);
    assert_eq!(Silences.unmute("db", None).await?, 1);
    assert!(!Silences.is_muted("db", None).await?);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_silence_covers_rows_by_key_tag_or_everything(app: Application) -> laravel::Result<()> {
    let _ = &app;
    common::register(InlineCheck::new("db", |_| async { true }).tags(["infra"])).await?;
    let (team, other) = (common::team().await?, common::team().await?);
    let row = team.monitor(ScheduleHealthCheck::new("db").tags(["edge"])).await?;
    assert!(!Silences.covers(&row).await?);
    Silences.mute("infra", None, Some(&common::owner(&other)), None).await?;
    assert!(!Silences.covers(&row).await?);
    Silences.mute("edge", None, None, None).await?;
    assert!(Silences.covers(&row).await?);
    let snapshot = Silences.snapshot(None).await?;
    assert_eq!(snapshot.silences().len(), 2);
    assert!(!snapshot.is_empty());
    Silences.unmute("edge", None).await?;
    Silences.mute("*", None, Some(&common::owner(&team)), None).await?;
    assert!(Silences.covers(&row).await?);
    // A window that hasn't started, or has ended, covers nothing.
    Silences.unmute("*", Some(&common::owner(&team))).await?;
    Silences.mute("db", Some(now() - 1.minutes()), None, None).await?;
    assert!(!Silences.covers(&row).await?);
    Ok(())
}

fn silences_off() -> Application {
    common::configure().with_env("ALERTS_SILENCE", "false").create()
}

#[laravel::test(app = silences_off)]
async fn silences_can_be_turned_off(app: Application) -> laravel::Result<()> {
    let _ = &app;
    Silences.mute("db", None, None, None).await?;
    assert!(!Silences.is_muted("db", None).await?);
    assert!(Silences.snapshot(None).await?.is_empty());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn pruning_deletes_silences_that_ended_long_ago(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    for (key, days) in [("a", Some(1)), ("b", Some(8)), ("c", Some(30)), ("d", None)] {
        create!(alerts_for_rust_laravel::AlertSilence {
            key: key,
            ends_at: days.map(|days: i64| now() - (days * 24).hours()),
        })
        .await?;
    }
    assert_eq!(Silences.prune(None).await?, 2);
    assert!(matches!(
        Silences.prune(Some(0)).await,
        Err(AlertsError::InvalidSilenceRetention(0))
    ));
    assert_eq!(health().await?.prune_silences_for(Some(1)).await?, 0);
    Ok(())
}
