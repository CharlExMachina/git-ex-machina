//! Only the driver sees wire IDs. An ask belongs to one connection and can be answered once.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeMode {
    #[default]
    #[serde(rename = "supervised")]
    ApprovalRequired,
    AutoAcceptEdits,
    Auto,
    FullAccess,
}

impl RuntimeMode {
    pub const ALL: [Self; 4] = [Self::ApprovalRequired, Self::AutoAcceptEdits, Self::Auto, Self::FullAccess];

    pub fn id(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "supervised",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::Auto => "auto",
            Self::FullAccess => "full-access",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "Supervised",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "Review commands and edits the agent asks to perform.",
            Self::AutoAcceptEdits => "Allow workspace edits. Other actions may still need approval.",
            Self::Auto => "Let the agent review actions using its own automatic checks.",
            Self::FullAccess => "Allow commands and edits outside this worktree without asking.",
        }
    }
}

/// A fork gives the new session its own history. Its cursor is a provider-issued
/// assistant message (Claude Code) or completed turn (Codex), never a display index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum History {
    #[default]
    New,
    Resume(String),
    Fork {
        session: String,
        through: Option<String>,
    },
}

impl History {
    pub fn source(&self) -> Option<&str> {
        match self {
            Self::New => None,
            Self::Resume(id) | Self::Fork { session: id, .. } => Some(id),
        }
    }

    pub fn checkpoint(&self) -> Option<&str> {
        match self {
            Self::Fork { through, .. } => through.as_deref(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    pub dir: PathBuf,
    pub prompt: String,
    pub mode: RuntimeMode,
    pub planning: bool,
    pub history: History,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub images: Vec<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    pub images: Vec<PathBuf>,
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self { text, images: Vec::new() }
    }
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

pub(super) fn check_images(images: &mut [PathBuf]) -> Result<(), String> {
    for path in images {
        *path = path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))?;
        if !path.is_file() {
            return Err(format!("{} isn't an image file.", path.display()));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Prompt(Prompt),
    Steer(String),
    Answer(AskId, Answer),
    SetMode(RuntimeMode),
    SetModel(String),
    SetPlanning(bool),
    Inspect(super::Inspection),
    Compact,
    /// Stop one background task, by the id the agent gave it when it started.
    StopTask(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AskId(u64);

impl AskId {
    pub fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    pub fn key(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub id: AskId,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Approval { kind: ApprovalKind, detail: String, grants: Grants },
    Questions(Vec<Question>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grants {
    Once,
    OnceOrSession,
    Session,
    OnceOrAlways { session: bool },
}

impl Grants {
    pub fn with_session(offered: bool) -> Self {
        if offered { Self::OnceOrSession } else { Self::Once }
    }

    pub fn once(self) -> bool {
        self != Self::Session
    }
    pub fn session(self) -> bool {
        matches!(self, Self::OnceOrSession | Self::Session | Self::OnceOrAlways { session: true })
    }
    pub fn always(self) -> bool {
        matches!(self, Self::OnceOrAlways { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalKind {
    Command,
    Edit,
    Permissions,
    Tool,
    Elicitation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub id: String,
    pub prompt: String,
    pub options: Vec<Choice>,
    pub multiple: bool,
    pub free_text: bool,
    pub required: bool,
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    AllowSession,
    AllowAlways,
    Deny,
    /// Deny, and tell the agent why, so it doesn't retry blind.
    DenyWithReason(String),
    Cancel,
    Submit(BTreeMap<String, Vec<String>>),
}

impl Ask {
    pub fn description(&self) -> String {
        match &self.request {
            Request::Approval { detail, .. } => detail.clone(),
            Request::Questions(qs) => qs.iter().map(|q| q.prompt.as_str()).collect::<Vec<_>>().join("\n"),
        }
    }

    /// Whether a denial can say why. An MCP server's decline carries no message.
    pub fn takes_reason(&self) -> bool {
        matches!(self.request, Request::Approval { kind, .. } if kind != ApprovalKind::Elicitation)
    }

    /// The answer of a person who gives none: no, granting nothing.
    pub fn dismissal(&self) -> Answer {
        match &self.request {
            Request::Approval { kind: ApprovalKind::Elicitation, .. } | Request::Questions(_) => Answer::Cancel,
            Request::Approval { .. } => Answer::Deny,
        }
    }

    pub fn accepts(&self, answer: &Answer) -> bool {
        match (&self.request, answer) {
            (_, Answer::DenyWithReason(why)) => self.takes_reason() && !why.trim().is_empty(),
            (_, Answer::Deny | Answer::Cancel) => true,
            (Request::Approval { grants, .. }, Answer::Allow) => grants.once(),
            (Request::Approval { grants, .. }, Answer::AllowSession) => grants.session(),
            (
                Request::Approval { kind: ApprovalKind::Tool | ApprovalKind::Elicitation, grants, .. },
                Answer::AllowAlways,
            ) => grants.always(),
            (Request::Questions(qs), Answer::Submit(values)) => {
                !qs.is_empty()
                    && values.keys().all(|id| qs.iter().any(|q| &q.id == id))
                    && qs.iter().all(|q| {
                        values.get(&q.id).map_or(!q.required, |items| {
                            !items.is_empty()
                                && (q.multiple || items.len() == 1)
                                && items.iter().all(|item| {
                                    !item.trim().is_empty()
                                        && (q.free_text || q.options.iter().any(|o| o.label == *item))
                                })
                        })
                    })
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    pub models: Vec<Model>,
    pub modes: Vec<RuntimeMode>,
}

impl Catalog {
    pub fn validate(&self, model: Option<&str>, effort: Option<&str>, mode: RuntimeMode) -> Result<(), String> {
        if !self.modes.contains(&mode) {
            return Err(format!(
                "{} isn't available for this profile. Check the provider's permission settings.",
                mode.name()
            ));
        }
        let selected =
            match model {
                Some(id) => Some(self.models.iter().find(|m| m.id == id).ok_or_else(|| {
                    format!("The agent didn't list model {id:?}. Choose a listed model or use default.")
                })?),
                None => self.models.iter().find(|m| m.id.is_empty()).or(self.models.first()),
            };
        if let Some(level) = effort {
            let m = selected.ok_or("The agent didn't report a model for this effort level.")?;
            if !m.efforts.iter().any(|v| v == level) {
                return Err(format!(
                    "{} doesn't offer effort {level:?}. Choose a listed level or use default.",
                    m.name
                ));
            }
        }
        Ok(())
    }
}
