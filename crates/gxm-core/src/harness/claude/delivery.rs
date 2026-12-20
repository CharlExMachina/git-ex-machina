//! Claude can finish the first answer while a steer is still queued. Only a lifecycle
//! acknowledgement or an echoed prompt id proves that the agent received that message.
//!
//! Claude reads a queued steer only between tool calls. While one is unread, a shell command or
//! subagent that has run for [`GRACE`] moves to the background (the SDK's `backgroundTasks`), as
//! T3 Code does, so Claude reads the steer while that work continues. Other tools finish first.

use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

use super::super::session::Said;
use super::super::{Ending, Event};
use super::control;

/// T3 Code's `STEER_TOOL_GRACE_MS`.
const GRACE: Duration = Duration::from_secs(3);
/// A `false` reply can mean Claude Code shows the call but hasn't registered its task yet.
const RETRY: Duration = Duration::from_secs(1);
const TRIES: u8 = 15;

#[derive(Default)]
pub(super) struct Delivery {
    active: HashSet<String>,
    queued: HashMap<String, String>,
    waiting: bool,
    /// Root tool calls without a result, in the order Claude started them.
    calls: Vec<Call>,
    /// `background_tasks` requests in flight, by request id: the call each one moves.
    moving: HashMap<String, String>,
    /// Claude Code refused a move (background tasks are off), so steers wait for tools.
    unsupported: bool,
}

struct Call {
    id: String,
    name: String,
    /// The assistant message that asked for it. Claude starts a batch's next call once one
    /// moves to the background, so a call that later calls may wait on has to finish first.
    batch: String,
    /// A shell command or subagent still in the foreground.
    movable: bool,
    waited: bool,
    sent: bool,
    tries: u8,
}

impl Delivery {
    /// Returns the requests that move long calls aside, for a steer, to send after the message.
    pub fn stamp(&mut self, message: &mut Value, steer: bool) -> Vec<Said> {
        let id = Uuid::new_v4().to_string();
        message["uuid"] = Value::String(id.clone());
        if steer {
            message["priority"] = Value::String("next".into());
            self.queued.insert(id, message["message"]["content"].as_str().unwrap_or_default().to_owned());
            self.nudge()
        } else {
            *self = Self { unsupported: self.unsupported, ..Self::default() };
            self.active.insert(id);
            Vec::new()
        }
    }

    fn accept(&mut self, id: &str) {
        if self.queued.remove(id).is_some() {
            if self.waiting {
                self.active.clear();
                self.waiting = false;
            }
            self.active.insert(id.to_owned());
        }
    }

