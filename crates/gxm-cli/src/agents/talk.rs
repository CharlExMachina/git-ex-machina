//! A conversation with an agent as the terminal holds it: what each event prints, what each
//! typed line means, and what Ctrl-C does. The shell (`live`) feeds it inputs and carries out the
//! effects it returns, so every path here runs in tests without a terminal or an agent.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use gxm_core::harness::{Answer, Ask, AskId, Command, Ending, Event, Harness, Inspection, Profile, Prompt, Usage};

mod command;
use command::{HELP, Typed, argument, quote};

use super::args;
use super::ask::{self, Asking, Taken};
use super::screen::Screen;

pub enum Input {
    Event(Event),
    Line(String),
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
    /// Start the session with this first prompt.
    Open(Prompt),
    Send(Command),
    Interrupt,
    Stop,
    Exit(Result<(), String>),
}

/// Where the conversation is, as far as the terminal can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// No session yet: waiting for the first message.
    Opening,
    /// A prompt is on its way and the agent hasn't started on it.
    Sent,
    Working,
    Waiting,
    /// Between turns.
    Idle,
    /// The session was asked to end.
    Ending,
    Over,
}

enum Queued {
    Prompt(Prompt),
    Inspect(Inspection),
}

pub struct Talk {
    location: String,
    agent: Harness,
    /// An ongoing conversation that takes messages, not a one-shot run.
    chat: bool,
    /// Someone at the terminal can answer requests.
    interactive: bool,
    phase: Phase,
    /// Requests for the person, the one being answered first.
    asks: VecDeque<Asking>,
    /// Messages typed while the agent worked, each sent when it's next idle.
    queue: VecDeque<Queued>,
    images: Vec<PathBuf>,
    /// Nothing more will be typed: end once idle.
    closed: bool,
    /// Consecutive Ctrl-C presses in this turn or at the idle prompt.
    presses: u8,
    /// The input marker is the last thing on screen.
    marked: bool,
    session: Option<String>,
    checkpoints: Vec<String>,
    usage: Option<Usage>,
    screen: Screen,
    acts: Vec<Out>,
}

impl Talk {
    /// `opened`: the session starts with the prompt it was given, rather than one typed here.
    pub fn new(profile: &Profile, dir: &Path, chat: bool, interactive: bool, opened: bool) -> Talk {
        Talk {
            agent: profile.harness,
            location: format!("--profile {} --in {}", quote(&profile.name), quote(&dir.to_string_lossy())),
            chat,
            interactive,
            phase: if opened { Phase::Sent } else { Phase::Opening },
            asks: VecDeque::new(),
            queue: VecDeque::new(),
            images: Vec::new(),
            closed: false,
            presses: 0,
            marked: false,
            session: None,
            checkpoints: Vec::new(),
            usage: None,
            screen: Screen::default(),
            acts: Vec::new(),
        }
    }

    /// Whether the agent owes the next word: a turn is running and no one is being asked.
    pub fn awaits_agent(&self) -> bool {
        matches!(self.phase, Phase::Sent | Phase::Working | Phase::Waiting) && self.asks.is_empty()
    }

    pub fn hidden(&self) -> Option<AskId> {
        self.asks.front().filter(|a| self.interactive && a.hidden()).map(Asking::id)
    }

    pub fn greet(&mut self, place: &str) -> Vec<Out> {
        if self.interactive && self.chat {
            self.say(&format!("{} in {place} · /help lists commands · Ctrl-C interrupts", self.agent.name()));
        }
        self.finish()
    }

    pub fn step(&mut self, input: Input) -> Vec<Out> {
        if self.phase == Phase::Over {
            return Vec::new();
        }
        match input {
            Input::Event(e) => self.event(e),
            Input::Line(text) => self.line(text),
            Input::Closed => self.closed(),
            Input::Interrupt => self.ctrl_c(),
            Input::Terminate => self.terminate(),
            Input::Gone => self.over(&format!("✗ {} stopped without saying why", self.agent.name()), false),
            Input::Silence if self.awaits_agent() => {
                self.over(&format!("✗ no word from {} in an hour", self.agent.name()), false);
            }
            Input::Silence => {}
        }
        self.finish()
    }

