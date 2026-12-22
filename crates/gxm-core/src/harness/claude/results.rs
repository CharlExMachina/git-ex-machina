//! Claude Code's tool calls and what came of them: each call as the agent makes it, a subagent's
//! calls as the subagent's, and each result, whether the call ran, failed or was refused and
//! why. A subagent's frames name the call that started it as their `parent_tool_use_id`.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::super::event::{Change, Event, FileEdit, Tool};
use super::super::outcome::{ToolEnd, ToolStatus};
use super::super::redact::redact;
use super::super::session::Said;
use super::super::{Answer, AskId, probe};

/// The tools that start a subagent.
const SUBAGENT_TOOLS: [&str; 2] = ["Agent", "Task"];

/// A turn's tool calls, until their results come back.
#[derive(Default)]
pub(super) struct Calls {
    open: HashMap<String, Tool>,
    /// File edits, told once their result says they happened.
    edits: HashMap<String, (String, FileEdit)>,
    /// The subagent each subagent call started.
    agents: HashMap<String, String>,
    /// The call each approval asks about.
    asked: HashMap<AskId, String>,
    /// Calls the person declined here.
    declined: HashSet<String>,
    /// Calls Claude Code refused by itself (auto mode, a rule), with its reason.
    denied: HashMap<String, String>,
    /// Calls whose failure or refusal was told, so the turn's summary doesn't repeat them.
    told: HashSet<String>,
    /// The person stopped the turn, so calls failing now were stopped.
    pub stopping: bool,
}

impl Calls {
    /// A `tool_use` block: told as `by`'s when a subagent made it. An edit waits for its result.
    pub fn call(&mut self, block: &Value, by: Option<&str>) -> Vec<Said> {
        let name = block["name"].as_str().unwrap_or("tool");
        let id = block["id"].as_str().unwrap_or_default();
        let input = &block["input"];
        if let ("Edit" | "MultiEdit" | "Write" | "NotebookEdit", Some(path)) =
            (name, input["file_path"].as_str().or(input["notebook_path"].as_str()))
        {
            let edit = FileEdit { path: path.to_owned(), change: Change::Modified };
            self.edits.insert(id.to_owned(), (name.to_owned(), edit));
            return Vec::new();
        }
        if SUBAGENT_TOOLS.contains(&name) {
            let agent = input["subagent_type"].as_str().filter(|a| !a.is_empty()).unwrap_or("subagent");
            self.agents.insert(id.to_owned(), agent.to_owned());
        }
        let tool = Tool {
            id: id.to_owned(),
            name: name.to_owned(),
            detail: redact(&detail(input)),
            by: by.map(str::to_owned),
        };
        self.open.insert(id.to_owned(), tool.clone());
        vec![Said::Event(Event::Tool(tool))]
    }

    /// A subagent's message: its tool calls, told as its own. What it writes reaches the agent
    /// as its call's result, so it isn't told twice.
    pub fn child(&mut self, frame: &Value) -> Vec<Said> {
        let parent = frame["parent_tool_use_id"].as_str().or(frame["agent_id"].as_str()).unwrap_or_default();
        let by = self.agents.get(parent).cloned().unwrap_or_else(|| "subagent".to_owned());
        let content = frame["message"]["content"].as_array().into_iter().flatten();
        let calls = content
            .filter(|b| b["type"] == "tool_use" && !matches!(b["name"].as_str(), Some("TodoWrite" | "ExitPlanMode")));
        calls.flat_map(|b| self.call(b, Some(&by))).collect()
    }

    /// An approval was asked for `request`'s call.
    pub fn asked(&mut self, said: &[Said], request: &Value) {
        if let ([Said::Event(Event::Ask(ask))], Some(id)) = (said, request["tool_use_id"].as_str()) {
            self.asked.insert(ask.id, id.to_owned());
        }
    }

    pub fn answered(&mut self, ask: AskId, answer: &Answer) {
        if let Some(id) = self.asked.remove(&ask)
            && !matches!(answer, Answer::Allow | Answer::AllowSession | Answer::Submit(_))
        {
            self.declined.insert(id);
        }
    }