    pub fn lifecycle(&mut self, frame: &Value) -> Vec<Said> {
        let Some(id) = frame["command_uuid"].as_str() else { return Vec::new() };
        if !self.queued.contains_key(id) {
            return Vec::new();
        }
        match frame["state"].as_str() {
            Some("started") => {
                self.accept(id);
                vec![Said::TurnStarted]
            }
            Some("cancelled" | "discarded" | "refused") => {
                let Some(text) = self.queued.remove(id) else { return Vec::new() };
                let mut out = vec![Said::Event(Event::SteerRejected {
                    text,
                    reason: "Claude Code did not take the new instruction.".into(),
                })];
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

    /// Follows the turn's own tool calls: an alarm for each shell command or subagent, and
    /// each call forgotten once its result comes back.
    pub fn track(&mut self, frame: &Value) -> Vec<Said> {
        let blocks = frame["message"]["content"].as_array().into_iter().flatten();
        match frame["type"].as_str() {
            Some("assistant") => {
                let batch = frame["message"]["id"].as_str().filter(|id| !id.is_empty());
                let mut out = Vec::new();
                for block in blocks.filter(|b| b["type"] == "tool_use") {
                    let Some(id) = block["id"].as_str().filter(|id| !id.is_empty()) else { continue };
                    if self.calls.iter().any(|c| c.id == id) {
                        continue;
                    }
                    let name = block["name"].as_str().unwrap_or_default();
                    let movable = matches!(name, "Bash" | "PowerShell" | "Task" | "Agent")
                        && block["input"]["run_in_background"] != true;
                    if movable {
                        out.push(Said::Alarm(GRACE, id.to_owned()));
                    }
                    self.calls.push(Call {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        batch: batch.unwrap_or(id).to_owned(),
                        movable,
                        waited: false,
                        sent: false,
                        tries: 0,
                    });
                }
                out
            }
            Some("user") => {
                for done in blocks.filter(|b| b["type"] == "tool_result").filter_map(|b| b["tool_use_id"].as_str()) {
                    self.calls.retain(|c| c.id != done);
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub fn alarm(&mut self, key: &str) -> Vec<Said> {
        if let Some(call) = self.calls.iter_mut().find(|c| c.id == key) {
            call.waited = true;
        }
        self.nudge()
    }

    /// Moves every long call that can move while a steer is unread.
    fn nudge(&mut self) -> Vec<Said> {
        if self.queued.is_empty() || self.unsupported {
            return Vec::new();
        }
        let mut out = Vec::new();
        for at in 0..self.calls.len() {
            let blocks_later = self.calls[at + 1..].iter().any(|later| later.batch == self.calls[at].batch);
            let call = &mut self.calls[at];
            if !call.movable || !call.waited || call.sent || call.tries >= TRIES || blocks_later {
                continue;
            }
            call.sent = true;
            call.tries += 1;
            let request = format!("gxm-background-{}", Uuid::new_v4());
            out.push(control::request(&request, &json!({"subtype":"background_tasks","tool_use_id":call.id})));
            self.moving.insert(request, call.id.clone());
        }
        out
    }

    /// Claude Code's answer to a move, or `None` when the reply is for something else.
    pub fn response(&mut self, reply: &Value) -> Option<Vec<Said>> {
        let id = self.moving.remove(reply["request_id"].as_str()?)?;
        if reply["subtype"] != "success" {
            self.unsupported = true;
            return Some(Vec::new());
        }
        let Some(call) = self.calls.iter_mut().find(|c| c.id == id) else { return Some(Vec::new()) };
        call.sent = false;
        // The SDK reads a missing `backgrounded` as true.
        if reply["response"]["backgrounded"] == false {
            return Some(vec![Said::Alarm(RETRY, id)]);
        }
        call.movable = false;
        let moved = format!("Moved {} to the background so Claude Code can read your message", call.name);
        Some(vec![Said::Event(Event::Progress(moved))])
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

#[cfg(test)]
mod tests {
    use super::super::super::Command;
    use super::super::super::session::Protocol;
    use super::super::stream::Stream;
    use super::*;

    const INIT: &str =
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{}}}"#;

    fn turn() -> Stream {
        let mut s = Stream::new("Run the suite");
        s.open();
        s.line(r#"{"type":"control_response","response":{"request_id":"gxm-settings","subtype":"error"}}"#);
        s.line(INIT);
        s.line(r#"{"type":"system","subtype":"init","session_id":"s"}"#);
        s
    }

    fn calls(message: &str, tools: &[(&str, &str, Value)]) -> String {
        let content: Vec<Value> = tools
            .iter()
            .map(|(id, name, input)| json!({"type":"tool_use","id":id,"name":name,"input":input}))
            .collect();
        json!({"type":"assistant","message":{"id":message,"content":content}}).to_string()
    }

    fn result(id: &str) -> String {
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":"ok"}]}})
            .to_string()
    }

    /// The `background_tasks` requests in what was said: (request id, tool use id).
    fn moves(said: &[Said]) -> Vec<(String, String)> {
        said.iter()
            .filter_map(|s| match s {
                Said::Reply(line) => serde_json::from_str::<Value>(line).ok(),
                _ => None,
            })
            .filter(|v| v["request"]["subtype"] == "background_tasks")
            .map(|v| {
                (v["request_id"].as_str().unwrap().to_owned(), v["request"]["tool_use_id"].as_str().unwrap().to_owned())
            })
            .collect()
    }

    fn answer(request: &str, response: &Value) -> String {
        json!({"type":"control_response","response":{"subtype":"success","request_id":request,"response":response}})
            .to_string()
    }

    #[test]
    fn a_steer_moves_a_long_shell_command_aside_only_after_its_grace_period() {
        let mut s = turn();
        let started = s.line(&calls("m1", &[("bash", "Bash", json!({"command":"cargo test"}))]));
        assert!(started.contains(&Said::Alarm(Duration::from_secs(3), "bash".into())), "{started:?}");
        let steer = s.command(Command::Steer("Only the parser tests".into()));
        assert!(moves(&steer).is_empty(), "the command has run for less than three seconds");
        let [(request, tool)] = &moves(&s.alarm("bash"))[..] else { panic!("one move") };
        assert_eq!(tool, "bash");
        assert!(moves(&s.alarm("bash")).is_empty(), "one request at a time");
        assert_eq!(
            s.line(&answer(request, &json!({"backgrounded":true}))),
            [Said::Event(Event::Progress("Moved Bash to the background so Claude Code can read your message".into()))]
        );
        assert!(moves(&s.command(Command::Steer("And the lexer".into()))).is_empty(), "already moved");
    }

    #[test]
    fn a_steer_sent_after_the_grace_period_moves_the_command_at_once() {
        let mut s = turn();
        s.line(&calls("m1", &[("agent", "Agent", json!({"prompt":"Audit the crate"}))]));
        assert!(moves(&s.alarm("agent")).is_empty(), "no steer is waiting");
        let steer = s.command(Command::Steer("Skip the docs".into()));
        let Said::Reply(message) = &steer[0] else { panic!("the steer goes first: {steer:?}") };
        assert_eq!(serde_json::from_str::<Value>(message).unwrap()["type"], "user");
        assert_eq!(moves(&steer).len(), 1);
    }

    #[test]
    fn nothing_moves_once_the_steer_is_read_interrupted_or_the_command_is_done() {
        let mut s = turn();
        s.line(&calls("m1", &[("bash", "Bash", json!({"command":"sleep 60"}))]));
        let steer = s.command(Command::Steer("Stop sleeping".into()));
        let Said::Reply(message) = &steer[0] else { panic!("{steer:?}") };
        let uuid = serde_json::from_str::<Value>(message).unwrap()["uuid"].clone();
        s.line(&json!({"type":"command_lifecycle","command_uuid":uuid,"state":"started"}).to_string());
        assert!(moves(&s.alarm("bash")).is_empty(), "Claude read the steer");

        let mut s = turn();
        s.line(&calls("m1", &[("bash", "Bash", json!({"command":"sleep 60"}))]));
        s.command(Command::Steer("Stop sleeping".into()));
        s.interrupt();
        assert!(moves(&s.alarm("bash")).is_empty(), "an interrupted turn moves nothing");

        let mut s = turn();
        s.line(&calls("m1", &[("bash", "Bash", json!({"command":"sleep 1"}))]));
        s.command(Command::Steer("Then lint".into()));
        s.line(&result("bash"));
        assert!(moves(&s.alarm("bash")).is_empty(), "a finished command can't move");
    }

    #[test]
    fn only_a_batch_s_last_unfinished_shell_or_subagent_call_moves() {
        let mut s = turn();
        let background = json!({"command":"npm run dev","run_in_background":true});
        s.line(&calls(
            "m1",
            &[
                ("first", "Bash", json!({"command":"make"})),
                ("read", "Read", json!({"file_path":"a.rs"})),
                ("dev", "Bash", background),
            ],
        ));
        s.command(Command::Steer("Use release mode".into()));
        assert!(moves(&s.alarm("first")).is_empty(), "the Read later in the batch waits on it");
        assert!(moves(&s.alarm("dev")).is_empty(), "already in the background");
        s.line(&result("read"));
        s.line(&result("dev"));
        assert_eq!(moves(&s.alarm("first")).len(), 1);
    }

    #[test]
    fn an_unregistered_task_is_retried_and_a_refusal_keeps_the_old_behaviour() {
        let mut s = turn();
        s.line(&calls("m1", &[("bash", "Bash", json!({"command":"cargo build"}))]));
        s.command(Command::Steer("Build only gxm-core".into()));
        let [(request, _)] = &moves(&s.alarm("bash"))[..] else { panic!("one move") };
        assert_eq!(
            s.line(&answer(request, &json!({"backgrounded":false}))),
            [Said::Alarm(Duration::from_secs(1), "bash".into())]
        );
        let [(request, _)] = &moves(&s.alarm("bash"))[..] else { panic!("a retry") };
        let refused = json!({"type":"control_response","response":{"subtype":"error","request_id":request,
            "error":"Background tasks are disabled"}});
        assert!(s.line(&refused.to_string()).is_empty());
        assert!(moves(&s.alarm("bash")).is_empty());
        s.line(r#"{"type":"result","subtype":"success","session_id":"s"}"#);
        s.command(Command::Prompt("Next".into()));
        s.line(&calls("m2", &[("again", "Bash", json!({"command":"cargo build"}))]));
        s.command(Command::Steer("Faster".into()));
        assert!(moves(&s.alarm("again")).is_empty(), "this Claude Code keeps tools in the foreground");
    }
}
