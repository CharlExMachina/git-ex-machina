//! Discover the configured agent and run one conflict resolution in its worktree.

use std::path::PathBuf;

use gxm_core::env::Env;
use gxm_core::harness::{
    self, Auth, Capability, Ending, Event, Harness, Profile, RuntimeMode, Session, Start, Startup,
};
use rune::{Latest, TextEdit, Waker};

use super::turn::{Effect, Input, Phase, Turn};
use crate::settings::Agents;

pub(crate) struct AgentSession {
    env: Env,
    probes: Startup,
    pub dir: PathBuf,
    pub agents: Option<Agents>,
    profile: Option<Profile>,
    pub flow: Turn,
    pub scratch: TextEdit,
    pub discovering: bool,
    discovery: Latest<Result<Agents, String>>,
    launch: Latest<Result<Session, String>>,
    startup: Option<Startup>,
    connection: Option<Session>,
    waker: Option<Waker>,
}

impl AgentSession {
    pub fn new(env: &Env, dir: PathBuf, waker: Option<Waker>) -> Self {
        let probes = Startup::default();
        let mut session = Self {
            env: probes.bind(env),
            probes,
            dir,
            agents: None,
            profile: None,
            flow: Turn::default(),
            scratch: TextEdit::default(),
            discovering: false,
            discovery: Latest::default(),
            launch: Latest::default(),
            startup: None,
            connection: None,
            waker,
        };
        if let Some(w) = &session.waker {
            session.discovery.set_waker(w.clone());
            session.launch.set_waker(w.clone());
        }
        session.refresh();
        session
    }

    pub fn busy(&self) -> bool {
        self.discovering || self.launch.is_pending()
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
        !self.discovering && self.status().is_some_and(harness::HarnessStatus::usable)
    }

    pub fn problem(&self) -> Option<&str> {
        self.status().and_then(|s| s.problem.as_deref()).or(self.flow.error.as_deref())
    }

    pub fn supports(&self, feature: Capability) -> bool {
        self.harness().is_some_and(|h| h.driver().capabilities().supports(feature))
    }

    pub fn refresh(&mut self) {
        if self.flow.phase != Phase::Ready {
            return;
        }
        self.discovering = true;
        self.discovery
            .request(self.env.clone(), |env| harness::settings(&env).map(|settings| Agents::read(&env, settings)));
    }

    pub fn reset(&mut self) {
        self.flow = Turn::default();
        self.refresh();
    }

    pub fn start(&mut self, prompt: String, mode: RuntimeMode, request: String) -> Result<(), String> {
        if !self.ready() || self.flow.phase != Phase::Ready {
            return Err(self.problem().unwrap_or("Check App settings › Agents.").to_owned());
        }
        let profile = self.profile.clone().ok_or("Choose a profile in App settings › Agents.")?;
        let expected = self.status().map(|s| s.auth.clone()).unwrap_or(Auth::Unknown);
        let start = Start { dir: self.dir.clone(), prompt, mode, ..Start::default() };
        self.flow = Turn::started(mode, request);
        let startup = Startup::default();
        let env = startup.bind(&self.env);
        self.startup = Some(startup);
        let wake = self.waker.clone();
        self.launch.request((), move |()| {
            // The account can change in a terminal between discovery and the button press.
            check_profile(&env, &profile, &expected)?;
            profile.open(
                &env,
                &start,
                Box::new(move || {
                    if let Some(w) = &wake {
                        w();
                    }
                }),
                true,
            )
        });
        Ok(())
    }

    pub fn input(&mut self, input: Input) {
        let Some(effect) = self.flow.step(input) else { return };
        match effect {
            Effect::Send(command) => {
                if let Some(conn) = &self.connection
                    && let Err(why) = conn.send(command)
                {
                    self.flow.error = Some(why);
                    if let Some(form) = self.flow.asks.front_mut() {
                        form.sending = false;
                    }
                }
            }
            Effect::Interrupt => {
                if let Some(conn) = &self.connection {
                    conn.interrupt();
                }
            }
            Effect::Stop => {
                if let Some(launch) = &self.startup {
                    launch.cancel();
                }
                if let Some(conn) = &self.connection {
                    conn.stop();
                }
            }
        }
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(found) = self.discovery.take() {
            self.discovering = false;
            changed = true;
            match found {
                Ok(a) => {
                    let choice = a
                        .settings
                        .preferred
                        .or_else(|| a.preferred())
                        .or_else(|| a.statuses.iter().find(|h| h.installed()).map(|s| s.harness));
                    self.profile = choice.map(|h| a.settings.active(h));
                    self.agents = Some(a);
                    self.flow.error = None;
                }
                Err(e) => {
                    self.agents = None;
                    self.profile = None;
                    self.flow.error = Some(e);
                }
            }
        }
        if let Some(launch) = self.launch.take() {
            self.startup = None;
            changed = true;
            match launch {
                Ok(connection) => {
                    if self.flow.phase == Phase::Closing {
                        connection.stop();
                    }
                    self.connection = Some(connection);
                }
                Err(_) if self.flow.phase == Phase::Closing => self.flow.receive(Event::Ended(Ending::Stopped)),
                Err(e) => {
                    self.flow.error = Some(e);
                    self.flow.phase = Phase::Ready;
                }
            }
        }
        for _ in 0..512 {
            let Some(event) = self.connection.as_ref().and_then(Session::try_event) else { return changed };
            changed = true;
            let ended = matches!(event, Event::Ended(_));
            self.flow.receive(event);
            if ended {
                self.connection = None;
                return true;
            }
        }
        if let Some(w) = &self.waker {
            w();
        }
        true
    }
}

fn check_profile(env: &Env, profile: &Profile, expected: &Auth) -> Result<(), String> {
    if harness::settings(env)?.profile(profile.harness, &profile.name).as_ref() != Some(profile) {
        return Err("The profile changed. Check App settings › Agents and try again.".into());
    }
    let current = profile.status(env);
    if !current.usable() {
        return Err(current.problem.unwrap_or_else(|| "The agent is unavailable. Check App settings › Agents.".into()));
    }
    if current.auth != *expected {
        return Err("The signed-in account changed. Check App settings › Agents and try again.".into());
    }
    Ok(())
}

impl Drop for AgentSession {
    fn drop(&mut self) {
        self.probes.cancel();
        if let Some(launch) = &self.startup {
            launch.cancel();
        }
    }
}
