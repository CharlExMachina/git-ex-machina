//! Why a Codex turn failed, as T3 Code's `codexTerminalFailureClass` reads it: `codexErrorInfo`
//! names a limit or a rejected sign-in, and an HTTP status of 429 or 401 says the same. A
//! completion that names nothing takes the cause of the error Codex reported before it, when
//! both say the same thing. A limit lifts when the turn's last allowance said it does.

use jiff::Timestamp;
use serde_json::Value;

use crate::harness::{Cause, Failure};

/// A `TurnError`: what it says, and the cause it names, if any.
#[derive(Clone, Debug, Default)]
pub(super) struct Reported {
    /// The message, then `additionalDetails` when they add something.
    text: Option<String>,
    cause: Option<Cause>,
}

pub(super) fn reported(error: &Value) -> Reported {
    let said = |key: &str| error[key].as_str().map(str::trim).filter(|s| !s.is_empty());
    let text = match (said("message"), said("additionalDetails")) {
        (Some(message), Some(details)) if !message.contains(details) => Some(format!("{message}\n{details}")),
        (message, details) => message.or(details).map(str::to_owned),
    };
    Reported { text, cause: cause(&error["codexErrorInfo"]) }
}

/// `None` when Codex named no cause: no info, `other`, or retries run out with no status.
fn cause(info: &Value) -> Option<Cause> {
    let limit = Some(Cause::Limit { reset: None });
    match info {
        Value::String(code) => match code.as_str() {
            "usageLimitExceeded"
            | "rateLimitExceeded"
            | "apiKeySpendLimitExceeded"
            | "projectSpendLimitExceeded"
            | "organizationSpendLimitExceeded"
            | "gatewaySpendLimitExceeded" => limit,
            "unauthorized" => Some(Cause::SignIn),
            "other" => None,
            _ => Some(Cause::Other),
        },
        Value::Object(variant) => match variant.values().next().and_then(|v| v["httpStatusCode"].as_u64()) {
            Some(429) => limit,
            Some(401) => Some(Cause::SignIn),
            None if variant.contains_key("responseTooManyFailedAttempts") => None,
            _ => Some(Cause::Other),
        },
        _ => None,
    }
}

/// A thread or turn can be refused before Codex sends a turn notification.
pub(super) fn refused(error: &Value, message: &str) -> Failure {
    let reason = cause(&error["data"]["codexErrorInfo"]).unwrap_or(Cause::Other);
    Failure::new(reason, message)
}

/// The failure a turn ended with: its completion's error, or the last one Codex didn't retry.
pub(super) fn ending(done: Reported, told: Option<Reported>, reset: Option<Timestamp>) -> Failure {
    let told = told.unwrap_or_default();
    let agrees = done.text.is_none() || done.text == told.text;
    let cause = match done.cause.or(told.cause.filter(|_| agrees)) {
        Some(Cause::Limit { .. }) => Cause::Limit { reset },
        Some(cause) => cause,
        None => Cause::Other,
    };
    let text = done.text.or(told.text).unwrap_or_else(|| "Codex's turn failed".to_owned());
    Failure::new(cause, &text)
}

/// When an allowance's used-up windows have all lifted: the latest of their resets.
pub(super) fn reset(snapshot: &Value) -> Option<Timestamp> {
    let full = ["primary", "secondary"].map(|key| &snapshot[key]);
    let full = full.into_iter().filter(|w| w["usedPercent"].as_u64().is_some_and(|used| used >= 100));
    let resets: Option<Vec<i64>> = full.map(|w| w["resetsAt"].as_i64()).collect();
    resets?.into_iter().max().and_then(|s| Timestamp::from_second(s).ok())
}
