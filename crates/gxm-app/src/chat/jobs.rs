use gxm_core::env::Env;
use gxm_core::harness::{self, Auth, Catalog, Command, Event, PastSession, Profile, Session, Startup, Transcript};
use rune::{Latest, Waker};

use super::{Chat, Input, Phase, flow::Effect};
use crate::settings::Agents;

#[derive(Default)]
pub struct Jobs {
    // Keep sends disabled until poll has applied the answer, even when the
    // worker finished between the last frame and a keyboard shortcut.
    pub(super) discovering: bool,
    pub(super) restoring: bool,
    pub(super) discovery: Latest<Result<Agents, String>>,
    pub(crate) models: Latest<Result<Catalog, String>>,
    pub(crate) sessions: Latest<Result<Vec<PastSession>, String>>,
    pub(super) transcript: Latest<Result<Transcript, String>>,
    launch: Latest<Result<Session, String>>,
}

impl Jobs {
    pub(super) fn set_waker(&self, w: &Waker) {
        self.discovery.set_waker(w.clone());
        self.models.set_waker(w.clone());
        self.sessions.set_waker(w.clone());
        self.transcript.set_waker(w.clone());
        self.launch.set_waker(w.clone());
    }

    pub(super) fn clear_reads(&mut self) {
        self.models.cancel();
        self.sessions.cancel();
        self.cancel_restore();
    }

    pub(super) fn cancel_restore(&mut self) {
        self.restoring = false;
        self.transcript.cancel();
    }

    pub fn opening(&self) -> bool {
        self.discovering || self.restoring
    }

    pub fn busy(&self) -> bool {
        self.opening() || self.models.is_pending() || self.sessions.is_pending() || self.launch.is_pending()
    }
}

pub(super) fn check_profile(env: &Env, profile: &Profile, expected: &Auth) -> Result<(), String> {
    if harness::settings(env)?.profile(profile.harness, &profile.name).as_ref() != Some(profile) {
        return Err("The profile changed. Start a new chat to use the current settings.".into());
    }
    let current = profile.status(env);
    if !current.usable() {
        return Err(current.problem.unwrap_or_else(|| "The agent is unavailable. Check Settings → Agents.".into()));
    }
    if current.auth != *expected {
        return Err("The signed-in account changed. Switch back or start a new chat.".into());
    }
    Ok(())
}

impl Chat {
    pub fn input(&mut self, input: Input) {
        if matches!(input, Input::Send | Input::Steer) && !self.ready() {
            return;
        }
        let Some(effect) = self.flow.step(input) else { return };
        match effect {
            Effect::Open(prompt) => {
                let Some(profile) = self.profile.clone() else { return };
                let expected = self.account();
                let start = self.flow.start(self.dir.clone(), prompt);
                let startup = Startup::default();
                let env = startup.bind(&self.env);
                self.startup = Some(startup);
                let wake = self.waker.clone();
                self.jobs.launch.request((), move |()| {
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
            }
            Effect::Send(command) => {
                let prompt = matches!(command, Command::Prompt(_) | Command::Compact);
                let instruction = if let Command::Steer(text) = &command { Some(text.clone()) } else { None };
                if let Some(conn) = &self.connection
                    && let Err(why) = conn.send(command)
                {
                    self.flow.step(if let Some(text) = instruction {
                        Input::Received(Event::SteerRejected { text, reason: why })
                    } else if prompt {
                        Input::Received(Event::PromptRejected(why))
                    } else {
                        Input::Rejected(why)
                    });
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
        if let Some(found) = self.jobs.discovery.take() {
            self.jobs.discovering = false;
            changed = true;
            match found {
                Ok(agents) => self.found(agents),
                Err(e) => {
                    self.agents = None;
                    self.flow.error = Some(e);
                }
            }
        }
        if let Some(catalog) = self.jobs.models.take() {
            changed = true;
            match catalog {
                Ok(c) => self.catalog = Some(c),
                Err(e) => self.flow.error = Some(e),
            }
        }
        if let Some(past) = self.jobs.sessions.take() {
            changed = true;
            match past {
                Ok(rows) => self.past = rows,
                Err(e) => self.flow.error = Some(e),
            }
        }
        if let Some(past) = self.jobs.transcript.take() {
            self.jobs.restoring = false;
            changed = true;
            match past {
                Ok(transcript) => {
                    self.bound = Some(self.account());
                    self.flow = super::Flow {
                        history: harness::History::Resume(transcript.id.clone()),
                        prompt: std::mem::take(&mut self.flow.prompt),
                        images: std::mem::take(&mut self.flow.images),
                        ..Default::default()
                    };
                    self.flow.feed.restore(transcript);
                }
                Err(e) => self.flow.error = Some(e),
            }
        }
        if let Some(launch) = self.jobs.launch.take() {
            self.startup = None;
            changed = true;
            match launch {
                Ok(connection) => {
                    self.bound = Some(self.account());
                    if self.flow.phase == Phase::Closing {
                        connection.stop();
                    }
                    self.connection = Some(connection);
                }
                Err(_) if self.flow.phase == Phase::Closing => {
                    self.input(Input::Received(Event::Ended(harness::Ending::Stopped)));
                }
                Err(e) => self.input(Input::Rejected(e)),
            }
        }
        for _ in 0..512 {
            let Some(event) = self.connection.as_ref().and_then(Session::try_event) else { return changed };
            changed = true;
            let ended = matches!(event, Event::Ended(_));
            if matches!(event, Event::ModelChanged(_)) {
                self.flow.effort = self.selected_effort().map(str::to_owned);
            }
            self.input(Input::Received(event));
            if ended {
                self.connection = None;
                if let Some(after) = self.after.take() {
                    self.change(after);
                }
                return true;
            }
        }
        if let Some(w) = &self.waker {
            w();
        }
        true
    }
}
