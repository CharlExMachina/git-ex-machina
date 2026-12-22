//! Each session owns its protocol, its native thread and the outstanding requests on that thread.

use std::collections::BTreeMap;
use std::time::Duration;

use super::{Ask, AskId, Command, Ending, Event};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Starting,
    Working,
    Waiting,
    Idle,
    Stopping { close: bool, sent: bool },
    Ended(Ending),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Spawned,
    Line(String),
    Command(Command),
    Interrupt,
    Stop,
    Close,
    Deadline,
    Alarm(String),
    Failed(String),
    Exited { code: Option<i32>, stderr: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Write(String),
    Emit(Event),
    /// Feed `Input::Alarm(key)` back after this long. The runner owns the clock.
    Alarm(Duration, String),
    /// The runner reaps the process group before publishing the final event.
    Finish(Ending),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    Reply(String),
    Event(Event),
    /// The provider has registered this turn and can now receive an interrupt.
    TurnStarted,
    AwaitTurn,
    TurnEnded(Ending),
    /// Call [`Protocol::alarm`] with this key after this long.
    Alarm(Duration, String),
}

pub trait Protocol: Send {
    fn open(&mut self) -> Vec<Said>;
    fn checkpoint(&self) -> Option<&str> {
        None
    }
    fn line(&mut self, line: &str) -> Vec<Said>;
    fn command(&mut self, _command: Command) -> Vec<Said> {
        vec![Said::Event(Event::Warning("The requested action is unavailable in this session.".to_owned()))]
    }
    /// True only if the driver discarded the prompt before passing it to its provider.
    fn cancel_unsent(&mut self) -> bool {
        false
    }
    fn interrupt(&mut self) -> Vec<Said> {
        Vec::new()
    }
    fn alarm(&mut self, _key: &str) -> Vec<Said> {
        Vec::new()
    }
    /// Whether an open request can still be answered once its turn is over: a background
    /// agent goes on waiting for it.
    fn keeps(&self, _id: AskId) -> bool {
        false
    }
}

pub struct Machine {
    pub state: State,
    protocol: Box<dyn Protocol>,
    ongoing: bool,
    started: bool,
    background: BTreeMap<String, String>,
    pending: BTreeMap<AskId, Ask>,
    steers: Vec<String>,
}

impl Machine {
    pub fn new(protocol: Box<dyn Protocol>, ongoing: bool) -> Machine {
        Machine {
            state: State::Starting,
            protocol,
            ongoing,
            started: false,
            background: BTreeMap::new(),
            pending: BTreeMap::new(),
            steers: Vec::new(),
        }
    }

    /// The agent may have tools running: a turn is on, or work it left in the background.
    pub fn working(&self) -> bool {
        matches!(self.state, State::Working | State::Stopping { .. }) || !self.background.is_empty()
    }

    fn resolve(&mut self, id: AskId, out: &mut Vec<Effect>) {
        if self.pending.remove(&id).is_some() {
            out.push(Effect::Emit(Event::Resolved(id)));
        }
    }

    /// Closes open requests. Each is declined, so no agent or subagent waits on an answer that
    /// won't come. `ended`: a turn is over, which a background agent's request outlives.
    fn decline(&mut self, ended: bool, out: &mut Vec<Effect>) {
        for (id, ask) in std::mem::take(&mut self.pending) {
            if ended && self.protocol.keeps(id) {
                self.pending.insert(id, ask);
                continue;
            }
            out.push(Effect::Emit(Event::Resolved(id)));
            self.dismiss(&ask, out);
        }
    }

    fn dismiss(&mut self, ask: &Ask, out: &mut Vec<Effect>) {
        self.write(Command::Answer(ask.id, ask.dismissal()), out);
    }

    /// What a command sends, without what the protocol says about it.
    fn write(&mut self, command: Command, out: &mut Vec<Effect>) {
        let said = self.protocol.command(command);
        out.extend(
            said.into_iter().filter_map(|s| if let Said::Reply(line) = s { Some(Effect::Write(line)) } else { None }),
        );
    }

