//! What the live turn has said so far, and what each of its items means when it starts and ends:
//! messages, file changes, tool calls, reasoning summaries, plans and subagents.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::Value;

use super::asks::Asks;
use super::children::Children;
use super::files::{changes, preview};
use super::tools::{Tools, tool};
use crate::harness::event::Event;
use crate::harness::redact::redact;
use crate::harness::session::Said;

#[derive(Default)]
pub(super) struct Turn {
    pub children: Children,
    /// The last error Codex didn't retry, for a turn that then fails without saying why.
    pub error: Option<super::failure::Reported>,
    /// When the allowance this turn used up lifts, as Codex last said.
    pub reset: Option<jiff::Timestamp>,
    /// Messages that streamed, so each ends with its final text even when that's empty.
    pub streamed: HashSet<String>,
    /// The files each change item touches, which its approval doesn't repeat.
    pub changes: HashMap<String, String>,
    pub tools: Tools,
    /// Subagent activity already told: Codex can send an activity as it starts and as it ends.
    activities: HashSet<String>,
}

impl Turn {
    pub fn item_started(&mut self, item: &Value, cwd: &Path, asks: &mut Asks) -> Vec<Said> {
        match item["type"].as_str().unwrap_or_default() {
            "subAgentActivity" => self.activity(item, asks),
            "fileChange" => {
                self.changes.insert(item["id"].as_str().unwrap_or_default().to_owned(), preview(item, cwd));
                Vec::new()
            }
            _ => self.tools.started(item, None),
        }
    }

    pub fn item_completed(&mut self, item: &Value, cwd: &Path, asks: &mut Asks) -> Vec<Said> {
        let id = item["id"].as_str().unwrap_or_default();
        match item["type"].as_str().unwrap_or_default() {
            "subAgentActivity" => self.activity(item, asks),
            "agentMessage" => {
                let text = item["text"].as_str().unwrap_or_default();
                let streamed = self.streamed.remove(id);
                if text.trim().is_empty() && !streamed {
                    return Vec::new();
                }
                vec![Said::Event(Event::Message { item: id.to_owned(), text: text.to_owned() })]
            }
            "fileChange" => {
                self.changes.remove(id);
                changed(item, cwd, &mut self.tools)
            }
            "plan" => item["text"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(|t| Said::Event(Event::Proposal(t.into())))
                .into_iter()
                .collect(),
            "contextCompaction" => vec![Said::Event(Event::Progress("Compacted the conversation".to_owned()))],
            "reasoning" => self.tools.reasoned(item),
            _ => self.tools.completed(item, None),
        }
    }

    fn activity(&mut self, item: &Value, asks: &mut Asks) -> Vec<Said> {
        let first = self.activities.insert(item["id"].as_str().unwrap_or_default().to_owned());
        let path = item["agentPath"].as_str().unwrap_or_default();
        let thread = item["agentThreadId"].as_str().unwrap_or_default();
        let name = self.children.get(thread).map_or(path, |c| c.name.as_str()).to_owned();
        let mut out = self.children.activity(item, asks);
        let told = match item["kind"].as_str() {
            _ if !first => None,
            Some("started") => Some(Event::Tool(tool(item["id"].as_str().unwrap_or_default(), "subagent", path, None))),
            Some("completed") => Some(Event::Progress(format!("{name} finished"))),
            Some("interrupted") => Some(Event::Progress(format!("{name} was interrupted"))),
            _ => None,
        };
        out.extend(told.map(Said::Event));
        out
    }
}

/// A file change that ended: what it changed, or why auto-review refused it.
pub(super) fn changed(item: &Value, cwd: &Path, tools: &mut Tools) -> Vec<Said> {
    let files: Vec<_> = changes(item, cwd).map(|(file, _)| file).collect();
    match item["status"].as_str() {
        Some("completed") if !files.is_empty() => vec![Said::Event(Event::Edit(files))],
        Some("declined") => {
            let Some(why) = tools.refusal(item["id"].as_str().unwrap_or_default()) else { return Vec::new() };
            let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
            let what = if paths.is_empty() { "files".to_owned() } else { paths.join(", ") };
            vec![Said::Event(Event::Warning(redact(&format!("Auto-review refused to change {what}: {why}"))))]
        }
        _ => Vec::new(),
    }
}
