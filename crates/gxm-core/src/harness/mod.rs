//! Installed coding agents own sign-in, model calls and tools. Drivers translate requests
//! and notifications. The session and its callers have no provider-specific wire logic.

mod capabilities;
mod claude;
mod codex;
pub mod display;
mod event;
mod failure;
mod form;
mod history;
mod inspection;
mod interaction;
mod notice;
mod outcome;
mod probe;
mod process;
mod profile;
mod redact;
mod run;
pub mod session;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use capabilities::{Capabilities, Capability};
pub use event::{Change, Ending, Event, FileEdit, Step, StepStatus, TaskUpdate, Tool, Usage};
pub use failure::{Cause, Failure};
pub use history::{Archive, Exchange, PastSession, Transcript};
pub use inspection::{Inspection, Limit, Report, Server};
pub use interaction::{
    Answer, ApprovalKind, Ask, AskId, Catalog, Choice, Command, Grants, History, Model, Prompt, Question, Request,
    RuntimeMode, Start,
};
pub use notice::Notice;
pub use outcome::{Tail, ToolEnd, ToolStatus};
pub(crate) use probe::command;
pub use process::{Startup, emergency_shutdown};
pub(crate) use profile::with_login_path;
pub use profile::{Profile, Settings, choice, configure, prefer, settings};
pub use run::{Session, Wake};

use crate::env::Env;

/// A harness git-ex-machina knows how to drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Harness {
    ClaudeCode,
    Codex,
}

impl Harness {
    pub const ALL: [Harness; 2] = [Harness::ClaudeCode, Harness::Codex];

    /// As a person reads it: `Claude Code`.
    pub fn name(self) -> &'static str {
        self.driver().name()
    }

    /// As settings and the CLI name it: `claude-code`, `codex`.
    pub fn id(self) -> &'static str {
        match self {
            Harness::ClaudeCode => "claude-code",
            Harness::Codex => "codex",
        }
    }

    pub fn from_id(id: &str) -> Option<Harness> {
        Harness::ALL.into_iter().find(|h| h.id() == id || h.driver().binary() == id)
    }

    pub fn driver(self) -> &'static dyn Driver {
        match self {
            Harness::ClaudeCode => &claude::ClaudeCode,
            Harness::Codex => &codex::Codex,
        }
    }
}

/// One harness, as found on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HarnessStatus {
    pub harness: Harness,
    /// Where its command is, when it's on the path.
    pub path: Option<PathBuf>,
    /// Its version, as its `--version` prints it: `2.1.3`.
    pub version: Option<String>,
    pub auth: Auth,
    /// Why it can't be used, when it can't, with what to do about it.
    pub problem: Option<String>,
}

/// Whether a harness is signed in to its provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Auth {
    /// Signed in, as whom when the harness says (an email, "API key").
    SignedIn(Option<String>),
    SignedOut,
    /// It couldn't be asked (not installed, or it didn't answer).
    Unknown,
}

impl HarnessStatus {
    /// Installed and signed in: it can run a prompt.
    pub fn usable(&self) -> bool {
        self.path.is_some() && self.problem.is_none() && matches!(self.auth, Auth::SignedIn(_))
    }

    pub fn installed(&self) -> bool {
        self.path.is_some()
    }
}

/// How a provider selects a configuration directory for every invocation, including sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigBinding {
    Environment(&'static str),
    Argument(&'static str),
}

impl ConfigBinding {
    pub fn key(self) -> &'static str {
        match self {
            Self::Environment(name) | Self::Argument(name) => name,
        }
    }
}

pub type Prepared = (Vec<String>, Box<dyn session::Protocol>);

