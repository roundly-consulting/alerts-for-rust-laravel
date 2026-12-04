//! What a health check is: the [`Check`] trait, the context a run passes it, the key adapter
//! and the closure-based [`InlineCheck`].

use std::fmt;
use std::future::Future;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use package_toolkit_for_rust_laravel::async_trait;

use crate::data::ScheduleHealthCheck;
use crate::error::AlertsError;
use crate::models::HealthCheck;
use crate::options::{Escalation, validate_escalation};
use crate::result::{CheckResult, type_name_of};

/// An error a check returns: it becomes a failed result naming it, and is reported.
pub type CheckError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// What a run hands a check.
#[derive(Debug, Clone, Default)]
pub struct CheckContext {
    /// The row being run, or `None` for a probe without one (`alerts:check` without
    /// `--notifiable`).
    pub row: Option<HealthCheck>,
}

/// A health check: a key, a name and one async [`check`](Check::check).
///
/// ```ignore
/// struct DiskQuota;
///
/// #[async_trait]
/// impl Check for DiskQuota {
///     async fn check(&self, context: &CheckContext) -> Result<CheckResult, CheckError> {
///         Ok(CheckResult::ok("Plenty of room"))
///     }
/// }
/// ```
#[async_trait]
pub trait Check: Send + Sync + 'static {
    /// The registry key: the type name in snake case by default (`DiskQuota` is `disk_quota`).
    fn key(&self) -> String {
        snake(type_name_of::<Self>())
    }

    /// The display name: the key's headline by default.
    fn name(&self) -> String {
        enums_for_rust_laravel::headline(&self.key())
    }

    /// A sentence describing it.
    fn description(&self) -> String {
        format!("Perform {} and trigger notification when necessary.", self.name())
    }

    /// Tags every schedule of it carries, merged with each row's own.
    fn tags(&self) -> Vec<String> {
        Vec::new()
    }

    /// The identity of a schedule: `None` (the default) schedules a new row every time; a list of
    /// meta keys keeps one live schedule per owner, check and value of those keys (`[]` is one
    /// per owner and check). The values must be scalars or null.
    fn unique_by(&self) -> Option<Vec<String>> {
        None
    }

    /// The frequencies a UI may offer, as cron expression and label.
    fn frequencies(&self) -> Vec<(String, String)> {
        [
            ("* * * * *", "Every Minute"),
            ("*/5 * * * *", "Every 5 Minutes"),
            ("*/10 * * * *", "Every 10 Minutes"),
            ("@hourly", "Every Hour"),
            ("@daily", "Every Day"),
            ("@weekly", "Every Week"),
            ("@monthly", "Every Month"),
            ("@yearly", "Every Year"),
        ]
        .into_iter()
        .map(|(cron, label)| (cron.to_owned(), label.to_owned()))
        .collect()
    }

    /// The settings a new monitor of this check starts from, and that its on-demand row
    /// follows. `None` (the default) starts from [`ScheduleHealthCheck::new`].
    fn schedule_defaults(&self) -> Option<ScheduleHealthCheck> {
        None
    }

    /// Runs the check. An error becomes a failed result naming it, and is reported.
    async fn check(&self, context: &CheckContext) -> Result<CheckResult, CheckError>;
}

/// Adapters for any check.
pub trait CheckExt: Check + Sized {
    /// Registers the check under its own `key` (PHP's `as()`), so one check type can be
    /// registered several times with different settings. The name follows the key.
    fn keyed(self, key: impl Into<String>) -> Keyed<Self> {
        Keyed {
            key: key.into(),
            check: self,
        }
    }
}

impl<C: Check> CheckExt for C {}

/// A check under a key of its own (see [`CheckExt::keyed`]).
#[derive(Debug, Clone)]
pub struct Keyed<C> {
    key: String,
    check: C,
}

#[async_trait]
impl<C: Check> Check for Keyed<C> {
    fn key(&self) -> String {
        self.key.clone()
    }

    fn tags(&self) -> Vec<String> {
        self.check.tags()
    }

    fn unique_by(&self) -> Option<Vec<String>> {
        self.check.unique_by()
    }

    fn frequencies(&self) -> Vec<(String, String)> {
        self.check.frequencies()
    }

    fn schedule_defaults(&self) -> Option<ScheduleHealthCheck> {
        self.check
            .schedule_defaults()
            .map(|defaults| defaults.check_key(self.key.clone()))
    }

    async fn check(&self, context: &CheckContext) -> Result<CheckResult, CheckError> {
        self.check.check(context).await
    }
}

/// What an inline check's closure may return.
pub trait IntoCheckOutcome {
    /// The outcome.
    fn into_outcome(self) -> Result<CheckResult, CheckError>;
}

