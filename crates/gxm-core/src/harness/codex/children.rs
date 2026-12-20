//! Only a provider-reported relationship to the active thread admits a subagent's requests.
//! Its turn can settle its own asks but can never settle the parent's turn. What its tools do
//! and the files it changes are told as the subagent's.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::Value;

use super::asks::Asks;
use super::files::preview;
use super::tools::Tools;
use crate::harness::event::Event;
use crate::harness::session::Said;

#[derive(Default)]
pub(super) struct Children(HashMap<String, Child>);

#[derive(Default)]
pub(super) struct Child {
    pub name: String,
    pub changes: HashMap<String, String>,
    current: Option<String>,
    ended: HashSet<String>,
}

impl Child {
    pub fn allows(&self, turn: Option<&str>) -> bool {
        if let Some(active) = &self.current {
            return turn.is_none_or(|id| id == active);
        }
        self.ended.is_empty()
    }
}

impl Children {
    pub fn get(&self, thread: &str) -> Option<&Child> {
        self.0.get(thread)
    }

    fn register(&mut self, id: &str, label: Option<&str>) {
        if !id.is_empty() {
            let child = self.0.entry(id.to_owned()).or_default();
            if let Some(name) = label.filter(|n| !n.is_empty()) {
                child.name = name.to_owned();
            } else if child.name.is_empty() {
                child.name = id.to_owned();
            }
        }
    }

    pub fn activity(&mut self, item: &Value, asks: &mut Asks) -> Vec<Said> {
        let Some(thread) = item["agentThreadId"].as_str() else { return Vec::new() };
        match item["kind"].as_str() {
            Some("started" | "interacted") => self.register(thread, item["agentPath"].as_str()),
            Some("interrupted" | "completed") => {
                self.0.remove(thread);
                return asks.close_thread(thread);
            }
            _ => {}
        }
        Vec::new()
    }

    pub fn notification(
        &mut self,
        parent: &str,
        method: &str,
        p: &Value,
        cwd: &Path,
        asks: &mut Asks,
        tools: &mut Tools,
    ) -> Vec<Said> {
        if method == "thread/started" {
            let t = &p["thread"];
            if let (Some(id), Some(owner)) = (t["id"].as_str(), t["parentThreadId"].as_str())
                && id != parent
                && (owner == parent || self.0.contains_key(owner))
            {
                self.register(id, t["agentNickname"].as_str());
            }
            return Vec::new();
        }
        let Some(thread) = p["threadId"].as_str() else { return Vec::new() };
        let Some(child) = self.0.get_mut(thread) else { return Vec::new() };
        let turn = p["turn"]["id"].as_str();
        let live = child.allows(p["turnId"].as_str());
        let by = Some(child.name.as_str());
        match method {
            "turn/started" if child.current.is_none() => {
                if let Some(id) = turn.filter(|id| !child.ended.contains(*id)) {
                    child.current = Some(id.to_owned());
                }
            }
            "turn/completed" if turn.is_some() && child.allows(turn) => {
                child.ended.extend(turn.map(str::to_owned));
                child.current = None;
                child.changes.clear();
                return asks.close_thread(thread);
            }
            "thread/closed" => {
                self.0.remove(thread);
                return asks.close_thread(thread);
            }
            "serverRequest/resolved" => return asks.resolved(thread, &p["requestId"]),
            "item/started" if live => {
                let item = &p["item"];
                if item["type"] == "fileChange"
                    && let Some(id) = item["id"].as_str()
                {
                    child.changes.insert(id.to_owned(), preview(item, cwd));
                }
                return tools.started(item, by);
            }
            "item/completed" if live => {
                let item = &p["item"];
                if item["type"] == "fileChange" {
                    child.changes.remove(item["id"].as_str().unwrap_or_default());
                    return super::turn::changed(item, cwd, tools);
                }
                return tools.completed(item, by);
            }
            "item/commandExecution/outputDelta" if live => return tools.streamed(p),
            "item/autoApprovalReview/completed" if live => return tools.reviewed(p, by),
            "model/rerouted" if live => return super::notices::rerouted(p, by),
            "warning" => {
                let said = p["message"].as_str().map(|m| format!("{}: {m}", child.name));
                return said.map(|w| Said::Event(Event::Warning(w))).into_iter().collect();
            }
            _ => {}
        }
        Vec::new()
    }
}
