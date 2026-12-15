//! Runs a check under its timeout and turns every failure into a result (the PHP twin's
//! `SafeCheck` and `Timeout`).

use std::any::Any;
use std::panic::AssertUnwindSafe;
use std::time::{Duration, Instant};

use futures_util::FutureExt;
use serde_json::json;

use crate::check::{Check, CheckContext, CheckError};
use crate::error::AlertsError;
use crate::result::CheckResult;

/// An error a check returned, as reported to the host's error handler.
#[derive(Debug, thiserror::Error)]
#[error("Health check [{key}] failed: {message}")]
pub struct CheckFailed {
    /// The check key.
    pub key: String,
    /// What it failed with.
    pub message: String,
}

/// Runs `check`, aborting it at its next await point once `timeout` seconds have passed (none,
/// or 0 and below, waits for it). A returned error or a panic becomes a failed result and is
/// reported; a timeout becomes a failed result naming it. Returns the result and how long the
/// run took, in milliseconds.
pub(crate) async fn run(
    check: &dyn Check,
    context: &CheckContext,
    timeout: Option<i64>,
    key: &str,
) -> (CheckResult, i64) {
    let started = Instant::now();
    let result = outcome(check, context, timeout, key).await;
    let elapsed = i64::try_from(started.elapsed().as_micros()).unwrap_or(i64::MAX);
    // Rounded to the nearest millisecond, as PHP's `round(ns / 1e6)`.
    (result, (elapsed + 500) / 1000)
}

async fn outcome(check: &dyn Check, context: &CheckContext, timeout: Option<i64>, key: &str) -> CheckResult {
    let future = AssertUnwindSafe(check.check(context)).catch_unwind();
    let caught = match timeout
        .and_then(|seconds| u64::try_from(seconds).ok())
        .filter(|seconds| *seconds > 0)
    {
        Some(seconds) => match tokio::time::timeout(Duration::from_secs(seconds), future).await {
            Ok(caught) => caught,
            Err(_) => return timed_out(key, seconds),
        },
        None => future.await,
    };
    match caught {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => errored(key, &error),
        Err(panic) => panicked(key, panic.as_ref()),
    }
}

fn timed_out(key: &str, seconds: u64) -> CheckResult {
    let error = AlertsError::CheckTimedOut {
        key: key.to_owned(),
        seconds,
    };
    let message = error.to_string();
    CheckResult::from_error(&error, "CheckTimedOut", Some(&message)).with("timed_out_after", json!(seconds))
}

fn errored(key: &str, error: &CheckError) -> CheckResult {
    let result = CheckResult::from_error(error.as_ref(), &kind(error), None);
    laravel::report(CheckFailed {
        key: key.to_owned(),
        message: error.to_string(),
    });
    result
}

fn panicked(key: &str, panic: &(dyn Any + Send)) -> CheckResult {
    let message = panic
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "the check panicked".to_owned());
    let error = CheckFailed {
        key: key.to_owned(),
        message,
    };
    let result = CheckResult::from_error(&PanicMessage(error.message.clone()), "panic", None);
    laravel::report(error);
    result
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct PanicMessage(String);

/// The error's type or variant name: `Error` for `std::io::Error` (its `Debug` shows a variant
/// such as `Custom` or `Os`), else read off its `Debug` form when that starts with an identifier
/// followed by ` {`, `(` or nothing (`MyError { .. }` and `Timeout(..)` read `MyError` and
/// `Timeout`). Anything else, such as an error whose `Debug` is its message, reads `Error`, so no
/// word of the message is stored.
fn kind(error: &CheckError) -> String {
    if error.is::<std::io::Error>() {
        return "Error".to_owned();
    }
    let debug = format!("{error:?}");
    let name: String = debug
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    let rest = &debug[name.len()..];
    let shaped = rest.is_empty() || rest.starts_with(" {") || rest.starts_with('(');
    if name.is_empty() || !shaped || !name.starts_with(|first: char| first.is_uppercase()) {
        "Error".to_owned()
    } else {
        name
    }
}
