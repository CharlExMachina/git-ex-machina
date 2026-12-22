use serde_json::{Value, json};

use crate::harness::{Inspection, Limit, Report, Server, inspection::reset};

pub(super) fn request(topic: Inspection) -> Value {
    match topic {
        Inspection::Usage => json!({"subtype":"get_usage","skip_behaviors":true}),
        Inspection::Servers => json!({"subtype":"mcp_status"}),
        Inspection::Skills => json!({"subtype":"reload_skills"}),
    }
}

pub(super) fn report(topic: Inspection, reply: &Value) -> Report {
    match topic {
        Inspection::Usage => {
            let limits = reply["rate_limits"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(name, w)| {
                    let window = w.as_object()?;
                    if !window.contains_key("utilization") {
                        return None;
                    }
                    Some(Limit {
                        label: label(name),
                        percent: w["utilization"].as_u64(),
                        reset: w["resets_at"].as_str().and_then(|s| s.parse().ok()),
                    })
                })
                .collect();
            Report::Usage(limits)
        }
        Inspection::Skills => {
            let mut names: Vec<_> = reply["skills"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s["name"].as_str())
                .map(str::to_owned)
                .collect();
            names.sort();
            names.dedup();
            Report::Skills(names)
        }
        Inspection::Servers => {
            let servers = reply["mcpServers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    let name = s["name"].as_str()?.to_owned();
                    let status = match s["status"].as_str() {
                        Some("needs-auth") => "Sign in with Claude Code",
                        Some(other) => other,
                        None => "Configured",
                    };
                    Some(Server { name, status: status.to_owned() })
                })
                .collect();
            Report::Servers(servers)
        }
    }
}

pub(super) fn label(kind: &str) -> String {
    match kind {
        "five_hour" => "5 hours",
        "seven_day" => "7 days",
        "seven_day_opus" => "Opus · 7 days",
        "seven_day_sonnet" => "Sonnet · 7 days",
        "overage" => "Extra usage",
        _ => return kind.replace('_', " "),
    }
    .to_owned()
}

pub(super) fn warning(info: &Value) -> Option<String> {
    let issue = match info["status"].as_str()? {
        "rejected" => "Claude usage limit reached",
        "allowed_warning" => "Approaching the Claude usage limit",
        _ => return None,
    };
    let window = Limit {
        label: label(info["rateLimitType"].as_str().unwrap_or("Account")),
        percent: None,
        reset: reset(info["resetsAt"].as_i64()),
    };
    let extra = if info["overageDisabledReason"] == "out_of_credits" { " · no extra credits left" } else { "" };
    Some(format!("{issue} · {}{extra}", window.describe()))
}
