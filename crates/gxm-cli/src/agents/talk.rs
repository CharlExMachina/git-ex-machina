//! A conversation with an agent as the terminal holds it: what each event prints, what each
//! typed line means, and what Ctrl-C does. The shell (`live`) feeds it inputs and carries out the
//! effects it returns, so every path here runs in tests without a terminal or an agent.

use std::collections::VecDeque;
use std::path::Path;

use gxm_core::harness::{Answer, Ask, AskId, Command, Ending, Event, Harness, Profile, Usage};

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
    Open(String),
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
    Changing,
    /// Between turns.
    Idle,
    /// The session was asked to end.
    Ending,
    Over,
}

const HELP: &str = "\
  Type a message and press Enter. While the agent works, messages wait for its turn to end.
  /steer TEXT   Add TEXT to the running turn
  /interrupt    Stop the running turn (or Ctrl-C)
  /mode MODE    Change permissions between turns: supervised, auto-accept-edits, auto, full-access
  /model NAME   Switch to a listed model between turns, or use default
  /checkpoints  Show the completed turns you can fork
  /compact      Summarise the conversation so far, to free up context
  /cancel       Dismiss the request being asked
  /quit         End the session (or Ctrl-D, or Ctrl-C twice)";

fn quote(value: &str) -> String {
    format!("'{}'", value.replace(char::from(39), "'\\''"))
}

