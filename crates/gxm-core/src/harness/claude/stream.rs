use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

use super::super::session::{Protocol, Said};
use super::super::{Catalog, Command, Ending, Event, Inspection, RuntimeMode, Usage};
use super::control::Controls;
use super::notices::{self, Notices};
use super::results::Calls;
use super::{INIT_ID, initialize, inspect, mode};

const SETTINGS: &str = "gxm-settings";

enum FirstPrompt {
    Initializing(String),
    AwaitingSettings(String),
}

enum Control {
    Plan(bool),
    Inspect(Inspection),
    Mode(RuntimeMode),
    Model(String),
}

pub(super) struct Stream {
    prompt: Option<FirstPrompt>,
    delivery: super::delivery::Delivery,
    pub images: Vec<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub requested: RuntimeMode,
    pub planning: bool,
    pub(super) summaries: Option<bool>,
    uncertain: bool,
    pub calls: Calls,
    /// What the turn said about limits and sign-in, for its result.
    seen: super::failure::Seen,
    notices: Notices,
    pending: Controls,
    tasks: super::tasks::Tasks,
    session: Option<String>,
    pub forked_from: Option<String>,
    checkpoint: Option<String>,
    current: Option<String>,
    preview: Option<String>,
    catalog: Option<Catalog>,
    waiting: Option<(String, Control)>,
    change_id: u64,
    wrote_text: bool,
}

impl Stream {
    pub fn new(prompt: &str) -> Stream {
        Stream {
            prompt: Some(FirstPrompt::Initializing(prompt.to_owned())),
            delivery: Default::default(),
            images: Vec::new(),
            model: None,
            effort: None,
            requested: RuntimeMode::ApprovalRequired,
            planning: false,
            summaries: None,
            uncertain: false,
            calls: Calls::default(),
            seen: Default::default(),
            notices: Notices::default(),
            pending: Controls::default(),
            tasks: Default::default(),
            session: None,
            forked_from: None,
            checkpoint: None,
            current: None,
            preview: None,
            catalog: None,
            waiting: None,
            change_id: 0,
            wrote_text: false,
        }
    }

    fn message(&mut self, text: String, steer: bool) -> Vec<Said> {
        let content = if self.images.is_empty() {
            Value::String(text)
        } else {
            let mut blocks = vec![json!({"type":"text","text":text})];
            for path in std::mem::take(&mut self.images) {
                match image(&path) {
                    Ok(block) => blocks.push(block),
                    Err(why) => return vec![Said::TurnEnded(Ending::Failed(why.into()))],
                }
            }
            Value::Array(blocks)
        };
        let mut message = json!({
            "type":"user","message":{"role":"user","content":content},"parent_tool_use_id":null,
        });
        if !steer {
            self.checkpoint = None;
        }
        let moves = self.delivery.stamp(&mut message, steer);
        [vec![Said::Reply(message.to_string())], moves].concat()
    }

    fn validate(&mut self, response: &Value) -> Result<(), String> {
        let actual = &response["current_permission_mode"];
        if self.planning {
            if actual != "plan" {
                return Err("Claude Code did not confirm Plan mode.".into());
            }
        } else if !actual.is_null() && runtime(actual) != Some(self.requested) {
            let reported = runtime(actual).map_or("an unknown mode", RuntimeMode::name);
            return Err(format!(
                "Requested {} but Claude Code reported {reported}. Check the provider's permission settings.",
                self.requested.name()
            ));
        }
        if let Some(rows) = response["models"].as_array() {
            let catalog = super::catalog(response)?;
            let model = self.model.as_deref().map(|name| {
                rows.iter()
                    .find(|m| m["resolvedModel"] == name)
                    .and_then(|m| m["value"].as_str())
                    .map(|v| if v == "default" { "" } else { v })
                    .unwrap_or(name)
            });
            catalog.validate(model, self.effort.as_deref(), self.requested)?;
            self.catalog = Some(catalog);
        }
        Ok(())
    }

    fn release_prompt(&mut self) -> Vec<Said> {
        if let Some(FirstPrompt::AwaitingSettings(text)) =
            self.prompt.take_if(|p| matches!(p, FirstPrompt::AwaitingSettings(_)))
        {
            return self.message(text, false);
        }
        Vec::new()
    }