impl IntoCheckOutcome for CheckResult {
    fn into_outcome(self) -> Result<CheckResult, CheckError> {
        Ok(self)
    }
}

impl IntoCheckOutcome for bool {
    fn into_outcome(self) -> Result<CheckResult, CheckError> {
        Ok(CheckResult::from_bool(self))
    }
}

impl<T: IntoCheckOutcome, E: Into<CheckError>> IntoCheckOutcome for Result<T, E> {
    fn into_outcome(self) -> Result<CheckResult, CheckError> {
        self.map_err(Into::into).and_then(IntoCheckOutcome::into_outcome)
    }
}

type Callback = Arc<dyn Fn(CheckContext) -> BoxFuture<'static, Result<CheckResult, CheckError>> + Send + Sync>;

/// A check defined by a closure (PHP's `Health::define()`), with the settings its monitors start
/// from. Configure it, then register it.
///
/// ```ignore
/// let disk = InlineCheck::new("disk", |_| async { free_space().await > 1_000_000 })
///     .name("Disk space")
///     .fail_after(3)
///     .tags(["infra"]);
/// health().await?.register(Arc::new(disk))?;
/// ```
#[derive(Clone)]
pub struct InlineCheck {
    key: String,
    callback: Callback,
    name: Option<String>,
    description: Option<String>,
    unique_by: Option<Vec<String>>,
    tags: Vec<String>,
    defaults: ScheduleHealthCheck,
}

impl fmt::Debug for InlineCheck {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InlineCheck")
            .field("key", &self.key)
            .field("name", &self.name)
            .field("tags", &self.tags)
            .field("defaults", &self.defaults)
            .finish_non_exhaustive()
    }
}

impl InlineCheck {
    /// A check under `key` that runs `callback`; it may return a [`CheckResult`], a `bool`, or a
    /// `Result` of either.
    pub fn new<F, Fut>(key: impl Into<String>, callback: F) -> Self
    where
        F: Fn(CheckContext) -> Fut + Send + Sync + 'static,
        Fut: Future + Send + 'static,
        Fut::Output: IntoCheckOutcome,
    {
        let key = key.into();
        Self {
            defaults: ScheduleHealthCheck::new(key.clone()),
            key,
            callback: Arc::new(move |context| {
                let future = callback(context);
                Box::pin(async move { future.await.into_outcome() })
            }),
            name: None,
            description: None,
            unique_by: None,
            tags: Vec::new(),
        }
    }

    /// The display name (`Closure Check` when unset, as in PHP).
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// The description.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Notifications per recipient within `decay_minutes`.
    #[must_use]
    pub fn throttle(mut self, max_attempts: i64, decay_minutes: i64) -> Self {
        self.defaults = self.defaults.throttle(max_attempts, decay_minutes);
        self
    }

    /// Consecutive failures before an alert opens.
    #[must_use]
    pub fn fail_after(mut self, consecutive_failures: i64) -> Self {
        self.defaults = self.defaults.fail_after(consecutive_failures.max(1));
        self
    }

    /// Consecutive successes before an alert recovers.
    #[must_use]
    pub fn recover_after(mut self, consecutive_successes: i64) -> Self {
        self.defaults = self.defaults.recover_after(consecutive_successes.max(1));
        self
    }

    /// The run's timeout, in seconds.
    #[must_use]
    pub fn timeout(mut self, seconds: i64) -> Self {
        self.defaults = self.defaults.timeout(seconds);
        self
    }

    /// The check's own tags (duplicates dropped).
    #[must_use]
    pub fn tags<T: Into<String>>(mut self, tags: impl IntoIterator<Item = T>) -> Self {
        self.tags = unique(tags.into_iter().map(Into::into));
        self
    }

    /// The notification channels, for every level or for one escalation `level`.
    #[must_use]
    pub fn notify_via<T: Into<String>>(mut self, channels: impl IntoIterator<Item = T>, level: Option<i64>) -> Self {
        self.defaults = self.defaults.notify_via(channels, level);
        self
    }

    /// The escalation policy (failure threshold => recipient group); thresholds below 1 are
    /// refused when the check is registered.
    #[must_use]
    pub fn escalate(mut self, policy: Escalation) -> Self {
        self.defaults = self.defaults.escalate(policy);
        self
    }

    /// The identity of a schedule (see [`Check::unique_by`]).
    #[must_use]
    pub fn unique_by<T: Into<String>>(mut self, meta_keys: Option<impl IntoIterator<Item = T>>) -> Self {
        self.unique_by = meta_keys.map(|keys| unique(keys.into_iter().map(Into::into)));
        self
    }

