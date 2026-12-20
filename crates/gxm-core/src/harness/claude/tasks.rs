//! Claude Code's background tasks: shell commands, subagents, workflows and monitors that run
//! beside the conversation. Each line names the task's id, which `Command::StopTask` takes, and
//! a stop is the SDK's `stop_task` request. Claude Code confirms it with a `stopped` notification.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde_json::{Value, json};
use uuid::Uuid;

use super::super::redact::redact;
use super::super::session::Said;
use super::super::{Event, TaskUpdate};
use super::control;

#[derive(Default)]
pub(super) struct Tasks {
    running: BTreeMap<String, String>,
    between_turns: bool,
    finishing: BTreeMap<String, TaskUpdate>,
    /// `stop_task` requests in flight, by request id: the task each one stops.
    stopping: HashMap<String, String>,
}

impl Tasks {
    pub fn settled(&mut self) {
        self.between_turns = true;
    }

    /// The CLI reports task completion just before the next system/init. Keep
    /// the session owned across those frames, including when stdin is closed.
    pub fn started(&mut self) -> Vec<Said> {
        self.between_turns = false;
        std::mem::take(&mut self.finishing).into_values().map(|t| Said::Event(Event::Task(t))).collect()
    }

    pub fn alarm(&mut self, key: &str) -> Option<Said> {
        self.finishing.remove(key).map(|t| Said::Event(Event::Task(t)))
    }

    pub fn frame(&mut self, frame: &Value, agent: Option<&str>) -> Vec<Said> {
        let Some(id) = frame["task_id"].as_str().filter(|id| !id.is_empty()) else { return Vec::new() };
        let text = |key: &str| frame[key].as_str().map(str::trim).filter(|s| !s.is_empty());
        let update = match frame["subtype"].as_str() {
            Some("task_started") if !self.running.contains_key(id) => TaskUpdate::Started {
                id: id.to_owned(),
                description: redact(text("description").unwrap_or("background task")),
            },
            Some("task_progress") => {
                let Some(previous) = self.running.get(id) else { return Vec::new() };
                let Some(what) = text("summary").or_else(|| text("description").filter(|_| agent.is_none())) else {
                    return Vec::new();
                };
                let summary = agent.map_or_else(|| redact(what), |name| redact(&format!("{name}: {what}")));
                if *previous == summary {
                    return Vec::new();
                }
                TaskUpdate::Progress { id: id.to_owned(), summary }
            }
            Some("task_notification" | "task_updated") if self.running.contains_key(id) => {
                let status = if frame["subtype"] == "task_updated" {
                    match frame["patch"]["status"].as_str() {
                        Some(s @ ("completed" | "failed" | "killed" | "stopped")) => s,
                        _ => return Vec::new(),
                    }
                } else {
                    text("status").unwrap_or("ended")
                };
                self.stopping.retain(|_, pending| pending != id);
                TaskUpdate::Finished { id: id.to_owned(), status: redact(status), summary: text("summary").map(redact) }
            }
            _ => return Vec::new(),
        };
        update.apply(&mut self.running);
        if self.between_turns
            && agent.is_none()
            && let TaskUpdate::Finished { status, .. } = &update
            && matches!(status.as_str(), "completed" | "failed")
        {
            // Some tasks send no follow-up. Release those without inventing a turn.
            let key = format!("task-finished-{}", Uuid::new_v4());
            self.finishing.insert(key.clone(), update);
            return vec![Said::Alarm(Duration::from_secs(2), key)];
        }
        vec![Said::Event(Event::Task(update))]
    }

    pub fn stop(&mut self, id: &str) -> Vec<Said> {
        if !self.running.contains_key(id) {
            return vec![Said::Event(Event::Warning(format!("No background task {id} is running.")))];
        }
        if self.stopping.values().any(|task| task == id) {
            return Vec::new();
        }
        let request = format!("gxm-stop-{}", Uuid::new_v4());
        let said = control::request(&request, &json!({"subtype":"stop_task","task_id":id}));
        self.stopping.insert(request, id.to_owned());
        vec![said]
    }

