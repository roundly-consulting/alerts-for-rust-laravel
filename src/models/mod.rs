//! The package's tables.

mod alert;
mod alert_silence;
mod health_check;
mod health_check_run;

pub use alert::{Alert, AlertFactory, OPEN_SLOT};
pub use alert_silence::scopes as alert_silence_scopes;
pub use alert_silence::{AlertSilence, AlertSilenceFactory, GLOBAL_KEY};
pub use health_check::{HealthCheck, HealthCheckFactory};
pub(crate) use health_check::{days_ago, percentage, tag_list as health_check_tag_list};
pub use health_check_run::{HealthCheckRun, HealthCheckRunFactory};

use serde_json::{Map, Value};

/// A JSON column read as an object (PHP's `array` cast of an object).
pub(crate) fn object(value: Option<&Value>) -> Option<Map<String, Value>> {
    match value {
        Some(Value::Object(map)) => Some(map.clone()),
        // PHP decodes `[]` to an empty array, the same as `{}`.
        Some(Value::Array(items)) if items.is_empty() => Some(Map::new()),
        _ => None,
    }
}
