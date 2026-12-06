//! The `alerts:*` console commands, with the PHP twin's names, arguments, options and output.

use std::collections::BTreeMap;

use enums_for_rust_laravel::Helpers as _;
use laravel::console::{Console, command};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use serde_json::Value;

use crate::check::{Check, CheckContext, CheckTarget, unique};
use crate::config::AlertsConfig;
use crate::enums::Status;
use crate::error::AlertsError;
use crate::handle::{OwnerHealth, Silences, health};
use crate::models::{GLOBAL_KEY, HealthCheck};
use crate::owner::Owners;
use crate::report::HealthReport;
use crate::result::CheckResult;
use crate::safe;

const DASH: &str = "—";
const DAYS_ERROR: &str = "--days must be a whole number of days, at least 1.";

fn date_time(moment: laravel::time::Timestamp) -> String {
    moment.strftime("%Y-%m-%d %H:%M:%S").to_string()
}

fn tag_option(tag: Option<String>) -> Option<String> {
    tag.filter(|tag| !tag.is_empty())
}

/// `--days`: `None` when absent or blank, an error for anything but a whole number of at least 1
/// (a typo must never widen the prune).
fn days_option(days: Option<&str>) -> Result<Option<i64>, ()> {
    match days {
        None | Some("") => Ok(None),
        Some(days) if days.bytes().all(|byte| byte.is_ascii_digit()) => match days.parse::<i64>() {
            Ok(days) if days >= 1 => Ok(Some(days)),
            _ => Err(()),
        },
        Some(_) => Err(()),
    }
}

/// Performs health checks and sends notifications when necessary: queues every due check.
#[command("alerts:perform-health-checks")]
pub async fn perform_health_checks(console: &mut Console) -> laravel::Result<u8> {
    let queued = health().await?.run_due().await?;
    console.info(format!("Queued {queued} due health check(s)."));
    Ok(0)
}

/// Shows the current health status of every scheduled check.
#[command("alerts:status")]
pub async fn status(
    /// Only show checks carrying this tag.
    #[arg(long)]
    tag: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let report = health()
        .await?
        .report(crate::data::ReportScope {
            tags: tag_option(tag).map(|tag| vec![tag]),
            ..crate::data::ReportScope::default()
        })
        .await?;
    if report.checks.is_empty() {
        console.info("No health checks are scheduled.");
        return Ok(0);
    }
    let rows: Vec<[String; 5]> = report
        .checks
        .iter()
        .map(|check| {
            [
                check.key.clone(),
                check.name.clone(),
                check.status.label(),
                check.last_alert_at.map_or_else(|| DASH.to_owned(), date_time),
                check.message.clone().unwrap_or_else(|| DASH.to_owned()),
            ]
        })
        .collect();
    console.table(["Key", "Name", "Status", "Last Alert", "Message"], rows);
    console.line(format!("Overall: {}", report.overall().label()));
    Ok(u8::from(report.overall().is_alertable()))
}

/// Lists every registered check with its frequency, status and tags.
#[command("alerts:list")]
pub async fn list(
    /// Only list checks carrying this tag.
    #[arg(long)]
    tag: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let tag = tag_option(tag);
    let api = health().await?;
    let mut checks = Vec::new();
    for check in api.all() {
        let row = scheduled_row(&check.key(), tag.as_deref()).await?;
        if let Some(tag) = &tag
            && !check.tags().contains(tag)
            && row.is_none()
        {
            continue;
        }
        checks.push((check, row));
    }
    if checks.is_empty() {
        console.info("No checks are registered.");
        return Ok(0);
    }
    // One check is scheduled for many owners; its line shows the worst of them.
    let mut groups: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for status in api.report(crate::data::ReportScope::default()).await?.checks {
        groups.entry(status.key.clone()).or_default().push(status);
    }
    let statuses: BTreeMap<String, Status> = groups
        .into_iter()
        .map(|(key, group)| (key, HealthReport::new(group).overall()))
        .collect();
    let silenced = global_silences().await?;
    let mut rows = Vec::new();
    for (check, row) in checks {
        let tags = tags(check.as_ref(), row.as_ref());
        let muted = std::iter::once(check.key())
            .chain(tags.iter().cloned())
            .chain(std::iter::once(GLOBAL_KEY.to_owned()))
            .any(|key| silenced.contains(&key));
        let last_run = match &row {
            Some(row) => row.latest_run().await?.map(|run| date_time(run.ran_at)),
            None => None,
        };
        rows.push([
            check.key(),
            check.name(),
            row.as_ref().map_or_else(
                || DASH.to_owned(),
                |row| frequency_label(check.as_ref(), row.frequency.as_deref()),
            ),
            last_run.unwrap_or_else(|| DASH.to_owned()),
            statuses
                .get(&check.key())
                .map_or_else(|| DASH.to_owned(), enums_for_rust_laravel::Helpers::label),
            if muted { "yes" } else { "no" }.to_owned(),
            if tags.is_empty() {
                DASH.to_owned()
            } else {
                tags.join(", ")
            },
        ]);
    }
    console.table(
        ["Key", "Name", "Frequency", "Last Run", "Status", "Muted?", "Tags"],
        rows,
    );
    Ok(0)
}

/// The newest scheduled row of `key` (with `tag` among its own tags), else the newest
/// on-demand one.
async fn scheduled_row(key: &str, tag: Option<&str>) -> Result<Option<HealthCheck>, AlertsError> {
    let rows: Vec<HealthCheck> = HealthCheck::not_trashed()
        .filter(HealthCheck::health_check.eq(key))
        .order_by(HealthCheck::id.desc())
        .get()
        .await?
        .into_iter()
        .filter(|row| tag.is_none_or(|tag| row.tag_list().iter().any(|own| own == tag)))
        .collect();
    let scheduled = rows.iter().find(|row| row.is_scheduled()).cloned();
    Ok(scheduled.or_else(|| rows.into_iter().next()))
}