    /// Claude Code's answer to a stop, or `None` when the reply is for something else.
    pub fn response(&mut self, reply: &Value) -> Option<Vec<Said>> {
        let id = self.stopping.remove(reply["request_id"].as_str()?)?;
        if reply["subtype"] == "success" {
            return Some(Vec::new());
        }
        let why = reply["error"].as_str().unwrap_or("it refused the request");
        Some(vec![Said::Event(Event::Warning(format!("Claude Code didn't stop task {id}: {why}")))])
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::Command;
    use super::super::super::session::Protocol;
    use super::super::stream::Stream;
    use super::*;

    fn progress(said: &[Said]) -> Vec<String> {
        said.iter()
            .filter_map(|s| match s {
                Said::Event(Event::Task(update)) => Some(update.line()),
                Said::Event(Event::Warning(line)) => Some(line.clone()),
                _ => None,
            })
            .collect()
    }

    fn sent(said: &[Said]) -> Value {
        let [Said::Reply(line)] = said else { panic!("one request: {said:?}") };
        serde_json::from_str(line).unwrap()
    }

    #[test]
    fn task_lines_name_the_id_a_stop_takes_and_only_running_tasks_stop() {
        let mut s = Stream::new("Audit");
        let started = r#"{"type":"system","subtype":"task_started","task_id":"b1x9","tool_use_id":"toolu_1",
            "description":"Run the test suite","task_type":"local_bash"}"#;
        assert_eq!(progress(&s.line(&started.replace('\n', ""))), ["Task b1x9 started: Run the test suite"]);
        let update = r#"{"type":"system","subtype":"task_progress","task_id":"b1x9","description":"Run the test suite",
            "summary":"412 passed","usage":{"total_tokens":0,"tool_uses":1,"duration_ms":4000}}"#;
        assert_eq!(progress(&s.line(&update.replace('\n', ""))), ["Task b1x9: 412 passed"]);

        let stop = sent(&s.command(Command::StopTask("b1x9".into())));
        assert_eq!(stop["type"], "control_request");
        assert_eq!(stop["request"], json!({"subtype":"stop_task","task_id":"b1x9"}));
        assert!(s.command(Command::StopTask("b1x9".into())).is_empty(), "one stop at a time");
        let ok = json!({"type":"control_response","response":{"subtype":"success","request_id":stop["request_id"]}});
        assert!(s.line(&ok.to_string()).is_empty());
        let stopped = r#"{"type":"system","subtype":"task_notification","task_id":"b1x9","status":"stopped",
            "output_file":"/tmp/b1x9.out","summary":"Stopped by the user"}"#;
        assert_eq!(progress(&s.line(&stopped.replace('\n', ""))), ["Task b1x9 stopped: Stopped by the user"]);
        assert_eq!(progress(&s.command(Command::StopTask("b1x9".into()))), ["No background task b1x9 is running."]);
    }

    #[test]
    fn a_refused_stop_says_why_and_can_be_tried_again() {
        let mut s = Stream::new("Audit");
        s.line(r#"{"type":"system","subtype":"task_started","task_id":"w2","description":"Review"}"#);
        let stop = sent(&s.command(Command::StopTask("w2".into())));
        let refused = json!({"type":"control_response","response":{"subtype":"error","request_id":stop["request_id"],
            "error":"No such task"}});
        assert_eq!(progress(&s.line(&refused.to_string())), ["Claude Code didn't stop task w2: No such task"]);
        assert_eq!(sent(&s.command(Command::StopTask("w2".into())))["request"]["task_id"], "w2");
        s.line(r#"{"type":"system","subtype":"task_updated","task_id":"w2","patch":{"status":"killed"}}"#);
        assert_eq!(progress(&s.command(Command::StopTask("w2".into()))), ["No background task w2 is running."]);
    }

    #[test]
    fn a_task_finishes_once_even_if_there_is_no_follow_up_turn() {
        for followed in [false, true] {
            let mut tasks = Tasks::default();
            tasks.frame(&json!({"subtype":"task_started","task_id":"one"}), None);
            tasks.settled();
            let start = tasks.frame(&json!({"subtype":"task_notification","task_id":"one","status":"completed"}), None);
            let [Said::Alarm(_, key)] = &start[..] else {
                panic!("hold the final task while Claude follows up: {start:?}")
            };
            let released = if followed { tasks.started() } else { tasks.alarm(key).into_iter().collect() };
            assert!(matches!(&released[..],[Said::Event(Event::Task(TaskUpdate::Finished{id, ..}))] if id=="one"));
            assert!(tasks.alarm(key).is_none());
            assert!(tasks.started().is_empty());
        }
    }
}
