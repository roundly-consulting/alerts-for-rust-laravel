//! Models, factories and the reserved meta options.

mod common;

use alerts_for_rust_laravel::options::{MonitorOptions, validate_escalation_value};
use alerts_for_rust_laravel::{
    Alert, AlertSilence, AlertsError, CheckResult, HealthCheck, HealthCheckRun, InlineCheck, OwnerHealth, Status,
    escalation,
};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Map, Value, json};

fn meta(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[laravel::test(app = common::create)]
async fn the_factories_write_valid_rows(app: Application) -> laravel::Result<()> {
    app.freeze_time();
    let row = HealthCheck::factory().for_owner("team", 7).check("db").create().await?;
    assert_eq!(
        (
            row.notifiable_type.as_str(),
            row.notifiable_id,
            row.health_check.as_str()
        ),
        ("team", 7, "db")
    );
    assert!(row.is_scheduled() && row.is_owned_by(&ModelRef::new("team", 7)));
    assert!(!row.is_owned_by(&ModelRef::new("team", "7x")));
    let on_demand = HealthCheck::factory().on_demand().create().await?;
    assert!(!on_demand.is_scheduled());
    assert!(!on_demand.is_due(None)?);
    assert!(row.is_due(None)?);
    assert!(row.is_due(Some(laravel::now().timestamp() - 5.minutes()))?);

    for (status, duration) in [
        (Status::Ok, 10),
        (Status::Skipped, 20),
        (Status::Failed, 30),
        (Status::Ok, 40),
    ] {
        HealthCheckRun::factory()
            .for_health_check(&row)
            .outcome(status, duration)
            .create()
            .await?;
    }
    assert_eq!(row.uptime_percentage(None).await?, 75.0);
    assert_eq!(row.p95_latency_ms(None).await?, 40);
    assert_eq!(row.latest_run().await?.map(|run| run.duration_ms), Some(40));
    let later = Some(laravel::now().timestamp() + 1.minutes());
    assert_eq!(row.uptime_percentage(later).await?, 100.0);
    assert_eq!(row.p95_latency_ms(later).await?, 0);
    HealthCheckRun::factory().create().await?;

    let open = Alert::factory().for_health_check(&row).warning().create().await?;
    assert!(open.is_open() && !open.is_trashed());
    assert_eq!(open.owner(), ModelRef::new("team", 7));
    assert_eq!(open.meta_map(), Some(Map::new()));
    let closed = Alert::factory()
        .for_health_check(&row)
        .failed()
        .recovered()
        .create()
        .await?;
    assert!(!closed.is_open());
    let skipped = Alert::factory().skipped().recovered().create().await?;
    assert_eq!(skipped.status, Status::Skipped);
    assert_eq!(Alert::open().count().await?, 1);
    assert_eq!(Alert::recovered().count().await?, 2);

    let silence = AlertSilence::factory().key("db").for_owner("team", 7).create().await?;
    assert_eq!(silence.owner(), Some(ModelRef::new("team", 7)));
    assert!(silence.is_active(laravel::now().timestamp()));
    let global = AlertSilence::factory().create().await?;
    assert_eq!(global.owner(), None);
    assert_eq!(AlertSilence::active(laravel::now().timestamp()).count().await?, 2);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_bad_stored_frequency_is_an_error(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let row = HealthCheck::factory().create().await?;
    let mut broken = row.clone();
    broken.frequency = Some("nope".to_owned());
    assert!(matches!(broken.is_due(None), Err(AlertsError::InvalidCron(_))));
    Ok(())
}

#[test]
fn the_options_read_the_reserved_meta_keys() {
    let options = MonitorOptions::from_meta(
        Some(&meta(json!({
            "fail_after": "3",
            "recover_after": 0,
            "timeout": 9,
            "notify_via": ["mail"],
            "notify_via_levels": {"2": ["slack", "sms"], "x": "nope"},
            "escalation": {"1": "owner", "3": "team"},
        }))),
        escalation([(5, "board")]),
    );
    assert_eq!(
        (options.fail_after(), options.recover_after(), options.timeout()),
        (3, 1, Some(9))
    );
    assert_eq!(options.channels_for_level(2, &["database"]), vec!["slack", "sms"]);
    assert_eq!(options.channels_for_level(1, &["database"]), vec!["mail"]);
    assert_eq!(options.level_for_failures(2), 1);
    assert_eq!(options.level_for_failures(0), 0);
    assert_eq!(options.groups_between(0, 3), vec!["owner", "team"]);

    let inherited = MonitorOptions::from_meta(None, escalation([(5, "board")]));
    assert_eq!(inherited.escalation(), escalation([(5, "board")]));
    assert_eq!(
        inherited.channels_for_level(0, &["mail", "database"]),
        vec!["mail", "database"]
    );
    assert_eq!(inherited.timeout(), None);
    let listed = MonitorOptions::from_meta(
        Some(&meta(
            json!({"notify_via_levels": [["mail"], ["slack"]], "escalation": ["x", "owner"]}),
        )),
        escalation::<String>([]),
    );
    assert_eq!(listed.channels_for_level(1, &[]), vec!["slack"]);
    assert_eq!(listed.level_for_failures(1), 1);

    assert!(validate_escalation_value(&json!({"1": "owner", "2": "team"})).is_ok());
    assert!(validate_escalation_value(&json!("x")).is_ok());
    for bad in [
        json!({"0": "owner"}),
        json!({"01": "owner"}),
        json!({"x": "owner"}),
        json!(["owner"]),
    ] {
        assert!(
            matches!(
                validate_escalation_value(&bad),
                Err(AlertsError::InvalidEscalationThreshold(_))
            ),
            "{bad}"
        );
    }
}

fn with_details() -> Application {
    common::configure()
        .with_env("ALERTS_STORE_EXCEPTION_DETAILS", "true")
        .create()
}

#[derive(Debug, thiserror::Error)]
#[error("outer failure")]
struct Outer(#[source] std::io::Error);

#[laravel::test(app = with_details)]
async fn exception_details_can_be_stored(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let result = CheckResult::from_error(&Outer(std::io::Error::other("inner cause")), "Outer", None);
    assert_eq!(result.meta.get("exception_trace"), Some(&json!(["inner cause"])));
    assert_eq!(result.stored_message().as_deref(), Some("outer failure"));
    assert!(result.stored_meta().contains_key("exception_trace"));
    common::register(InlineCheck::new("deep", |_| async {
        Err::<bool, _>(Outer(std::io::Error::other("x")))
    }))
    .await?;
    let team = common::team().await?;
    let run = OwnerHealth::new(common::owner(&team)).run("deep").await?;
    assert_eq!(run.meta.get("exception"), Some(&json!("Outer")));
    let alert = Alert::open().first().await?.unwrap_or_else(|| panic!("an alert"));
    assert_eq!(alert.message.as_deref(), Some("outer failure"));
    Ok(())
}

#[test]
fn a_result_reads_from_a_bool_and_keeps_meta() {
    assert!(CheckResult::from_bool(true).is_ok());
    assert_eq!(CheckResult::from_bool(false).status, Status::Failed);
    let result = CheckResult::new(Status::Warning, "w").with_meta([("a", json!(1)), ("b", json!("x"))]);
    assert_eq!(result.stored_meta(), meta(json!({"a": 1, "b": "x"})));
}