    fn response(&mut self, reply: &Value) -> Vec<Said> {
        let reason = || reply["error"].as_str().unwrap_or("Claude Code refused the request.").to_owned();
        match reply["request_id"].as_str() {
            Some(INIT_ID) => {
                let Some(FirstPrompt::Initializing(prompt)) =
                    self.prompt.take_if(|p| matches!(p, FirstPrompt::Initializing(_)))
                else {
                    return Vec::new();
                };
                if reply["subtype"] != "success" {
                    return vec![Said::TurnEnded(Ending::Failed(reason().into()))];
                }
                if let Err(why) = self.validate(&reply["response"]) {
                    return vec![Said::TurnEnded(Ending::Failed(why.into()))];
                }
                if self.summaries.is_some() {
                    return self.message(prompt, false);
                }
                self.prompt = Some(FirstPrompt::AwaitingSettings(prompt));
                vec![Said::Alarm(Duration::from_millis(500), SETTINGS.into())]
            }
            Some(SETTINGS) if self.summaries.is_none() => {
                let settings = &reply["response"]["effective"];
                let enabled = settings["alwaysThinkingEnabled"] != false && settings["showThinkingSummaries"] != false;
                self.summaries = Some(enabled);
                let mut out = Vec::new();
                if enabled && reply["subtype"] == "success" && settings.is_object() {
                    // Only change display. The profile controls its own thinking budget.
                    let request = json!({"subtype":"set_max_thinking_tokens","thinking_display":"summarized"});
                    out.push(control("gxm-summaries", &request));
                }
                out.extend(self.release_prompt());
                out
            }
            Some(id) if self.waiting.as_ref().is_some_and(|(key, _)| key == id) => {
                let Some((_, setting)) = self.waiting.take() else { return Vec::new() };
                let event = if reply["subtype"] == "success" {
                    self.changed(setting, &reply["response"])
                } else if let Control::Inspect(topic) = setting {
                    Event::ReportFailed(format!("{} unavailable. {}", topic.label(), reason()))
                } else {
                    Event::SettingRejected(reason())
                };
                vec![Said::Event(event)]
            }
            _ => self.delivery.response(reply).or_else(|| self.tasks.response(reply)).unwrap_or_default(),
        }
    }

    fn changed(&mut self, setting: Control, reply: &Value) -> Event {
        match setting {
            Control::Inspect(topic) => Event::Report(inspect::report(topic, reply)),
            Control::Model(model) => {
                self.model = (model != "default").then(|| model.clone());
                Event::ModelChanged(model)
            }
            Control::Mode(requested) => {
                if runtime(&reply["mode"]) != Some(requested) {
                    return self.mismatch(reply);
                }
                self.uncertain = false;
                self.requested = requested;
                Event::ModeChanged(requested)
            }
            Control::Plan(on) => {
                let matches =
                    if on { reply["mode"] == "plan" } else { runtime(&reply["mode"]) == Some(self.requested) };
                if !matches {
                    return self.mismatch(reply);
                }
                self.uncertain = false;
                self.planning = on;
                Event::PlanningChanged(on)
            }
        }
    }

    fn mismatch(&mut self, reply: &Value) -> Event {
        self.uncertain = true;
        let actual = runtime(&reply["mode"]).map_or("an unknown mode", RuntimeMode::name);
        Event::SettingRejected(format!(
            "Claude Code reported {actual}. Confirm permissions again before sending a prompt."
        ))
    }

    fn change(&mut self, setting: Control, request: &Value) -> Vec<Said> {
        self.change_id += 1;
        let key = format!("gxm-change-{}", self.change_id);
        let reply = control(&key, request);
        self.waiting = Some((key, setting));
        vec![reply]
    }

    fn init(&mut self, frame: &Value) -> Vec<Said> {
        let Some(id) = frame["session_id"].as_str().filter(|s| !s.is_empty()) else {
            return vec![Said::TurnEnded(Ending::Failed("Claude Code returned no session id.".into()))];
        };
        let mut said = Vec::new();
        if self.forked_from.as_deref() == Some(id) {
            return vec![Said::TurnEnded(Ending::Failed("Claude Code did not open a new session.".into()))];
        }
        if self.session.as_deref() != Some(id) {
            self.session = Some(id.to_owned());
            said.push(Said::Event(Event::Started { session: id.to_owned() }));
        }
        self.seen = Default::default();
        self.checkpoint = None;
        said.push(Said::TurnStarted);
        said.extend(self.tasks.started());
        said
    }

    fn partial(&mut self, event: &Value) -> Vec<Said> {
        match event["type"].as_str() {
            Some("message_start") => self.current = event["message"]["id"].as_str().map(str::to_owned),
            Some("content_block_delta") if event["delta"]["type"] == "text_delta" => {
                if let (Some(id), Some(text)) = (&self.current, event["delta"]["text"].as_str()) {
                    let item = format!("{id}:{}", event["index"].as_u64().unwrap_or_default());
                    self.preview = Some(item.clone());
                    return vec![Said::Event(Event::Delta { item, text: text.to_owned() })];
                }
            }
            _ => {}
        }
        Vec::new()
    }