fn argument(id: &str) -> String {
    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
        id.to_owned()
    } else {
        quote(id)
    }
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
    queue: VecDeque<String>,
    /// Nothing more will be typed: end once idle.
    closed: bool,
    /// Ctrl-C presses since the last turn ended.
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
        matches!(self.phase, Phase::Sent | Phase::Working | Phase::Changing) && self.asks.is_empty()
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
            Event::PromptRejected(_) => {
                self.say(&e.line());
                if self.phase == Phase::Sent {
                    self.phase = Phase::Idle;
                    self.next();
                }
            }
            Event::ModeChanged(_) | Event::ModelChanged(_) => {
                self.say(&e.line());
                if self.phase == Phase::Changing {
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
                } else if self.phase == Phase::Changing {
                    self.phase = Phase::Idle;
                }
            }
            Event::Text(_) | Event::Progress(_) | Event::Tool(_) | Event::Edit(_) => {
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
        if let Some(text) = self.queue.pop_front() {
            self.prompt(text, true);
        } else if self.closed {
            self.quit();
        }
    }

    fn prompt(&mut self, text: String, echo: bool) {
        if echo {
            self.say(&format!("› {text}"));
        }
        let act = if self.phase == Phase::Opening { Out::Open(text) } else { Out::Send(Command::Prompt(text)) };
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
        } else if matches!(self.phase, Phase::Opening | Phase::Idle) {
            self.prompt(text, !self.interactive);
        } else {
            self.queue.push_back(text);
            if self.phase == Phase::Changing && self.interactive {
                self.say("  queued until the agent confirms the change");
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
            Typed::Cancel => self.answer(Answer::Cancel),
            _ if !self.chat => self.say("  Commands are for gxm agents chat: here Ctrl-C stops the agent."),
            Typed::Help => self.say(HELP),
            Typed::Quit => self.quit(),
            _ if phase == Phase::Opening => self.invalid_command("Send a message first."),
            Typed::Interrupt if matches!(phase, Phase::Sent | Phase::Working) => self.interrupt(),
            Typed::Interrupt => self.say("  Nothing is running."),
            Typed::Steer(text) if text.is_empty() => self.say("  /steer takes a message, like /steer use the v2 API"),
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
            Typed::Mode(_) | Typed::Model(_) | Typed::Compact if !idle => {
                self.invalid_command("Wait for this turn to end first.");
            }
            Typed::Mode(id) => match args::runtime_mode(&id) {
                Ok(mode) => {
                    self.phase = Phase::Changing;
                    self.acts.push(Out::Send(Command::SetMode(mode)));
                }
                Err(why) => self.invalid_command(&why),
            },
            Typed::Model(name) if name.is_empty() => {
                self.invalid_command("/model takes a name. See gxm agents models.");
            }
            Typed::Model(name) => {
                self.phase = Phase::Changing;
                self.acts.push(Out::Send(Command::SetModel(name)));
            }
            Typed::Compact => {
                self.acts.push(Out::Send(Command::Compact));
                self.phase = Phase::Sent;
            }
        }
    }

    fn interrupt(&mut self) {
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
            Phase::Sent | Phase::Working | Phase::Changing | Phase::Idle => {}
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

/// A line that's a command to this terminal rather than words for the agent. Anything else
/// starting with `/` goes to the agent, which has slash commands of its own.
enum Typed {
    Help,
    Quit,
    Interrupt,
    Steer(String),
    Mode(String),
    Model(String),
    Compact,
    Checkpoints,
    Cancel,
}

impl Typed {
    fn read(line: &str) -> Option<Typed> {
        let line = line.trim();
        let (word, rest) = line.split_once(char::is_whitespace).map_or((line, ""), |(w, r)| (w, r.trim()));
        Some(match word {
            "/help" => Typed::Help,
            "/quit" | "/exit" => Typed::Quit,
            "/interrupt" => Typed::Interrupt,
            "/steer" => Typed::Steer(rest.to_owned()),
            "/mode" => Typed::Mode(rest.to_owned()),
            "/model" => Typed::Model(rest.to_owned()),
            "/checkpoints" => Typed::Checkpoints,
            "/compact" => Typed::Compact,
            "/cancel" => Typed::Cancel,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use gxm_core::harness::{ApprovalKind, Choice, Question, Request, RuntimeMode, Tool};

    use super::*;

    /// What the inputs print, and what else they do.
    fn feed(t: &mut Talk, inputs: Vec<Input>) -> (String, Vec<Out>) {
        let (mut text, mut acts) = (String::new(), Vec::new());
        for out in inputs.into_iter().flat_map(|i| t.step(i)) {
            match out {
                Out::Print(p) => text.push_str(&p),
                other => acts.push(other),
            }
        }
        (text, acts)
    }

    fn talk(agent: Harness, chat: bool, interactive: bool, opened: bool) -> Talk {
        Talk::new(&Profile::default_for(agent), Path::new("/work"), chat, interactive, opened)
    }

    fn ev(e: Event) -> Input {
        Input::Event(e)
    }

    fn typed(line: &str) -> Input {
        Input::Line(line.to_owned())
    }

    fn approval(detail: &str, allow_session: bool) -> Ask {
        let request = Request::Approval { kind: ApprovalKind::Command, detail: detail.to_owned(), allow_session };
        Ask { id: AskId::fresh(), request }
    }

    fn started() -> Input {
        ev(Event::Started { session: "s-1".to_owned() })
    }

    #[test]
    fn a_retry_warning_does_not_send_the_next_prompt_early() {
        let mut t = talk(Harness::Codex, true, false, true);
        let (_, acts) = feed(&mut t, vec![typed("next"), ev(Event::Warning("Retrying…".into()))]);
        assert!(acts.is_empty(), "the agent is still working");
        let (_, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
        assert_eq!(acts, [Out::Send(Command::Prompt("next".into()))]);
    }

    #[test]
    fn a_run_streams_its_messages_once_and_ends() {
        let mut t = talk(Harness::Codex, false, true, true);
        let delta = |text: &str| ev(Event::Delta { item: "m1".to_owned(), text: text.to_owned() });
        let (text, acts) = feed(
            &mut t,
            vec![
                started(),
                delta("Resolv"),
                delta("ed:"),
                ev(Event::Tool(Tool { name: "command".to_owned(), detail: "git status".to_owned() })),
                ev(Event::Message { item: "m1".to_owned(), text: "Resolved: README.md says so.".to_owned() }),
                ev(Event::Usage(Usage { input: 1200, output: 80, cached: 1000, window: None })),
                ev(Event::Ended(Ending::Completed)),
                ev(Event::Text("too late".to_owned())),
            ],
        );
        assert_eq!(
            text,
            "● started session s-1\nResolved:\n→ command: git status\n README.md says so.\n✓ done · 1200 input · 80 output · 1000 cached tokens\n"
        );
        assert_eq!(acts, [Out::Exit(Ok(()))]);
    }

    #[test]
    fn with_no_one_at_the_terminal_every_request_is_refused_at_once() {
        let mut t = talk(Harness::ClaudeCode, false, false, true);
        let push = approval("git push --force\n\u{1b}]0;owned\u{7}", true);
        let question = Question {
            id: "q".to_owned(),
            prompt: "Which branch?".to_owned(),
            options: vec![Choice { label: "main".to_owned(), description: String::new() }],
            multiple: false,
            free_text: false,
            secret: false,
            required: true,
        };
        let asked = Ask { id: AskId::fresh(), request: Request::Questions(vec![question]) };
        let (text, acts) = feed(&mut t, vec![ev(Event::Ask(push.clone())), ev(Event::Ask(asked.clone()))]);
        assert_eq!(
            text,
            "✋ Claude Code asks to run a command:\n    git push --force\n    \\u{1b}]0;owned\\u{7}\n  denied: no one is at the terminal to answer\n? Which branch?\n  dismissed: no one is at the terminal to answer\n"
        );
        assert_eq!(
            acts,
            [Out::Send(Command::Answer(push.id, Answer::Deny)), Out::Send(Command::Answer(asked.id, Answer::Cancel))]
        );
    }

    #[test]
    fn a_request_waits_for_an_explicit_choice_and_can_be_settled_elsewhere() {
        let mut t = talk(Harness::Codex, false, true, true);
        let (first, second) = (approval("rm -rf target", false), approval("cargo publish", true));
        let (text, acts) = feed(&mut t, vec![started(), ev(Event::Ask(first.clone())), ev(Event::Ask(second.clone()))]);
        assert_eq!(
            text,
            "● started session s-1\n✋ Codex asks to run a command:\n    rm -rf target\n  a  allow once\n  d  deny\na or d › \n  (another request is waiting for you)\na or d › "
        );
        assert!(acts.is_empty());
        assert!(!t.awaits_agent(), "while someone is asked, the agent's silence is no fault");

        let (text, acts) = feed(&mut t, vec![typed(""), typed("s")]);
        assert_eq!(
            text,
            "  Type a to allow once, or d to deny\na or d ›   This can't be allowed for the whole session: a or d\na or d › "
        );
        assert!(acts.is_empty(), "nothing is answered without a valid choice: {acts:?}");

        let (text, acts) = feed(&mut t, vec![ev(Event::Resolved(first.id))]);
        assert!(
            text.starts_with("\n  closed without your answer\n✋ Codex asks to run a command:\n    cargo publish\n"),
            "{text}"
        );
        assert!(text.ends_with("  s  allow for the rest of this session\n  d  deny\na, s or d › "), "{text}");
        assert!(acts.is_empty());

        let (text, acts) = feed(&mut t, vec![typed("s"), ev(Event::Resolved(second.id))]);
        assert_eq!(text, "  allowed for the rest of this session\n");
        assert_eq!(acts, [Out::Send(Command::Answer(second.id, Answer::AllowSession))]);
        let (text, _) = feed(&mut t, vec![typed("thanks")]);
        assert!(text.starts_with("  This run takes no messages"), "{text}");
    }

    #[test]
    fn a_message_waits_until_the_agent_confirms_the_new_permissions() {
        let mut t = talk(Harness::ClaudeCode, true, true, true);
        let (_, acts) = feed(
            &mut t,
            vec![
                started(),
                ev(Event::TurnEnded(Ending::Completed)),
                typed("/mode supervised"),
                typed("Review this"),
                ev(Event::Warning("Retrying".into())),
            ],
        );
        assert_eq!(acts, [Out::Send(Command::SetMode(RuntimeMode::ApprovalRequired))]);
        let (_, acts) = feed(&mut t, vec![ev(Event::ModeChanged(RuntimeMode::ApprovalRequired))]);
        assert_eq!(acts, [Out::Send(Command::Prompt("Review this".into()))]);
    }

    #[test]
    fn rejection_never_sends_a_prompt_under_the_previous_settings() {
        let mut t = talk(Harness::ClaudeCode, true, true, true);
        let (shown, acts) = feed(
            &mut t,
            vec![
                started(),
                ev(Event::TurnEnded(Ending::Completed)),
                typed("/model sonnet"),
                typed("Apply this"),
                ev(Event::SettingRejected("refused".into())),
            ],
        );
        assert!(shown.contains("refused") && shown.contains("were not sent"));
        assert_eq!(acts, [Out::Send(Command::SetModel("sonnet".into()))]);
        let (_, acts) = feed(&mut t, vec![typed("different")]);
        assert_eq!(acts, [Out::Send(Command::Prompt("different".into()))]);
    }

    #[test]
    fn a_script_cannot_carry_on_under_stale_permissions() {
        for (after, command) in [(false, "/mode supervised"), (true, "/mode typo"), (true, "/model")] {
            let mut t = talk(Harness::ClaudeCode, true, false, true);
            feed(&mut t, vec![started()]);
            if after {
                feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
            }
            let (_, acts) = feed(&mut t, vec![typed(command), typed("Apply these changes")]);
            assert!(matches!(&acts[..], [Out::Exit(Err(_))]), "{command} {acts:?}");
        }
    }

    #[test]
    fn a_chat_queues_follow_ups_steers_and_changes_mode_between_turns() {
        let mut t = talk(Harness::ClaudeCode, true, true, true);
        let (text, acts) =
            feed(&mut t, vec![started(), typed("also add tests"), typed("/steer use the v2 API"), typed("/mode auto")]);
        assert_eq!(
            text,
            "● started session s-1\n  queued until this turn ends (/steer adds it to the turn now)\n  Wait for this turn to end first.\n"
        );
        assert_eq!(acts, [Out::Send(Command::Steer("use the v2 API".to_owned()))]);

        let (text, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
        assert_eq!(text, "✓ done\n› also add tests\n");
        assert_eq!(acts, [Out::Send(Command::Prompt("also add tests".to_owned()))]);

        // A harness that can't take the message says so, and the chat is ready for another.
        let refused = ev(Event::PromptRejected("The requested action is unavailable in this session.".to_owned()));
        let (text, _) = feed(&mut t, vec![refused]);
        assert_eq!(text, "! The requested action is unavailable in this session.\n› ");

        let (text, acts) = feed(
            &mut t,
            vec![typed("/mode yolo"), typed("/mode full-access"), ev(Event::ModeChanged(RuntimeMode::FullAccess))],
        );
        assert_eq!(
            text,
            "  no mode named \"yolo\" (supervised, auto-accept-edits, auto, full-access)\n› Permissions changed to Full access\n› "
        );
        assert_eq!(acts, [Out::Send(Command::SetMode(RuntimeMode::FullAccess))]);

        let (_, acts) =
            feed(&mut t, vec![typed("/compact"), ev(Event::TurnEnded(Ending::Completed)), typed("/run-tests")]);
        assert_eq!(acts, [Out::Send(Command::Compact), Out::Send(Command::Prompt("/run-tests".to_owned()))]);

        let (text, acts) = feed(&mut t, vec![typed("one more"), Input::Closed]);
        assert_eq!(
            text,
            "  queued until this turn ends (/steer adds it to the turn now)\n  The session ends when this turn does.\n"
        );
        assert!(acts.is_empty());
        let (text, acts) = feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed))]);
        assert_eq!(text, "✓ done\n› one more\n");
        assert_eq!(acts, [Out::Send(Command::Prompt("one more".to_owned()))]);
        let (text, acts) =
            feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed)), ev(Event::Ended(Ending::Completed))]);
        assert_eq!(
            text,
            "✓ done\n● session ended\n  continue with: gxm agents chat --agent claude-code --profile 'Default' --in '/work' --resume s-1\n"
        );
        assert_eq!(acts, [Out::Stop, Out::Exit(Ok(()))]);
    }

    #[test]
    fn ctrl_c_interrupts_the_turn_then_ends_the_session_then_quits() {
        let mut t = talk(Harness::Codex, true, true, true);
        let ask = approval("git push", false);
        let (_, acts) = feed(&mut t, vec![started(), ev(Event::Ask(ask.clone())), Input::Interrupt]);
        assert_eq!(acts, [Out::Interrupt]);
        let (text, _) =
            feed(&mut t, vec![ev(Event::Resolved(ask.id)), ev(Event::TurnEnded(Ending::Stopped)), Input::Interrupt]);
        assert_eq!(
            text,
            "\n  closed without your answer\n■ stopped\n› \n  Ctrl-C again, or /quit, ends the session\n› "
        );
        let (text, acts) = feed(&mut t, vec![Input::Interrupt]);
        assert_eq!(text, "\n■ ending the session… Ctrl-C again quits at once\n");
        assert_eq!(acts, [Out::Stop]);
        let (text, acts) = feed(&mut t, vec![Input::Interrupt, ev(Event::Ended(Ending::Stopped))]);
        // The terminal echoed ^C on the line, so what follows starts on the next.
        assert_eq!(text, "\n■ quit without waiting for the agent to stop\n");
        assert_eq!(acts, [Out::Exit(Err("Codex didn't finish".to_owned()))]);
    }

    #[test]
    fn a_run_stops_on_ctrl_c_and_says_it_did_not_finish() {
        let mut t = talk(Harness::ClaudeCode, false, false, true);
        let (text, acts) = feed(&mut t, vec![started(), Input::Interrupt, ev(Event::Ended(Ending::Stopped))]);
        assert_eq!(text, "● started session s-1\n■ stopping… Ctrl-C again quits at once\n■ stopped\n");
        assert_eq!(acts, [Out::Stop, Out::Exit(Err("Claude Code didn't finish".to_owned()))]);
    }

    #[test]
    fn a_chat_starts_with_the_first_message_typed() {
        let mut t = talk(Harness::Codex, true, true, false);
        let mut text = String::new();
        for out in t.greet("~/code/site") {
            if let Out::Print(p) = out {
                text.push_str(&p);
            }
        }
        assert_eq!(text, "Codex in ~/code/site · /help lists commands · Ctrl-C interrupts\n› ");
        let (text, acts) = feed(&mut t, vec![typed("/steer now"), typed(" "), typed("Fix the build")]);
        // Each Enter moves the terminal to a fresh line, where the marker shows again.
        assert_eq!(text, "  Send a message first.\n› › ");
        assert_eq!(acts, [Out::Open("Fix the build".to_owned())]);

        // Piped in, the first line is the prompt and the transcript shows it.
        let mut piped = talk(Harness::Codex, true, false, false);
        let (text, acts) = feed(&mut piped, vec![typed("Fix it"), started(), ev(Event::TurnEnded(Ending::Completed))]);
        assert_eq!(text, "› Fix it\n● started session s-1\n✓ done\n");
        assert_eq!(acts, [Out::Open("Fix it".to_owned())]);
        let mut empty = talk(Harness::Codex, true, false, false);
        assert_eq!(feed(&mut empty, vec![Input::Closed]).1, [Out::Exit(Ok(()))]);
    }

    #[test]
    fn failures_end_the_command_with_their_reason() {
        let mut failed = talk(Harness::Codex, true, false, true);
        let (text, acts) =
            feed(&mut failed, vec![ev(Event::Ended(Ending::Failed("the agent exited with 1".to_owned())))]);
        assert_eq!(text, "✗ failed: the agent exited with 1\n");
        assert_eq!(acts, [Out::Exit(Err("Codex didn't finish".to_owned()))]);

        let mut gone = talk(Harness::Codex, false, false, true);
        let (text, acts) = feed(&mut gone, vec![Input::Gone, Input::Gone]);
        assert_eq!(text, "✗ Codex stopped without saying why\n");
        assert_eq!(acts, [Out::Exit(Err("Codex didn't finish".to_owned()))]);

        let mut quiet = talk(Harness::Codex, true, false, true);
        let (_, acts) = feed(&mut quiet, vec![started(), ev(Event::TurnEnded(Ending::Completed)), Input::Silence]);
        assert!(acts.is_empty(), "an idle chat may be quiet: {acts:?}");
        let (text, acts) = feed(&mut quiet, vec![typed("next"), Input::Silence]);
        assert_eq!(text, "› next\n✗ no word from Codex in an hour\n");
        assert_eq!(
            acts,
            [Out::Send(Command::Prompt("next".to_owned())), Out::Exit(Err("Codex didn't finish".to_owned()))]
        );
    }

    #[test]
    fn closing_input_declines_what_is_still_asked() {
        let mut t = talk(Harness::Codex, true, true, true);
        let ask = approval("make deploy", false);
        let (_, acts) = feed(&mut t, vec![ev(Event::Ask(ask.clone())), Input::Closed]);
        assert_eq!(acts, [Out::Send(Command::Answer(ask.id, Answer::Deny))]);
        let (_, acts) = feed(&mut t, vec![ev(Event::Ask(approval("make deploy", false)))]);
        assert!(matches!(&acts[..], [Out::Send(Command::Answer(_, Answer::Deny))]), "{acts:?}");
        let (_, acts) =
            feed(&mut t, vec![ev(Event::TurnEnded(Ending::Completed)), ev(Event::Ended(Ending::Completed))]);
        assert_eq!(acts, [Out::Stop, Out::Exit(Ok(()))]);
    }
}
