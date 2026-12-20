//! What a session says, the same for every harness: each driver turns its own stream (Claude
//! Code's stream-json, Codex's JSON-RPC notifications) into these, as T3 Code normalizes its
//! providers' output into one runtime event stream.

use super::failure::{Cause, Failure};
use super::notice::Notice;
use super::outcome::ToolEnd;
use super::{Ask, AskId, RuntimeMode};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cached: u64,
    pub window: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The harness is up, in the session it named.
    Started {
        session: String,
    },
    /// The provider started another turn while the session was idle.
    Continuation,
    /// Live preview. The final Message event replaces the preview for this message.
    Delta {
        item: String,
        text: String,
    },
    Message {
        item: String,
        text: String,
    },
    Progress(String),
    Task(TaskUpdate),
    Report(super::Report),
    ReportFailed(String),
    Usage(Usage),
    Ask(Ask),
    Resolved(AskId),
    ModeChanged(RuntimeMode),
    PlanningChanged(bool),
    Proposal(String),
    Plan(Vec<Step>),
    ModelChanged(String),
    SettingRejected(String),
    Checkpoint(String),
    TurnEnded(Ending),
    Text(String),
    /// The agent used a tool: ran a command, searched, read a file, called an MCP server.
    Tool(Tool),
    /// Whole lines a running tool printed, scrubbed, as they stream: a preview the tool's
    /// [`Event::ToolEnded`] completes.
    ToolOutput {
        id: String,
        text: String,
    },
    /// A tool call finished, failed or never ran.
    ToolEnded(ToolEnd),
    /// A summary of the agent's reasoning that its harness publishes. Never the reasoning itself.
    Thinking {
        item: String,
        text: String,
    },
    /// Something the harness changed or found by itself: another model, a missing MCP server, a hook.
    Notice(Notice),
    /// The agent changed files.
    Edit(Vec<FileEdit>),
    /// A problem the harness reported that didn't end the session (a retried request).
    Warning(String),
    PromptRejected(String),
    SteerRejected {
        text: String,
        reason: String,
    },
    /// The session is over. Always the last event.
    Ended(Ending),
}

/// A background task can outlive the turn that started it. Its native ID is
/// the handle for stopping it, independent of any text displayed to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskUpdate {
    Started { id: String, description: String },
    Progress { id: String, summary: String },
    Finished { id: String, status: String, summary: Option<String> },
}

impl TaskUpdate {
    pub fn apply(&self, running: &mut std::collections::BTreeMap<String, String>) {
        match self {
            Self::Started { id, description } => {
                running.insert(id.clone(), description.clone());
            }
            Self::Progress { id, summary } => {
                if let Some(previous) = running.get_mut(id) {
                    previous.clone_from(summary);
                }
            }
            Self::Finished { id, .. } => {
                running.remove(id);
            }
        }
    }

    pub fn line(&self) -> String {
        match self {
            Self::Started { id, description } => format!("Task {id} started: {description}"),
            Self::Progress { id, summary } => format!("Task {id}: {summary}"),
            Self::Finished { id, status, summary: Some(what) } => format!("Task {id} {status}: {what}"),
            Self::Finished { id, status, summary: None } => format!("Task {id} {status}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub text: String,
    pub status: StepStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Active,
    Completed,
}

impl Step {
    fn line(&self) -> String {
        let mark = match self.status {
            StepStatus::Completed => "✓",
            StepStatus::Active => "›",
            StepStatus::Pending => "○",
        };
        format!("{mark} {}", self.text)
    }
}

/// A tool call, as a person reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    /// The harness's id for the call, which the call's output and end repeat.
    pub id: String,
    /// What kind: `Bash`, `Read`, `command`, an MCP tool's name.
    pub name: String,
    /// What it was asked to do, on one line: the command, the file, the pattern.
    pub detail: String,
    /// The subagent that made the call, when the session's own agent didn't.
    pub by: Option<String>,
}

impl Tool {
    /// `command: git status`.
    pub fn call(&self) -> String {
        if self.detail.is_empty() { self.name.clone() } else { format!("{}: {}", self.name, self.detail) }
    }

    fn line(&self) -> String {
        match &self.by {
            Some(by) => format!("  {by} → {}", self.call()),
            None => format!("→ {}", self.call()),
        }
    }
}

/// A file the agent changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEdit {
    pub path: String,
    pub change: Change,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
}

impl Change {
    pub fn word(self) -> &'static str {
        match self {
            Change::Added => "added",
            Change::Modified => "edited",
            Change::Deleted => "deleted",
        }
    }
}