fn frequency_label(check: &dyn Check, cron: Option<&str>) -> String {
    let Some(cron) = cron else {
        return "on demand".to_owned();
    };
    check
        .frequencies()
        .into_iter()
        .find(|(expression, _)| expression == cron)
        .map_or_else(|| cron.to_owned(), |(_, label)| label)
}

/// The keys of the active silences that apply to every owner.
async fn global_silences() -> Result<Vec<String>, AlertsError> {
    if !AlertsConfig::current().silence {
        return Ok(Vec::new());
    }
    Ok(Silences
        .active(None)
        .await?
        .into_iter()
        .filter(|silence| silence.notifiable_id.is_none())
        .map(|silence| silence.key)
        .collect())
}

fn tags(check: &dyn Check, row: Option<&HealthCheck>) -> Vec<String> {
    unique(
        check
            .tags()
            .into_iter()
            .chain(row.map_or_default(HealthCheck::tag_list)),
    )
}

/// Runs a single registered check now and prints its result.
#[command("alerts:check")]
pub async fn check(
    /// The registered check key.
    key: String,
    /// Optional `morph:id` of a registered owner to run side effects against.
    #[arg(long)]
    notifiable: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let api = health().await?;
    let Some(check) = api.find(&key) else {
        console.error(format!("No registered check matches [{key}]."));
        let keys: Vec<String> = api.all().iter().map(|check| check.key()).collect();
        console.line(format!(
            "Registered checks: {}",
            if keys.is_empty() {
                DASH.to_owned()
            } else {
                keys.join(", ")
            }
        ));
        return Ok(1);
    };
    let owner = match notifiable.filter(|option| !option.is_empty()) {
        None => None,
        Some(option) => match resolve_owner(&option).await? {
            Ok(owner) => Some(owner),
            Err(message) => {
                console.error(message);
                return Ok(1);
            }
        },
    };
    // A probe runs with no side effects, under the same guard as a real run: a failing check
    // prints as a failed result, never a backtrace.
    let result = match owner {
        Some(owner) => OwnerHealth::new(owner).run(CheckTarget::Check(check)).await?,
        None => safe::run(check.as_ref(), &CheckContext::default(), None, &key).await.0,
    };
    render(&result, console);
    Ok(u8::from(result.status.is_alertable()))
}

async fn resolve_owner(option: &str) -> Result<Result<ModelRef, String>, AlertsError> {
    let Some((kind, id)) = option.split_once(':') else {
        return Ok(Err("The --notifiable option must be in \"morph:id\" form.".to_owned()));
    };
    let owners = laravel::resolve::<Owners>().await?;
    if !owners.types().iter().any(|registered| registered == kind) {
        return Ok(Err(format!("[{kind}] is not a registered alert owner.")));
    }
    let owner = ModelRef::new(kind.to_owned(), id.to_owned());
    let Some(key) = crate::keys::parse(id) else {
        return Ok(Err(format!("No [{kind}] found with id [{id}].")));
    };
    if !owners.exists(&owner).await? {
        return Ok(Err(format!("No [{kind}] found with id [{id}].")));
    }
    Ok(Ok(ModelRef::new(kind.to_owned(), key)))
}

fn render(result: &CheckResult, console: &mut Console) {
    let latency = result
        .meta
        .get("latency_ms")
        .or_else(|| result.meta.get("duration_ms"))
        .map_or_else(|| DASH.to_owned(), stringify);
    let mut rows = vec![
        ["Status".to_owned(), result.status.label()],
        [
            "Message".to_owned(),
            if result.message.is_empty() {
                DASH.to_owned()
            } else {
                result.message.clone()
            },
        ],
        ["Latency (ms)".to_owned(), latency],
    ];
    for (name, value) in &result.meta {
        if name == "latency_ms" || name == "duration_ms" {
            continue;
        }
        rows.push([format!("meta.{name}"), stringify(value)]);
    }
    console.table(["Field", "Value"], rows);
}

fn stringify(value: &Value) -> String {
    match value {
        Value::Null => DASH.to_owned(),
        Value::Bool(true) => "1".to_owned(),
        Value::Bool(false) => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number
            .as_f64()
            .filter(|_| number.is_f64())
            .map_or_else(|| number.to_string(), crate::php::float_to_string),
        other => crate::php::json(other),
    }
}

/// Deletes health check run history older than the retention window.
#[command("alerts:prune-runs")]
pub async fn prune_runs(
    /// Delete runs older than this many days.
    #[arg(long)]
    days: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Ok(days) = days_option(days.as_deref()) else {
        console.error(DAYS_ERROR);
        return Ok(1);
    };
    let deleted = health().await?.prune(days).await?;
    let days = days.unwrap_or_else(|| AlertsConfig::current().history_retention.get());
    console.info(format!(
        "Pruned {deleted} health check run(s) older than {days} day(s)."
    ));
    Ok(0)
}

/// Deletes alert silences that ended longer ago than the retention window.
#[command("alerts:prune-silences")]
pub async fn prune_silences(
    /// Delete silences that ended more than this many days ago.
    #[arg(long)]
    days: Option<String>,
    console: &mut Console,
) -> laravel::Result<u8> {
    let Ok(days) = days_option(days.as_deref()) else {
        console.error(DAYS_ERROR);
        return Ok(1);
    };
    let deleted = Silences.prune(days).await?;
    let days = days.unwrap_or_else(|| AlertsConfig::current().silence_retention.get());
    console.info(format!(
        "Pruned {deleted} silence(s) that ended more than {days} day(s) ago."
    ));
    Ok(0)
}
