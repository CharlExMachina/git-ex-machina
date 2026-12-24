//! Stream a single run. Terminal input can only answer a request or stop the run.
//! The live loop handles terminal I/O and applies the effects returned here.

use std::collections::{BTreeMap, VecDeque};

use gxm_core::harness::{Answer, AskId, Cause, Ending, Event, Failure, Harness, Profile, Usage};

mod asks;

use super::Failed;
use super::ask::Asking;
use super::screen::Screen;

pub enum Input {
    Event(Event),
    Line(String),
    /// A line entered for a request that has since closed.
    Stale,
    /// Standard input closed: nothing more will be typed.
    Closed,
    /// Ctrl-C.
    Interrupt,
    /// SIGTERM or SIGHUP.
    Terminate,
    /// The session's worker is gone, after delivering every event it had.
    Gone,
    /// The agent has said nothing for a long time in the middle of a turn.
    Silence,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    Print(String),
    Answer(AskId, Answer),
    Stop,
    Exit(Result<(), Failed>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Running,
    Stopping,
    Over,
}

pub struct Run {
    login: String,
    agent: Harness,
    /// Someone at the terminal can answer requests.
    interactive: bool,
    phase: Phase,
    /// Requests for the person, the one being answered first.
    asks: VecDeque<Asking>,
    /// The request on screen closed unanswered, and the next line may have been meant for it.
    closed_ask: bool,
    /// The input marker is the last thing on screen.
    marked: bool,
    session: Option<String>,
    tasks: BTreeMap<String, String>,
    usage: Option<Usage>,
    screen: Screen,
    acts: Vec<Out>,
}

impl Run {
    pub fn new(profile: &Profile, interactive: bool) -> Run {
        let name = profile.name.replace('\'', "'\\''");
        Run {
            agent: profile.harness,
            login: format!("gxm agents login {} --profile '{name}'", profile.harness.id()),
            interactive,
            phase: Phase::Running,
            asks: VecDeque::new(),
            closed_ask: false,
            marked: false,
            session: None,
            tasks: BTreeMap::new(),
            usage: None,
            screen: Screen::default(),
            acts: Vec::new(),
        }
    }

    /// Background work can keep the run open between provider turns.
    pub fn awaits_agent(&self) -> bool {
        self.phase == Phase::Running && self.asks.is_empty()
    }

    pub fn step(&mut self, input: Input) -> Vec<Out> {
        if self.phase == Phase::Over {
            return Vec::new();
        }
        match input {
            Input::Event(e) => self.event(e),
            Input::Line(text) => self.line(&text, false),
            Input::Stale => self.line("", true),
            Input::Closed => self.closed(),
            Input::Interrupt => self.stop(true),
            Input::Terminate => self.stop(false),
            Input::Gone => self.over(&format!("✗ {} stopped without saying why", self.agent.name()), false),
            Input::Silence if self.awaits_agent() => {
                if !self.tasks.is_empty() {
                    let ids = self.tasks.keys().cloned().collect::<Vec<_>>().join(", ");
                    self.say(&format!("  stopping background tasks: {ids}"));
                }
                self.over(&format!("✗ no word from {} in an hour", self.agent.name()), false);
            }
            Input::Silence => {}
        }
        self.mark();
        let text = self.screen.take();
        let mut out = Vec::new();
        if !text.is_empty() {
            out.push(Out::Print(text));
        }
        out.append(&mut self.acts);
        out
    }

    fn say(&mut self, text: &str) {
        self.marked = false;
        self.screen.line(text);
    }

    /// What to type next, when someone is there to type it.
    fn mark(&mut self) {
        if !self.interactive || self.marked {
            return;
        }
        let Some(asking) = self.asks.front() else { return };
        self.screen.partial(asking.hint());
        self.marked = true;
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Started { ref session } => {
                if self.session.as_ref() != Some(session) {
                    self.say(&e.line());
                    self.session = Some(session.clone());
                }
            }
            Event::Delta { item, text } => {
                self.marked = false;
                if self.interactive {
                    self.screen.delta(&item, &text);
                }
            }
            Event::Message { item, text } => {
                self.marked = false;
                self.screen.message(&item, &text);
            }
            Event::Usage(u) => self.usage = Some(u),
            Event::Ask(ask) => {
                self.ask(ask);
            }
            Event::Resolved(id) => self.resolved(id),
            Event::TurnEnded(Ending::Completed) if !self.tasks.is_empty() => {
                let line = self.ending("· Background work is still running".into());
                self.say(&line);
            }
            Event::TurnEnded(ending) | Event::Ended(ending) => self.ended(&ending),
            Event::ReportFailed(_) | Event::SettingRejected(_) | Event::PromptRejected(_) => {
                self.over(&e.line(), false);
            }
            Event::Task(ref update) => {
                update.apply(&mut self.tasks);
                self.say(&e.line());
            }
            Event::Checkpoint(_) | Event::ToolOutput { .. } => {}
            Event::ToolEnded(ref end) if end.quiet() => {}
            _ => self.say(&e.line()),
        }
    }

    fn ended(&mut self, ending: &Ending) {
        let line = self.ending(Event::Ended(ending.clone()).line());
        match ending {
            Ending::Completed => self.over(&line, true),
            Ending::Stopped => self.over(&line, false),
            Ending::Failed(failure) => self.failed(&line, failure),
        }
    }

    fn ending(&mut self, line: String) -> String {
        match self.usage.take() {
            Some(u) => format!("{line} · {}", Event::Usage(u).line()),
            None => line,
        }
    }

    fn over(&mut self, line: &str, fine: bool) {
        let result = if fine { Ok(()) } else { Err(format!("{} didn't finish", self.agent.name()).into()) };
        self.close(line, result);
    }

    /// The agent failed: a limit and a rejected sign-in each end with a status of their own.
    fn failed(&mut self, line: &str, failure: &Failure) {
        let name = self.agent.name();
        let (message, status) = match failure.cause {
            Cause::Limit { .. } => (format!("{name} reached a usage limit"), Failed::LIMIT),
            Cause::SignIn => (format!("{name} needs you to sign in again"), Failed::SIGN_IN),
            Cause::Other => (format!("{name} didn't finish"), Failed::OTHER),
        };
        self.close(line, Err(Failed { message, status }));
        if failure.cause == Cause::SignIn {
            let login = format!("  sign in again with: {}", self.login);
            self.say(&login);
        }
    }

    fn close(&mut self, line: &str, result: Result<(), Failed>) {
        self.asks.clear();
        self.say(line);
        self.phase = Phase::Over;
        self.acts.push(Out::Exit(result));
    }

    fn stop(&mut self, ctrl_c: bool) {
        if ctrl_c && self.interactive {
            self.screen.echoed();
        }
        if self.phase == Phase::Stopping {
            self.over("■ quit without waiting for the agent to stop", false);
            return;
        }
        if ctrl_c {
            self.say("■ stopping… Ctrl-C again quits at once");
        }
        self.interactive = false;
        self.phase = Phase::Stopping;
        self.acts.push(Out::Stop);
    }

    fn closed(&mut self) {
        self.interactive = false;
        self.screen.close();
        for asking in std::mem::take(&mut self.asks) {
            let (text, answer) = asking.unattended(self.agent.name());
            self.say(&text);
            self.acts.push(Out::Answer(asking.id(), answer));
        }
    }
}

#[cfg(test)]
mod tests;