    /// `permission_denied`: Claude Code refused a call without asking, and says why.
    pub fn denied(&mut self, frame: &Value) {
        let Some(id) = frame["tool_use_id"].as_str() else { return };
        let reason = frame["decision_reason"].as_str().map(str::trim).filter(|r| !r.is_empty());
        let why = match (frame["decision_reason_type"].as_str(), reason) {
            (Some("classifier"), Some(r)) => format!("Auto mode: {r}"),
            (_, Some(r)) => r.to_owned(),
            (_, None) => frame["message"].as_str().unwrap_or("Claude Code refused it").to_owned(),
        };
        self.denied.insert(id.to_owned(), why);
    }

    /// Tool results: how each call ended. An edit happened once its result comes back clean, and
    /// `output` says whether it made the file.
    pub fn results(&mut self, content: &Value, output: &Value) -> Vec<Said> {
        let mut out = Vec::new();
        for block in content.as_array().into_iter().flatten().filter(|b| b["type"] == "tool_result") {
            let Some(id) = block["tool_use_id"].as_str() else { continue };
            let text = block_text(&block["content"]);
            let failed = block["is_error"] == true;
            if failed {
                self.told.insert(id.to_owned());
            }
            let declined = failed && self.declined.remove(id);
            let denied = if failed { self.denied.remove(id) } else { None };
            if let Some((tool, mut edit)) = self.edits.remove(id) {
                if !failed {
                    if output["type"] == "create" {
                        edit.change = Change::Added;
                    }
                    out.push(Said::Event(Event::Edit(vec![edit])));
                } else if !declined && !self.stopping {
                    let why = denied.unwrap_or_else(|| probe::last_words(&text).unwrap_or_default());
                    out.push(Said::Event(Event::Warning(redact(&format!(
                        "{tool} {} didn't happen: {why}",
                        edit.path
                    )))));
                }
                continue;
            }
            let Some(tool) = self.open.remove(id) else { continue };
            let (status, output) = if !failed {
                (ToolStatus::Completed, text.as_str())
            } else if declined {
                (ToolStatus::Declined { why: None }, "")
            } else if let Some(why) = denied {
                (ToolStatus::Declined { why: Some(why) }, "")
            } else if self.stopping {
                (ToolStatus::Stopped, text.as_str())
            } else {
                exited(&text)
            };
            out.push(Said::Event(Event::ToolEnded(ToolEnd::new(tool, status, output))));
        }
        out
    }

    /// The calls the turn's result says were refused, but no result told.
    pub fn refused(&self, result: &Value) -> Vec<Said> {
        let denials = result["permission_denials"].as_array().into_iter().flatten();
        denials
            .filter(|d| d["tool_use_id"].as_str().is_none_or(|id| !self.told.contains(id)))
            .map(|d| {
                let tool = d["tool_name"].as_str().unwrap_or("tool");
                let what = redact(&detail(&d["tool_input"]));
                let mut line = format!("Claude Code declined {tool} {what}").trim_end().to_owned();
                if let Some(why) = d["tool_use_id"].as_str().and_then(|id| self.denied.get(id)) {
                    line = format!("{line}: {}", redact(why));
                }
                Said::Event(Event::Warning(line))
            })
            .collect()
    }

    pub fn agent(&self, frame: &Value) -> Option<&str> {
        self.agents.get(frame["tool_use_id"].as_str()?).map(String::as_str)
    }
}

/// A failed command's result starts `Exit code N`. Anything else is the failure itself.
fn exited(text: &str) -> (ToolStatus, &str) {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    match first.trim().strip_prefix("Exit code ").and_then(|c| c.parse().ok()) {
        Some(code) => (ToolStatus::Failed { exit: Some(code), error: None }, rest),
        None => (ToolStatus::Failed { exit: None, error: None }, text),
    }
}

/// A tool's input on one line: the part a person recognises.
pub(super) fn detail(input: &Value) -> String {
    let first = ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"]
        .iter()
        .find_map(|k| input[*k].as_str());
    first.and_then(|s| s.lines().next()).unwrap_or_default().to_owned()
}

/// A tool result's content: a string, or text blocks.
fn block_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}
