//! What Codex asks the person, and how their answer goes back in Codex's own terms: a decision
//! on a command or a file change, a grant of exactly the permissions it asked for, an answer to
//! an MCP server's elicitation, or answers to the agent's questions. Nothing is granted without
//! the person: the runtime mode is Codex's to apply, so Codex only asks what that mode leaves
//! to a person.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::harness::event::{Event, FileEdit};
use crate::harness::session::Said;
use crate::harness::{Answer, ApprovalKind, Ask, AskId, Choice, Question, Request};

/// A request Codex can make of a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Command,
    FileChange,
    Permissions,
    Elicitation,
    UserInput,
    /// A call to a tool the client offers. git-ex-machina offers none.
    DynamicTool,
}

impl Kind {
    pub(super) fn of(method: &str) -> Option<Kind> {
        Some(match method {
            "item/commandExecution/requestApproval" => Kind::Command,
            "item/fileChange/requestApproval" => Kind::FileChange,
            "item/permissions/requestApproval" => Kind::Permissions,
            "mcpServer/elicitation/request" => Kind::Elicitation,
            "item/tool/requestUserInput" => Kind::UserInput,
            "item/tool/call" => Kind::DynamicTool,
            _ => return None,
        })
    }

    /// Codex's answer when the person isn't asked: declined, nothing granted, nothing answered.
    fn refusal(self) -> Value {
        match self {
            Kind::Command | Kind::FileChange => json!({ "decision": "decline" }),
            Kind::Permissions => json!({ "permissions": {}, "scope": "turn" }),
            // `cancel` leaves nothing behind, where a `decline` can be kept as the person's.
            Kind::Elicitation => json!({ "action": "cancel" }),
            Kind::UserInput => json!({ "answers": {} }),
            Kind::DynamicTool => json!({ "contentItems": [], "success": false }),
        }
    }
}

/// A request Codex made, read: whose it is, what to ask, and how an answer goes back.
pub(super) struct Asked {
    pub(super) thread: String,
    /// The turn it belongs to. An MCP server may not say.
    pub(super) turn: Option<String>,
    kind: Kind,
    ask: Ask,
    reply: Reply,
}

impl Asked {
    /// Refuses it in Codex's terms, with a warning that says what was refused and why.
    pub(super) fn refuse(&self, rpc: &Value, why: &str) -> Vec<Said> {
        vec![reply(rpc, self.kind.refusal()), warn(format!("{why}: {}", self.ask.description()))]
    }
}

/// Reads a request of `kind`. An error says why it can't be asked; it's refused with [`refuse`].
pub(super) fn read(
    kind: Kind,
    p: &Value,
    cwd: &Path,
    changes: &HashMap<String, Vec<FileEdit>>,
) -> Result<Asked, String> {
    let unreadable = |what: &str| format!("Declined a request from Codex that git-ex-machina can't read ({what})");
    let thread = p["threadId"].as_str().ok_or_else(|| unreadable("no thread"))?.to_owned();
    let turn = p["turnId"].as_str().map(str::to_owned);
    if turn.is_none() && kind != Kind::Elicitation {
        return Err(unreadable("no turn"));
    }
    let (request, reply) = match kind {
        Kind::Command => (command(p), Reply::Decision),
        Kind::FileChange => (file_change(p, cwd, changes), Reply::Decision),
        Kind::Permissions => {
            let profile: Profile = serde_json::from_value(p["permissions"].clone())
                .map_err(|e| format!("Declined permissions git-ex-machina can't read ({e})"))?;
            let reason = p["reason"].as_str().filter(|r| !r.trim().is_empty());
            let detail =
                format!("More access: {}", profile.describe()) + &reason.map(|r| format!("\n{r}")).unwrap_or_default();
            (Request::Approval { kind: ApprovalKind::Permissions, detail, allow_session: true }, Reply::Grant(profile))
        }
        Kind::Elicitation => elicitation(p).map_err(|what| unreadable(&what))?,
        Kind::UserInput => (questions(p).ok_or_else(|| unreadable("its questions"))?, Reply::Answers),
        Kind::DynamicTool => return Err("Declined a tool call: git-ex-machina gives Codex no tools of its own".into()),
    };
    Ok(Asked { thread, turn, kind, ask: Ask { id: AskId::fresh(), request }, reply })
}