    pub fn text(&mut self, text: &str) -> Said {
        self.wrote_text = true;
        match self.preview.take() {
            Some(item) => Said::Event(Event::Message { item, text: text.to_owned() }),
            None => Said::Event(Event::Text(text.to_owned())),
        }
    }

    fn finish(&mut self, frame: &Value) -> Vec<Said> {
        if self.session.as_ref().is_some_and(|id| frame["session_id"].as_str().is_some_and(|v| v != id)) {
            return Vec::new();
        }
        let mut said = Vec::new();
        let ending = std::mem::take(&mut self.seen).ending(frame);
        if !self.wrote_text
            && ending == Ending::Completed
            && let Some(text) = frame["result"].as_str().filter(|s| !s.trim().is_empty())
        {
            said.push(self.text(text));
        }
        if let Some(u) = frame["usage"].as_object() {
            let tokens = |name: &str| u.get(name).and_then(Value::as_u64).unwrap_or_default();
            let window = frame["modelUsage"]
                .as_object()
                .and_then(|models| models.values().find_map(|s| s["contextWindow"].as_u64()));
            said.push(Said::Event(Event::Usage(Usage {
                input: tokens("input_tokens") + tokens("cache_creation_input_tokens"),
                cached: tokens("cache_read_input_tokens"),
                output: tokens("output_tokens"),
                window,
            })));
        }
        self.current = None;
        self.preview = None;
        self.wrote_text = false;
        said.extend(self.calls.refused(frame));
        said.push(Said::TurnEnded(ending));
        self.calls = Calls::default();
        self.delivery.hold_if_queued(&mut said);
        if matches!(said.last(), Some(Said::TurnEnded(_))) {
            self.tasks.settled();
        }
        said
    }
}

impl Protocol for Stream {
    fn checkpoint(&self) -> Option<&str> {
        self.checkpoint.as_deref()
    }

    fn open(&mut self) -> Vec<Said> {
        vec![Said::Reply(initialize()), control(SETTINGS, &json!({"subtype":"get_settings"}))]
    }

    fn line(&mut self, line: &str) -> Vec<Said> {
        let Ok(v) = serde_json::from_str::<Value>(line) else { return Vec::new() };
        // A subagent's messages name its call; its permission requests name it inside the request.
        let root =
            [&v["parent_tool_use_id"], &v["agent_id"], &v["request"]["agent_id"]].iter().all(|id| !id.is_string());
        if root && !self.delivery.belongs(&v) {
            if v["type"] == "control_request" {
                return vec![super::control::error(&v["request_id"], "That turn is no longer active")];
            }
            return Vec::new();
        }
        let mut said = match (v["type"].as_str(), v["subtype"].as_str()) {
            (Some("command_lifecycle"), _) => self.delivery.lifecycle(&v),
            (Some("control_request"), _) => {
                let said = self.pending.receive(&v, !root);
                self.calls.asked(&said, &v["request"]);
                said
            }
            (Some("control_cancel_request"), _) => self.pending.cancel(&v),
            (Some("control_response"), _) => self.response(&v["response"]),
            (Some("system"), Some("init")) if root => {
                let mut said = self.init(&v);
                said.extend(self.notices.servers(&v));
                said
            }
            (Some("system"), Some("api_retry")) => vec![Said::Event(Event::Warning(self.seen.retry(&v)))],
            (Some("system"), Some("compact_boundary")) => {
                vec![Said::Event(Event::Progress("Conversation compacted".into()))]
            }
            (Some("system"), Some("task_started" | "task_notification" | "task_progress" | "task_updated")) => {
                self.tasks.frame(&v, self.calls.agent(&v))
            }
            (Some("system"), Some("permission_denied")) => {
                self.calls.denied(&v);
                Vec::new()
            }
            (Some("system"), Some("model_refusal_fallback" | "informational" | "status")) => notices::system(&v),
            (Some("rate_limit_event"), _) => {
                self.seen.rate_limit(&v["rate_limit_info"]);
                inspect::warning(&v["rate_limit_info"]).into_iter().map(|w| Said::Event(Event::Warning(w))).collect()
            }
            (Some("stream_event"), _) if root => self.partial(&v["event"]),
            (Some("assistant"), _) if root => {
                self.checkpoint = v["uuid"].as_str().map(str::to_owned);
                if self.seen.reply(&v) { Vec::new() } else { self.assistant(&v["message"]) }
            }
            (Some("assistant"), _) => self.calls.child(&v),
            (Some("user"), _) => self.calls.results(&v["message"]["content"], &v["tool_use_result"]),
            (Some("result"), _) if root => self.finish(&v),
            _ => Vec::new(),
        };
        if root {
            said.extend(self.delivery.track(&v));
        }
        said
    }

