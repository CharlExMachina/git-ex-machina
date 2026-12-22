//! A chat stays with its worktree. Its driver owns the process and its history.
//! The app owns the draft, visible transcript and any outstanding decisions.

mod answer;
mod desk;
mod feed;
mod flow;
mod jobs;

use std::path::PathBuf;

use gxm_core::env::Env;
use gxm_core::harness::{self, Auth, Catalog, Harness, History, PastSession, Profile, Session, Startup};
use rune::{TextEdit, Waker};

use crate::settings::Agents;
pub use answer::Response;
pub(crate) use desk::shutdown;
pub use desk::{Desk, Host};
pub use feed::{Feed, Speaker};
pub use flow::{Flow, Input, Phase};
use jobs::Jobs;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Panel {
    #[default]
    None,
    Profiles,
    Modes,
    ConfirmAccess,
    Models,
    Tools,
    Tasks,
    History,
}

pub enum Change {
    New,
    Switch(Profile),
    Resume(String),
    Fork(Option<String>),
}

pub struct Chat {
    env: Env,
    probes: Startup,
    pub dir: PathBuf,
    pub agents: Option<Agents>,
    pub profile: Option<Profile>,
    pub catalog: Option<Catalog>,
    pub flow: Flow,
    pub panel: Panel,
    pub past: Vec<PastSession>,
    pub scratch: TextEdit,
    pub search: TextEdit,
    pub jobs: Jobs,
    pub startup: Option<Startup>,
    bound: Option<Auth>,
    connection: Option<Session>,
    after: Option<Change>,
    waker: Option<Waker>,
    /// It uses whichever agent Settings has now, not one picked in the chat.
    follows: bool,
    /// Another agent works in its folder: two would write over each other.
    held: bool,
}

impl Chat {
    pub fn new(env: &Env, dir: PathBuf, waker: Option<Waker>) -> Self {
        let jobs = Jobs::default();
        if let Some(w) = &waker {
            jobs.set_waker(w);
        }
        let probes = Startup::default();
        let mut chat = Self {
            env: probes.bind(env),
            probes,
            dir,
            agents: None,
            profile: None,
            catalog: None,
            flow: Flow::default(),
            panel: Panel::None,
            past: Vec::new(),
            scratch: TextEdit::default(),
            search: TextEdit::default(),
            jobs,
            startup: None,
            bound: None,
            connection: None,
            after: None,
            waker,
            follows: false,
            held: false,
        };
        chat.refresh();
        chat
    }

    /// A chat inside another workflow, with no picker of its own: every look for an agent goes
    /// by Settings again.
    pub fn following_settings(env: &Env, dir: PathBuf, waker: Option<Waker>) -> Self {
        let mut chat = Self::new(env, dir, waker);
        chat.follows = true;
        chat
    }

    pub fn place(&self) -> String {
        self.env.tilde(&self.dir)
    }

    pub fn harness(&self) -> Option<Harness> {
        self.profile.as_ref().map(|p| p.harness)
    }

    pub fn status(&self) -> Option<&harness::HarnessStatus> {
        self.agents.as_ref()?.status(self.profile.as_ref()?)
    }

    pub fn ready(&self) -> bool {
        !self.jobs.opening() && self.problem().is_none() && self.status().is_some_and(harness::HarnessStatus::usable)
    }

    fn account(&self) -> Auth {
        self.status().map(|status| status.auth.clone()).unwrap_or(Auth::Unknown)
    }

    pub fn problem(&self) -> Option<&str> {
        if self.held {
            return Some("An agent is resolving conflicts here. Let it finish, or stop it in its window.");
        }
        let agents = self.agents.as_ref()?;
        let profile = self.profile.as_ref()?;
        if agents.settings.profile(profile.harness, &profile.name).as_ref() != Some(profile) {
            return Some("The profile changed. Start a new chat to use the current settings.");
        }
        if let Some(problem) = self.status().and_then(|s| s.problem.as_deref()) {
            return Some(problem);
        }
        if self.bound.as_ref().is_some_and(|account| *account != self.account()) {
            return Some("The signed-in account changed. Switch back or start a new chat.");
        }
        if self.flow.phase == Phase::Draft
            && matches!(self.flow.history, History::Resume(_))
            && !self.supports(harness::Capability::Resume)
        {
            return Some("This agent can't resume the session. Start a new chat.");
        }
        None
    }

    pub fn supports(&self, feature: harness::Capability) -> bool {
        self.harness().is_some_and(|h| h.driver().capabilities().supports(feature))
    }

