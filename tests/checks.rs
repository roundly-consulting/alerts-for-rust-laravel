//! The built-in checks and the check registry.

mod common;

use std::sync::Arc;

use alerts_for_rust_laravel::{
    AlertsError, CacheCheck, Check, CheckContext, CheckExt, CheckResult, Checks, DatabaseCheck, HttpPingCheck,
    InlineCheck, QueueCheck, Status, StorageCheck, escalation,
};
use laravel::http::client;
use laravel::testing::prelude::*;
use serde_json::json;

async fn probe(check: &impl Check) -> CheckResult {
    check
        .check(&CheckContext::default())
        .await
        .unwrap_or_else(|error| panic!("{error}"))
}

#[laravel::test(app = common::create)]
async fn the_database_check_pings_a_connection(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let ok = probe(&DatabaseCheck::default()).await;
    assert_eq!(ok.status, Status::Ok, "{}", ok.message);
    assert!(ok.message.ends_with("is reachable."), "{}", ok.message);
    let missing = probe(&DatabaseCheck::new(None).connection("nope")).await;
    assert_eq!(missing.status, Status::Failed);
    assert_eq!(missing.message, "Database connection [nope] is unreachable.");
    assert!(missing.meta.contains_key("error"));
    assert!(!missing.stored_meta().contains_key("error"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_cache_check_round_trips_a_value(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let ok = probe(&CacheCheck::default()).await;
    assert_eq!(ok.status, Status::Ok, "{}", ok.message);
    let missing = probe(&CacheCheck::new(None).store("nope")).await;
    assert_eq!(missing.status, Status::Failed);
    assert_eq!(missing.message, "Cache store [nope] is unreachable.");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_queue_check_reads_the_backlog(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let ok = probe(&QueueCheck::default().on_queue("default").max_size(10)).await;
    assert_eq!(ok.status, Status::Ok, "{}", ok.message);
    assert_eq!(ok.meta.get("size"), Some(&json!(0)));
    let missing = probe(&QueueCheck::new(Some("nope"))).await;
    assert_eq!(missing.status, Status::Failed, "{}", missing.message);
    assert_eq!(missing.message, "Queue [nope] is unreachable.");
    let _ = QueueCheck::default().connection("sync");
    Ok(())
}

laravel::db::migrations!(fn queue_migrations = "tests/queue_migrations");

/// The `database` queue connection whose default queue is `critical` (`DB_QUEUE`).
fn with_database_queue() -> Application {
    common::configure()
        .with_envs([("QUEUE_CONNECTION", "database"), ("DB_QUEUE", "critical")])
        .with_migrations(queue_migrations())
        .create()
}

#[laravel::test(app = with_database_queue)]
async fn the_queue_check_reads_the_connections_default_queue(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let now = laravel::now().timestamp().as_second();
    laravel::db::table("jobs")
        .insert(laravel::db::values! {
            queue: "critical",
            payload: "{}",
            attempts: 0_i64,
            available_at: now,
            created_at: now,
        })
        .await?;
    let backlog = probe(&QueueCheck::default().max_size(0)).await;
    assert_eq!(backlog.status, Status::Warning, "{}", backlog.message);
    assert_eq!(backlog.meta.get("size"), Some(&json!(1)));
    let named = probe(&QueueCheck::default().on_queue("other").max_size(0)).await;
    assert_eq!(named.status, Status::Ok, "{}", named.message);
    Ok(())
}

/// An app whose base path is a fresh directory holding the `local` disk's root, so the check
/// must resolve the disk's relative root against the base path, not the working directory.
fn with_base_path() -> Application {
    let base = std::env::temp_dir().join(format!("alerts-storage-{}", std::process::id()));
    std::fs::create_dir_all(base.join("storage/app/private")).unwrap_or_else(|error| panic!("{error}"));
    common::configure()
        .with_env("APP_BASE_PATH", base.display().to_string())
        .create()
}

#[laravel::test(app = with_base_path)]
async fn the_storage_check_reads_free_space(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let healthy = probe(&StorageCheck::default().minimum_bytes(1).warn_bytes(2)).await;
    assert_eq!(healthy.status, Status::Ok, "{}", healthy.message);
    assert!(
        healthy
            .meta
            .get("free_bytes")
            .and_then(serde_json::Value::as_u64)
            .is_some()
    );
    let low = probe(&StorageCheck::default().minimum_bytes(u64::MAX)).await;
    assert_eq!(low.status, Status::Failed);
    let warning = probe(&StorageCheck::new(None).minimum_bytes(1).warn_bytes(u64::MAX)).await;
    assert_eq!(warning.status, Status::Warning);
    let missing = probe(&StorageCheck::default().disk("nope")).await;
    assert_eq!(missing.status, Status::Failed);
    assert_eq!(missing.message, "Disk [nope] free space could not be read.");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_http_ping_check_reads_status_and_latency(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let _http = client::fake()
        .with("ok.test/*", 200)
        .with("teapot.test/*", 418)
        .with("down.test/*", client::failed_connection());
    let ok = probe(&HttpPingCheck::new("https://ok.test/up").timeout(2)).await;
    assert_eq!(ok.status, Status::Ok, "{}", ok.message);
    assert_eq!(ok.meta.get("status"), Some(&json!(200)));
    let teapot = probe(&HttpPingCheck::new("https://teapot.test/up")).await;
    assert_eq!(teapot.message, "Endpoint [https://teapot.test/up] returned status 418.");
    let expected = probe(&HttpPingCheck::new("https://teapot.test/up").expect_status(418)).await;
    assert_eq!(expected.status, Status::Ok);
    let down = probe(&HttpPingCheck::new("https://down.test/up")).await;
    assert_eq!(down.status, Status::Failed);
    assert_eq!(down.message, "Endpoint [https://down.test/up] could not be reached.");
    let slow = probe(&HttpPingCheck::new("https://ok.test/up").slower_than(0)).await;
    assert!(matches!(slow.status, Status::Warning | Status::Ok));
    Ok(())
}

#[test]
fn the_registry_replaces_by_key_and_refuses_a_bad_policy() {
    let checks = Checks::default();
    checks
        .register(Arc::new(InlineCheck::new("a", |_| async { true }).name("First")))
        .unwrap_or_else(|error| panic!("{error}"));
    checks
        .register(Arc::new(InlineCheck::new("a", |_| async { true }).name("Second")))
        .unwrap_or_else(|error| panic!("{error}"));
    checks
        .register(Arc::new(DatabaseCheck::default().keyed("db")))
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(checks.keys(), vec!["a".to_owned(), "db".to_owned()]);
    assert_eq!(checks.find("a").map(|check| check.name()), Some("Second".to_owned()));
    assert_eq!(checks.all().len(), 2);
    let refused = checks.register(Arc::new(
        InlineCheck::new("b", |_| async { true }).escalate(escalation([(0, "owner")])),
    ));
    assert!(
        matches!(refused, Err(AlertsError::InvalidEscalationThreshold(_))),
        "{refused:?}"
    );
    assert!(checks.find("b").is_none());
}

#[test]
fn an_inline_check_carries_its_definition() {
    let check = InlineCheck::new("disk", |_| async { CheckResult::warning("low") })
        .name("Disk")
        .description("Free space")
        .throttle(3, 4)
        .fail_after(0)
        .recover_after(2)
        .timeout(9)
        .tags(["infra"])
        .notify_via(["mail"], None)
        .notify_via(["slack"], Some(2))
        .escalate(escalation([(2, "team")]))
        .unique_by(Some(["service"]));
    let check: &dyn Check = &check;
    assert_eq!(check.key(), "disk");
    assert_eq!(check.name(), "Disk");
    assert_eq!(check.description(), "Free space");
    assert_eq!(check.tags(), vec!["infra".to_owned()]);
    assert_eq!(check.unique_by(), Some(vec!["service".to_owned()]));
    let defaults = check.schedule_defaults().unwrap_or_else(|| panic!("defaults"));
    assert_eq!((defaults.max_attempts, defaults.decay_minutes), (3, 4));
    assert_eq!(
        (defaults.fail_after, defaults.recover_after, defaults.timeout),
        (1, 2, Some(9))
    );
    assert_eq!(defaults.notify_via, Some(vec!["mail".to_owned()]));
    assert_eq!(defaults.notify_via_levels.get(&2), Some(&vec!["slack".to_owned()]));
}