    fn alarm(&mut self, key: &str) -> Vec<Said> {
        if key == SETTINGS {
            return self.release_prompt();
        }
        if let Some(update) = self.tasks.alarm(key) {
            return vec![update];
        }
        self.delivery.alarm(key)
    }

    fn cancel_unsent(&mut self) -> bool {
        self.prompt.take().is_some()
    }

    fn keeps(&self, id: super::super::AskId) -> bool {
        self.pending.keeps(id)
    }

    fn interrupt(&mut self) -> Vec<Said> {
        self.calls.stopping = true;
        self.delivery.interrupt();
        vec![control("gxm-interrupt", &json!({"subtype":"interrupt","cancel_queued":true}))]
    }

    fn command(&mut self, command: Command) -> Vec<Said> {
        if self.waiting.is_some() && !matches!(command, Command::Answer(..)) {
            return vec![Said::Event(Event::Warning("Wait for Claude Code to respond.".into()))];
        }
        match command {
            Command::Answer(id, answer) => {
                self.calls.answered(id, &answer);
                self.pending.answer(id, answer)
            }
            Command::Prompt(_) | Command::Steer(_) | Command::Compact if self.uncertain => {
                vec![Said::Event(Event::Warning("Confirm permissions before sending another prompt.".into()))]
            }
            Command::SetPlanning(on) => {
                let policy = if on { "plan" } else { mode(self.requested) };
                self.change(Control::Plan(on), &json!({"subtype":"set_permission_mode","mode":policy}))
            }
            Command::SetMode(_) if self.planning => {
                vec![Said::Event(Event::SettingRejected("Turn off Plan mode before changing permissions.".into()))]
            }
            Command::Prompt(prompt) => {
                self.images = prompt.images;
                self.message(prompt.text, false)
            }
            Command::Steer(prompt) => self.message(prompt, true),
            Command::StopTask(id) => self.tasks.stop(&id),
            Command::Compact => self.message("/compact".to_owned(), false),
            Command::Inspect(topic) => self.change(Control::Inspect(topic), &inspect::request(topic)),
            Command::SetMode(requested) => {
                if self.catalog.as_ref().is_some_and(|catalog| !catalog.modes.contains(&requested)) {
                    return vec![Said::Event(Event::SettingRejected(format!(
                        "{} is disabled for this profile.",
                        requested.name()
                    )))];
                }
                self.change(Control::Mode(requested), &json!({"subtype":"set_permission_mode","mode":mode(requested)}))
            }
            Command::SetModel(name) => {
                let Some(catalog) = &self.catalog else {
                    return vec![Said::Event(Event::SettingRejected("Claude Code did not list its models.".into()))];
                };
                let id = (name != "default").then_some(name.as_str());
                if let Err(why) = catalog.validate(id, self.effort.as_deref(), self.requested) {
                    return vec![Said::Event(Event::SettingRejected(why))];
                }
                let request = json!({"subtype":"set_model","model":id});
                self.change(Control::Model(name), &request)
            }
        }
    }
}

fn control(id: &str, request: &Value) -> Said {
    Said::Reply(json!({"type":"control_request","request_id":id,"request":request}).to_string())
}

fn runtime(value: &Value) -> Option<RuntimeMode> {
    match value.as_str()? {
        "default" | "manual" => Some(RuntimeMode::ApprovalRequired),
        "acceptEdits" => Some(RuntimeMode::AutoAcceptEdits),
        "auto" => Some(RuntimeMode::Auto),
        "bypassPermissions" => Some(RuntimeMode::FullAccess),
        _ => None,
    }
}

fn image(path: &std::path::Path) -> Result<Value, String> {
    use std::io::Read as _;
    const LIMIT: u64 = 5 * 1024 * 1024;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > LIMIT {
        return Err(format!("{} exceeds 5 MiB.", path.display()));
    }
    let mime = match &bytes[..] {
        [0x89, b'P', b'N', b'G', 13, 10, 26, 10, ..] => "image/png",
        [255, 216, 255, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        _ => return Err(format!("{} is not a supported image.", path.display())),
    };
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}))
}