/// Refuses a request that couldn't be read, so Codex never waits on it.
pub(super) fn refuse(rpc: &Value, kind: Kind, why: String) -> Vec<Said> {
    vec![reply(rpc, kind.refusal()), warn(why)]
}

/// Answers a request no client is expected to understand.
pub(super) fn unknown(rpc: &Value, method: &str) -> Said {
    let error = json!({ "code": -32601, "message": format!("git-ex-machina doesn't handle {method}") });
    Said::Reply(json!({ "id": rpc, "error": error }).to_string())
}

fn reply(rpc: &Value, result: Value) -> Said {
    let mut reply = json!({ "id": rpc });
    reply["result"] = result;
    Said::Reply(reply.to_string())
}

fn warn(why: impl Into<String>) -> Said {
    Said::Event(Event::Warning(why.into()))
}

fn command(p: &Value) -> Request {
    let command = p["command"].as_str().filter(|c| !c.trim().is_empty());
    let mut detail = match (p["networkApprovalContext"]["host"].as_str(), command) {
        (Some(host), Some(c)) => format!("Reach {host} over the network\n{c}"),
        (Some(host), None) => format!("Reach {host} over the network"),
        (None, Some(c)) => c.to_owned(),
        (None, None) => "Run a command".to_owned(),
    };
    if let Some(reason) = p["reason"].as_str().filter(|r| !r.trim().is_empty()) {
        detail = format!("{detail}\n{reason}");
    }
    // Codex lists what it accepts only when it limits them.
    let offered = p["availableDecisions"].as_array();
    let allow_session = offered.is_none_or(|d| d.iter().any(|d| d == "acceptForSession"));
    Request::Approval { kind: ApprovalKind::Command, detail, allow_session }
}

/// A file change names only its item, so the files are the ones that item said it changes.
fn file_change(p: &Value, cwd: &Path, changes: &HashMap<String, Vec<FileEdit>>) -> Request {
    let files = p["itemId"].as_str().and_then(|item| changes.get(item)).filter(|f| !f.is_empty());
    let mut detail = match files {
        Some(files) => {
            let each: Vec<String> = files.iter().map(|f| format!("{} {}", f.change.word(), f.path)).collect();
            format!("Change files: {}", each.join(", "))
        }
        None => "Change files".to_owned(),
    };
    if let Some(root) = p["grantRoot"].as_str() {
        let root = Path::new(root).strip_prefix(cwd).map_or_else(|_| root.to_owned(), |r| r.display().to_string());
        detail = format!("{detail}\nWrite access to {}", if root.is_empty() { "this folder" } else { &root });
    }
    if let Some(reason) = p["reason"].as_str().filter(|r| !r.trim().is_empty()) {
        detail = format!("{detail}\n{reason}");
    }
    Request::Approval { kind: ApprovalKind::Edit, detail, allow_session: true }
}

/// The agent's own questions (`request_user_input`): one answer each, a choice or its own words.
fn questions(p: &Value) -> Option<Request> {
    let asked = p["questions"].as_array().filter(|q| !q.is_empty())?;
    let questions = asked.iter().map(|q| {
        let options: Vec<Choice> = q["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                let label = o["label"].as_str()?.to_owned();
                Some(Choice { label, description: o["description"].as_str().unwrap_or_default().to_owned() })
            })
            .collect();
        let free_text = q["isOther"].as_bool() == Some(true) || options.is_empty();
        let prompt = q["question"].as_str()?.to_owned();
        Some(Question { id: q["id"].as_str()?.to_owned(), prompt, options, multiple: false, free_text })
    });
    Some(Request::Questions(questions.collect::<Option<_>>()?))
}

