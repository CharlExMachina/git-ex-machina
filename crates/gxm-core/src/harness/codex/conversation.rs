//! A session on the app-server, as a machine of its own: the handshake, one thread in the
//! session's folder, then its turns, one at a time. Only that thread's traffic counts: a
//! subagent reports on the same connection under a thread of its own, and a turn that's over
//! can still say something late. A turn can be interrupted once Codex has named it, which is
//! when the session hears it started.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use super::asks::{self, Asks, Kind};
use super::failure;
use super::inspect;
use super::notices::{self, Notices};
use super::turn::Turn;
use super::{already_initialized, client, initialized, policy, refusal};
use crate::harness::event::{Ending, Event, Usage};
use crate::harness::redact::redact;
use crate::harness::session::{Protocol, Said};
use crate::harness::{Catalog, Command, History, Inspection, RuntimeMode, Start};

/// Where the conversation is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// `initialize` is out.
    Handshake,
    /// `thread/start` or `thread/resume` is out.
    Opening,
    /// The thread, with no turn running: it takes a prompt or a compaction.
    Idle,
    /// Waiting for the worktree settings before sending the next prompt.
    Reading(u64),
    /// A turn was asked for and Codex hasn't named it yet.
    Starting,
    /// The turn Codex named: what it says is the turn's, and it can be steered or interrupted.
    Live(String),
    /// The thread couldn't be opened. Nothing more happens.
    Closed,
}

/// A request this side made, kept by its id until Codex answers it.
enum Call {
    Initialize,
    Inspect(Inspection, inspect::Pages),
    Open,
    Config(Vec<Value>),
    Turn,
    Compact,
    Steer(String),
    Interrupt,
}

pub(super) struct Conversation {
    /// The session's folder, as the filesystem names it.
    cwd: PathBuf,
    history: History,
    catalog: Option<Catalog>,
    checkpoint: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    native_effort: Option<String>,
    mode: RuntimeMode,
    planning: bool,
    /// The prompt the session opened with, until its turn is asked for.
    opening: Option<Vec<Value>>,
    thread: Option<String>,
    phase: Phase,
    /// The person stopped the turn before Codex named it.
    stop: bool,
    next: u64,
    calls: HashMap<u64, Call>,
    /// Turns that are over, so a late word about one doesn't bring it back.
    ended: HashSet<String>,
    turn: Turn,
    asks: Asks,
    notices: Notices,
}

impl Conversation {
    pub(super) fn new(start: &Start, cwd: PathBuf, catalog: Option<Catalog>) -> Conversation {
        let input = message(&start.prompt, &start.images);
        Conversation {
            cwd,
            history: start.history.clone(),
            catalog,
            checkpoint: None,
            model: start.model.clone(),
            effort: start.effort.clone(),
            native_effort: None,
            mode: start.mode,
            planning: start.planning,
            opening: Some(input),
            thread: None,
            phase: Phase::Handshake,
            stop: false,
            next: 1,
            calls: HashMap::new(),
            ended: HashSet::new(),
            turn: Turn::default(),
            asks: Asks::default(),
            notices: Notices::default(),
        }
    }

    fn call(&mut self, call: Call, method: &str, params: Value) -> Said {
        let id = self.next;
        self.next += 1;
        self.calls.insert(id, call);
        Said::Reply(super::request(id, method, params))
    }

    fn folder(&self) -> String {
        self.cwd.to_string_lossy().into_owned()
    }

