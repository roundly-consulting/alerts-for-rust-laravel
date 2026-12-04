//! The package's use cases. The manager calls them; call them directly when you need one
//! without the container.

mod build_health_report;
pub(crate) mod internal;
mod mute_alerts;
mod prune;
mod reconfigure_health_check;
mod run_due_health_checks;
pub(crate) mod run_health_check;
mod run_health_check_now;
mod schedule_health_check;
mod unmute_alerts;
mod unschedule_health_check;

pub(crate) use build_health_report::snapshot;
pub use build_health_report::{BATCH, BuildHealthReport};
pub use mute_alerts::MuteAlerts;
pub use prune::{PruneAlertSilences, PruneHealthCheckRuns};
pub use reconfigure_health_check::ReconfigureHealthCheck;
pub use run_due_health_checks::{LAST_TICK, RunDueHealthChecks};
pub use run_health_check::DEFAULT_CHANNELS;
pub use run_health_check_now::RunHealthCheckNow;
pub use schedule_health_check::ScheduleHealthCheck;
pub use unmute_alerts::UnmuteAlerts;
pub use unschedule_health_check::UnscheduleHealthCheck;
