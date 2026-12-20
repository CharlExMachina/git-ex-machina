//! Read the provider's own history on demand. Never store a second transcript or
//! replay old approvals, tool results, private reasoning or local credentials.

use std::path::Path;

use serde::Serialize;

use super::{History, Profile};
use crate::env::Env;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PastSession {
    pub id: String,
    pub title: String,
    /// Unix time in seconds.
    pub updated: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Exchange {
    pub prompt: String,
    pub reply: String,
    pub checkpoint: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Transcript {
    pub id: String,
    pub turns: Vec<Exchange>,
}

pub trait Archive: Send + Sync {
    fn list(&self, env: &Env, program: &Path, dir: &Path) -> Result<Vec<PastSession>, String>;
    fn read(&self, env: &Env, program: &Path, dir: &Path, id: &str) -> Result<Transcript, String>;
    /// Verify a native id without replaying a whole conversation when the provider allows it.
    fn check_session(&self, env: &Env, program: &Path, dir: &Path, id: &str) -> Result<(), String> {
        self.read(env, program, dir, id).map(|_| ())
    }
}

impl Transcript {
    pub(super) fn through(&mut self, checkpoint: &str) -> Result<(), String> {
        let index = self
            .turns
            .iter()
            .position(|turn| turn.checkpoint.as_deref() == Some(checkpoint))
            .ok_or("That checkpoint isn't in this conversation.")?;
        self.turns.truncate(index + 1);
        Ok(())
    }
}

impl Profile {
    fn archive(&self) -> Result<&'static dyn Archive, String> {
        self.harness.driver().archive().ok_or_else(|| format!("{} doesn't offer history.", self.harness.name()))
    }

    pub fn sessions(&self, env: &Env, dir: &Path) -> Result<Vec<PastSession>, String> {
        let (context, program) = self.resolve(env)?;
        let mut sessions = self.archive()?.list(&context, &program, &folder(dir)?)?;
        sessions.sort_by_key(|s| std::cmp::Reverse(s.updated));
        Ok(sessions)
    }

    /// A fork at a checkpoint must never preview the turns after it.
    pub fn transcript(&self, env: &Env, dir: &Path, history: &History) -> Result<Transcript, String> {
        let Some(id) = history.source() else { return Ok(Transcript::default()) };
        check_id(id)?;
        let (context, program) = self.resolve(env)?;
        let mut past = self.archive()?.read(&context, &program, &folder(dir)?, id)?;
        if let Some(point) = history.checkpoint() {
            past.through(point)?;
        }
        Ok(past)
    }
}

pub(super) fn folder(dir: &Path) -> Result<std::path::PathBuf, String> {
    let path = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
    if !path.is_dir() {
        return Err(format!("{} isn't a folder", dir.display()));
    }
    Ok(path)
}

pub(super) fn check_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.starts_with('-')
        || matches!(id, "." | "..")
        || !id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("Use the session or checkpoint id the agent returned.".into());
    }
    Ok(())
}

pub(super) fn title(prompt: &str) -> String {
    let summary: String = prompt.split_whitespace().take(32).collect::<Vec<_>>().join(" ").chars().take(128).collect();
    if summary.is_empty() { "Untitled conversation".into() } else { summary }
}

pub(super) fn append(block: &mut String, text: &str) {
    if !text.trim().is_empty() {
        if !block.is_empty() {
            block.push('\n');
        }
        block.push_str(text);
    }
}

pub(super) const ABSENT: &str = "No such conversation in this folder and profile.";