    pub fn refresh(&mut self) {
        if self.flow.active() || self.jobs.restoring {
            return;
        }
        self.jobs.discovering = true;
        self.catalog = None;
        self.past.clear();
        self.jobs.clear_reads();
        self.jobs
            .discovery
            .request(self.env.clone(), |env| harness::settings(&env).map(|settings| Agents::read(&env, settings)));
    }

    fn found(&mut self, a: Agents) {
        if self.flow.phase == Phase::Draft
            && self.bound.is_none()
            && self.flow.feed.entries.is_empty()
            && (self.profile.is_none() || (self.flow.prompt.text.is_empty() && self.flow.images.is_empty()))
        {
            let picked = self.profile.as_ref().filter(|_| !self.follows);
            let selected = picked.and_then(|p| a.settings.profile(p.harness, &p.name));
            let choice = a
                .settings
                .preferred
                .or_else(|| a.preferred())
                .or_else(|| a.statuses.iter().find(|h| h.installed()).map(|s| s.harness));
            let next = selected.or_else(|| choice.map(|h| a.settings.active(h)));
            if next != self.profile {
                self.select(next);
            }
        }
        self.agents = Some(a);
    }

    fn select(&mut self, profile: Option<Profile>) {
        self.bound = None;
        self.catalog = None;
        self.past.clear();
        self.jobs.clear_reads();
        self.profile = profile;
    }

    pub fn toggle(&mut self, panel: Panel) {
        self.panel = if self.panel == panel { Panel::None } else { panel };
        self.search = TextEdit::default();
        let Some(p) = self.profile.clone() else { return };
        match self.panel {
            Panel::Models if self.catalog.is_none() && !self.jobs.models.is_pending() => {
                self.jobs.models.request((self.env.clone(), p), |(env, p)| p.catalog(&env));
            }
            Panel::History => {
                let account = self.account();
                self.past.clear();
                self.jobs.sessions.request((self.env.clone(), p, self.dir.clone()), move |(env, p, dir)| {
                    jobs::check_profile(&env, &p, &account)?;
                    p.sessions(&env, &dir)
                });
            }
            _ => {}
        }
    }

    pub fn change(&mut self, change: Change) {
        if self.flow.active() {
            return;
        }
        self.panel = Panel::None;
        if matches!(&change, Change::Switch(profile) if self.profile.as_ref() == Some(profile) && self.problem().is_none())
        {
            return;
        }
        if self.connection.is_some() {
            self.after = Some(change);
            self.input(Input::Close);
            return;
        }
        self.jobs.cancel_restore();
        match change {
            Change::New => {
                self.flow = Flow::default();
                self.select(None);
                self.refresh();
            }
            Change::Switch(p) => {
                self.flow = Flow {
                    prompt: std::mem::take(&mut self.flow.prompt),
                    images: std::mem::take(&mut self.flow.images),
                    ..Flow::default()
                };
                self.select(Some(p));
            }
            Change::Resume(id) => {
                if let Some(profile) = self.profile.clone() {
                    let expected = self.account();
                    self.jobs.restoring = true;
                    self.jobs.transcript.request(
                        (self.env.clone(), profile, self.dir.clone(), id),
                        move |(env, p, dir, id)| {
                            jobs::check_profile(&env, &p, &expected)?;
                            p.transcript(&env, &dir, &History::Resume(id))
                        },
                    );
                }
            }
            Change::Fork(through) => {
                let Some(session) = self.flow.history.source().map(str::to_owned) else { return };
                if let Some(id) = &through {
                    self.flow.feed.through(id);
                }
                self.flow.history = History::Fork { session, through };
                self.flow.error = None;
                self.flow.last = None;
                self.flow.feed.push(Speaker::Activity, "The next message starts a fork. Files stay as they are.");
            }
        }
    }

    pub fn selected_model(&self) -> Option<&str> {
        self.flow
            .model
            .as_deref()
            .or_else(|| self.profile.as_ref()?.model.as_deref())
            .filter(|id| !id.is_empty() && *id != "default")
    }

    pub fn selected_effort(&self) -> Option<&str> {
        self.flow
            .effort
            .as_deref()
            .or_else(|| self.profile.as_ref().filter(|_| self.flow.model.is_none())?.effort.as_deref())
    }

    pub fn model(&mut self, model: Option<String>) {
        let model = model.map(|id| if id.is_empty() { "default".to_owned() } else { id });
        if self.flow.phase == Phase::Idle {
            self.panel = Panel::None;
            self.input(Input::Model(model.unwrap_or_else(|| "default".into())));
        } else if self.flow.phase == Phase::Draft {
            self.flow.model = model;
            self.flow.effort = None;
        }
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.probes.cancel();
        if let Some(launch) = &self.startup {
            launch.cancel();
        }
    }
}

#[cfg(test)]
mod tests;