    fn finish(&mut self) -> Vec<Out> {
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
        let hint = match (self.asks.front(), self.phase) {
            (Some(asking), _) => asking.hint(),
            (None, Phase::Opening | Phase::Idle) if self.chat => "› ",
            _ => return,
        };
        self.screen.partial(hint);
        self.marked = true;
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Started { ref session } => {
                if self.session.as_ref() != Some(session) {
                    self.say(&e.line());
                    self.session = Some(session.clone());
                    self.checkpoints.clear();
                }
                self.began();
            }
            Event::Delta { item, text } => {
                self.began();
                self.marked = false;
                if self.interactive {
                    self.screen.delta(&item, &text);
                }
            }
            Event::Message { item, text } => {
                self.began();
                self.marked = false;
                self.screen.message(&item, &text);
            }
            Event::Usage(u) => self.usage = Some(u),
            Event::Ask(ask) => {
                self.began();
                self.ask(ask);
            }
            Event::Resolved(id) => self.resolved(id),
            Event::Checkpoint(id) => self.checkpoints.push(id),
            Event::TurnEnded(ending) => self.turn_ended(&ending),
            Event::Ended(ending) => self.ended(&ending),
            Event::Warning(_) => self.say(&e.line()),
            Event::ReportFailed(_) if !self.interactive => self.over(&e.line(), false),
            Event::PromptRejected(_) => {
                if !self.interactive {
                    return self.over(&e.line(), false);
                }
                self.say(&e.line());
                if self.phase == Phase::Sent {
                    self.phase = Phase::Idle;
                    self.next();
                }
            }
            Event::PlanningChanged(_)
            | Event::ModeChanged(_)
            | Event::ModelChanged(_)
            | Event::Report(_)
            | Event::ReportFailed(_) => {
                self.say(&e.line());
                if self.phase == Phase::Waiting {
                    self.phase = Phase::Idle;
                    self.next();
                }
            }
            Event::SettingRejected(_) => {
                self.say(&e.line());
                if !self.queue.is_empty() {
                    self.queue.clear();
                    self.say("  Settings didn't change as requested. Queued messages were not sent.");
                }
                if !self.interactive {
                    self.over("Session closed after a rejected change.", false);
                } else if self.phase == Phase::Waiting {
                    self.phase = Phase::Idle;
                }
            }
            Event::Text(_)
            | Event::Proposal(_)
            | Event::Plan(_)
            | Event::Progress(_)
            | Event::Tool(_)
            | Event::Edit(_) => {
                self.began();
                self.say(&e.line());
            }
        }
    }

    fn began(&mut self) {
        if self.phase == Phase::Sent {
            self.phase = Phase::Working;
        }
    }

    fn ask(&mut self, ask: Ask) {
        let asking = Asking::new(ask);
        if !self.interactive {
            let (text, answer) = asking.unattended(self.agent.name());
            self.say(&text);
            self.acts.push(Out::Send(Command::Answer(asking.id(), answer)));
            return;
        }
        self.asks.push_back(asking);
        if self.asks.len() == 1 {
            self.show_ask();
        } else {
            self.say("  (another request is waiting for you)");
        }
    }

    fn show_ask(&mut self) {
        if let Some(text) = self.asks.front().map(|a| a.show(self.agent.name())) {
            self.say(&text);
        }
    }

    /// Settled without this terminal: answered elsewhere, or the turn moved on.
    fn resolved(&mut self, id: AskId) {
        let Some(at) = self.asks.iter().position(|a| a.id() == id) else { return };
        self.asks.remove(at);
        if at == 0 {
            self.say("  closed without your answer");
            self.show_ask();
        }
    }

    fn answer(&mut self, answer: Answer) {
        let Some(asking) = self.asks.pop_front() else { return };
        self.say(ask::said(&answer));
        self.acts.push(Out::Send(Command::Answer(asking.id(), answer)));
        self.show_ask();
    }

    fn turn_ended(&mut self, ending: &Ending) {
        self.asks.clear();
        self.presses = 0;
        let line = self.ending(Event::TurnEnded(ending.clone()).line());
        if matches!(ending, Ending::Failed(_)) {
            if !self.interactive {
                return self.over(&line, false);
            }
            if !self.queue.is_empty() {
                self.queue.clear();
                self.say("  This turn failed. Queued messages were not sent.");
            }
        }
        self.say(&line);
        if matches!(self.phase, Phase::Sent | Phase::Working | Phase::Idle) {
            self.phase = Phase::Idle;
            self.next();
        }
    }

    fn ended(&mut self, ending: &Ending) {
        let asked_to = self.phase == Phase::Ending;
        let line = match ending {
            Ending::Completed if self.chat => self.ending("● session ended".to_owned()),
            _ => self.ending(Event::Ended(ending.clone()).line()),
        };
        let fine = match ending {
            Ending::Completed => true,
            Ending::Stopped => self.chat && asked_to,
            Ending::Failed(_) => false,
        };
        self.over(&line, fine);
        if let (true, Some(session)) = (self.chat, &self.session) {
            let resume = format!(
                "  continue with: gxm agents chat --agent {} {} --resume {}",
                self.agent.id(),
                self.location,
                argument(session)
            );
            self.say(&resume);
        }
    }

    fn ending(&mut self, line: String) -> String {
        match self.usage.take() {
            Some(u) => format!("{line} · {}", Event::Usage(u).line()),
            None => line,
        }
    }

    fn over(&mut self, line: &str, fine: bool) {
        self.asks.clear();
        self.say(line);
        self.phase = Phase::Over;
        let result = if fine { Ok(()) } else { Err(format!("{} didn't finish", self.agent.name())) };
        self.acts.push(Out::Exit(result));
    }

    /// Sends the next message waiting, or ends a session no one will type into.
    fn next(&mut self) {
        if self.phase != Phase::Idle || !self.chat {
            return;
        }
        match self.queue.pop_front() {
            Some(Queued::Prompt(prompt)) => self.prompt(prompt, true),
            Some(Queued::Inspect(topic)) => {
                self.phase = Phase::Waiting;
                self.acts.push(Out::Send(Command::Inspect(topic)));
            }
            None if self.closed => self.quit(),
            None => {}
        }
    }

    fn prompt(&mut self, prompt: Prompt, echo: bool) {
        self.presses = 0;
        if echo {
            self.say(&format!("› {}", prompt.text));
        }
        let act = if self.phase == Phase::Opening { Out::Open(prompt) } else { Out::Send(Command::Prompt(prompt)) };
        self.acts.push(act);
        self.phase = Phase::Sent;
    }

    fn line(&mut self, text: String) {
        if self.interactive {
            self.screen.typed();
            self.marked = false;
        }
        if matches!(self.phase, Phase::Ending | Phase::Over) {
            return;
        }
        if (self.hidden().is_none() || text == "/cancel")
            && let Some(typed) = Typed::read(&text)
        {
            return self.command(typed);
        }
        if let Some(asking) = self.asks.front_mut() {
            match asking.take(&text) {
                Taken::Again(why) => self.say(&format!("  {why}")),
                Taken::Next(question) => self.say(&question),
                Taken::Answer(answer) => self.answer(answer),
            }
            return;
        }
        if text.trim().is_empty() {
            return;
        }
        if !self.chat {
            self.say("  This run takes no messages: Ctrl-C stops it, and gxm agents chat holds a conversation.");
            return;
        }
        let prompt = Prompt { text, images: std::mem::take(&mut self.images) };
        if matches!(self.phase, Phase::Opening | Phase::Idle) {
            self.prompt(prompt, !self.interactive);
        } else {
            self.queue.push_back(Queued::Prompt(prompt));
            if self.phase == Phase::Waiting && self.interactive {
                self.say("  queued until the agent responds");
            } else if self.interactive {
                self.say("  queued until this turn ends (/steer adds it to the turn now)");
            }
        }
    }

    fn invalid_command(&mut self, message: &str) {
        if self.interactive {
            self.say(&format!("  {message}"));
        } else {
            self.over(message, false);
        }
    }

    fn command(&mut self, typed: Typed) {
        let (phase, idle) = (self.phase, self.phase == Phase::Idle);
        match typed {
            Typed::Cancel if self.asks.is_empty() => self.say("  Nothing is being asked."),
            Typed::Cancel => {
                if let Some(ask) = self.asks.front() {
                    self.answer(ask.dismiss());
                }
            }
            _ if !self.chat => self.say("  Commands are for gxm agents chat: here Ctrl-C stops the agent."),
            Typed::Help => self.say(HELP),
            Typed::Quit => self.quit(),
            Typed::Attach(path) if path.is_empty() => self.invalid_command("/attach takes an image path."),
            Typed::Attach(path) => {
                self.say(&format!("  Attached {path} to the next message."));
                self.images.push(path.into());
            }
            Typed::Detach => {
                self.images.clear();
                self.say("  Cleared pending images.");
            }
            _ if phase == Phase::Opening => self.invalid_command("Send a message first."),
            Typed::Interrupt if matches!(phase, Phase::Sent | Phase::Working) => self.interrupt(),
            Typed::Interrupt => self.say("  Nothing is running."),
            Typed::Steer(text) if text.is_empty() => self.say("  /steer takes a message, like /steer use the v2 API"),
            Typed::Inspect(topic) => {
                self.queue.push_back(Queued::Inspect(topic));
                if !idle && self.interactive {
                    self.say("  queued until the agent is ready");
                }
                self.next();
            }
            Typed::Checkpoints => {
                if self.checkpoints.is_empty() {
                    self.say("  No completed turns in this chat yet.");
                } else if let Some(session) = self.session.clone() {
                    for i in 0..self.checkpoints.len() {
                        self.say(&format!(
                            "  {}. --fork {} --through {}",
                            i + 1,
                            argument(&session),
                            argument(&self.checkpoints[i])
                        ));
                    }
                    self.say("  A fork copies the conversation. Files stay as they are.");
                }
            }
            Typed::Steer(text) => self.acts.push(Out::Send(Command::Steer(text))),
            Typed::Mode(_) | Typed::Model(_) | Typed::Plan(_) | Typed::Compact if !idle => {
                self.invalid_command("Wait for this turn to end first.");
            }
            Typed::Plan(value) => {
                let on = match value.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return self.invalid_command("Use /plan on or /plan off."),
                };
                self.phase = Phase::Waiting;
                self.acts.push(Out::Send(Command::SetPlanning(on)));
            }
            Typed::Mode(id) => match args::runtime_mode(&id) {
                Ok(mode) => {
                    self.phase = Phase::Waiting;
                    self.acts.push(Out::Send(Command::SetMode(mode)));
                }
                Err(why) => self.invalid_command(&why),
            },
            Typed::Model(name) if name.is_empty() => {
                self.invalid_command("/model takes a name. See gxm agents models.");
            }
            Typed::Model(name) => {
                self.phase = Phase::Waiting;
                self.acts.push(Out::Send(Command::SetModel(name)));
            }
            Typed::Compact => {
                self.presses = 0;
                self.acts.push(Out::Send(Command::Compact));
                self.phase = Phase::Sent;
            }
        }
    }

    fn interrupt(&mut self) {
        self.presses = 1;
        self.say("■ interrupting… Ctrl-C again ends the session");
        self.acts.push(Out::Interrupt);
    }

    fn quit(&mut self) {
        match self.phase {
            Phase::Ending | Phase::Over => return,
            Phase::Opening => {
                self.screen.close();
                self.phase = Phase::Over;
                self.acts.push(Out::Exit(Ok(())));
                return;
            }
            Phase::Sent | Phase::Working | Phase::Waiting | Phase::Idle => {}
        }
        match self.queue.len() {
            0 => {}
            1 => self.say("  1 queued message was not sent"),
            n => self.say(&format!("  {n} queued messages were not sent")),
        }
        self.queue.clear();
        self.phase = Phase::Ending;
        self.acts.push(Out::Stop);
    }

    fn ctrl_c(&mut self) {
        self.presses = self.presses.saturating_add(1);
        if self.interactive {
            self.screen.echoed();
        }
        match (self.phase, self.presses) {
            (Phase::Ending, _) => {
                self.over("■ quit without waiting for the agent to stop", false);
            }
            _ if !self.chat => {
                self.say("■ stopping… Ctrl-C again quits at once");
                self.quit();
            }
            (Phase::Sent | Phase::Working, 1) => self.interrupt(),
            (Phase::Idle, 1) => self.say("  Ctrl-C again, or /quit, ends the session"),
            _ => {
                self.say("■ ending the session… Ctrl-C again quits at once");
                self.quit();
            }
        }
    }

    fn terminate(&mut self) {
        self.interactive = false;
        self.closed = true;
        if self.phase == Phase::Ending {
            self.over("■ quit without waiting for the agent to stop", false);
        } else {
            self.quit();
        }
    }

    fn closed(&mut self) {
        self.closed = true;
        if self.interactive {
            self.interactive = false;
            self.screen.close();
            for asking in std::mem::take(&mut self.asks) {
                let (text, answer) = asking.unattended(self.agent.name());
                self.say(&text);
                self.acts.push(Out::Send(Command::Answer(asking.id(), answer)));
            }
            if self.chat && matches!(self.phase, Phase::Sent | Phase::Working) {
                self.say("  The session ends when this turn does.");
            }
        }
        match self.phase {
            Phase::Opening => self.quit(),
            _ => self.next(),
        }
    }
}

#[cfg(test)]
mod tests;
