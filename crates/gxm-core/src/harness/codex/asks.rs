//! What Codex asks the person, and how their answer goes back in Codex's own terms: a decision
//! on a command or a file change, a grant of exactly the permissions it asked for, an answer to
//! an MCP server's elicitation, or answers to the agent's questions. Nothing is granted without
//! the person: the runtime mode is Codex's to apply, so Codex only asks what that mode leaves
//! to a person.

mod legacy;

use crate::harness::form::Form;
use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::harness::event::Event;
use crate::harness::session::Said;
use crate::harness::{Answer, ApprovalKind, Ask, AskId, Choice, Grants, Question, Request};

/// A request Codex can make of a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Command,
    FileChange,
    LegacyCommand,
    LegacyPatch,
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
            "execCommandApproval" => Kind::LegacyCommand,
            "applyPatchApproval" => Kind::LegacyPatch,
            "item/permissions/requestApproval" => Kind::Permissions,
            "mcpServer/elicitation/request" => Kind::Elicitation,
            "item/tool/requestUserInput" => Kind::UserInput,
            "item/tool/call" => Kind::DynamicTool,
            _ => return None,
        })
    }

    pub(super) fn thread(self, p: &Value) -> Option<&str> {
        let key = if self.legacy() { "conversationId" } else { "threadId" };
        p[key].as_str().filter(|s| !s.is_empty())
    }

    fn legacy(self) -> bool {
        matches!(self, Self::LegacyCommand | Self::LegacyPatch)
    }

    /// Codex's answer when the person isn't asked: declined, nothing granted, nothing answered.
    fn refusal(self) -> Value {
        match self {
            Kind::Command | Kind::FileChange => json!({ "decision": "decline" }),
            Kind::LegacyCommand | Kind::LegacyPatch => legacy::denied(),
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
    /// MCP and legacy requests may only name the conversation.
    pub(super) turn: Option<String>,
    kind: Kind,
    ask: Ask,
    reply: Reply,
}

impl Asked {
    pub fn by_child(&mut self, name: &str) {
        let prefix = format!("Subagent {name}\n");
        match &mut self.ask.request {
            Request::Approval { detail, .. } => detail.insert_str(0, &prefix),
            Request::Questions(qs) => {
                for q in qs {
                    q.prompt.insert_str(0, &prefix);
                }
            }
        }
    }

    /// Refuses it in Codex's terms, with a warning that says what was refused and why.
    pub(super) fn refuse(&self, rpc: &Value, why: &str) -> Vec<Said> {
        let answer = match self.reply {
            Reply::Decision(refusal) => refusal.reply(false),
            _ => self.kind.refusal(),
        };
        vec![reply(rpc, answer), warn(format!("{why}: {}", self.ask.description()))]
    }
}

/// Reads a request of `kind`. An error says why it can't be asked; it's refused with [`refuse`].
pub(super) fn read(kind: Kind, p: &Value, cwd: &Path, changes: &HashMap<String, String>) -> Result<Asked, String> {
    let unreadable = |what: &str| format!("Declined a request from Codex that git-ex-machina can't read ({what})");
    let thread = kind.thread(p).ok_or_else(|| unreadable("no thread"))?.to_owned();
    let turn = p["turnId"].as_str().map(str::to_owned);
    if turn.is_none() && kind != Kind::Elicitation && !kind.legacy() {
        return Err(unreadable("no turn"));
    }
    let (request, reply) = match kind {
        Kind::Command => command(p, cwd)?,
        Kind::LegacyCommand => (legacy::command(p, cwd).ok_or_else(|| unreadable("its arguments"))?, Reply::Legacy),
        Kind::LegacyPatch => (legacy::patch(p, cwd).ok_or_else(|| unreadable("its patch"))?, Reply::Legacy),
        Kind::FileChange => {
            let request = file_change(p, cwd, changes)
                .ok_or("Declined a file change: Codex didn't say which files it would touch")?;
            (request, Reply::Decision(Refusal::Either))
        }
        Kind::Permissions => {
            let profile: Profile = serde_json::from_value(p["permissions"].clone())
                .map_err(|e| format!("Declined permissions git-ex-machina can't read ({e})"))?;
            let reason = p["reason"].as_str().filter(|r| !r.trim().is_empty());
            let detail =
                format!("More access: {}", profile.describe()) + &reason.map(|r| format!("\n{r}")).unwrap_or_default();
            (
                Request::Approval { kind: ApprovalKind::Permissions, detail, grants: Grants::OnceOrSession },
                Reply::Grant(profile),
            )
        }
        Kind::Elicitation => elicitation(p).map_err(|what| unreadable(&what))?,
        Kind::UserInput => (questions(p).ok_or_else(|| unreadable("its questions"))?, Reply::Answers),
        Kind::DynamicTool => return Err("Declined a tool call: git-ex-machina gives Codex no tools of its own".into()),
    };
    Ok(Asked { thread, turn, kind, ask: Ask { id: AskId::fresh(), request }, reply })
}

/// Refuses a request that couldn't be read, so Codex never waits on it.
pub(super) fn refuse(rpc: &Value, kind: Kind, params: &Value, why: String) -> Vec<Said> {
    let response = if kind == Kind::Command { Refusal::offered(params).reply(false) } else { kind.refusal() };
    vec![reply(rpc, response), warn(why)]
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

#[derive(Clone, Copy)]
enum Refusal {
    Either,
    Decline,
    Cancel,
}

fn offered(p: &Value, choice: &str) -> bool {
    p["availableDecisions"].as_array().is_none_or(|v| v.iter().any(|c| c == choice))
}

impl Refusal {
    fn offered(p: &Value) -> Self {
        match (offered(p, "decline"), offered(p, "cancel")) {
            (true, true) => Self::Either,
            (false, true) => Self::Cancel,
            _ => Self::Decline,
        }
    }

    fn reply(self, cancel: bool) -> Value {
        let cancel = match self {
            Self::Either => cancel,
            Self::Decline => false,
            Self::Cancel => true,
        };
        json!({"decision":if cancel {"cancel"}else{"decline"}})
    }
}

fn command(p: &Value, cwd: &Path) -> Result<(Request, Reply), String> {
    let checkpoint = match p["kind"].as_str() {
        None | Some("command" | "writeStdin") => false,
        Some("humanCommand") => true,
        _ => return Err("Declined an unknown Codex command type.".into()),
    };
    let grants = match (offered(p, "accept"), !checkpoint && offered(p, "acceptForSession")) {
        (true, session) => Grants::with_session(session),
        (false, true) => Grants::Session,
        (false, false) => return Err("Codex did not offer a supported approval.".into()),
    };
    let mut parts = Vec::new();
    if let Some(host) = p["networkApprovalContext"]["host"].as_str().filter(|s| !s.is_empty()) {
        let protocol = p["networkApprovalContext"]["protocol"].as_str().unwrap_or("network");
        parts.push(format!("Connect to {host} over {protocol}"));
    }
    if let Some(text) = p["command"].as_str().filter(|s| !s.trim().is_empty()) {
        if p["kind"] == "writeStdin" {
            parts.push("Send to a running terminal".into());
        }
        parts.push(text.to_owned());
    }
    if parts.is_empty() {
        return Err("Codex did not identify the command or network destination.".into());
    }
    if let Some(dir) = p["cwd"].as_str().filter(|d| !d.is_empty() && Path::new(d) != cwd) {
        parts.push(format!("Working folder: {dir}"));
    }
    if let Some(id) = p["environmentId"].as_str().filter(|id| *id != "local") {
        parts.push(format!("Environment: {id}"));
    }
    if !p["additionalPermissions"].is_null() {
        let profile: Profile = serde_json::from_value(p["additionalPermissions"].clone())
            .map_err(|_| "Declined a command with unrecognized extra permissions.")?;
        parts.push(format!("More access: {}", profile.describe()));
    }
    if let Some(reason) = p["reason"].as_str().filter(|s| !s.trim().is_empty()) {
        parts.push(reason.into());
    }
    let refusal = Refusal::offered(p);
    if matches!(refusal, Refusal::Cancel) {
        parts.push("Declining stops this turn.".into());
    }
    Ok((Request::Approval { kind: ApprovalKind::Command, detail: parts.join("\n"), grants }, Reply::Decision(refusal)))
}

/// A file change names only its item, so the files are the ones that item said it changes.
fn file_change(p: &Value, cwd: &Path, changes: &HashMap<String, String>) -> Option<Request> {
    let detail = changes.get(p["itemId"].as_str()?).filter(|detail| !detail.is_empty())?;
    Some(edit(p, cwd, detail.clone()))
}

fn edit(p: &Value, cwd: &Path, mut detail: String) -> Request {
    let mut grants = Grants::OnceOrSession;
    if let Some(root) = p["grantRoot"].as_str() {
        grants = Grants::Session;
        let root = Path::new(root).strip_prefix(cwd).map_or_else(|_| root.to_owned(), |r| r.display().to_string());
        detail = format!("{detail}\nWrite access to {}", if root.is_empty() { "this folder" } else { &root });
    }
    if let Some(reason) = p["reason"].as_str().filter(|r| !r.trim().is_empty()) {
        detail = format!("{detail}\n{reason}");
    }
    Request::Approval { kind: ApprovalKind::Edit, detail, grants }
}

/// The agent's own questions (`request_user_input`): one answer each, a choice or its own words.
fn questions(p: &Value) -> Option<Request> {
    let asked = p["questions"].as_array().filter(|q| !q.is_empty())?;
    let mut ids = std::collections::HashSet::new();
    let questions = asked.iter().map(|q| {
        let id = q["id"].as_str().filter(|s| !s.is_empty() && ids.insert(*s))?;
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
        Some(Question {
            id: id.to_owned(),
            prompt,
            options,
            multiple: false,
            free_text,
            required: true,
            secret: q["isSecret"] == true,
        })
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
            Ok((Request::Approval { kind: ApprovalKind::Elicitation, detail, grants: Grants::Once }, Reply::Url))
        }
        Some("form" | "openai/form" | "openaiForm") => {
            let form = Form::read(&p["requestedSchema"])?;
            let questions = form.questions(&head);
            if questions.is_empty() {
                let meta = &p["_meta"];
                let persist = &meta["persist"];
                let offers =
                    |scope: &str| persist == scope || persist.as_array().is_some_and(|p| p.iter().any(|p| p == scope));
                let session = offers("session");
                let grants = if offers("always") || meta["allowPersistentApproval"] == true {
                    Grants::OnceOrAlways { session }
                } else {
                    Grants::with_session(session)
                };
                let tool = meta["codex_approval_kind"] == "mcp_tool_call";
                let kind = if tool { ApprovalKind::Tool } else { ApprovalKind::Elicitation };
                let mut detail = head;
                if tool {
                    if let Some(name) = meta["tool_name"].as_str().filter(|name| !name.is_empty()) {
                        detail.push_str(&format!("\nTool: {name}"));
                    }
                    detail.push_str(&arguments(meta));
                }
                return Ok((Request::Approval { kind, detail, grants }, Reply::Consent(grants)));
            }
            Ok((Request::Questions(questions), Reply::Form(form)))
        }
        _ => Err("a kind of MCP request it doesn't know".to_owned()),
    }
}

/// What an MCP tool would run with. The message names only the tool, so without these a yes
/// could be to anything. Codex's display list renames and shortens, so the arguments themselves win.
fn arguments(meta: &Value) -> String {
    let given = [&meta["tool_params"], &meta["tool_params_display"]].into_iter().find(|v| {
        !(v.is_null() || v.as_object().is_some_and(Map::is_empty) || v.as_array().is_some_and(Vec::is_empty))
    });
    match given {
        Some(given) => format!("\nArguments: {given:#}"),
        None => "\nCodex listed no arguments.".to_owned(),
    }
}

/// How an answer goes back to Codex.
enum Reply {
    Legacy,
    /// Codex's own decisions on a command or a file change.
    Decision(Refusal),
    /// Exactly the permissions asked for, for the turn or the session.
    Grant(Profile),
    /// An MCP link: accepting is the person's consent to open it.
    Url,
    /// An MCP approval with the scopes the server actually offered.
    Consent(Grants),
    /// An MCP form's fields, typed as the server asked.
    Form(Form),
    /// The agent's questions, answered by question id.
    Answers,
}

impl Reply {
    fn respond(&self, answer: &Answer) -> Result<Value, String> {
        Ok(match (self, answer) {
            (Reply::Legacy, Answer::Allow) => json!({ "decision": "approved" }),
            (Reply::Legacy, Answer::AllowSession) => json!({ "decision": "approved_for_session" }),
            (Reply::Legacy, Answer::Deny) => legacy::denied(),
            (Reply::Legacy, Answer::Cancel) => json!({ "decision": "abort" }),
            (Reply::Decision(_), Answer::Allow) => json!({ "decision": "accept" }),
            (Reply::Decision(_), Answer::AllowSession) => json!({ "decision": "acceptForSession" }),
            (Reply::Decision(r), Answer::Deny) => r.reply(false),
            (Reply::Decision(r), Answer::Cancel) => r.reply(true),
            (Reply::Grant(p), Answer::Allow) => json!({ "permissions": grant(p)?, "scope": "turn" }),
            (Reply::Grant(p), Answer::AllowSession) => json!({ "permissions": grant(p)?, "scope": "session" }),
            (Reply::Grant(_), Answer::Deny | Answer::Cancel) => json!({ "permissions": {}, "scope": "turn" }),
            (Reply::Url | Reply::Consent(_) | Reply::Form(_), Answer::Deny) => json!({ "action": "decline" }),
            (Reply::Url | Reply::Consent(_) | Reply::Form(_), Answer::Cancel) => json!({ "action": "cancel" }),
            (Reply::Url, Answer::Allow) => json!({ "action": "accept" }),
            (Reply::Consent(_), Answer::Allow) => json!({ "action": "accept", "content": {} }),
            (Reply::Consent(grants), Answer::AllowSession) if grants.session() => {
                json!({ "action": "accept", "content": {}, "_meta": { "persist": "session" } })
            }
            (Reply::Consent(grants), Answer::AllowAlways) if grants.always() => {
                json!({ "action": "accept", "content": {}, "_meta": { "persist": "always" } })
            }
            (Reply::Form(form), Answer::Submit(values)) => {
                json!({ "action": "accept", "content": form.content(values)? })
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
    asked: Asked,
}

impl Asks {
    /// Puts `asked`, from `turn`, to the person.
    pub(super) fn open(&mut self, rpc: &Value, turn: String, asked: Asked) -> Said {
        let event = Said::Event(Event::Ask(asked.ask.clone()));
        self.open.push(Open { rpc: rpc.clone(), turn, asked });
        event
    }

    /// The person's answer, back to Codex as its request asked. An answer that doesn't fit stays
    /// unsent, and the ask stays open for another.
    pub(super) fn answer(&mut self, id: AskId, answer: &Answer) -> Vec<Said> {
        let Some(at) = self.open.iter().position(|o| o.asked.ask.id == id) else {
            return vec![warn("That request is no longer open.")];
        };
        let asked = &self.open[at].asked;
        if !asked.ask.accepts(answer) {
            return vec![warn("That answer doesn't fit what Codex asked.")];
        }
        match asked.reply.respond(answer) {
            Ok(result) => {
                let open = self.open.remove(at);
                vec![reply(&open.rpc, result)]
            }
            Err(why) => vec![warn(why)],
        }
    }

    /// Codex settled a request itself (`serverRequest/resolved`).
    pub(super) fn resolved(&mut self, thread: &str, rpc: &Value) -> Vec<Said> {
        resolve(&self.close(|o| o.asked.thread == thread && o.rpc == *rpc))
    }

    pub(super) fn close_thread(&mut self, thread: &str) -> Vec<Said> {
        resolve(&self.close(|o| o.asked.thread == thread))
    }

    /// `thread`'s turn ended: what it asked can't be answered any more. Codex settles its own
    /// requests, and a subagent's, which can still be working, is declined.
    pub(super) fn end(&mut self, thread: &str, turn: &str) -> Vec<Said> {
        let closed = self.close(|o| o.turn == turn);
        let children = closed.iter().filter(|o| o.asked.thread != thread);
        let mut out: Vec<Said> = children
            .flat_map(|o| o.asked.refuse(&o.rpc, "Declined a subagent's request because the turn ended"))
            .collect();
        out.extend(resolve(&closed));
        out
    }

    fn close(&mut self, gone: impl Fn(&Open) -> bool) -> Vec<Open> {
        let (closed, open): (Vec<Open>, Vec<Open>) = std::mem::take(&mut self.open).into_iter().partition(|o| gone(o));
        self.open = open;
        closed
    }
}

fn resolve(closed: &[Open]) -> Vec<Said> {
    closed.iter().map(|o| Said::Event(Event::Resolved(o.asked.ask.id))).collect()
}