/// How a session ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ending {
    /// The agent finished its turn.
    Completed,
    /// The person stopped it.
    Stopped,
    /// It failed, and why.
    Failed(Failure),
}

impl Event {
    /// A finished transcript omits previews, a running tool's output, internal changes to
    /// pending requests, and tool calls that ended the way a person expects.
    pub fn transcript_line(&self) -> Option<String> {
        match self {
            Event::Delta { .. } | Event::ToolOutput { .. } | Event::Resolved(_) | Event::Checkpoint(_) => None,
            Event::ToolEnded(end) if end.quiet() => None,
            _ => Some(self.line()),
        }
    }

    /// The event on one line, as `gxm agents run` prints it.
    pub fn line(&self) -> String {
        match self {
            Event::Started { session } => format!("● started session {session}"),
            Event::Continuation => "· The agent is following up".to_owned(),
            Event::Delta { text, .. } => text.clone(),
            Event::Text(t) | Event::Message { text: t, .. } => t.trim_end().to_owned(),
            Event::Report(report) => report.describe(),
            Event::Task(update) => format!("· {}", update.line()),
            Event::Progress(detail) => format!("· {detail}"),
            Event::Usage(u) => format!("{} input · {} output · {} cached tokens", u.input, u.output, u.cached),
            Event::Ask(a) => format!("? {}", a.description()),
            Event::Resolved(_) | Event::Checkpoint(_) => String::new(),
            Event::PlanningChanged(true) => "Plan mode on".into(),
            Event::PlanningChanged(false) => "Plan mode off".into(),
            Event::Proposal(text) => format!("Proposed plan\n{text}"),
            Event::Plan(steps) => steps.iter().map(Step::line).collect::<Vec<_>>().join("\n"),
            Event::ModeChanged(mode) => format!("Permissions changed to {}", mode.name()),
            Event::ModelChanged(name) => format!("Model changed to {name}"),
            Event::SettingRejected(why) | Event::ReportFailed(why) => format!("! {why}"),
            Event::Tool(t) => t.line(),
            Event::ToolOutput { text, .. } => text.clone(),
            Event::ToolEnded(end) => end.line(),
            Event::Thinking { text, .. } => format!("∴ {}", title(text)),
            Event::Notice(notice) => notice.line(),
            Event::Edit(files) => {
                let each: Vec<String> = files.iter().map(|f| format!("{} {}", f.change.word(), f.path)).collect();
                format!("✎ {}", each.join(", "))
            }
            Event::Warning(w) | Event::PromptRejected(w) => format!("! {w}"),
            Event::SteerRejected { reason, .. } => format!("! Instruction not sent. {reason}"),
            Event::TurnEnded(Ending::Completed) | Event::Ended(Ending::Completed) => "✓ done".to_owned(),
            Event::TurnEnded(Ending::Stopped) | Event::Ended(Ending::Stopped) => "■ stopped".to_owned(),
            Event::TurnEnded(Ending::Failed(f)) | Event::Ended(Ending::Failed(f)) => match f.cause {
                Cause::Limit { .. } => format!("✗ limit reached: {f}"),
                Cause::SignIn => format!("✗ sign-in rejected: {f}"),
                Cause::Other => format!("✗ failed: {f}"),
            },
        }
    }
}

/// A reasoning summary's first line, without the bold or heading marks it's written with.
fn title(summary: &str) -> String {
    let first = summary.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    super::outcome::shorten(first.trim_start_matches('#').trim().trim_matches('*').trim(), 200)
}
