//! The health report (the PHP twin's `HealthReport` and `CheckStatus`).

use laravel::time::Timestamp;
use serde_json::{Map, Value, json};

use crate::enums::Status;

/// One row of a health report. `uptime` and `p95_latency_ms` are `None` when the row has no run
/// in the report's window; `muted` says whether a silence in force covers the row; `meta` is the
/// open alert's raw meta (it can hold error text, so sanitise it before showing it to users).
#[derive(Debug, Clone, PartialEq)]
pub struct CheckStatus {
    /// The check key.
    pub key: String,
    /// The check's name (the key when the check isn't registered).
    pub name: String,
    /// The open alert's status, or `Ok`.
    pub status: Status,
    /// When the open alert was raised.
    pub last_alert_at: Option<Timestamp>,
    /// The open alert's message.
    pub message: Option<String>,
    /// The row's effective tags (its own, then its check's).
    pub tags: Vec<String>,
    /// The share of healthy runs, in percent.
    pub uptime: Option<f64>,
    /// The nearest-rank 95th percentile of the run durations, in milliseconds.
    pub p95_latency_ms: Option<i64>,
    /// Whether a silence covers the row.
    pub muted: bool,
    /// The open alert's raw meta.
    pub meta: Option<Value>,
}

impl CheckStatus {
    /// Whether it is ok.
    pub fn is_ok(&self) -> bool {
        self.status == Status::Ok
    }

    /// Whether it carries any of `tags`.
    pub fn has_any_tag(&self, tags: &[&str]) -> bool {
        self.tags.iter().any(|tag| tags.contains(&tag.as_str()))
    }

    /// The wire form (PHP's `toArray()`).
    pub fn to_value(&self) -> Value {
        json!({
            "key": self.key,
            "name": self.name,
            "status": self.status.as_str(),
            "last_alert_at": self.last_alert_at.map(iso8601),
            "message": self.message,
            "tags": self.tags,
            "uptime": self.uptime.map(php_float),
            "p95_latency_ms": self.p95_latency_ms,
            "muted": self.muted,
            "meta": self.meta,
        })
    }

    /// Reads back what [`to_value`](Self::to_value) wrote (from a cache, say). Anything it can't
    /// read (a missing key, name, status or muted flag, a value of the wrong type) is `None`: a
    /// cache miss, never an error.
    pub fn from_value(row: &Value) -> Option<Self> {
        let row = row.as_object()?;
        let key = row.get("key")?.as_str().filter(|key| !key.is_empty())?;
        let name = row.get("name")?.as_str()?;
        let status = Status::from_value(row.get("status")?.as_str()?)?;
        let muted = row.get("muted")?.as_bool()?;
        let message = match row.get("message") {
            None | Some(Value::Null) => None,
            Some(Value::String(message)) => Some(message.clone()),
            Some(_) => return None,
        };
        let tags = match row.get("tags") {
            None => Vec::new(),
            Some(Value::Array(tags)) => tags
                .iter()
                .map(|tag| tag.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
            Some(_) => return None,
        };
        let uptime = match row.get("uptime") {
            None | Some(Value::Null) => None,
            Some(Value::Number(uptime)) => Some(uptime.as_f64()?),
            Some(_) => return None,
        };
        let p95_latency_ms = match row.get("p95_latency_ms") {
            None | Some(Value::Null) => None,
            Some(Value::Number(p95)) => Some(p95.as_i64()?),
            Some(_) => return None,
        };
        let meta = match row.get("meta") {
            None | Some(Value::Null) => None,
            Some(meta @ (Value::Object(_) | Value::Array(_))) => Some(meta.clone()),
            Some(_) => return None,
        };
        let last_alert_at = match row.get("last_alert_at") {
            None | Some(Value::Null) => None,
            Some(Value::String(moment)) => Some(moment.parse::<Timestamp>().ok()?),
            Some(_) => return None,
        };
        Some(Self {
            key: key.to_owned(),
            name: name.to_owned(),
            status,
            last_alert_at,
            message,
            tags,
            uptime,
            p95_latency_ms,
            muted,
            meta,
        })
    }
}

/// The checks of a report.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HealthReport {
    /// One status per row, oldest row first.
    pub checks: Vec<CheckStatus>,
}

impl HealthReport {
    /// A report of `checks`.
    pub fn new(checks: Vec<CheckStatus>) -> Self {
        Self { checks }
    }

    /// A copy keeping only the checks carrying `tag`.
    #[must_use]
    pub fn where_tag(&self, tag: &str) -> Self {
        Self::new(
            self.checks
                .iter()
                .filter(|check| check.has_any_tag(&[tag]))
                .cloned()
                .collect(),
        )
    }

    /// The worst status across every check (`Ok` when there are none). A skipped check says
    /// nothing about health, so it never outranks an ok one.
    pub fn overall(&self) -> Status {
        self.checks
            .iter()
            .map(|check| check.status)
            .filter(|status| *status != Status::Skipped)
            .fold(Status::Ok, |worst, status| {
                if status.severity() > worst.severity() {
                    status
                } else {
                    worst
                }
            })
    }

    /// Whether the overall status isn't alertable.
    pub fn is_healthy(&self) -> bool {
        !self.overall().is_alertable()
    }

    /// The wire form (PHP's `toArray()`): `{status, checks}`.
    pub fn to_value(&self) -> Value {
        json!({
            "status": self.overall().as_str(),
            "checks": self.checks.iter().map(CheckStatus::to_value).collect::<Vec<_>>(),
        })
    }

    /// Reads back what [`to_value`](Self::to_value) wrote; the stored `status` is recomputed. A
    /// payload it can't read, or one whose checks it can't all read, is `None`.
    pub fn from_value(payload: &Value) -> Option<Self> {
        let checks = payload.as_object()?.get("checks")?.as_array()?;
        checks
            .iter()
            .map(CheckStatus::from_value)
            .collect::<Option<Vec<_>>>()
            .map(Self::new)
    }

    /// The health endpoint's body: every check with only the fields `allowed` names (the plain
    /// endpoint shows `key, name, status, uptime, p95_latency_ms`).
    pub(crate) fn to_endpoint_value(&self, allowed: &[&str]) -> Value {
        let checks: Vec<Value> = self
            .checks
            .iter()
            .map(|check| {
                let full = check.to_value();
                let fields: Map<String, Value> = full
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(key, _)| allowed.contains(&key.as_str()))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect();
                Value::Object(fields)
            })
            .collect();
        json!({ "status": self.overall().as_str(), "checks": checks })
    }
}

/// A moment in ISO 8601 with a `+00:00` offset, as Carbon's `toIso8601String()` writes UTC.
pub(crate) fn iso8601(moment: Timestamp) -> String {
    moment.strftime("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

/// A float as PHP's `json_encode` writes it: a whole number without its `.0`.
#[allow(clippy::cast_possible_truncation, clippy::float_cmp)]
pub(crate) fn php_float(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}
