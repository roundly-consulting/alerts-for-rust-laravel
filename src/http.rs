//! The health endpoint (the PHP twin's `HealthController`).

use laravel::http::{IntoResponse, Json, Query, Response, StatusCode};

use crate::config::AlertsConfig;
use crate::data::ReportScope;
use crate::handle::health;

/// The fields a check renders by default: what a status page needs.
pub const PLAIN_FIELDS: [&str; 5] = ["key", "name", "status", "uptime", "p95_latency_ms"];

/// The fields `ALERTS_ROUTE_DETAILS` adds the message, tags, last alert time and mute flag
/// to. The open alert's raw `meta` (error text) is never rendered.
pub const DETAILED_FIELDS: [&str; 9] = [
    "key",
    "name",
    "status",
    "last_alert_at",
    "message",
    "tags",
    "uptime",
    "p95_latency_ms",
    "muted",
];

/// The endpoint's query: `?tag=infra` narrows the report to one tag.
#[derive(Debug, Default)]
#[laravel::query]
pub struct HealthQuery {
    /// Only checks carrying this tag.
    pub tag: Option<String>,
}

/// `GET {ALERTS_ROUTE_URI}`: the health report, `200` when healthy, `503` otherwise. It is
/// unauthenticated unless the host adds middleware, so by default a check renders only what a
/// status page needs (see [`PLAIN_FIELDS`]).
///
/// # Errors
///
/// When the report can't be built.
pub async fn health_endpoint(Query(query): Query<HealthQuery>) -> laravel::Result<Response> {
    let tags = query.tag.filter(|tag| !tag.is_empty()).map(|tag| vec![tag]);
    let report = health()
        .await?
        .report(ReportScope {
            tags,
            ..ReportScope::default()
        })
        .await?;
    let fields: &[&str] = if AlertsConfig::current().route_details {
        &DETAILED_FIELDS
    } else {
        &PLAIN_FIELDS
    };
    let status = if report.is_healthy() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    Ok((status, Json(report.to_endpoint_value(fields))).into_response())
}