/// An MCP server's elicitation: a link to open, a yes or no (a form with no fields, as Codex
/// asks before an MCP tool call), or a form to fill in.
fn elicitation(p: &Value) -> Result<(Request, Reply), String> {
    let server = p["serverName"].as_str().unwrap_or("An MCP server");
    let head = format!("{server}: {}", p["message"].as_str().unwrap_or_default());
    match p["mode"].as_str() {
        Some("url") => {
            let url = p["url"].as_str().ok_or("a link without a URL")?;
            let detail = format!("{head}\n{url}");
            Ok((Request::Approval { kind: ApprovalKind::Elicitation, detail, allow_session: false }, Reply::Url))
        }
        Some("form" | "openai/form" | "openaiForm") => {
            let props = p["requestedSchema"]["properties"].as_object().ok_or("a form without fields")?;
            let fields = props.iter().map(|(key, s)| Field::read(key, s)).collect::<Result<Vec<_>, _>>()?;
            if fields.is_empty() {
                let persist = &p["_meta"]["persist"];
                let session =
                    persist == "session" || persist.as_array().is_some_and(|p| p.iter().any(|p| p == "session"));
                let tool = p["_meta"]["codex_approval_kind"] == "mcp_tool_call";
                let kind = if tool { ApprovalKind::Tool } else { ApprovalKind::Elicitation };
                return Ok((
                    Request::Approval { kind, detail: head, allow_session: session },
                    Reply::Consent { session },
                ));
            }
            let questions = fields.iter().enumerate().map(|(i, f)| f.question((i == 0).then_some(&head))).collect();
            Ok((Request::Questions(questions), Reply::Form(fields)))
        }
        _ => Err("a kind of MCP request it doesn't know".to_owned()),
    }
}

/// How an answer goes back to Codex.
enum Reply {
    /// Codex's own decisions on a command or a file change.
    Decision,
    /// Exactly the permissions asked for, for the turn or the session.
    Grant(Profile),
    /// An MCP link: accepting is the person's consent to open it.
    Url,
    /// An MCP yes or no, which can hold for the session when the server says it may.
    Consent { session: bool },
    /// An MCP form's fields, typed as the server asked.
    Form(Vec<Field>),
    /// The agent's questions, answered by question id.
    Answers,
}

impl Reply {
    fn respond(&self, answer: &Answer) -> Result<Value, String> {
        Ok(match (self, answer) {
            (Reply::Decision, Answer::Allow) => json!({ "decision": "accept" }),
            (Reply::Decision, Answer::AllowSession) => json!({ "decision": "acceptForSession" }),
            (Reply::Decision, Answer::Deny) => json!({ "decision": "decline" }),
            (Reply::Decision, Answer::Cancel) => json!({ "decision": "cancel" }),
            (Reply::Grant(p), Answer::Allow) => json!({ "permissions": grant(p)?, "scope": "turn" }),
            (Reply::Grant(p), Answer::AllowSession) => json!({ "permissions": grant(p)?, "scope": "session" }),
            (Reply::Grant(_), Answer::Deny | Answer::Cancel) => json!({ "permissions": {}, "scope": "turn" }),
            (Reply::Url | Reply::Consent { .. } | Reply::Form(_), Answer::Deny) => json!({ "action": "decline" }),
            (Reply::Url | Reply::Consent { .. } | Reply::Form(_), Answer::Cancel) => json!({ "action": "cancel" }),
            (Reply::Url, Answer::Allow) => json!({ "action": "accept" }),
            (Reply::Consent { .. }, Answer::Allow) => json!({ "action": "accept", "content": {} }),
            (Reply::Consent { session: true }, Answer::AllowSession) => {
                json!({ "action": "accept", "content": {}, "_meta": { "persist": "session" } })
            }
            (Reply::Form(fields), Answer::Submit(values)) => {
                let content = fields
                    .iter()
                    .map(|f| Ok((f.key.clone(), f.value(values.get(&f.key).map_or(&[][..], Vec::as_slice))?)))
                    .collect::<Result<Map<String, Value>, String>>()?;
                json!({ "action": "accept", "content": content })
            }
            (Reply::Answers, Answer::Submit(values)) => {
                let answers: Map<String, Value> =
                    values.iter().map(|(id, items)| (id.clone(), json!({ "answers": items }))).collect();
                json!({ "answers": answers })
            }
            (Reply::Answers, Answer::Deny | Answer::Cancel) => json!({ "answers": {} }),
            _ => return Err("That answer doesn't fit what Codex asked.".to_owned()),
        })
    }
}

fn grant(p: &Profile) -> Result<Value, String> {
    serde_json::to_value(p).map_err(|e| e.to_string())
}

/// One field of an MCP form.
struct Field {
    key: String,
    label: String,
    kind: FieldKind,
}

enum FieldKind {
    Text,
    Number {
        integer: bool,
    },
    Flag,
    /// Values by the label a person reads for each.
    Pick {
        choices: Vec<(String, String)>,
        many: bool,
    },
}

const YES: &str = "Yes";
const NO: &str = "No";

