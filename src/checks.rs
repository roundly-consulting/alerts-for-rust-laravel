//! The built-in checks (the PHP twin's `Checks\*`): database, cache, queue, storage and an
//! HTTP ping. Each reports a caught error to the host's handler and keeps its text out of what
//! is stored (meta `error`, see [`CheckResult::with_sensitive_meta`]).

use std::time::Instant;

use laravel::time::ToSpan;
use package_toolkit_for_rust_laravel::async_trait;
use package_toolkit_for_rust_laravel::translation::trans_with;

use crate::check::{Check, CheckContext, CheckError};
use crate::result::CheckResult;

fn failure(message: String, key: &str, value: &str, error: &dyn std::fmt::Display) -> CheckResult {
    CheckResult::failed(message)
        .with(key, value)
        .with("error", error.to_string())
        .with_sensitive_meta(["error"])
}

/// A caught error, reported to the host's handler as the PHP checks' `SafeCheck::report()`.
#[derive(Debug, thiserror::Error)]
#[error("{check}: {message}")]
pub struct BuiltInCheckFailed {
    /// The check key.
    pub check: &'static str,
    /// The error's text.
    pub message: String,
}

fn report(check: &'static str, error: &dyn std::fmt::Display) {
    laravel::report(BuiltInCheckFailed {
        check,
        message: error.to_string(),
    });
}

/// Pings a database connection (the default one unless named).
#[derive(Debug, Clone, Default)]
pub struct DatabaseCheck {
    connection: Option<String>,
}

impl DatabaseCheck {
    /// The check of `connection` (the default when `None`).
    pub fn new(connection: Option<&str>) -> Self {
        Self {
            connection: connection.map(str::to_owned),
        }
    }

    /// Checks `connection`.
    #[must_use]
    pub fn connection(mut self, connection: &str) -> Self {
        self.connection = Some(connection.to_owned());
        self
    }
}

#[async_trait]
impl Check for DatabaseCheck {
    async fn check(&self, _: &CheckContext) -> Result<CheckResult, CheckError> {
        let name = self
            .connection
            .clone()
            .unwrap_or_else(|| laravel::db::manager().default_connection_name());
        let ping = async { laravel::db::connection(&name)?.query("select 1").statement().await };
        if let Err(error) = ping.await {
            report("database_check", &error);
            return Ok(failure(
                trans_with("alerts::checks.database_unreachable", &[("connection", &name)]),
                "connection",
                &name,
                &error,
            ));
        }
        Ok(CheckResult::ok(trans_with(
            "alerts::checks.database_reachable",
            &[("connection", &name)],
        ))
        .with("connection", name))
    }
}

/// Writes, reads and forgets a value in a cache store (the default one unless named).
#[derive(Debug, Clone, Default)]
pub struct CacheCheck {
    store: Option<String>,
}

impl CacheCheck {
    /// The check of `store` (the default when `None`).
    pub fn new(store: Option<&str>) -> Self {
        Self {
            store: store.map(str::to_owned),
        }
    }

    /// Checks `store`.
    #[must_use]
    pub fn store(mut self, store: &str) -> Self {
        self.store = Some(store.to_owned());
        self
    }
}

#[async_trait]
impl Check for CacheCheck {
    async fn check(&self, _: &CheckContext) -> Result<CheckResult, CheckError> {
        let store = self
            .store
            .clone()
            .unwrap_or_else(|| laravel::cache::manager().default_store_name().to_owned());
        let sentinel = laravel::str::uuid().to_string();
        // A key of its own per run: two runs overlapping on one shared store must never read
        // each other's value.
        let key = format!("alerts:cache-check:{sentinel}");
        let round_trip = async {
            let cache = laravel::cache::store(&store)?;
            cache.put(&key, &sentinel, 10.seconds()).await?;
            let read: Option<String> = cache.get(&key).await?;
            cache.forget(&key).await?;
            Ok::<_, laravel::Error>(read)
        };
        let read = match round_trip.await {
            Ok(read) => read,
            Err(error) => {
                report("cache_check", &error);
                return Ok(failure(
                    trans_with("alerts::checks.cache_unreachable", &[("store", &store)]),
                    "store",
                    &store,
                    &error,
                ));
            }
        };
        if read.as_deref() != Some(sentinel.as_str()) {
            return Ok(
                CheckResult::failed(trans_with("alerts::checks.cache_mismatch", &[("store", &store)]))
                    .with("store", store),
            );
        }
        Ok(CheckResult::ok(trans_with("alerts::checks.cache_ok", &[("store", &store)])).with("store", store))
    }
}

