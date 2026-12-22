use serde_json::{Value, json};

use crate::harness::{Inspection, Limit, Report, Server, inspection::reset};

pub(super) enum Page {
    Ready(Report),
    More(Pages, String),
    Repeated,
}

#[derive(Default)]
pub(super) struct Pages {
    servers: Vec<Server>,
    cursors: std::collections::HashSet<String>,
}

impl Pages {
    pub fn read(mut self, topic: Inspection, result: &Value) -> Page {
        let data = report(topic, result);
        let Report::Servers(servers) = data else { return Page::Ready(data) };
        self.servers.extend(servers);
        if let Some(cursor) = result["nextCursor"].as_str().filter(|s| !s.is_empty()) {
            if !self.cursors.insert(cursor.to_owned()) {
                return Page::Repeated;
            }
            return Page::More(self, cursor.to_owned());
        }
        Page::Ready(Report::Servers(self.servers))
    }
}

pub(super) fn request(topic: Inspection, thread: &str, cwd: &str, cursor: Option<&str>) -> (&'static str, Value) {
    match topic {
        Inspection::Usage => ("account/rateLimits/read", json!({})),
        Inspection::Skills => ("skills/list", json!({"cwds":[cwd],"forceReload":true})),
        Inspection::Servers => {
            ("mcpServerStatus/list", json!({"threadId":thread,"detail":"toolsAndAuthOnly","cursor":cursor}))
        }
    }
}

fn report(topic: Inspection, result: &Value) -> Report {
    match topic {
        Inspection::Usage => {
            let mut limits = windows(&result["rateLimits"]);
            if let Some(by_id) = result["rateLimitsByLimitId"].as_object() {
                for next in by_id.values().flat_map(windows) {
                    if !limits.contains(&next) {
                        limits.push(next);
                    }
                }
            }
            Report::Usage(limits)
        }
        Inspection::Skills => {
            let mut names: Vec<_> = rows(&result["data"])
                .flat_map(|entry| rows(&entry["skills"]))
                .filter(|s| s["enabled"] != false)
                .filter_map(|s| s["name"].as_str())
                .map(str::to_owned)
                .collect();
            names.sort();
            names.dedup();
            Report::Skills(names)
        }
        Inspection::Servers => {
            let servers = rows(&result["data"])
                .filter_map(|s| {
                    let name = s["name"].as_str()?.to_owned();
                    let status = match s["runtimeStatus"]["status"].as_str().or(s["runtimeStatus"].as_str()) {
                        Some("authenticationRequired") => "Sign in with Codex",
                        Some("notStarted") => "Not started",
                        Some(value) => value,
                        None => match s["authStatus"].as_str() {
                            Some("notLoggedIn") => "Sign in with Codex",
                            Some("bearerToken" | "oAuth") => "Signed in",
                            _ => "Configured",
                        },
                    };
                    Some(Server { name, status: status.to_owned() })
                })
                .collect();
            Report::Servers(servers)
        }
    }
}

fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn windows(snapshot: &Value) -> Vec<Limit> {
    let name = snapshot["limitName"].as_str().or_else(|| snapshot["limitId"].as_str()).unwrap_or("Codex");
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|key| {
            let window = &snapshot[key];
            let percent = window["usedPercent"].as_u64()?;
            let length = match window["windowDurationMins"].as_u64().filter(|n| *n > 0) {
                Some(n) if n.is_multiple_of(1440) => length(n / 1440, "day"),
                Some(n) if n.is_multiple_of(60) => length(n / 60, "hour"),
                Some(n) => length(n, "minute"),
                None => key.to_owned(),
            };
            Some(Limit {
                label: format!("{name} · {length}"),
                percent: Some(percent),
                reset: reset(window["resetsAt"].as_i64()),
            })
        })
        .collect()
}

fn length(n: u64, unit: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {unit}{plural}")
}

pub(super) fn warning(snapshot: &Value) -> Option<String> {
    let reason = match snapshot["rateLimitReachedType"].as_str() {
        Some("workspace_owner_credits_depleted") => "Your workspace has run out of credits.",
        Some("workspace_member_credits_depleted") => "You’ve used your workspace credits.",
        Some("workspace_owner_usage_limit_reached") => "Your workspace has reached its usage limit.",
        Some("workspace_member_usage_limit_reached") => "You’ve reached your workspace usage limit.",
        _ if snapshot["spendControlReached"] == true => "Codex reached its spending limit.",
        Some("rate_limit_reached") => "Codex reached a usage limit.",
        _ => return None,
    };
    let mut lines = vec![reason.to_owned()];
    lines.extend(windows(snapshot).iter().map(Limit::describe));
    Some(lines.join("\n"))
}