impl Field {
    fn read(key: &str, s: &Value) -> Result<Field, String> {
        let label = s["title"].as_str().or(s["description"].as_str()).unwrap_or(key).to_owned();
        let kind = match s["type"].as_str() {
            Some("boolean") => FieldKind::Flag,
            Some("number") => FieldKind::Number { integer: false },
            Some("integer") => FieldKind::Number { integer: true },
            Some("string") => choices(s).map_or(FieldKind::Text, |choices| FieldKind::Pick { choices, many: false }),
            Some("array") => {
                let choices = choices(&s["items"]).ok_or_else(|| format!("a list field, {key}, with no choices"))?;
                FieldKind::Pick { choices, many: true }
            }
            _ => return Err(format!("a field, {key}, of a kind it doesn't know")),
        };
        Ok(Field { key: key.to_owned(), label, kind })
    }

    fn question(&self, head: Option<&String>) -> Question {
        let prompt = head.map_or_else(|| self.label.clone(), |h| format!("{h}\n{}", self.label));
        let (labels, multiple, free_text) = match &self.kind {
            FieldKind::Text | FieldKind::Number { .. } => (Vec::new(), false, true),
            FieldKind::Flag => (vec![YES, NO], false, false),
            FieldKind::Pick { choices, many } => (choices.iter().map(|(l, _)| l.as_str()).collect(), *many, false),
        };
        let options = labels.into_iter().map(|l| Choice { label: l.to_owned(), description: String::new() }).collect();
        Question { id: self.key.clone(), prompt, options, multiple, free_text }
    }

    /// The answer as the value the server's schema asks for.
    fn value(&self, items: &[String]) -> Result<Value, String> {
        let first = items.first().map(|i| i.trim()).ok_or_else(|| format!("{} needs an answer", self.label))?;
        match &self.kind {
            FieldKind::Text => Ok(json!(first)),
            FieldKind::Number { integer: true } => {
                first.parse::<i64>().map(Value::from).map_err(|_| self.needs("a whole number"))
            }
            FieldKind::Number { integer: false } => {
                let n = first.parse::<f64>().ok().and_then(serde_json::Number::from_f64);
                n.map(Value::Number).ok_or_else(|| self.needs("a number"))
            }
            FieldKind::Flag => Ok(json!(first == YES)),
            FieldKind::Pick { choices, many } => {
                let value = |item: &String| choices.iter().find(|(l, _)| l == item).map(|(_, v)| json!(v));
                let values = items
                    .iter()
                    .map(value)
                    .collect::<Option<Vec<Value>>>()
                    .ok_or_else(|| self.needs("one of its choices"))?;
                Ok(if *many { Value::Array(values) } else { values.into_iter().next().unwrap_or_default() })
            }
        }
    }

    fn needs(&self, what: &str) -> String {
        format!("{} needs {what}.", self.label)
    }
}

/// An enum's values with the label a person reads for each: `oneOf`/`anyOf` titles,
/// `enumNames`, or the values themselves. None when there are none.
fn choices(s: &Value) -> Option<Vec<(String, String)>> {
    let pairs: Vec<(String, String)> = match s["oneOf"].as_array().or(s["anyOf"].as_array()) {
        Some(options) => options
            .iter()
            .filter_map(|o| {
                let v = o["const"].as_str()?;
                Some((o["title"].as_str().unwrap_or(v).to_owned(), v.to_owned()))
            })
            .collect(),
        None => {
            let names = s["enumNames"].as_array();
            let values = s["enum"].as_array()?.iter().enumerate();
            values
                .filter_map(|(i, v)| {
                    let v = v.as_str()?;
                    let name = names.and_then(|n| n.get(i)).and_then(Value::as_str).unwrap_or(v);
                    Some((name.to_owned(), v.to_owned()))
                })
                .collect()
        }
    };
    // A label must name one value, or an answer can't be read back.
    let labels: HashSet<&String> = pairs.iter().map(|(l, _)| l).collect();
    let pairs =
        if labels.len() == pairs.len() { pairs } else { pairs.into_iter().map(|(_, v)| (v.clone(), v)).collect() };
    (!pairs.is_empty()).then_some(pairs)
}