    fn end(&mut self, ending: Ending, out: &mut Vec<Effect>) {
        out.extend(std::mem::take(&mut self.pending).into_keys().map(|id| Effect::Emit(Event::Resolved(id))));
        let ending = if matches!(self.state, State::Stopping { .. }) { Ending::Stopped } else { ending };
        self.state = State::Ended(ending.clone());
        out.push(Effect::Finish(ending));
    }

    fn interrupt(&mut self, out: &mut Vec<Effect>) {
        self.decline(false, out);
        for said in self.protocol.interrupt() {
            if let Said::Reply(line) = said {
                out.push(Effect::Write(line));
            }
        }
    }

    fn stop(&mut self, close: bool, out: &mut Vec<Effect>) {
        self.reject_steers(out);
        match &mut self.state {
            State::Stopping { close: closing, .. } => *closing |= close,
            State::Waiting => self.end(Ending::Stopped, out),
            State::Idle if close && !self.background.is_empty() => self.end(Ending::Stopped, out),
            State::Idle if close => self.end(Ending::Completed, out),
            State::Idle | State::Ended(_) => {}
            State::Starting | State::Working => {
                let sent = self.state == State::Working;
                self.state = State::Stopping { close, sent };
                if sent {
                    self.interrupt(out);
                } else if self.protocol.cancel_unsent() {
                    self.settle(vec![Said::TurnEnded(Ending::Stopped)], out);
                }
            }
        }
    }

    fn reject_steers(&mut self, out: &mut Vec<Effect>) {
        for text in self.steers.drain(..) {
            out.push(Effect::Emit(Event::SteerRejected { text, reason: "The turn ended.".into() }));
        }
    }

    fn command(&mut self, command: Command, out: &mut Vec<Effect>) {
        if matches!(self.state, State::Stopping { .. }) {
            return;
        }
        match &command {
            Command::Answer(id, answer) => {
                let Some(ask) = self.pending.get(id) else { return };
                if !ask.accepts(answer) {
                    out.push(warning("That answer was not offered for this request."));
                    return;
                }
                let id = *id;
                let said = self.protocol.command(command);
                let answered = said.iter().any(|s| matches!(s, Said::Reply(_)));
                if answered {
                    self.resolve(id, out);
                }
                self.settle(said, out);
                if !answered && let Some(ask) = self.pending.get(&id) {
                    out.push(Effect::Emit(Event::Ask(ask.clone())));
                }
                return;
            }
            Command::Prompt(super::Prompt { text, .. }) | Command::Steer(text) if text.trim().is_empty() => {
                out.push(warning("Enter a message first."));
                return;
            }
            Command::Prompt(_) | Command::Compact if self.state != State::Idle => {
                out.push(Effect::Emit(Event::PromptRejected("Wait for the current operation to finish.".into())));
                return;
            }
            Command::Steer(text) if self.state == State::Starting => {
                self.steers.push(text.clone());
                return;
            }
            Command::Steer(text) if self.state != State::Working => {
                out.push(Effect::Emit(Event::SteerRejected {
                    text: text.clone(),
                    reason: "The turn is no longer running.".into(),
                }));
                return;
            }
            Command::Steer(text) => {
                let said = self.protocol.command(Command::Steer(text.clone()));
                if let [Said::Event(Event::Warning(why))] = &said[..] {
                    out.push(Effect::Emit(Event::SteerRejected { text: text.clone(), reason: why.clone() }));
                } else {
                    self.settle(said, out);
                }
                return;
            }
            Command::Inspect(_) if self.state != State::Idle => {
                out.push(Effect::Emit(Event::ReportFailed("Wait for this turn to finish first.".into())));
                return;
            }
            Command::SetMode(_) | Command::SetModel(_) | Command::SetPlanning(_) if self.state != State::Idle => {
                out.push(Effect::Emit(Event::SettingRejected(
                    "Wait for this turn to finish before changing settings.".into(),
                )));
                return;
            }
            _ => {}
        }
        let begins_turn = matches!(command, Command::Prompt(_) | Command::Compact);
        let inspecting = matches!(command, Command::Inspect(_));
        let waiting =
            inspecting || matches!(command, Command::SetMode(_) | Command::SetModel(_) | Command::SetPlanning(_));
        let said = self.protocol.command(command);
        if waiting {
            if let [Said::Event(Event::Warning(why))] = &said[..] {
                let rejected = if inspecting { Event::ReportFailed } else { Event::SettingRejected };
                out.push(Effect::Emit(rejected(why.clone())));
                return;
            }
            self.state = State::Waiting;
        }
        if begins_turn {
            if let [Said::Event(Event::Warning(why))] = &said[..] {
                out.push(Effect::Emit(Event::PromptRejected(why.clone())));
                return;
            }
            self.state = State::Starting;
        }
        self.settle(said, out);
    }