    /// Refuses an escalation policy that can never be reached.
    ///
    /// # Errors
    ///
    /// [`AlertsError::InvalidEscalationThreshold`].
    pub fn validate(&self) -> Result<(), AlertsError> {
        validate_escalation(&self.defaults.escalation)
    }
}

#[async_trait]
impl Check for InlineCheck {
    fn key(&self) -> String {
        self.key.clone()
    }

    fn name(&self) -> String {
        self.name.clone().unwrap_or_else(|| "Closure Check".to_owned())
    }

    fn description(&self) -> String {
        self.description
            .clone()
            .unwrap_or_else(|| format!("Perform {} and trigger notification when necessary.", self.name()))
    }

    fn tags(&self) -> Vec<String> {
        self.tags.clone()
    }

    fn unique_by(&self) -> Option<Vec<String>> {
        self.unique_by.clone()
    }

    fn schedule_defaults(&self) -> Option<ScheduleHealthCheck> {
        Some(self.defaults.clone())
    }

    async fn check(&self, context: &CheckContext) -> Result<CheckResult, CheckError> {
        (self.callback)(context.clone()).await
    }
}

/// `array_values(array_unique($items))`.
pub(crate) fn unique(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for item in items {
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    seen
}

/// Laravel's `Str::snake()`.
pub(crate) fn snake(value: &str) -> String {
    if value.chars().all(char::is_lowercase) {
        return value.to_owned();
    }
    let compact: String = value.split_whitespace().map(ucfirst).collect();
    let characters: Vec<char> = compact.chars().collect();
    let mut snake = String::new();
    for (index, character) in characters.iter().enumerate() {
        snake.push(*character);
        if characters.get(index + 1).is_some_and(|next| next.is_uppercase()) {
            snake.push('_');
        }
    }
    snake.to_lowercase()
}

fn ucfirst(word: &str) -> String {
    let mut characters = word.chars();
    characters
        .next()
        .map_or_default(|first| first.to_uppercase().chain(characters).collect())
}

/// The check registry: every check by key, in registration order.
#[derive(Default)]
pub struct Checks {
    checks: std::sync::RwLock<Vec<Arc<dyn Check>>>,
}

impl fmt::Debug for Checks {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Checks").field("keys", &self.keys()).finish()
    }
}

impl Checks {
    /// Registers `check` under its key, replacing (in place) one registered under the same key.
    ///
    /// # Errors
    ///
    /// When its default escalation policy is invalid.
    pub fn register(&self, check: Arc<dyn Check>) -> Result<(), AlertsError> {
        if let Some(defaults) = check.schedule_defaults() {
            validate_escalation(&defaults.escalation)?;
        }
        let key = check.key();
        if let Ok(mut checks) = self.checks.write() {
            match checks.iter().position(|registered| registered.key() == key) {
                Some(index) => {
                    if let Some(slot) = checks.get_mut(index) {
                        *slot = check;
                    }
                }
                None => checks.push(check),
            }
        }
        Ok(())
    }

    /// The check registered under `key`.
    pub fn find(&self, key: &str) -> Option<Arc<dyn Check>> {
        self.all().into_iter().find(|check| check.key() == key)
    }

    /// Every registered check.
    pub fn all(&self) -> Vec<Arc<dyn Check>> {
        self.checks.read().map_or_default(|checks| checks.clone())
    }

    /// Every registered key.
    pub fn keys(&self) -> Vec<String> {
        self.all().iter().map(|check| check.key()).collect()
    }
}

/// What to run: a registered key, a check instance, or a stored row.
#[derive(Clone)]
pub enum CheckTarget {
    /// The check registered under this key.
    Key(String),
    /// This check, as given.
    Check(Arc<dyn Check>),
    /// This stored row.
    Row(Box<HealthCheck>),
}

impl fmt::Debug for CheckTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(key) => formatter.debug_tuple("Key").field(key).finish(),
            Self::Check(check) => formatter.debug_tuple("Check").field(&check.key()).finish(),
            Self::Row(row) => formatter.debug_tuple("Row").field(&row.id).finish(),
        }
    }
}

impl From<&str> for CheckTarget {
    fn from(key: &str) -> Self {
        Self::Key(key.to_owned())
    }
}

impl From<String> for CheckTarget {
    fn from(key: String) -> Self {
        Self::Key(key)
    }
}

impl From<Arc<dyn Check>> for CheckTarget {
    fn from(check: Arc<dyn Check>) -> Self {
        Self::Check(check)
    }
}

impl From<HealthCheck> for CheckTarget {
    fn from(row: HealthCheck) -> Self {
        Self::Row(Box::new(row))
    }
}

impl From<&HealthCheck> for CheckTarget {
    fn from(row: &HealthCheck) -> Self {
        Self::Row(Box::new(row.clone()))
    }
}
