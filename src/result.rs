//! The outcome of one check run (the PHP twin's `CheckResult`).

use std::error::Error as StdError;

use package_toolkit_for_rust_laravel::translation;
use serde_json::{Map, Value, json};

use crate::config::AlertsConfig;
use crate::enums::Status;
use crate::php;

/// Stack frames (here: error sources) kept when an error becomes a result.
pub const TRACE_FRAMES: usize = 15;

/// The longest message stored on a run or an alert, `...` included.
pub const MAX_STORED_MESSAGE_LENGTH: usize = 1000;

/// What a check found: a status, a message and free-form meta.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckResult {
    /// The status.
    pub status: Status,
    /// The message, in full.
    pub message: String,
    /// Free-form details.
    pub meta: Map<String, Value>,
    message_from_error: bool,
    sensitive_meta: Vec<String>,
}

impl Default for CheckResult {
    fn default() -> Self {
        Self::ok("")
    }
}

impl CheckResult {
    /// A result of `status`.
    #[must_use]
    pub fn new(status: Status, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            meta: Map::new(),
            message_from_error: false,
            sensitive_meta: Vec::new(),
        }
    }

    /// Healthy.
    #[must_use]
    pub fn ok(message: impl Into<String>) -> Self {
        Self::new(Status::Ok, message)
    }

    /// Degraded.
    #[must_use]
    pub fn warning(message: impl Into<String>) -> Self {
        Self::new(Status::Warning, message)
    }

    /// Broken.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(Status::Failed, message)
    }

    /// Not applicable this time.
    #[must_use]
    pub fn skipped(message: impl Into<String>) -> Self {
        Self::new(Status::Skipped, message)
    }

    /// Ok when `healthy`, failed otherwise (a closure check returning a bool).
    #[must_use]
    pub fn from_bool(healthy: bool) -> Self {
        if healthy { Self::ok("") } else { Self::failed("") }
    }

    /// The result with `meta` added (later keys win).
    #[must_use]
    pub fn with_meta(mut self, meta: impl IntoIterator<Item = (impl Into<String>, Value)>) -> Self {
        for (key, value) in meta {
            self.meta.insert(key.into(), value);
        }
        self
    }

    /// The result with one meta entry added.
    #[must_use]
    pub fn with(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.meta.insert(key.into(), value.into());
        self
    }

    /// The result with `keys` marked as error details: kept on the result, left out of what is
    /// stored unless `ALERTS_STORE_EXCEPTION_DETAILS` is on.
    #[must_use]
    pub fn with_sensitive_meta<'a>(mut self, keys: impl IntoIterator<Item = &'a str>) -> Self {
        for key in keys {
            if !self.sensitive_meta.iter().any(|known| known == key) {
                self.sensitive_meta.push(key.to_owned());
            }
        }
        self
    }

    /// A failed result describing `error` (PHP's `fromException`): meta `exception` (the error's
    /// type name, without its path), `exception_message` and `exception_trace` (the error's
    /// source chain, at most [`TRACE_FRAMES`] lines). The stored message names only the type,
    /// unless `ALERTS_STORE_EXCEPTION_DETAILS` is on; `message` replaces the error's own.
    #[must_use]
    pub fn from_error(error: &(dyn StdError + 'static), kind: &str, message: Option<&str>) -> Self {
        let mut trace = Vec::new();
        let mut source = error.source();
        while let Some(cause) = source {
            if trace.len() == TRACE_FRAMES {
                break;
            }
            trace.push(Value::String(cause.to_string()));
            source = cause.source();
        }
        let own = error.to_string();
        let mut result = Self::failed(message.map_or_else(|| own.clone(), str::to_owned));
        result.meta.insert("exception".to_owned(), json!(kind));
        result.meta.insert("exception_message".to_owned(), json!(own));
        result.meta.insert("exception_trace".to_owned(), Value::Array(trace));
        result.message_from_error = message.is_none();
        result.sensitive_meta = vec!["exception_message".to_owned(), "exception_trace".to_owned()];
        result
    }

    /// True for a healthy (`ok`) result only.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.status == Status::Ok
    }

    /// The message as stored on a run and an alert, and mailed: `None` when empty, otherwise at
    /// most [`MAX_STORED_MESSAGE_LENGTH`] columns. An error's own text (which can carry hosts,
    /// SQL and credentials) becomes a line naming the error's type, unless
    /// `ALERTS_STORE_EXCEPTION_DETAILS` is on.
    #[must_use]
    pub fn stored_message(&self) -> Option<String> {
        let mut message = self.message.clone();
        if self.message_from_error && !stores_details() {
            let kind = match self.meta.get("exception") {
                Some(Value::String(kind)) => basename(kind).to_owned(),
                _ => "Throwable".to_owned(),
            };
            message = translation::trans_with("alerts::checks.check_errored", &[("exception", &kind)]);
        }
        if message.is_empty() {
            return None;
        }
        Some(php::limit(&message, MAX_STORED_MESSAGE_LENGTH - 3))
    }

    /// The meta as stored on a run and an alert: without the error's message and sources (and a
    /// built-in check's caught `error`) unless `ALERTS_STORE_EXCEPTION_DETAILS` is on.
    #[must_use]
    pub fn stored_meta(&self) -> Map<String, Value> {
        if self.sensitive_meta.is_empty() || stores_details() {
            return self.meta.clone();
        }
        self.meta
            .iter()
            .filter(|(key, _)| !self.sensitive_meta.contains(key))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }
}

fn stores_details() -> bool {
    laravel::config().section::<AlertsConfig>().store_exception_details
}

/// `class_basename` (the toolkit's) after any Rust path: the part after the last `\`, `/` or `::`.
pub(crate) fn basename(kind: &str) -> &str {
    let kind = kind.rsplit("::").next().unwrap_or(kind);
    package_toolkit_for_rust_laravel::reference::class_basename(kind)
}

/// The short type name of `T` (`std::io::Error` reads `Error`).
pub(crate) fn type_name_of<T: ?Sized>() -> &'static str {
    let full = std::any::type_name::<T>();
    let head = full.split('<').next().unwrap_or(full);
    head.rsplit("::").next().unwrap_or(head)
}