    fn settle(&mut self, said: Vec<Said>, out: &mut Vec<Effect>) {
        for response in said {
            match response {
                Said::TurnStarted => match &mut self.state {
                    State::Stopping { sent, .. } if !*sent => {
                        *sent = true;
                        self.interrupt(out);
                    }
                    // The agent can carry on by itself, even while it answers a control request.
                    State::Starting | State::Idle | State::Waiting => {
                        if self.state != State::Starting {
                            out.push(Effect::Emit(Event::Continuation));
                        }
                        self.state = State::Working;
                        for text in std::mem::take(&mut self.steers) {
                            self.command(Command::Steer(text), out);
                        }
                    }
                    _ => {}
                },
                Said::TurnEnded(ending) => {
                    self.reject_steers(out);
                    self.decline(true, out);
                    let interrupted = matches!(self.state, State::Stopping { .. });
                    if !interrupted
                        && ending == Ending::Completed
                        && self.state != State::Idle
                        && let Some(cursor) = self.protocol.checkpoint()
                    {
                        out.push(Effect::Emit(Event::Checkpoint(cursor.to_owned())));
                    }
                    let awaiting_tasks = ending == Ending::Completed && !interrupted && !self.background.is_empty();
                    if (!self.ongoing && !awaiting_tasks)
                        || !self.started
                        || matches!(self.state, State::Stopping { close: true, .. })
                    {
                        self.end(ending, out);
                    } else if self.state != State::Idle {
                        self.state = State::Idle;
                        out.push(Effect::Emit(Event::TurnEnded(if interrupted { Ending::Stopped } else { ending })));
                    }
                    break;
                }
                Said::Event(Event::Ask(ask)) if matches!(self.state, State::Stopping { .. }) => self.dismiss(&ask, out),
                // A late handshake must not send the first prompt after Stop.
                _ if matches!(self.state, State::Stopping { .. }) => {}
                Said::AwaitTurn => {
                    self.decline(true, out);
                    self.state = State::Starting;
                }
                Said::Reply(line) => out.push(Effect::Write(line)),
                Said::Alarm(after, key) => out.push(Effect::Alarm(after, key)),
                Said::Event(Event::Resolved(id)) => self.resolve(id, out),
                Said::Event(Event::Task(update)) => {
                    update.apply(&mut self.background);
                    out.push(Effect::Emit(Event::Task(update)));
                    if !self.ongoing && self.state == State::Idle && self.background.is_empty() {
                        self.end(Ending::Completed, out);
                        break;
                    }
                }
                Said::Event(e) => {
                    match &e {
                        Event::Started { .. } => self.started = true,
                        Event::ModeChanged(_)
                        | Event::PlanningChanged(_)
                        | Event::ModelChanged(_)
                        | Event::SettingRejected(_)
                        | Event::Report(_)
                        | Event::ReportFailed(_)
                            if self.state == State::Waiting =>
                        {
                            self.state = State::Idle;
                        }
                        Event::Ask(ask) if self.pending.insert(ask.id, ask.clone()).is_some() => {
                            self.end(Ending::Failed("Duplicate agent request.".into()), out);
                            break;
                        }
                        _ => {}
                    }
                    out.push(Effect::Emit(e));
                }
            }
        }
    }
}

