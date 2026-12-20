//! How a Claude Code turn ended, from its structured frames only, as T3 Code's
//! `terminalStatusFromResult` and `providerFailureFromResult` read them: a `rate_limit_event`
//! that blocks the account, the `error` a refused request's reply carries, a retry that waits
//! for a limit, and the result's `api_error_status`. A turn starts knowing none of them.

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde_json::Value;

use super::inspect::label;
use crate::harness::inspection::reset;
use crate::harness::{Cause, Ending, Failure, Limit};

#[derive(Default)]
pub(super) struct Seen {
    /// The windows that block the account, each with when it lifts, if Claude Code said.
    blocked: BTreeMap<String, Option<Timestamp>>,
    /// What the last refused request named: a limit or a rejected sign-in.
    refused: Option<Cause>,
    /// What its reply said, for a result that doesn't.
    text: Option<String>,
}

impl Seen {
    /// A `rate_limit_info`: a window that now blocks the account, or no longer does. Extra
    /// usage the account can spend doesn't block it.
    pub fn rate_limit(&mut self, info: &Value) {
        let window = window(info["rateLimitType"].as_str());
        let overage = matches!(info["overageStatus"].as_str(), Some("allowed" | "allowed_warning"))
            || info["isUsingOverage"] == true
            || info["overageInUse"] == true;
        match info["status"].as_str() {
            Some("rejected") if !overage => {
                self.blocked.insert(window, reset(info["resetsAt"].as_i64()));
            }
            Some(_) => {
                self.blocked.remove(&window);
            }
            None => {}
        }
    }

    /// A reply of the session's own agent. True when it stands for a refused request, whose
    /// words the result repeats.
    pub fn reply(&mut self, frame: &Value) -> bool {
        let cause = match frame["error"].as_str() {
            Some("rate_limit") => {
                // Claude Code throttles unchanged rate_limit_events, and repeats the state on each refusal.
                self.rate_limit(&frame["api_error_params"]["rate_limit_info"]);
                Cause::Limit { reset: None }
            }
            Some("authentication_failed") => Cause::SignIn,
            _ => {
                (self.refused, self.text) = (None, None);
                return false;
            }
        };
        let blocks = frame["message"]["content"].as_array().into_iter().flatten();
        let text: Vec<&str> = blocks.filter_map(|b| b["text"].as_str()).collect();
        self.refused = Some(cause);
        self.text = Some(text.join("\n")).filter(|t| !t.trim().is_empty());
        true
    }

    /// An `api_retry`, as a warning: a wait for a limit says which, and when it lifts.
    pub fn retry(&mut self, frame: &Value) -> String {
        let wait = &frame["usage_limit"];
        if !wait.is_object() {
            return "Claude Code is retrying a request.".to_owned();
        }
        let window = window(wait["rate_limit_type"].as_str());
        let limit = Limit { label: label(&window), percent: None, reset: reset(wait["resets_at"].as_i64()) };
        self.blocked.insert(window, limit.reset);
        format!("Claude usage limit reached · {}. Claude Code tries again then.", limit.describe())
    }

    /// The turn's end in its result: stopped, completed, or failed and why.
    pub fn ending(&self, result: &Value) -> Ending {
        let status = result["api_error_status"].as_u64();
        let failed = result["is_error"] == true || result["subtype"] != "success" || status == Some(429);
        if result["terminal_reason"].as_str().is_some_and(|r| r.starts_with("aborted")) {
            return Ending::Stopped;
        }
        if !failed {
            return Ending::Completed;
        }
        let errors: Vec<&str> = result["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let why = result["result"]
            .as_str()
            .filter(|r| !r.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| self.text.clone())
            .or_else(|| (!errors.is_empty()).then(|| errors.join("; ")))
            .unwrap_or_else(|| format!("Claude Code ended with {}", result["subtype"].as_str().unwrap_or("an error")));
        Ending::Failed(Failure::new(self.cause(result, status), &why))
    }

    fn cause(&self, result: &Value, status: Option<u64>) -> Cause {
        let resets: Option<Vec<Timestamp>> = self.blocked.values().copied().collect();
        let limit = Cause::Limit { reset: resets.and_then(|r| r.into_iter().max()) };
        // What the turn saw explains an API error that has no status of its own.
        let explains = matches!(result["terminal_reason"].as_str(), None | Some("api_error" | "blocking_limit"));
        match (status, self.refused) {
            (Some(429), _) => limit,
            (Some(401), _) => Cause::SignIn,
            (Some(_), _) => Cause::Other,
            (None, _) if !explains => Cause::Other,
            (None, Some(Cause::SignIn)) => Cause::SignIn,
            (None, Some(Cause::Limit { .. })) => limit,
            (None, _) if !self.blocked.is_empty() => limit,
            (None, _) => Cause::Other,
        }
    }
}

/// The window a frame names, or the whole account when it names none.
fn window(kind: Option<&str>) -> String {
    kind.unwrap_or("Account").to_owned()
}