/// Permissions Codex asks for (`RequestPermissionProfile`), and what a yes grants: the same,
/// field for field. A request with anything else in it can't be shown faithfully, so it's
/// declined rather than read in part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Profile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_system: Option<FileSystem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    network: Option<Network>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FileSystem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    read: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    write: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entries: Option<Vec<Entry>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    glob_scan_max_depth: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    access: Access,
    path: FsPath,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Access {
    Read,
    Write,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum FsPath {
    Path { path: String },
    GlobPattern { pattern: String },
    Special { value: Special },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Special {
    Root,
    Minimal,
    ProjectRoots {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subpath: Option<String>,
    },
    Tmpdir,
    SlashTmp,
    Unknown {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subpath: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Network {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
}

impl Profile {
    /// What it grants, on one line: `write src, notes; network access`.
    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(fs) = &self.file_system {
            for (word, paths) in [("read", &fs.read), ("write", &fs.write)] {
                if let Some(paths) = paths.as_ref().filter(|p| !p.is_empty()) {
                    parts.push(format!("{word} {}", paths.join(", ")));
                }
            }
            for e in fs.entries.iter().flatten() {
                let word = match e.access {
                    Access::Read => "read",
                    Access::Write => "write",
                    Access::Deny => "no access to",
                };
                parts.push(format!("{word} {}", e.path.describe()));
            }
        }
        if self.network.as_ref().and_then(|n| n.enabled) == Some(true) {
            parts.push("network access".to_owned());
        }
        if parts.is_empty() { "nothing named".to_owned() } else { parts.join("; ") }
    }
}

impl FsPath {
    fn describe(&self) -> String {
        let under =
            |base: &str, sub: &Option<String>| sub.as_ref().map_or_else(|| base.to_owned(), |s| format!("{base}/{s}"));
        match self {
            FsPath::Path { path } => path.clone(),
            FsPath::GlobPattern { pattern } => pattern.clone(),
            FsPath::Special { value: Special::Root } => "the whole filesystem".to_owned(),
            FsPath::Special { value: Special::Minimal } => "the system's essentials".to_owned(),
            FsPath::Special { value: Special::ProjectRoots { subpath } } => under("the project", subpath),
            FsPath::Special { value: Special::Tmpdir } => "$TMPDIR".to_owned(),
            FsPath::Special { value: Special::SlashTmp } => "/tmp".to_owned(),
            FsPath::Special { value: Special::Unknown { path, subpath } } => under(path, subpath),
        }
    }
}

/// The asks waiting on the person, each with the request it answers.
#[derive(Default)]
pub(super) struct Asks {
    open: Vec<Open>,
}

struct Open {
    rpc: Value,
    turn: String,
    ask: Ask,
    reply: Reply,
}

impl Asks {
    /// Puts `asked`, from `turn`, to the person.
    pub(super) fn open(&mut self, rpc: &Value, turn: String, asked: Asked) -> Said {
        let event = Said::Event(Event::Ask(asked.ask.clone()));
        self.open.push(Open { rpc: rpc.clone(), turn, ask: asked.ask, reply: asked.reply });
        event
    }

    /// The person's answer, back to Codex as its request asked. An answer that doesn't fit stays
    /// unsent, and the ask stays open for another.
    pub(super) fn answer(&mut self, id: AskId, answer: &Answer) -> Vec<Said> {
        let Some(at) = self.open.iter().position(|o| o.ask.id == id) else {
            return vec![warn("That request is no longer open.")];
        };
        let open = &self.open[at];
        if !open.ask.accepts(answer) {
            return vec![warn("That answer doesn't fit what Codex asked.")];
        }
        match open.reply.respond(answer) {
            Ok(result) => {
                let open = self.open.remove(at);
                vec![reply(&open.rpc, result)]
            }
            Err(why) => vec![warn(why)],
        }
    }

    /// Codex settled a request itself (`serverRequest/resolved`).
    pub(super) fn resolved(&mut self, rpc: &Value) -> Vec<Said> {
        self.close(|o| o.rpc == *rpc)
    }

    /// A turn ended: what it asked can't be answered any more.
    pub(super) fn end(&mut self, turn: &str) -> Vec<Said> {
        self.close(|o| o.turn == turn)
    }

    fn close(&mut self, gone: impl Fn(&Open) -> bool) -> Vec<Said> {
        let (closed, open): (Vec<Open>, Vec<Open>) = std::mem::take(&mut self.open).into_iter().partition(|o| gone(o));
        self.open = open;
        closed.into_iter().map(|o| Said::Event(Event::Resolved(o.ask.id))).collect()
    }
}