/// Reads a queue's size (the default connection unless named), warning above `max_size`.
#[derive(Debug, Clone, Default)]
pub struct QueueCheck {
    connection: Option<String>,
    queue: Option<String>,
    max_size: Option<u64>,
}

impl QueueCheck {
    /// The check of `connection` (the default when `None`).
    pub fn new(connection: Option<&str>) -> Self {
        Self {
            connection: connection.map(str::to_owned),
            ..Self::default()
        }
    }

    /// Checks `connection`.
    #[must_use]
    pub fn connection(mut self, connection: &str) -> Self {
        self.connection = Some(connection.to_owned());
        self
    }

    /// Checks `queue` (the connection's default queue when unset).
    #[must_use]
    pub fn on_queue(mut self, queue: &str) -> Self {
        self.queue = Some(queue.to_owned());
        self
    }

    /// Warns when more than `max_size` jobs wait.
    #[must_use]
    pub fn max_size(mut self, max_size: u64) -> Self {
        self.max_size = Some(max_size);
        self
    }
}

/// The queue a connection's jobs join when none is named (`default` for an unknown connection).
fn default_queue(connection: &str) -> String {
    laravel::config()
        .section::<laravel::config::queue::Queue>()
        .connections
        .get(connection)
        .map_or("default", laravel::config::queue::ConnectionConfig::queue)
        .to_owned()
}

#[async_trait]
impl Check for QueueCheck {
    async fn check(&self, _: &CheckContext) -> Result<CheckResult, CheckError> {
        let manager = laravel::queue::manager();
        let connection = self
            .connection
            .clone()
            .unwrap_or_else(|| manager.default_connection().to_owned());
        // As PHP's `Queue::connection($c)->size(null)`: the connection's own default queue.
        let queue = self.queue.clone().unwrap_or_else(|| default_queue(&connection));
        let size = match manager.sizes(&connection, &queue).await {
            Ok(sizes) => sizes.map_or_default(|sizes| sizes.total()),
            Err(error) => {
                report("queue_check", &error);
                return Ok(failure(
                    trans_with("alerts::checks.queue_unreachable", &[("connection", &connection)]),
                    "connection",
                    &connection,
                    &error,
                ));
            }
        };
        let replace = [("connection", connection.as_str()), ("size", &size.to_string())];
        if let Some(max_size) = self.max_size
            && size > max_size
        {
            return Ok(
                CheckResult::warning(trans_with("alerts::checks.queue_backlog", &replace))
                    .with("connection", connection.clone())
                    .with("size", size)
                    .with("max_size", max_size),
            );
        }
        Ok(CheckResult::ok(trans_with("alerts::checks.queue_ok", &replace))
            .with("connection", connection.clone())
            .with("size", size))
    }
}

/// Reads a local disk's free space (the default disk unless named): failed below
/// `minimum_bytes` (1 GB), warning below `warn_bytes` (twice the minimum).
#[derive(Debug, Clone)]
pub struct StorageCheck {
    disk: Option<String>,
    minimum_bytes: u64,
    warn_bytes: Option<u64>,
}

impl Default for StorageCheck {
    fn default() -> Self {
        Self {
            disk: None,
            minimum_bytes: 1_073_741_824,
            warn_bytes: None,
        }
    }
}

impl StorageCheck {
    /// The check of `disk` (the default when `None`).
    pub fn new(disk: Option<&str>) -> Self {
        Self {
            disk: disk.map(str::to_owned),
            ..Self::default()
        }
    }

    /// Checks `disk`.
    #[must_use]
    pub fn disk(mut self, disk: &str) -> Self {
        self.disk = Some(disk.to_owned());
        self
    }

    /// Fails below `bytes`.
    #[must_use]
    pub fn minimum_bytes(mut self, bytes: u64) -> Self {
        self.minimum_bytes = bytes;
        self
    }

    /// Warns below `bytes`.
    #[must_use]
    pub fn warn_bytes(mut self, bytes: u64) -> Self {
        self.warn_bytes = Some(bytes);
        self
    }
}

