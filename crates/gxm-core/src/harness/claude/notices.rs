//! Claude Code's notices about a session: an MCP server that didn't connect, a model that
//! declined and handed the turn to another, a warning it raised, a compaction that failed.

use std::collections::HashSet;

use serde_json::Value;

use super::super::event::Event;
use super::super::notice::Notice;
use super::super::redact::redact;
use super::super::session::Said;

#[derive(Default)]
pub(super) struct Notices {
    /// MCP servers whose failure was told, until they connect.
    failed: HashSet<String>,
}

impl Notices {
    /// Each turn's `init` lists the MCP servers and how each is. A failure is told once.
    pub fn servers(&mut self, init: &Value) -> Vec<Said> {
        let mut out = Vec::new();
        for server in init["mcp_servers"].as_array().into_iter().flatten() {
            let Some(name) = server["name"].as_str() else { continue };
            let fix = match server["status"].as_str() {
                Some("connected") => {
                    self.failed.remove(name);
                    continue;
                }
                Some("needs-auth") => "Sign in to it from Claude Code's /mcp menu, then start a new session.",
                Some("failed") => "Its tools are unavailable in this session. Claude Code's /mcp menu shows why.",
                _ => continue,
            };
            if self.failed.insert(name.to_owned()) {
                out.push(Said::Event(Event::Notice(Notice::mcp(name, "", fix))));
            }
        }
        out
    }
}

/// `model_refusal_fallback`, `informational` and `status` frames.
pub(super) fn system(frame: &Value) -> Vec<Said> {
    let text = |k: &str| frame[k].as_str().map(str::trim).filter(|t| !t.is_empty());
    let event = match frame["subtype"].as_str() {
        Some("model_refusal_fallback") if frame["scope"] != "local" => {
            let (Some(from), Some(to)) = (text("original_model"), text("fallback_model")) else { return Vec::new() };
            let why = match text("api_refusal_category") {
                Some(category) => format!("{from} declined the request ({category})"),
                None => format!("{from} declined the request"),
            };
            Event::Notice(Notice::rerouted(from, to, &why, None))
        }
        Some("informational") if frame["level"] == "warning" || frame["prevent_continuation"] == true => {
            let Some(content) = text("content") else { return Vec::new() };
            Event::Warning(redact(content))
        }
        Some("status") if frame["compact_result"] == "failed" => {
            let why = text("compact_error").map(redact).unwrap_or_else(|| "it gave no reason".to_owned());
            Event::Warning(format!("Claude Code couldn't compact the conversation: {why}"))
        }
        _ => return Vec::new(),
    };
    vec![Said::Event(event)]
}