/// What a driver knows about its harness.
pub trait Driver: Send + Sync {
    fn harness(&self) -> Harness;
    fn capabilities(&self) -> Capabilities;
    /// Modes the adapter can express. The account or project can restrict these further.
    fn modes(&self) -> &'static [RuntimeMode] {
        &[RuntimeMode::ApprovalRequired]
    }
    fn check_mode(&self, mode: RuntimeMode) -> Result<(), String> {
        if self.modes().contains(&mode) {
            Ok(())
        } else {
            Err(format!("{} doesn't support {}.", self.name(), mode.name()))
        }
    }
    fn archive(&self) -> Option<&dyn Archive> {
        None
    }
    /// `Claude Code`.
    fn name(&self) -> &'static str;
    /// The command on the path: `claude`.
    fn binary(&self) -> &'static str;
    /// How to install it, for a person who hasn't.
    fn install_command(&self) -> &'static str;
    fn install_hint(&self) -> String {
        format!(
            "Install it with `{}`, then sign in with `{} {}`.",
            self.install_command(),
            self.binary(),
            self.login_args().join(" ")
        )
    }
    fn login_args(&self) -> &'static [&'static str];
    fn login_flags(&self) -> &'static [&'static str] {
        &[]
    }
    /// Shell variables that would override a profile's own account or service.
    fn account_variables(&self) -> &'static [&'static str];
    fn config_binding(&self) -> ConfigBinding;
    /// Asks the harness at `program` for its version and whether it's signed in.
    fn probe(&self, env: &Env, program: &Path) -> HarnessStatus;
    fn catalog(&self, env: &Env, program: &Path) -> Result<Catalog, String>;
    /// Some agents report choices only in their handshake. Those drivers check before sending the prompt.
    fn prepare(&self, _env: &Env, _program: &Path, start: &Start, _ongoing: bool) -> Result<Prepared, String> {
        Ok(self.launch(start))
    }
    /// The arguments that start a session for `start`, and the protocol that reads it.
    fn launch(&self, start: &Start) -> (Vec<String>, Box<dyn session::Protocol>);
}

/// Status is passive. Fetching the full catalog is an explicit setup action.
pub fn available(env: &Env) -> Vec<HarnessStatus> {
    match settings(env) {
        Ok(s) => s.statuses(env),
        Err(e) => Harness::ALL.map(|h| unavailable(h, e.clone())).into(),
    }
}

fn unavailable(harness: Harness, problem: String) -> HarnessStatus {
    HarnessStatus { harness, path: None, version: None, auth: Auth::Unknown, problem: Some(problem) }
}

impl Settings {
    pub fn statuses(&self, env: &Env) -> Vec<HarnessStatus> {
        Harness::ALL.into_iter().map(|h| self.active(h).status(env)).collect()
    }
}

pub fn preferred(env: &Env) -> Option<Harness> {
    let saved = settings(env).ok()?;
    pick(saved.preferred, &saved.statuses(env))
}

/// [`preferred`] over statuses already in hand.
pub fn pick(chosen: Option<Harness>, statuses: &[HarnessStatus]) -> Option<Harness> {
    let usable = |h: Harness| statuses.iter().any(|s| s.harness == h && s.usable());
    match chosen {
        Some(h) => usable(h).then_some(h),
        None => statuses.iter().find(|s| s.usable()).map(|s| s.harness),
    }
}

/// Starts `harness` on `start`. Its events arrive on the returned [`Session`]; `wake` runs after
/// each one lands (a window's waker, or nothing).
pub fn start(env: &Env, harness: Harness, start: &Start, wake: Wake) -> Result<Session, String> {
    open(env, harness, start, wake, false)
}

/// Keep the provider connection open between turns. Send a prompt when TurnEnded arrives.
pub fn connect(env: &Env, harness: Harness, start: &Start, wake: Wake) -> Result<Session, String> {
    open(env, harness, start, wake, true)
}

fn open(env: &Env, harness: Harness, start: &Start, wake: Wake, ongoing: bool) -> Result<Session, String> {
    let profile = settings(env)?.active(harness);
    profile.open(env, start, wake, ongoing)
}

impl Profile {
    pub fn status(&self, env: &Env) -> HarnessStatus {
        match self.resolve(env) {
            Ok((context, program)) => self.harness.driver().probe(&context, &program),
            Err(problem) => unavailable(self.harness, problem),
        }
    }

    pub fn open(&self, env: &Env, start: &Start, wake: Wake, ongoing: bool) -> Result<Session, String> {
        let (context, program) = self.resolve(env)?;
        let request = self.apply(start)?;
        let driver = self.harness.driver();
        driver.check_mode(request.mode)?;
        driver.capabilities().check_start(&request, ongoing)?;
        if let Some(id) = request.history.source() {
            let archive = driver.archive().ok_or("This agent can't verify a saved conversation in this folder.")?;
            if let Some(checkpoint) = request.history.checkpoint() {
                archive.read(&context, &program, &request.dir, id)?.through(checkpoint)?;
            } else {
                archive.check_session(&context, &program, &request.dir, id)?;
            }
        }
        let (args, protocol) = driver.prepare(&context, &program, &request, ongoing)?;
        run::spawn(&context, self.harness, &request, run::Launch { program, args, protocol }, wake, ongoing)
    }
}