pub fn step(m: &mut Machine, input: Input) -> Vec<Effect> {
    let mut out = Vec::new();
    if matches!(m.state, State::Ended(_)) {
        return out;
    }
    match input {
        Input::Spawned => {
            let said = m.protocol.open();
            m.settle(said, &mut out);
        }
        Input::Line(line) => {
            let said = m.protocol.line(&line);
            m.settle(said, &mut out);
        }
        Input::Command(command) => m.command(command, &mut out),
        Input::Alarm(key) => {
            let said = m.protocol.alarm(&key);
            m.settle(said, &mut out);
        }
        Input::Interrupt => m.stop(!m.ongoing, &mut out),
        Input::Stop | Input::Close => m.stop(true, &mut out),
        Input::Deadline if m.state == State::Waiting => {
            m.end(Ending::Failed("Timed out waiting for the agent to confirm the request.".into()), &mut out);
        }
        Input::Deadline => m.end(Ending::Failed("Timed out waiting for the agent to start.".into()), &mut out),
        Input::Failed(why) => m.end(Ending::Failed(why.into()), &mut out),
        Input::Exited { code, stderr } => {
            let ending = if !m.background.is_empty() {
                let tasks = m.background.keys().cloned().collect::<Vec<_>>().join(", ");
                Ending::Failed(format!("The agent exited before its background work finished ({tasks}).").into())
            } else if m.state == State::Idle && code == Some(0) {
                Ending::Completed
            } else {
                let why = super::probe::last_words(&stderr).unwrap_or_else(|| match code {
                    Some(0) => "the agent stopped before finishing its turn".into(),
                    Some(c) => format!("the agent exited with {c}"),
                    None => "the agent was killed".into(),
                });
                Ending::Failed(why.into())
            };
            m.end(ending, &mut out);
        }
    }
    out
}

