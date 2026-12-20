//! What a session says, the same for every harness: each driver turns its own stream (Claude
//! Code's stream-json, Codex's JSON-RPC notifications) into these, as T3 Code normalizes its
//! providers' output into one runtime event stream.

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
    /// The agent changed files.
    Edit(Vec<FileEdit>),
    /// A problem the harness reported that didn't end the session (a retried request).
    Warning(String),
    PromptRejected(String),
    /// The session is over. Always the last event.
    Ended(Ending),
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
    /// What kind: `Bash`, `Read`, `command`, an MCP tool's name.
    pub name: String,
    /// What it was asked to do, on one line: the command, the file, the pattern.
    pub detail: String,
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
    Failed(String),
}

impl Event {
    /// A finished transcript omits previews and internal changes to pending requests.
    pub fn transcript_line(&self) -> Option<String> {
        match self {
            Event::Delta { .. } | Event::Resolved(_) | Event::Checkpoint(_) => None,
            _ => Some(self.line()),
        }
    }

    /// The event on one line, as `gxm agents run` prints it.
    pub fn line(&self) -> String {
        match self {
            Event::Started { session } => format!("● started session {session}"),
            Event::Delta { text, .. } => text.clone(),
            Event::Text(t) | Event::Message { text: t, .. } => t.trim_end().to_owned(),
            Event::Report(report) => report.describe(),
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
            Event::Tool(t) if t.detail.is_empty() => format!("→ {}", t.name),
            Event::Tool(t) => format!("→ {}: {}", t.name, t.detail),
            Event::Edit(files) => {
                let each: Vec<String> = files.iter().map(|f| format!("{} {}", f.change.word(), f.path)).collect();
                format!("✎ {}", each.join(", "))
            }
            Event::Warning(w) | Event::PromptRejected(w) => format!("! {w}"),
            Event::TurnEnded(Ending::Completed) | Event::Ended(Ending::Completed) => "✓ done".to_owned(),
            Event::TurnEnded(Ending::Stopped) | Event::Ended(Ending::Stopped) => "■ stopped".to_owned(),
            Event::TurnEnded(Ending::Failed(why)) | Event::Ended(Ending::Failed(why)) => format!("✗ failed: {why}"),
        }
    }
}