    /// Whether the conversation can take a prompt or a compaction now, and why not.
    fn ready(&self) -> Result<(), &'static str> {
        match self.phase {
            Phase::Idle => Ok(()),
            Phase::Handshake | Phase::Opening => Err("Codex is still starting."),
            Phase::Reading(_) | Phase::Starting | Phase::Live(_) => {
                Err("Codex is working on a turn: steer it, or wait for it to end.")
            }
            Phase::Closed => Err("Codex's session didn't start."),
        }
    }

    fn response(&mut self, call: Call, v: &Value) -> Vec<Said> {
        match (call, refusal(v)) {
            (Call::Inspect(topic, _), Some(why)) => {
                vec![event(Event::ReportFailed(format!("{} unavailable. {why}", topic.label())))]
            }
            (Call::Inspect(topic, pages), None) => match pages.read(topic, &v["result"]) {
                inspect::Page::Ready(data) => vec![event(Event::Report(data))],
                inspect::Page::Repeated => vec![event(Event::ReportFailed("Codex repeated a page of servers.".into()))],
                inspect::Page::More(pages, cursor) => vec![self.inspect(topic, pages, Some(&cursor))],
            },
            (Call::Initialize, None) => self.handshaken(),
            (Call::Initialize, Some(_)) if already_initialized(v) => self.handshaken(),
            (Call::Initialize | Call::Open, Some(why)) => self.fail(why),
            (Call::Open, None) => self.opened(&v["result"]),
            (Call::Config(input), _) => {
                let summary = match &v["result"]["config"]["model_reasoning_summary"] {
                    Value::Null if v["result"]["config"].is_object() => Some("auto"),
                    Value::String(s) if matches!(s.as_str(), "auto" | "none" | "detailed" | "concise") => {
                        Some(s.as_str())
                    }
                    _ => None,
                };
                vec![self.start(input, summary)]
            }
            (Call::Turn, None) => match v["result"]["turn"]["id"].as_str() {
                Some(turn) => self.named(turn, true),
                None => self.not_started("Codex started no turn".to_owned()),
            },
            (Call::Turn | Call::Compact, Some(why)) => self.not_started(why),
            (Call::Steer(text), Some(why)) => vec![event(Event::SteerRejected { text, reason: why })],
            (Call::Interrupt, Some(why)) if matches!(self.phase, Phase::Live(_)) => {
                vec![warn(format!("Codex couldn't stop the turn: {why}"))]
            }
            (Call::Compact | Call::Steer(_) | Call::Interrupt, _) => Vec::new(),
        }
    }

    /// The server is up: open the thread in the session's folder.
    fn handshaken(&mut self) -> Vec<Said> {
        self.phase = Phase::Opening;
        let mut params = json!({ "cwd": self.folder() });
        if let Some(model) = &self.model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &self.effort {
            params["config"] = json!({ "model_reasoning_effort": effort });
        }
        let method = match self.history.source() {
            Some(thread) => {
                // Codex can carry on a thread's goal as it loads, before a turn sets the mode, so
                // it loads no freer than the mode (T3 Code's `codexLoadPermissions`).
                let p = policy(self.permissions());
                let sandbox =
                    if self.permissions() == RuntimeMode::FullAccess { "danger-full-access" } else { "read-only" };
                params["threadId"] = json!(thread);
                params["excludeTurns"] = json!(true);
                params["approvalPolicy"] = p.approval;
                params["approvalsReviewer"] = json!(p.reviewer);
                params["sandbox"] = json!(sandbox);
                if let History::Fork { through, .. } = &self.history {
                    if let Some(id) = through {
                        params["lastTurnId"] = json!(id);
                    }
                    "thread/fork"
                } else {
                    "thread/resume"
                }
            }
            None => "thread/start",
        };
        vec![Said::Reply(initialized()), self.call(Call::Open, method, params)]
    }

    /// Codex opened a thread: it must be the one asked for, in the session's folder.
    fn opened(&mut self, r: &Value) -> Vec<Said> {
        let Some(thread) = r["thread"]["id"].as_str().filter(|t| !t.is_empty()) else {
            return self.fail("Codex opened no thread".to_owned());
        };
        match &self.history {
            History::Resume(asked) if asked != thread => {
                return self.fail(format!("Codex opened thread {thread}, not {asked}"));
            }
            History::Fork { session, .. } if session == thread => {
                return self.fail("Codex returned the original thread instead of a fork.".into());
            }
            _ => {}
        }
        let cwd = r["cwd"].as_str().or(r["thread"]["cwd"].as_str());
        if cwd.map(Path::new) != Some(self.cwd.as_path()) {
            let said = cwd.map_or_else(|| "no folder it named".to_owned(), str::to_owned);
            return self.fail(format!("Codex opened the thread in {said}, not {}", self.cwd.display()));
        }
        if self.model.is_none() {
            self.model = r["model"]
                .as_str()
                .or_else(|| r["thread"]["model"].as_str())
                .filter(|m| !m.is_empty())
                .map(str::to_owned);
        }
        self.native_effort = r["reasoningEffort"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        if self.planning && self.model.is_none() {
            return self.fail("Codex did not name a model for Plan mode.".into());
        }
        self.thread = Some(thread.to_owned());
        self.phase = Phase::Idle;
        let mut out = vec![Said::Event(Event::Started { session: thread.to_owned() })];
        if std::mem::take(&mut self.stop) {
            out.push(Said::TurnEnded(Ending::Stopped));
        } else if let Some(input) = self.opening.take() {
            out.extend(self.prepare(input));
        }
        out
    }

    /// The session couldn't open its thread, so its opening turn is over before it began.
    fn fail(&mut self, why: String) -> Vec<Said> {
        self.phase = Phase::Closed;
        self.opening = None;
        vec![Said::TurnEnded(if std::mem::take(&mut self.stop) { Ending::Stopped } else { Ending::Failed(why.into()) })]
    }

    fn permissions(&self) -> RuntimeMode {
        if self.planning { RuntimeMode::ApprovalRequired } else { self.mode }
    }

    fn prepare(&mut self, input: Vec<Value>) -> Vec<Said> {
        let id = self.next;
        self.phase = Phase::Reading(id);
        let params = json!({"cwd": self.folder(), "includeLayers": false});
        vec![self.call(Call::Config(input), "config/read", params), Said::Alarm(Duration::from_secs(2), id.to_string())]
    }

    fn start(&mut self, input: Vec<Value>, summary: Option<&str>) -> Said {
        self.phase = Phase::Starting;
        let p = policy(self.permissions());
        let mut params = json!({
            "threadId": self.thread,
            "cwd": self.folder(),
            "approvalPolicy": p.approval,
            "approvalsReviewer": p.reviewer,
            "sandboxPolicy": p.sandbox,
        });
        params["input"] = Value::Array(input);
        if let Some(summary) = summary {
            params["summary"] = json!(summary);
        }
        super::plan::configure(
            &mut params,
            self.planning,
            self.model.as_deref(),
            self.catalog.as_ref(),
            self.effort.as_deref(),
            self.native_effort.as_deref(),
        );
        self.call(Call::Turn, "turn/start", params)
    }

    /// Codex named a turn: in `turn/start`'s answer, or in `turn/started` (a compaction, or a
    /// turn Codex began by itself). From now on it can be interrupted.
    fn named(&mut self, turn: &str, answered: bool) -> Vec<Said> {
        let adopt = match self.phase {
            Phase::Starting => true,
            Phase::Idle => !answered,
            _ => false,
        };
        if !adopt || self.ended.contains(turn) {
            return Vec::new();
        }
        self.phase = Phase::Live(turn.to_owned());
        self.turn = Turn::default();
        let mut out = vec![Said::TurnStarted];
        if std::mem::take(&mut self.stop) {
            out.push(self.interrupt_turn(turn));
        }
        out
    }

    /// Codex wouldn't start the turn asked for.
    fn not_started(&mut self, why: String) -> Vec<Said> {
        if self.phase != Phase::Starting {
            return Vec::new();
        }
        self.phase = Phase::Idle;
        vec![Said::TurnEnded(if std::mem::take(&mut self.stop) { Ending::Stopped } else { Ending::Failed(why.into()) })]
    }

    fn interrupt_turn(&mut self, turn: &str) -> Said {
        let params = json!({ "threadId": self.thread, "turnId": turn });
        self.call(Call::Interrupt, "turn/interrupt", params)
    }

    fn end_turn(&mut self, turn: &Value) -> Vec<Said> {
        let ending = match turn["status"].as_str() {
            Some("completed") => Ending::Completed,
            Some("interrupted") => Ending::Stopped,
            _ => Ending::Failed(failure::ending(
                failure::reported(&turn["error"]),
                self.turn.error.take(),
                self.turn.reset,
            )),
        };
        let Phase::Live(id) = std::mem::replace(&mut self.phase, Phase::Idle) else { return Vec::new() };
        let mut out = self.asks.end(&id);
        self.checkpoint = (ending == Ending::Completed).then(|| id.clone());
        self.ended.insert(id);
        self.turn = Turn::default();
        out.push(Said::TurnEnded(ending));
        out
    }

    /// A request from Codex: the person is asked what this thread's live turn wants, and
    /// anything else is refused in Codex's terms, so nothing waits on an answer that won't come.
    fn request(&mut self, rpc: &Value, method: &str, params: &Value) -> Vec<Said> {
        let Some(kind) = Kind::of(method) else { return vec![asks::unknown(rpc, method)] };
        let child = params["threadId"].as_str().and_then(|id| self.turn.children.get(id));
        let changes = child.map_or(&self.turn.changes, |c| &c.changes);
        let mut asked = match asks::read(kind, params, &self.cwd, changes) {
            Ok(asked) => asked,
            Err(why) => return asks::refuse(rpc, kind, params, why),
        };
        let Phase::Live(live) = &self.phase else {
            return asked.refuse(rpc, "Declined a request from a turn that's over");
        };
        if self.thread.as_deref() != Some(asked.thread.as_str()) {
            let Some(child) = child.filter(|c| c.allows(asked.turn.as_deref())) else {
                return asked.refuse(rpc, "Declined a subagent's request");
            };
            asked.by_child(&child.name);
        } else if asked.turn.as_ref().is_some_and(|t| t != live) {
            return asked.refuse(rpc, "Declined a request from a turn that's over");
        }
        vec![self.asks.open(rpc, live.clone(), asked)]
    }

    fn inspect(&mut self, topic: Inspection, page: inspect::Pages, cursor: Option<&str>) -> Said {
        let (method, params) =
            inspect::request(topic, self.thread.as_deref().unwrap_or_default(), &self.folder(), cursor);
        self.call(Call::Inspect(topic, page), method, params)
    }

    fn notification(&mut self, method: &str, p: &Value) -> Vec<Said> {
        if method == "account/rateLimits/updated" {
            // Each turn starts with no allowance of its own, so one told between turns is dropped.
            self.turn.reset = failure::reset(&p["rateLimits"]).or(self.turn.reset);
            return inspect::warning(&p["rateLimits"]).into_iter().map(warn).collect();
        }
        if method == "mcpServer/startupStatus/updated" {
            return self.notices.mcp(p, self.thread.as_deref());
        }
        let ours = self.thread.is_some() && p["threadId"].as_str() == self.thread.as_deref();
        let live = match &self.phase {
            Phase::Live(turn) => Some(turn.as_str()),
            _ => None,
        };
        if !ours
            && live.is_some()
            && let Some(parent) = self.thread.as_deref()
        {
            let turn = &mut self.turn;
            return turn.children.notification(parent, method, p, &self.cwd, &mut self.asks, &mut turn.tools);
        }
        let in_turn = ours && live.is_some() && p["turnId"].as_str() == live;
        let ends_turn = ours && live.is_some() && p["turn"]["id"].as_str() == live;
        match method {
            "turn/started" if ours => p["turn"]["id"].as_str().map(|t| self.named(t, false)).unwrap_or_default(),
            "turn/completed" if ends_turn => self.end_turn(&p["turn"]),
            "serverRequest/resolved" if ours => {
                self.asks.resolved(p["threadId"].as_str().unwrap_or_default(), &p["requestId"])
            }
            "warning" if ours => p["message"].as_str().map(|m| vec![warn(m.to_owned())]).unwrap_or_default(),
            "turn/plan/updated" if in_turn => super::plan::steps(&p["plan"]),
            "item/started" if in_turn => self.turn.item_started(&p["item"], &self.cwd, &mut self.asks),
            "item/completed" if in_turn => self.turn.item_completed(&p["item"], &self.cwd, &mut self.asks),
            "item/commandExecution/outputDelta" if in_turn => self.turn.tools.streamed(p),
            "item/autoApprovalReview/completed" if in_turn => self.turn.tools.reviewed(p, None),
            "item/reasoning/summaryTextDelta" if in_turn => {
                self.turn.tools.summarized(p);
                Vec::new()
            }
            "model/rerouted" if in_turn => notices::rerouted(p, None),
            "hook/completed" if in_turn || (ours && p["turnId"].is_null()) => notices::hook(p),
            "item/agentMessage/delta" if in_turn => {
                let (Some(item), Some(text)) = (p["itemId"].as_str(), p["delta"].as_str()) else { return Vec::new() };
                self.turn.streamed.insert(item.to_owned());
                vec![event(Event::Delta { item: item.to_owned(), text: text.to_owned() })]
            }
            "thread/tokenUsage/updated" if in_turn => {
                let usage = &p["tokenUsage"];
                let count = |k: &str| usage["total"][k].as_u64().unwrap_or(0);
                let window = usage["modelContextWindow"].as_u64();
                let (input, output, cached) = (count("inputTokens"), count("outputTokens"), count("cachedInputTokens"));
                vec![event(Event::Usage(Usage { input, output, cached, window }))]
            }
            "error" if in_turn && p["willRetry"].as_bool() == Some(true) => {
                vec![warn(redact(p["error"]["message"].as_str().unwrap_or("Codex is retrying a request")))]
            }
            "error" if in_turn => {
                self.turn.error = Some(failure::reported(&p["error"]));
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
}

impl Protocol for Conversation {
    fn checkpoint(&self) -> Option<&str> {
        self.checkpoint.as_deref()
    }

    fn open(&mut self) -> Vec<Said> {
        let mut params = client();
        params["capabilities"] = json!({"experimentalApi":true,"requiredHumanApproval":true});
        vec![self.call(Call::Initialize, "initialize", params)]
    }

    fn line(&mut self, line: &str) -> Vec<Said> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        let mut out = match (v.get("id"), v["method"].as_str()) {
            (Some(rpc), Some(method)) => self.request(rpc, method, &v["params"]),
            // Only an answer to something this side asked is one.
            (Some(rpc), None) => match rpc.as_u64().and_then(|id| self.calls.remove(&id)) {
                Some(call) => self.response(call, &v),
                None => Vec::new(),
            },
            (None, Some(method)) => self.notification(method, &v["params"]),
            (None, None) => Vec::new(),
        };
        if let Some(thread) = &self.thread {
            out.extend(self.notices.held(thread));
        }
        out
    }

    fn command(&mut self, command: Command) -> Vec<Said> {
        match command {
            Command::Prompt(prompt) => match self.ready() {
                Ok(()) => self.prepare(message(&prompt.text, &prompt.images)),
                Err(why) => vec![warn(why)],
            },
            Command::Compact => match self.ready() {
                Ok(()) => {
                    self.phase = Phase::Starting;
                    let params = json!({ "threadId": self.thread });
                    vec![self.call(Call::Compact, "thread/compact/start", params)]
                }
                Err(why) => vec![warn(why)],
            },
            Command::Steer(text) => match &self.phase {
                Phase::Live(turn) => {
                    let params = json!({ "threadId": self.thread, "expectedTurnId": turn, "input": [words(&text)] });
                    vec![self.call(Call::Steer(text), "turn/steer", params)]
                }
                _ => vec![warn("No turn is running to steer.")],
            },
            Command::Answer(id, answer) => self.asks.answer(id, &answer),
            Command::StopTask(_) => vec![warn("Codex can't stop background tasks.")],
            Command::Inspect(topic) => vec![self.inspect(topic, inspect::Pages::default(), None)],
            Command::SetModel(requested) => {
                let Some(catalog) = &self.catalog else {
                    return vec![warn("Codex did not report its models.")];
                };
                let model = if requested == "default" {
                    catalog.models.first().map(|m| m.id.clone()).unwrap_or_default()
                } else {
                    requested
                };
                if let Err(why) = catalog.validate(Some(&model), self.effort.as_deref(), self.mode) {
                    return vec![warn(why)];
                }
                self.model = Some(model.clone());
                vec![event(Event::ModelChanged(model))]
            }
            Command::SetPlanning(on) => {
                if self.model.is_none() {
                    return vec![warn("Codex did not report its model.")];
                }
                if on && self.catalog.as_ref().is_some_and(|c| !c.modes.contains(&RuntimeMode::ApprovalRequired)) {
                    return vec![warn("This profile does not offer supervised planning.")];
                }
                self.planning = on;
                vec![event(Event::PlanningChanged(on))]
            }
            Command::SetMode(_) if self.planning => vec![warn("Turn off Plan mode before changing permissions.")],
            Command::SetMode(mode) => {
                if self.catalog.as_ref().is_some_and(|catalog| !catalog.modes.contains(&mode)) {
                    return vec![warn(format!("{} is disabled for this Codex profile.", mode.name()))];
                }
                self.mode = mode;
                let mut out = vec![event(Event::ModeChanged(mode))];
                if matches!(self.phase, Phase::Reading(_) | Phase::Starting | Phase::Live(_)) {
                    // A turn keeps the permissions it started with.
                    out.push(event(Event::Progress("Codex takes the new permissions from its next turn.".to_owned())));
                }
                out
            }
        }
    }

    fn cancel_unsent(&mut self) -> bool {
        let Phase::Reading(id) = self.phase else { return false };
        self.calls.remove(&id);
        self.phase = Phase::Idle;
        true
    }

    fn alarm(&mut self, key: &str) -> Vec<Said> {
        let Phase::Reading(id) = self.phase else { return Vec::new() };
        if key.parse() == Ok(id)
            && let Some(Call::Config(input)) = self.calls.remove(&id)
        {
            // A missing config reply leaves the choice with Codex.
            return vec![self.start(input, None)];
        }
        Vec::new()
    }

    fn interrupt(&mut self) -> Vec<Said> {
        if self.cancel_unsent() {
            return vec![Said::TurnEnded(Ending::Stopped)];
        }
        match &self.phase {
            Phase::Live(turn) => {
                let turn = turn.clone();
                vec![self.interrupt_turn(&turn)]
            }
            // Interrupted as soon as Codex names it, or never started.
            Phase::Handshake | Phase::Opening | Phase::Reading(_) | Phase::Starting => {
                self.stop = true;
                Vec::new()
            }
            Phase::Idle | Phase::Closed => Vec::new(),
        }
    }
}

fn message(text: &str, images: &[PathBuf]) -> Vec<Value> {
    let mut input = vec![words(text)];
    input.extend(images.iter().map(|i| json!({ "type": "localImage", "path": i.to_string_lossy() })));
    input
}

fn words(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn event(e: Event) -> Said {
    Said::Event(e)
}

fn warn(why: impl Into<String>) -> Said {
    event(Event::Warning(why.into()))
}
