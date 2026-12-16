//! Health checks with alerts for Laravel Rust: scheduled and on-demand checks per owner, flap
//! gates, escalation, throttled notifications, silences, run history and a health endpoint.
//!
//! The public API comes in three layers that run the same code:
//!
//! - [`health()`]: the facade stand-in, resolving the [`HealthApi`] contract from the container
//!   (a test can swap in [`HealthFake`]), with [`OwnerHealth`] and [`Silences`] handles;
//! - [`HealthManager`]: the contract's implementation, for dependency injection;
//! - [`actions`]: the use cases themselves.
//!
//! Register [`AlertsServiceProvider`] with your checks and owners:
//!
//! ```ignore
//! Application::configure().with_providers(|providers| {
//!     providers.add(AlertsServiceProvider::new().check(DatabaseCheck::default()).owner::<Server>());
//! });
//! ```

pub mod actions;
mod check;
mod checks;
/// The `alerts:*` console commands.
pub mod commands;
pub mod config;
mod contract;
pub mod cron;
pub mod data;
pub mod enums;
pub mod error;
pub mod events;
mod fake;
mod handle;
pub mod http;
pub mod identity;
pub mod jobs;
mod keys;
mod manager;
pub mod models;
pub mod options;
mod owner;
mod php;
mod provider;
mod report;
mod result;
mod safe;
mod silences;
mod traits;

pub use check::{Check, CheckContext, CheckError, CheckExt, CheckTarget, Checks, InlineCheck, IntoCheckOutcome, Keyed};
pub use checks::{BuiltInCheckFailed, CacheCheck, DatabaseCheck, HttpPingCheck, QueueCheck, StorageCheck};
pub use config::AlertsConfig;
pub use contract::HealthApi;
pub use data::{ReconfigureHealthCheck, ReportScope, ScheduleHealthCheck};
pub use enums::{Frequency, Status};
#[doc(no_inline)]
pub use enums_for_rust_laravel::Helpers;
pub use error::AlertsError;
pub use fake::{FakeCall, HealthFake};
pub use handle::{OwnerHealth, PendingMonitor, Silences, escalation, health};
pub use keys::{OwnerId, owner_key_type};
pub use manager::HealthManager;
pub use models::{Alert, AlertSilence, HealthCheck, HealthCheckRun};
pub use owner::{AlertNotice, AlertOwner, HealthCheckFailedMail, Owners};
/// `#[async_trait]`, for implementing [`Check`] and [`AlertOwner`] on host types.
pub use package_toolkit_for_rust_laravel::async_trait;
/// The host-model soft-delete hook every [`AlertOwner`] implements (`impl SoftDeletable for Team {}`).
pub use package_toolkit_for_rust_laravel::database::SoftDeletable;
/// The owner reference the API takes, and the trait behind the enums' `label()` / `to_options()`,
/// so hosts add neither crate for them.
pub use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};
pub use provider::AlertsServiceProvider;
pub use report::{CheckStatus, HealthReport};
pub use result::{CheckResult, MAX_STORED_MESSAGE_LENGTH, TRACE_FRAMES};
pub use safe::CheckFailed;
pub use silences::SilenceSnapshot;
pub use traits::HasHealthChecks;

/// The translation namespace: `alerts::checks.database_ok`.
pub const NAMESPACE: &str = "alerts";

/// The current moment (the framework clock, so a test's travel applies).
pub(crate) fn now() -> laravel::time::Timestamp {
    laravel::now().timestamp()
}
