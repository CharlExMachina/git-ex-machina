//! Claude can finish the first answer while a steer is still queued. Only a lifecycle
//! acknowledgement or an echoed prompt id proves that the agent received that message.

use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

use super::super::session::Said;
use super::super::{Ending, Event};

#[derive(Default)]
pub(super) struct Delivery {
    active: HashSet<String>,
    queued: HashSet<String>,
    waiting: bool,
}

impl Delivery {
    pub fn stamp(&mut self, message: &mut Value, steer: bool) {
        let id = Uuid::new_v4().to_string();
        message["uuid"] = Value::String(id.clone());
        if steer {
            message["priority"] = Value::String("next".into());
            self.queued.insert(id);
        } else {
            *self = Self::default();
            self.active.insert(id);
        }
    }

    fn accept(&mut self, id: &str) {
        if self.queued.remove(id) {
            if self.waiting {
                self.active.clear();
                self.waiting = false;
            }
            self.active.insert(id.to_owned());
        }
    }

    pub fn lifecycle(&mut self, frame: &Value) -> Vec<Said> {
        let Some(id) = frame["command_uuid"].as_str() else { return Vec::new() };
        if !self.queued.contains(id) {
            return Vec::new();
        }
        match frame["state"].as_str() {
            Some("started") => {
                self.accept(id);
                vec![Said::TurnStarted]
            }
            Some("cancelled" | "discarded" | "refused") => {
                self.queued.remove(id);
                let mut out = vec![Said::Event(Event::Warning("Claude Code did not take the new instruction.".into()))];
                if self.waiting && self.queued.is_empty() {
                    self.waiting = false;
                    out.push(Said::TurnEnded(Ending::Completed));
                }
                out
            }
            _ => Vec::new(),
        }
    }

    pub fn belongs(&mut self, frame: &Value) -> bool {
        let mut has_ids = false;
        let mut ours = false;
        for id in frame["user_message_uuids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(frame["user_message_uuid"].as_str())
        {
            has_ids = true;
            self.accept(id);
            ours |= self.active.contains(id);
        }
        !has_ids || ours
    }

    pub fn hold_if_queued(&mut self, said: &mut Vec<Said>) {
        if !self.queued.is_empty() && matches!(said.last(), Some(Said::TurnEnded(Ending::Completed))) {
            self.waiting = true;
            said.pop();
            said.push(Said::Event(Event::Progress("Waiting for Claude Code to read your instruction".into())));
            said.push(Said::AwaitTurn);
        }
    }

    pub fn interrupt(&mut self) {
        self.queued.clear();
        self.waiting = false;
    }
}