#[async_trait]
impl Check for StorageCheck {
    async fn check(&self, _: &CheckContext) -> Result<CheckResult, CheckError> {
        use laravel::config::filesystems::{DiskConfig, Filesystems};

        let filesystems = laravel::config().section::<Filesystems>().clone();
        let disk = self.disk.clone().unwrap_or_else(|| filesystems.default.clone());
        let unreadable = || {
            CheckResult::failed(trans_with("alerts::checks.storage_unreadable", &[("disk", &disk)]))
                .with("disk", disk.clone())
        };
        // Only a local disk has a free space to read (S3 and the like have none).
        let Some(DiskConfig::Local(local)) = filesystems.disks.get(&disk) else {
            return Ok(unreadable());
        };
        // A relative root sits under the application's base path, as the framework's storage
        // resolves it (never the process's working directory).
        let root = laravel::config()
            .section::<laravel::config::app::App>()
            .base_path
            .join(&local.root);
        let free = match free_space(&root) {
            Ok(Some(free)) => free,
            Ok(None) => return Ok(unreadable()),
            Err(error) => {
                report("storage_check", &error);
                return Ok(unreadable()
                    .with("error", error.to_string())
                    .with_sensitive_meta(["error"]));
            }
        };
        let result = if free < self.minimum_bytes {
            CheckResult::failed(trans_with("alerts::checks.storage_low", &[("disk", &disk)]))
        } else if free < self.warn_bytes.unwrap_or(self.minimum_bytes.saturating_mul(2)) {
            CheckResult::warning(trans_with("alerts::checks.storage_warning", &[("disk", &disk)]))
        } else {
            CheckResult::ok(trans_with("alerts::checks.storage_ok", &[("disk", &disk)]))
        };
        Ok(result
            .with("disk", disk.clone())
            .with("free_bytes", free)
            .with("minimum_bytes", self.minimum_bytes))
    }
}

/// The free bytes of the file system holding `root` (PHP's `disk_free_space`: blocks available
/// to an unprivileged user). One quick syscall, so it runs inline.
#[cfg(unix)]
fn free_space(root: &std::path::Path) -> std::io::Result<Option<u64>> {
    let stats = rustix::fs::statvfs(root)?;
    Ok(Some(stats.f_bavail.saturating_mul(stats.f_frsize)))
}

/// No portable free-space read off Unix: the disk reads as unreadable.
#[cfg(not(unix))]
fn free_space(_: &std::path::Path) -> std::io::Result<Option<u64>> {
    Ok(None)
}

/// Requests a URL: failed on another status than the expected one (200), warning when slower
/// than a threshold. The URL is host code, so it doesn't go through an SSRF guard.
#[derive(Debug, Clone)]
pub struct HttpPingCheck {
    url: String,
    timeout: u32,
    expected_status: u16,
    slow_threshold_ms: Option<u64>,
}

impl HttpPingCheck {
    /// The check of `url` (5 second timeout, expects 200).
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            timeout: 5,
            expected_status: 200,
            slow_threshold_ms: None,
        }
    }

    /// The request timeout, in seconds.
    #[must_use]
    pub fn timeout(mut self, seconds: u32) -> Self {
        self.timeout = seconds;
        self
    }

    /// The status that counts as healthy.
    #[must_use]
    pub fn expect_status(mut self, status: u16) -> Self {
        self.expected_status = status;
        self
    }

    /// Warns when the response takes longer than `milliseconds`.
    #[must_use]
    pub fn slower_than(mut self, milliseconds: u64) -> Self {
        self.slow_threshold_ms = Some(milliseconds);
        self
    }
}

#[async_trait]
impl Check for HttpPingCheck {
    async fn check(&self, _: &CheckContext) -> Result<CheckResult, CheckError> {
        let url = self.url.as_str();
        let started = Instant::now();
        let response = match laravel::http::client::get(url)
            .timeout(i64::from(self.timeout).seconds())
            .await
        {
            Ok(response) => response,
            Err(error) => {
                report("http_ping_check", &error);
                return Ok(failure(
                    trans_with("alerts::checks.http_unreachable", &[("url", url)]),
                    "url",
                    url,
                    &error,
                ));
            }
        };
        let elapsed = u64::try_from((started.elapsed().as_micros() + 500) / 1000).unwrap_or(u64::MAX);
        let status = response.status().as_u16();
        let meta = |result: CheckResult| {
            result
                .with("url", url)
                .with("status", status)
                .with("latency_ms", elapsed)
        };
        if status != self.expected_status {
            return Ok(meta(CheckResult::failed(trans_with(
                "alerts::checks.http_bad_status",
                &[("url", url), ("status", &status.to_string())],
            ))));
        }
        if let Some(threshold) = self.slow_threshold_ms
            && elapsed > threshold
        {
            return Ok(meta(CheckResult::warning(trans_with(
                "alerts::checks.http_slow",
                &[("url", url), ("latency", &elapsed.to_string())],
            ))));
        }
        Ok(meta(CheckResult::ok(trans_with(
            "alerts::checks.http_ok",
            &[("url", url)],
        ))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keys_are_the_snake_cased_type_names() {
        assert_eq!(DatabaseCheck::default().key(), "database_check");
        assert_eq!(HttpPingCheck::new("https://example.com").key(), "http_ping_check");
        assert_eq!(StorageCheck::default().name(), "Storage Check");
    }
}
