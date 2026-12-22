//! Codex's notices about a session: the model it rerouted a turn to, an MCP server that didn't
//! start, a hook that warned or stopped the agent. A subagent runs its parent's MCP servers and
//! hooks, so only the parent thread's are told, once each.

use std::collections::HashSet;

use serde_json::Value;

use crate::harness::event::Event;
use crate::harness::notice::Notice;
use crate::harness::session::Said;

#[derive(Default)]
pub(super) struct Notices {
    /// MCP servers whose failure was told, until they start.
    failed: HashSet<String>,
    /// Failures that came before Codex named the thread being opened: by thread and server.
    early: Vec<(String, String, Notice)>,
}

impl Notices {
    /// `mcpServer/startupStatus/updated`, for `ours` (the session's thread, once it's named).
    pub fn mcp(&mut self, p: &Value, ours: Option<&str>) -> Vec<Said> {
        let (Some(thread), Some(server)) = (p["threadId"].as_str(), p["name"].as_str()) else { return Vec::new() };
        if ours.is_some_and(|t| t != thread) {
            return Vec::new();
        }
        match p["status"].as_str() {
            Some("failed") => {}
            Some("ready") => {
                self.failed.remove(server);
                self.early.retain(|(t, s, _)| (t.as_str(), s.as_str()) != (thread, server));
                return Vec::new();
            }
            _ => return Vec::new(),
        }
        let why = p["error"].as_str().unwrap_or_default();
        let fix = if p["failureReason"] == "reauthenticationRequired" || why.contains("mcp login") {
            format!("Sign in with `codex mcp login {server}`, then start a new session.")
        } else {
            "Its tools are unavailable in this session.".to_owned()
        };
        let notice = Notice::mcp(server, why, fix);
        if ours.is_none() {
            self.early.push((thread.to_owned(), server.to_owned(), notice));
            return Vec::new();
        }
        self.tell(server, notice)
    }

    /// The failures that came for `ours` before it was named.
    pub fn held(&mut self, ours: &str) -> Vec<Said> {
        let early = std::mem::take(&mut self.early);
        early
            .into_iter()
            .filter(|(t, ..)| t == ours)
            .flat_map(|(_, server, notice)| self.tell(&server, notice))
            .collect()
    }

    fn tell(&mut self, server: &str, notice: Notice) -> Vec<Said> {
        if self.failed.insert(server.to_owned()) { vec![Said::Event(Event::Notice(notice))] } else { Vec::new() }
    }
}

/// `model/rerouted`: another model answers the turn, for the session or its subagent `by`.
pub(super) fn rerouted(p: &Value, by: Option<&str>) -> Vec<Said> {
    let (Some(from), Some(to)) = (p["fromModel"].as_str(), p["toModel"].as_str()) else { return Vec::new() };
    let why = match p["reason"].as_str() {
        Some("highRiskCyberActivity") => "Codex flagged the request as high-risk cyber activity",
        Some(other) => other,
        None => "Codex gave no reason",
    };
    vec![Said::Event(Event::Notice(Notice::rerouted(from, to, why, by)))]
}

/// `hook/completed`: what a hook warned about or failed with, and why it stopped the agent.
pub(super) fn hook(p: &Value) -> Vec<Said> {
    let run = &p["run"];
    let entries = |kinds: &[&str]| {
        let texts = run["entries"].as_array().into_iter().flatten().filter(|e| kinds.iter().any(|k| e["kind"] == *k));
        texts.filter_map(|e| e["text"].as_str().map(str::trim)).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n")
    };
    let event = run["eventName"].as_str().unwrap_or("hook");
    let mut name: String = event.chars().take(1).flat_map(char::to_uppercase).chain(event.chars().skip(1)).collect();
    if let Some(source) = run["source"].as_str().filter(|s| !s.is_empty() && *s != "unknown") {
        name = format!("{name} ({source})");
    }
    let mut out = Vec::new();
    let said = entries(&["warning", "error"]);
    if !said.is_empty() {
        out.push(Said::Event(Event::Notice(Notice::hook(&name, &said, false))));
    }
    let reason = entries(&["stop"]);
    if run["status"] == "stopped" && !reason.is_empty() {
        out.push(Said::Event(Event::Notice(Notice::hook(&name, &reason, true))));
    }
    out
}
