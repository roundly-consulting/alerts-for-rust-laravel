//! The PHP twin's contract fixtures: schema, identity hashes, the cron evaluator and the wire
//! shapes of a fixed scenario.

mod common;

use alerts_for_rust_laravel::actions::DEFAULT_CHANNELS;
use alerts_for_rust_laravel::cron::CronSchedule;
use alerts_for_rust_laravel::models::OPEN_SLOT;
use alerts_for_rust_laravel::{
    Alert, AlertNotice, CheckResult, HealthCheck, HealthCheckFailedMail, HealthCheckRun, InlineCheck, OwnerHealth,
    ReportScope, ScheduleHealthCheck, Silences, Status, escalation, health, identity,
};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::{Value, json};

const GOLDEN: &str = "contract/wire.json";

#[laravel::test(app = common::create)]
async fn the_schema_matches_the_php_twin(app: Application) -> laravel::Result<()> {
    let _ = &app;
    // The golden is the PHP twin's SQLite schema; the PostgreSQL leg checks behaviour only.
    if laravel::db::default_connection()?.driver() != laravel::db::Driver::Sqlite {
        return Ok(());
    }
    testing_for_rust_laravel::schema::assert_matches_golden(
        common::DIR,
        "contract/schema.sqlite.json",
        &["alert_silences", "alerts", "health_check_runs", "health_checks"],
    )
    .await
}

fn owner_of(kind: &Value, id: &Value) -> Option<ModelRef> {
    let kind = kind.as_str()?;
    Some(match id {
        Value::Number(id) => ModelRef::new(kind, id.as_i64().unwrap_or_default()),
        Value::String(id) => ModelRef::new(kind, id.clone()),
        _ => return None,
    })
}

#[test]
fn the_identity_hashes_match_the_php_twin() {
    let golden = testing_for_rust_laravel::goldens::json(common::DIR, "contract/identity.json");
    for case in golden["silences"].as_array().into_iter().flatten() {
        let owner = owner_of(&case["type"], &case["id"]);
        let key = case["key"].as_str().unwrap_or_default();
        assert_eq!(identity::silence(key, owner.as_ref()), case["hash"], "silence {case}");
    }
    for case in golden["schedules"].as_array().into_iter().flatten() {
        let owner = owner_of(&case["type"], &case["id"]).unwrap_or_else(|| panic!("owner of {case}"));
        let check = case["check"].as_str().unwrap_or_default();
        let unique_by: Vec<String> = serde_json::from_value(case["unique_by"].clone()).unwrap_or_default();
        let discriminators = identity::discriminators(check, &unique_by, case["meta"].as_object())
            .unwrap_or_else(|error| panic!("{error}"));
        let expected: Value = case["discriminators"].clone();
        let actual = json!(discriminators);
        // PHP writes an empty array as `[]`.
        let expected = if expected == json!([]) { json!({}) } else { expected };
        assert_eq!(actual, expected, "discriminators {case}");
        assert_eq!(
            identity::schedule(&owner, check, &discriminators),
            case["hash"],
            "schedule {case}"
        );
    }
}

fn utc(text: &str) -> Timestamp {
    format!("{}:00Z", text.replace(' ', "T"))
        .parse()
        .unwrap_or_else(|error| panic!("{text}: {error}"))
}

#[test]
fn the_cron_evaluator_matches_the_php_twin() {
    let golden = testing_for_rust_laravel::goldens::json(common::DIR, "contract/cron.json");
    for case in golden["expressions"].as_array().into_iter().flatten() {
        let expression = case["expression"].as_str().unwrap_or_default();
        let validated = CronSchedule::validate(expression);
        assert_eq!(validated.is_ok(), case["valid"] == json!(true), "valid {expression}");
        let Ok(validated) = validated else {
            continue;
        };
        assert_eq!(validated, case["validated"], "validated {expression}");
        let cron = CronSchedule::parse(expression).unwrap_or_else(|error| panic!("{error}"));
        for (instant, due) in case["due"].as_object().into_iter().flatten() {
            assert_eq!(&json!(cron.is_due(utc(instant))), due, "{expression} due at {instant}");
        }
        for (window, due) in case["due_between"].as_object().into_iter().flatten() {
            let (after, until) = window.split_once(" .. ").unwrap_or_default();
            assert_eq!(
                &json!(cron.is_due_between(utc(after), utc(until))),
                due,
                "{expression} due between {window}"
            );
        }
    }
}