fn warning(message: &str) -> Effect {
    Effect::Emit(Event::Warning(message.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Answer, ApprovalKind, Grants, Request};

    /// Says back what it's told. Its background requests outlive a turn.
    #[derive(Default)]
    struct Echo(Vec<AskId>);
    impl Protocol for Echo {
        fn keeps(&self, id: AskId) -> bool {
            self.0.contains(&id)
        }
        fn open(&mut self) -> Vec<Said> {
            vec![Said::Reply("hello".into()), Said::Event(Event::Started { session: "s1".into() })]
        }
        fn line(&mut self, line: &str) -> Vec<Said> {
            match line {
                "go" => vec![Said::TurnStarted],
                "done" => vec![Said::TurnEnded(Ending::Completed)],
                "slow" => vec![Said::Alarm(Duration::from_secs(3), "tool".into())],
                "ask" | "background" => {
                    let id = AskId::fresh();
                    if line == "background" {
                        self.0.push(id);
                    }
                    vec![Said::Event(Event::Ask(Ask {
                        id,
                        request: Request::Approval {
                            kind: ApprovalKind::Command,
                            detail: "git status".into(),
                            grants: Grants::Once,
                        },
                    }))]
                }
                _ => vec![Said::Event(Event::Text(line.to_owned()))],
            }
        }
        fn command(&mut self, command: Command) -> Vec<Said> {
            if matches!(command, Command::Answer(_, Answer::Cancel)) {
                return vec![Said::Event(Event::Warning("Retry".into()))];
            }
            vec![Said::Reply(format!("{command:?}"))]
        }
        fn interrupt(&mut self) -> Vec<Said> {
            vec![Said::Reply("interrupt".to_owned())]
        }
        fn alarm(&mut self, key: &str) -> Vec<Said> {
            vec![Said::Reply(format!("alarm {key}"))]
        }
    }

    fn begin(ongoing: bool) -> Machine {
        let mut m = Machine::new(Box::new(Echo::default()), ongoing);
        assert_eq!(step(&mut m, Input::Spawned)[0], Effect::Write("hello".into()));
        m
    }

    #[test]
    fn changing_settings_does_not_allow_another_prompt_and_has_a_deadline() {
        let mut m = begin(true);
        step(&mut m, Input::Line("go".into()));
        step(&mut m, Input::Line("done".into()));
        let send = |c| Input::Command(c);
        step(&mut m, send(Command::SetModel("next".into())));
        assert!(matches!(
            &step(&mut m, send(Command::Prompt("Hold".into())))[..],
            [Effect::Emit(Event::PromptRejected(_))]
        ));
        assert!(
            matches!(&step(&mut m, Input::Deadline)[..], [Effect::Finish(Ending::Failed(why))] if why.why().contains("confirm"))
        );
    }

    #[test]
    fn an_alarm_comes_back_to_the_protocol_and_a_stopping_turn_writes_nothing_for_it() {
        let mut m = begin(true);
        step(&mut m, Input::Line("go".into()));
        assert_eq!(step(&mut m, Input::Line("slow".into())), [Effect::Alarm(Duration::from_secs(3), "tool".into())]);
        assert_eq!(step(&mut m, Input::Alarm("tool".into())), [Effect::Write("alarm tool".into())]);
        assert_eq!(step(&mut m, Input::Interrupt), [Effect::Write("interrupt".into())]);
        assert!(step(&mut m, Input::Alarm("tool".into())).is_empty());
    }

    #[test]
    fn one_shot_settles_once() {
        let mut m = begin(false);
        step(&mut m, Input::Line("go".into()));
        assert_eq!(m.state, State::Working);
        assert_eq!(step(&mut m, Input::Line("hi".into())), [Effect::Emit(Event::Text("hi".into()))]);
        assert_eq!(step(&mut m, Input::Line("done".into())), [Effect::Finish(Ending::Completed)]);
        assert!(step(&mut m, Input::Exited { code: None, stderr: String::new() }).is_empty());
    }

    #[test]
    fn a_steer_during_the_handshake_waits_for_the_right_turn_and_stop_discards_it() {
        let mut m = begin(true);
        let steer = || Input::Command(Command::Steer("focus on tests".into()));
        let go = || Input::Line("go".into());
        let done = || Input::Line("done".into());
        assert!(step(&mut m, steer()).is_empty());
        assert_eq!(step(&mut m, go()), [Effect::Write(r#"Steer("focus on tests")"#.into())]);
        assert!(step(&mut m, go()).is_empty());
        step(&mut m, done());
        step(&mut m, Input::Command(Command::Prompt("next".into())));
        step(&mut m, steer());
        step(&mut m, Input::Interrupt);
        assert_eq!(step(&mut m, go()), [Effect::Write("interrupt".into())]);
        step(&mut m, done());
        step(&mut m, Input::Command(Command::Prompt("after interrupt".into())));
        assert!(step(&mut m, go()).is_empty());
    }

    #[test]
    fn an_idle_session_can_interrupt_a_provider_initiated_turn() {
        let mut m = begin(true);
        step(&mut m, Input::Line("go".into()));
        step(&mut m, Input::Line("done".into()));
        step(&mut m, Input::Line("go".into()));
        assert_eq!(step(&mut m, Input::Interrupt), [Effect::Write("interrupt".into())]);
    }

    #[test]
    fn stopping_during_startup_interrupts_once_the_turn_exists() {
        let mut m = begin(true);
        assert!(step(&mut m, Input::Stop).is_empty());
        assert_eq!(step(&mut m, Input::Line("go".into())), [Effect::Write("interrupt".into())]);
        assert!(step(&mut m, Input::Stop).is_empty());
        assert_eq!(step(&mut m, Input::Deadline), [Effect::Finish(Ending::Stopped)]);
    }

    #[test]
    fn the_next_prompt_is_separate_from_a_late_steer_and_stale_decisions() {
        let mut m = begin(true);
        step(&mut m, Input::Line("go".into()));
        let asked = step(&mut m, Input::Line("ask".into()));
        let [Effect::Emit(Event::Ask(a))] = &asked[..] else { panic!("{asked:?}") };
        let answer = |a1| Input::Command(Command::Answer(a.id, a1));
        assert!(matches!(step(&mut m, answer(Answer::AllowSession))[0], Effect::Emit(Event::Warning(_))));
        assert_eq!(
            step(&mut m, answer(Answer::Cancel)),
            [warning("Retry"), Effect::Emit(Event::Ask(a.clone()))],
            "a rejected answer stays open"
        );
        let reply = step(&mut m, answer(Answer::Allow));
        assert_eq!(reply[0], Effect::Emit(Event::Resolved(a.id)));
        assert!(matches!(reply[1], Effect::Write(_)));
        assert!(step(&mut m, answer(Answer::Deny)).is_empty());
        step(&mut m, Input::Interrupt);
        assert_eq!(step(&mut m, Input::Line("done".into())), [Effect::Emit(Event::TurnEnded(Ending::Stopped))]);
        assert_eq!(m.state, State::Idle);
        let steer = step(&mut m, Input::Command(Command::Steer("too late".into())));
        assert!(matches!(&steer[..], [Effect::Emit(Event::SteerRejected { text, .. })] if text=="too late"));
        step(&mut m, Input::Command(Command::Prompt("next".into())));
        assert_eq!(m.state, State::Starting);
        step(&mut m, Input::Line("go".into()));
        assert!(step(&mut m, answer(Answer::Allow)).is_empty());
        assert_eq!(step(&mut m, Input::Line("done".into())), [Effect::Emit(Event::TurnEnded(Ending::Completed))]);
        assert_eq!(step(&mut m, Input::Close), [Effect::Finish(Ending::Completed)]);
    }

    fn ask(m: &mut Machine, line: &str) -> Ask {
        let said = step(m, Input::Line(line.into()));
        let [Effect::Emit(Event::Ask(a))] = &said[..] else { panic!("{said:?}") };
        a.clone()
    }

    #[test]
    fn a_turn_that_ends_declines_its_own_requests_and_keeps_a_background_agents() {
        let mut m = begin(true);
        step(&mut m, Input::Line("go".into()));
        let own = ask(&mut m, "ask");
        let background = ask(&mut m, "background");
        let end = step(&mut m, Input::Line("done".into()));
        assert_eq!(
            end,
            [
                Effect::Emit(Event::Resolved(own.id)),
                Effect::Write(format!("{:?}", Command::Answer(own.id, Answer::Deny))),
                Effect::Emit(Event::TurnEnded(Ending::Completed)),
            ],
            "nothing waits on an answer that can't come"
        );
        let answer = step(&mut m, Input::Command(Command::Answer(background.id, Answer::Allow)));
        assert!(matches!(&answer[..], [Effect::Emit(Event::Resolved(_)), Effect::Write(_)]), "{answer:?}");
    }

    #[test]
    fn stopping_a_turn_declines_what_is_asked_before_and_after_it() {
        let mut m = begin(true);
        step(&mut m, Input::Line("go".into()));
        let before = ask(&mut m, "background");
        let deny = |id| Effect::Write(format!("{:?}", Command::Answer(id, Answer::Deny)));
        assert_eq!(
            step(&mut m, Input::Interrupt),
            [Effect::Emit(Event::Resolved(before.id)), deny(before.id), Effect::Write("interrupt".into())]
        );
        let late = step(&mut m, Input::Line("ask".into()));
        assert!(matches!(&late[..], [Effect::Write(line)] if line.contains("Deny")), "{late:?}");
    }

    #[test]
    fn a_follow_up_turn_can_begin_while_the_agent_answers_a_question_about_itself() {
        let mut m = begin(true);
        step(&mut m, Input::Line("go".into()));
        step(&mut m, Input::Line("done".into()));
        step(&mut m, Input::Command(Command::Inspect(crate::harness::Inspection::Usage)));
        assert_eq!(m.state, State::Waiting);
        assert_eq!(step(&mut m, Input::Line("go".into())), [Effect::Emit(Event::Continuation)]);
        assert_eq!(m.state, State::Working);
        assert_eq!(step(&mut m, Input::Line("done".into())), [Effect::Emit(Event::TurnEnded(Ending::Completed))]);
    }

    #[test]
    fn a_harness_that_dies_says_why_in_its_own_words() {
        let mut m = begin(false);
        let ended = step(&mut m, Input::Exited { code: Some(1), stderr: "boom\nInvalid API key\n".into() });
        assert_eq!(ended, [Effect::Finish(Ending::Failed("Invalid API key".into()))]);
    }
}
