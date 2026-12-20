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
    finishing: BTreeMap<String, FollowUp>,
    /// Keep each stop until its task actually ends, including after the CLI acknowledges it.
    stopping: HashMap<String, String>,
}

struct FollowUp {
    timer: String,
    status: String,
    summary: Option<String>,
}

impl FollowUp {
    fn finish(self, id: String) -> Said {
        Said::Event(Event::Task(TaskUpdate::Finished { id, status: self.status, summary: self.summary }))
    }
}

impl Tasks {
    pub fn settled(&mut self) {
        self.between_turns = true;
    }

    /// The CLI reports task completion just before the next system/init. Keep
    /// the session owned across those frames, including when stdin is closed.
    pub fn started(&mut self) -> Vec<Said> {
        self.between_turns = false;
        std::mem::take(&mut self.finishing).into_iter().map(|(id, wait)| wait.finish(id)).collect()
    }

    pub fn alarm(&mut self, key: &str) -> Option<Said> {
        let notify = key.strip_prefix("waiting-");
        let timer = notify.unwrap_or(key);
        let (id, wait) = self.finishing.iter().find(|(_, wait)| wait.timer == timer)?;
        if notify.is_some() {
            return Some(Said::Event(Event::Task(TaskUpdate::Progress {
                id: id.clone(),
                summary: format!("{} · waiting up to two minutes for Claude Code to follow up", wait.status),
            })));
        }
        let id = id.clone();
        let mut wait = self.finishing.remove(&id)?;
        let note = "No follow-up arrived in two minutes.";
        wait.summary = Some(wait.summary.map_or_else(|| note.into(), |s| format!("{s} · {note}")));
        Some(wait.finish(id))
    }

    pub fn frame(&mut self, frame: &Value, agent: Option<&str>) -> Vec<Said> {
        let Some(id) = frame["task_id"].as_str().filter(|id| !id.is_empty()) else { return Vec::new() };
        let text = |key: &str| frame[key].as_str().map(str::trim).filter(|s| !s.is_empty());
        // task_updated can settle a task just before task_notification supplies its summary.
        if frame["subtype"] == "task_notification"
            && let Some(wait) = self.finishing.get_mut(id)
        {
            if let Some(summary) = text("summary") {
                wait.summary = Some(redact(summary));
            }
            return Vec::new();
        }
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
                TaskUpdate::Finished { id: id.to_owned(), status: redact(status), summary: text("summary").map(redact) }
            }
            _ => return Vec::new(),
        };
        update.apply(&mut self.running);
        if matches!(update, TaskUpdate::Finished { .. }) && self.stopping.values().any(|task| task == id) {
            self.stopping.retain(|_, pending| pending != id);
            return vec![Said::Event(Event::Task(update))];
        }
        if self.between_turns
            && agent.is_none()
            && let TaskUpdate::Finished { id, status, summary } = update
        {
            // A follow-up can arrive even after a stopped task. Give it the same
            // deadline as T3, and explain the wait only if it lasts long enough.
            let key = format!("task-finished-{}", Uuid::new_v4());
            self.finishing.insert(id, FollowUp { timer: key.clone(), status, summary });
            return vec![
                Said::Alarm(Duration::from_secs(2), format!("waiting-{key}")),
                Said::Alarm(Duration::from_secs(120), key),
            ];
        }
        vec![Said::Event(Event::Task(update))]
    }

    pub fn stop(&mut self, id: &str) -> Vec<Said> {
        if let Some(wait) = self.finishing.remove(id) {
            return vec![wait.finish(id.to_owned())];
        }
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
        let request = reply["request_id"].as_str()?;
        if reply["subtype"] == "success" {
            return self.stopping.contains_key(request).then(Vec::new);
        }
        let id = self.stopping.remove(request)?;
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

    fn finishing(tasks: &mut Tasks, status: &str) -> (String, String) {
        tasks.frame(&json!({"subtype":"task_started","task_id":"one"}), None);
        tasks.settled();
        let timers = tasks.frame(&json!({"subtype":"task_notification","task_id":"one","status":status}), None);
        let [Said::Alarm(short, notify), Said::Alarm(long, deadline)] = &timers[..] else {
            panic!("hold the task for the follow-up: {timers:?}")
        };
        assert!(*short < *long);
        assert_eq!(long.as_secs(), 120);
        (notify.clone(), deadline.clone())
    }

    #[test]
    fn a_task_stays_owned_through_a_late_follow_up_even_after_a_stop() {
        for status in ["completed", "failed", "stopped", "killed"] {
            let mut tasks = Tasks::default();
            let (notify, deadline) = finishing(&mut tasks, status);
            let waiting = tasks.alarm(&notify).unwrap();
            assert!(progress(&[waiting])[0].contains("waiting"));
            assert_eq!(progress(&tasks.started()), [format!("Task one {status}")]);
            assert!(tasks.alarm(&deadline).is_none());
            assert!(tasks.started().is_empty());
        }
    }

    #[test]
    fn the_wait_can_end_early_and_a_missing_follow_up_has_a_deadline() {
        for stop in [true, false] {
            let mut tasks = Tasks::default();
            let (notify, deadline) = finishing(&mut tasks, "completed");
            let released = if stop { tasks.stop("one") } else { tasks.alarm(&deadline).into_iter().collect() };
            let expected =
                if stop { "Task one completed" } else { "Task one completed: No follow-up arrived in two minutes." };
            assert_eq!(progress(&released), [expected]);
            assert!(tasks.alarm(&notify).is_none());
            assert!(tasks.alarm(&deadline).is_none());
            assert!(tasks.started().is_empty());
        }
    }
}
