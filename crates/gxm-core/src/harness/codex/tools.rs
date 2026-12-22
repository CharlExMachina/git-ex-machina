//! What Codex's tools did: each call as it starts, the lines a command prints while it runs, and
//! how it ended, with auto-review's reason when it refused one. Of the model's reasoning only
//! the summary Codex publishes is read (`summaryTextDelta`), never the reasoning (`textDelta`).

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;

use crate::harness::event::{Event, Tool};
use crate::harness::outcome::{ToolEnd, ToolStatus, shown};
use crate::harness::redact::redact;
use crate::harness::session::Said;

/// Lines of one command's output streamed as it runs. The rest shows in its end's tail.
const STREAMED: usize = 200;
/// A line that never ends is streamed once it's this long.
const LONGEST: usize = 64 * 1024;

/// The tool calls of a turn, its subagents' included.
#[derive(Default)]
pub(super) struct Tools {
    /// Why auto-review refused an item, until the item ends.
    refusals: HashMap<String, String>,
    /// Each running command's unfinished line, and how many lines it has streamed.
    output: HashMap<String, (String, usize)>,
    /// Reasoning summaries as they stream, by item and part.
    summaries: HashMap<String, BTreeMap<u64, String>>,
}

impl Tools {
    pub fn started(&self, item: &Value, by: Option<&str>) -> Vec<Said> {
        match item["type"].as_str() {
            Some("commandExecution" | "mcpToolCall" | "dynamicToolCall") => {
                call(item, by).map(said).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn completed(&mut self, item: &Value, by: Option<&str>) -> Vec<Said> {
        let id = item["id"].as_str().unwrap_or_default();
        self.output.remove(id);
        let refusal = self.refusals.remove(id).map(|why| format!("Auto-review: {why}"));
        let is = |status: &str| item["status"] == status;
        let (status, output) = match item["type"].as_str() {
            Some("webSearch") => return call(item, by).map(said).into_iter().collect(),
            Some("commandExecution") => {
                let exit = item["exitCode"].as_i64().and_then(|c| i32::try_from(c).ok());
                let status = if is("declined") {
                    ToolStatus::Declined { why: refusal }
                } else if is("failed") || exit.is_some_and(|c| c != 0) {
                    ToolStatus::Failed { exit, error: None }
                } else {
                    ToolStatus::Completed
                };
                (status, item["aggregatedOutput"].as_str().unwrap_or_default().to_owned())
            }
            Some("mcpToolCall") => {
                let error = item["error"]["message"].as_str().map(str::to_owned);
                let status = match refusal {
                    Some(why) if is("failed") => ToolStatus::Declined { why: Some(why) },
                    _ if is("failed") || error.is_some() => ToolStatus::Failed { exit: None, error },
                    _ => ToolStatus::Completed,
                };
                (status, texts(&item["result"]["content"]))
            }
            Some("dynamicToolCall") => {
                let failed = is("failed") || item["success"] == false;
                let status =
                    if failed { ToolStatus::Failed { exit: None, error: None } } else { ToolStatus::Completed };
                (status, texts(&item["contentItems"]))
            }
            _ => return Vec::new(),
        };
        let Some(tool) = call(item, by) else { return Vec::new() };
        vec![Said::Event(Event::ToolEnded(ToolEnd::new(tool, status, &output)))]
    }

    /// Why auto-review refused a file change, once the change ends declined.
    pub fn refusal(&mut self, item: &str) -> Option<String> {
        self.refusals.remove(item)
    }

    /// `item/commandExecution/outputDelta`: whole lines, until the command has streamed enough.
    pub fn streamed(&mut self, p: &Value) -> Vec<Said> {
        let (Some(id), Some(delta)) = (p["itemId"].as_str(), p["delta"].as_str()) else { return Vec::new() };
        let (partial, lines) = self.output.entry(id.to_owned()).or_default();
        if *lines >= STREAMED {
            return Vec::new();
        }
        partial.push_str(delta);
        let end = match partial.rfind('\n') {
            Some(end) => end + 1,
            None if partial.len() >= LONGEST => partial.len(),
            None => return Vec::new(),
        };
        let whole: String = partial.drain(..end).collect();
        let mut text = shown(&whole);
        text.truncate(STREAMED - *lines);
        *lines += text.len();
        if text.is_empty() {
            return Vec::new();
        }
        vec![Said::Event(Event::ToolOutput { id: id.to_owned(), text: text.join("\n") })]
    }

    /// `item/autoApprovalReview/completed`: a refusal waits for the item it names, and one that
    /// names none (network access) is told at once.
    pub fn reviewed(&mut self, p: &Value, by: Option<&str>) -> Vec<Said> {
        let review = &p["review"];
        let why = match review["status"].as_str() {
            Some("denied") => review["rationale"].as_str().map(str::trim).filter(|r| !r.is_empty()),
            Some("timedOut") => Some("the review timed out"),
            _ => return Vec::new(),
        };
        let why = why.unwrap_or("it gave no reason");
        if let Some(item) = p["targetItemId"].as_str() {
            self.refusals.insert(item.to_owned(), why.to_owned());
            return Vec::new();
        }
        let action = &p["action"];
        let what = match action["type"].as_str() {
            Some("networkAccess") => format!("network access to {}", action["host"].as_str().unwrap_or("a host")),
            Some("requestPermissions") => "more permissions".to_owned(),
            _ => "a request".to_owned(),
        };
        let whose = by.map(|b| format!("{b}: ")).unwrap_or_default();
        vec![Said::Event(Event::Warning(redact(&format!("{whose}Auto-review refused {what}: {why}"))))]
    }

    /// `item/reasoning/summaryTextDelta`, kept until its item completes.
    pub fn summarized(&mut self, p: &Value) {
        if let (Some(item), Some(part), Some(delta)) =
            (p["itemId"].as_str(), p["summaryIndex"].as_u64(), p["delta"].as_str())
        {
            self.summaries.entry(item.to_owned()).or_default().entry(part).or_default().push_str(delta);
        }
    }

    /// A finished reasoning item: each part of its summary, as Codex wrote it or as it streamed.
    pub fn reasoned(&mut self, item: &Value) -> Vec<Said> {
        let id = item["id"].as_str().unwrap_or_default();
        let mut parts = self.summaries.remove(id).unwrap_or_default();
        for (n, text) in item["summary"].as_array().into_iter().flatten().enumerate() {
            if let Some(text) = text.as_str().filter(|t| !t.trim().is_empty()) {
                parts.insert(n as u64, text.to_owned());
            }
        }
        parts
            .into_iter()
            .filter(|(_, text)| !text.trim().is_empty())
            .map(|(n, text)| Said::Event(Event::Thinking { item: format!("{id}:{n}"), text: redact(text.trim()) }))
            .collect()
    }
}

/// The call an item makes, as a person reads it.
fn call(item: &Value, by: Option<&str>) -> Option<Tool> {
    let text = |k: &str| item[k].as_str().unwrap_or_default();
    let (name, detail) = match text("type") {
        "commandExecution" => {
            ("command".to_owned(), item["commandActions"][0]["command"].as_str().unwrap_or(text("command")))
        }
        "mcpToolCall" => (format!("{}.{}", text("server"), text("tool")), ""),
        "dynamicToolCall" => (text("tool").to_owned(), ""),
        "webSearch" => ("web search".to_owned(), text("query")),
        _ => return None,
    };
    Some(tool(text("id"), &name, detail, by))
}

pub(super) fn tool(id: &str, name: &str, detail: &str, by: Option<&str>) -> Tool {
    Tool {
        id: id.to_owned(),
        name: if name.is_empty() { "tool" } else { name }.to_owned(),
        detail: redact(detail.lines().next().unwrap_or_default()),
        by: by.map(str::to_owned),
    }
}

fn said(tool: Tool) -> Said {
    Said::Event(Event::Tool(tool))
}

/// The text in an MCP result's content blocks, or a dynamic tool's content items.
fn texts(content: &Value) -> String {
    content.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
}