/// The PHP scenario: two inline checks, a team with two schedules and an on-demand row, five
/// runs, a recovered and an open alert, and a silence on `db`.
async fn seed(app: &Application) -> laravel::Result<(HealthCheck, HealthCheck, common::Team)> {
    app.travel_to(common::contract_now());
    common::register(
        InlineCheck::new("disk", |_| async { CheckResult::ok("") })
            .name("Disk space")
            .tags(["infra"]),
    )
    .await?;
    common::register(InlineCheck::new("db", |_| async { CheckResult::failed("Connection refused") }).tags(["db"]))
        .await?;
    let team = common::team().await?;
    let owner = common::owner(&team);
    let disk = OwnerHealth::new(owner.clone())
        .schedule(
            ScheduleHealthCheck::new("disk")
                .frequency("everyFiveMinutes")
                .throttle(3, 10)
                .fail_after(2)
                .recover_after(3)
                .timeout(30)
                .tags(["ops", "infra"])
                .notify_via(["mail"], None)
                .notify_via(["slack"], Some(3))
                .escalate(escalation([(1, "owner"), (3, "team")]))
                .meta([("service", json!("api"))]),
        )
        .await?;
    let db = OwnerHealth::new(owner.clone())
        .schedule(ScheduleHealthCheck::new("db").frequency("0 * * * *"))
        .await?;
    create!(HealthCheck {
        notifiable_type: "team",
        notifiable_id: team.id,
        health_check: "disk",
        frequency: None::<String>,
    })
    .await?;
    let ran_at = common::contract_now() - 10.minutes();
    for (row, status, duration) in [
        (&disk, Status::Ok, 120_i64),
        (&disk, Status::Ok, 80),
        (&disk, Status::Warning, 300),
        (&db, Status::Failed, 50),
        (&db, Status::Skipped, 10),
    ] {
        create!(HealthCheckRun {
            health_check_id: row.id,
            status: status,
            duration_ms: duration,
            ran_at: ran_at,
        })
        .await?;
    }
    create!(Alert {
        notifiable_type: "team",
        notifiable_id: team.id,
        health_check_id: disk.id,
        status: Status::Warning,
        triggered_at: common::contract_now() - 1.hours(),
        recovered_at: Some(common::contract_now() - 30.minutes()),
    })
    .await?;
    create!(Alert {
        notifiable_type: "team",
        notifiable_id: team.id,
        health_check_id: db.id,
        status: Status::Failed,
        message: Some("Connection refused"),
        meta: Some(json!({"exception": "RuntimeException", "muted": true})),
        triggered_at: common::contract_now() - 5.minutes(),
        open_slot: Some(OPEN_SLOT),
    })
    .await?;
    Silences.mute("db", None, None, Some("upgrade")).await?;
    Ok((disk, db, team))
}

fn golden() -> Value {
    testing_for_rust_laravel::goldens::json(common::DIR, GOLDEN)
}

#[laravel::test(app = common::create)]
async fn the_wire_shapes_match_the_php_twin(app: Application) -> laravel::Result<()> {
    let (disk, db, _team) = seed(&app).await?;
    let golden = golden();
    let api = health().await?;

    let report = api.report(ReportScope::default()).await?;
    assert_eq!(report.to_value(), golden["report"]);
    let infra: Vec<String> = api
        .report(ReportScope::new().tags(["infra"]))
        .await?
        .checks
        .into_iter()
        .map(|check| check.key)
        .collect();
    assert_eq!(json!(infra), golden["report_infra_keys"]);
    assert_eq!(json!(api.status(None).await?.as_str()), golden["status"]);

    let plain = app.get("/health").await;
    assert_eq!(json!(plain.status().as_u16()), golden["endpoint"]["plain"]["status"]);
    assert_eq!(plain.json(), golden["endpoint"]["plain"]["body"]);

    let disk = HealthCheck::query().find(disk.id).await?.unwrap_or(disk);
    let row = json!({
        "health_check": disk.health_check,
        "frequency": disk.frequency,
        "max_attempts": disk.max_attempts,
        "decay_minutes": disk.decay_minutes,
        "tags": disk.tags,
        "meta": disk.meta,
        "identity_hash": disk.identity_hash,
    });
    assert_eq!(row, golden["scheduled_row"]);

    let long = format!("{}   yyyy", "x".repeat(995));
    let stored = json!({
        "long": CheckResult::failed(long).stored_message(),
        "empty": CheckResult::ok("").stored_message(),
        "short": CheckResult::warning("Slow").stored_message(),
    });
    assert_eq!(stored, golden["stored_message"]);

    let alert = Alert::open()
        .filter(Alert::health_check_id.eq(db.id))
        .first()
        .await?
        .unwrap_or_else(|| panic!("the open alert"));
    let check = api.find("db").unwrap_or_else(|| panic!("db is registered"));
    let notice = AlertNotice {
        check: check.key(),
        name: check.name(),
        message: CheckResult::failed("Connection refused")
            .stored_message()
            .unwrap_or_default(),
        channels: DEFAULT_CHANNELS.map(str::to_owned).to_vec(),
        level: 0,
        group: None,
        alert,
        row: db,
        result: CheckResult::failed("Connection refused"),
    };
    let mail = HealthCheckFailedMail::from(&notice);
    let notification = json!({
        "array": notice.to_value(),
        "via": notice.channels,
        "subject": mail.subject,
        "lines": mail.lines,
    });
    assert_eq!(notification, golden["notification"]);
    for wire in [report.to_value(), notification, plain.json()] {
        testing_for_rust_laravel::json::assert_no_class_names(&wire);
    }
    Ok(())
}

fn detailed() -> Application {
    common::configure().with_env("ALERTS_ROUTE_DETAILS", "true").create()
}

#[laravel::test(app = detailed)]
async fn the_detailed_endpoint_matches_the_php_twin(app: Application) -> laravel::Result<()> {
    seed(&app).await?;
    let golden = golden();
    let details = app.get("/health").await;
    assert_eq!(
        json!(details.status().as_u16()),
        golden["endpoint"]["details"]["status"]
    );
    assert_eq!(details.json(), golden["endpoint"]["details"]["body"]);
    let infra = app.get("/health?tag=infra").await;
    assert_eq!(
        json!(infra.status().as_u16()),
        golden["endpoint"]["tag_infra"]["status"]
    );
    assert_eq!(infra.json(), golden["endpoint"]["tag_infra"]["body"]);
    Ok(())
}
