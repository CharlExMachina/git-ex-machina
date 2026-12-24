//! One attempt to resolve conflicts. The worktree stays busy until the process exits,
//! including when a tool asks for approval after the main turn finished.

use std::collections::{BTreeMap, VecDeque};

use gxm_core::harness::{Answer, AskId, Cause, Command, Ending, Event, RuntimeMode, display};

use super::Response;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    #[default]
    Ready,
    Starting,
    Working,
    Idle,
    Interrupting,
    Closing,
}

impl Phase {
    pub fn answers(self) -> bool {
        matches!(self, Self::Working | Self::Idle)
    }
}

#[derive(Default)]
pub(crate) struct Turn {
    pub phase: Phase,
    pub mode: RuntimeMode,
    pub asks: VecDeque<Response>,
    pub request: String,
    pub reply: String,
    pub error: Option<String>,
    pub last: Option<Ending>,
    tasks: BTreeMap<String, String>,
    activity: String,
    stream: Option<String>,
}

pub(crate) enum Input {
    Answer(AskId, Answer),
    Interrupt,
    Close,
}

pub(super) enum Effect {
    Send(Command),
    Interrupt,
    Stop,
}

impl Turn {
    pub fn started(mode: RuntimeMode, request: String) -> Self {
        Self { phase: Phase::Starting, mode, request, ..Self::default() }
    }

    pub fn active(&self) -> bool {
        !matches!(self.phase, Phase::Ready | Phase::Idle) || !self.tasks.is_empty() || !self.asks.is_empty()
    }

    pub fn latest(&self) -> Option<String> {
        self.activity.lines().rfind(|l| !l.trim().is_empty()).map(str::to_owned)
    }

    pub(super) fn step(&mut self, input: Input) -> Option<Effect> {
        match input {
            Input::Answer(id, answer) if self.phase.answers() => {
                let ask = self.asks.front_mut()?;
                if ask.ask.id != id || ask.sending || !ask.ask.accepts(&answer) {
                    return None;
                }
                ask.sending = true;
                Some(Effect::Send(Command::Answer(id, answer)))
            }
            Input::Interrupt if self.phase == Phase::Working => {
                self.phase = Phase::Interrupting;
                Some(Effect::Interrupt)
            }
            Input::Interrupt if self.phase == Phase::Starting => self.step(Input::Close),
            Input::Close if !matches!(self.phase, Phase::Ready | Phase::Closing) => {
                self.phase = Phase::Closing;
                Some(Effect::Stop)
            }
            _ => None,
        }
    }

    pub(super) fn receive(&mut self, event: Event) {
        if self.phase == Phase::Closing && !matches!(event, Event::Ended(_) | Event::Resolved(_)) {
            return;
        }
        match event {
            Event::Started { .. } if self.phase == Phase::Starting => self.phase = Phase::Working,
            Event::Continuation if self.phase == Phase::Idle => {
                self.last = None;
                self.phase = Phase::Working;
            }
            Event::Ask(ask) => {
                self.asks.retain(|r| r.ask.id != ask.id);
                self.asks.push_back(Response::new(ask));
                if self.phase == Phase::Starting {
                    self.phase = Phase::Working;
                }
            }
            Event::Resolved(id) => self.asks.retain(|a| a.ask.id != id),
            Event::Task(ref update) => {
                update.apply(&mut self.tasks);
                self.activity = display::clean(&event.line());
            }
            Event::ModeChanged(mode) => self.mode = mode,
            Event::PromptRejected(why) => self.finish(Ending::Failed(why.into()), Phase::Idle),
            Event::TurnEnded(ending) => self.finish(ending, Phase::Idle),
            Event::Ended(ending) => {
                self.tasks.clear();
                self.asks.clear();
                let ending = match ending {
                    Ending::Completed => self.last.take().unwrap_or(ending),
                    Ending::Failed(_) if self.phase == Phase::Closing => self.last.take().unwrap_or(Ending::Stopped),
                    ending => ending,
                };
                self.finish(ending, Phase::Ready);
            }
            Event::Delta { item, text } => {
                if self.stream.as_ref() != Some(&item) {
                    self.reply.clear();
                    self.stream = Some(item);
                }
                self.reply.push_str(&display::clean(&text));
                self.activity.clone_from(&self.reply);
            }
            Event::Message { text, .. } | Event::Text(text) => {
                self.stream = None;
                self.reply = display::clean(&text);
                self.activity.clone_from(&self.reply);
            }
            Event::ToolEnded(end) => self.activity = display::clean(&end.headline()),
            Event::Started { .. } | Event::Checkpoint(_) | Event::Usage(_) | Event::ToolOutput { .. } => {}
            _ => self.activity = display::clean(&event.line()),
        }
    }

    fn finish(&mut self, ending: Ending, phase: Phase) {
        if let Ending::Failed(why) = &ending {
            self.error = Some(match why.cause {
                Cause::SignIn => format!("Sign in again with this profile in App settings → Agents. {why}"),
                Cause::Limit { .. } => format!("Usage limit reached. {why}"),
                Cause::Other => why.to_string(),
            });
        }
        self.last = Some(ending);
        self.phase = phase;
    }
}

#[cfg(test)]
mod tests {
    use gxm_core::harness::{ApprovalKind, Ask, Failure, Grants, Request};

    use super::*;

    fn starting() -> Turn {
        Turn::started(RuntimeMode::AutoAcceptEdits, "Resolve the conflicts".to_owned())
    }

    #[test]
    fn only_answer_the_current_request_once_even_after_the_turn() {
        let mut turn = starting();
        let ask = || Ask {
            id: AskId::fresh(),
            request: Request::Approval {
                kind: ApprovalKind::Command,
                detail: "git status".into(),
                grants: Grants::Once,
            },
        };
        let (a, b) = (ask(), ask());
        turn.receive(Event::Ask(a.clone()));
        turn.receive(Event::Ask(b.clone()));
        turn.receive(Event::Resolved(a.id));
        turn.receive(Event::TurnEnded(Ending::Completed));
        assert!(turn.active());
        assert!(turn.step(Input::Interrupt).is_none());
        assert!(turn.step(Input::Answer(a.id, Answer::Allow)).is_none());
        assert!(turn.step(Input::Answer(b.id, Answer::AllowSession)).is_none());
        assert!(
            matches!(turn.step(Input::Answer(b.id, Answer::Allow)), Some(Effect::Send(Command::Answer(id, Answer::Allow))) if id == b.id)
        );
        assert!(turn.step(Input::Answer(b.id, Answer::Allow)).is_none());
        turn.receive(Event::Resolved(b.id));
        assert!(!turn.active());
    }

    #[test]
    fn stopping_keeps_the_writer_until_exit_and_preserves_a_completed_turn() {
        for completed in [true, false] {
            let mut turn = starting();
            if completed {
                turn.receive(Event::Started { session: "one".into() });
                turn.receive(Event::TurnEnded(Ending::Completed));
                turn.step(Input::Close);
            } else {
                assert!(matches!(turn.step(Input::Interrupt), Some(Effect::Stop)));
                turn.receive(Event::Started { session: "late".into() });
            }
            assert!(turn.active());
            assert_eq!(turn.phase, Phase::Closing);
            turn.receive(Event::Ended(Ending::Failed("the agent was killed".into())));
            assert!(!turn.active());
            assert_eq!(turn.last, Some(if completed { Ending::Completed } else { Ending::Stopped }));
            assert_eq!(turn.error, None);
        }
    }

    #[test]
    fn agent_failures_name_the_remedy() {
        for (cause, hint) in [(Cause::SignIn, "Sign in"), (Cause::Limit { reset: None }, "limit")] {
            let mut turn = starting();
            turn.receive(Event::TurnEnded(Ending::Failed(Failure::new(cause, "Request refused"))));
            let message = turn.error.as_deref().unwrap_or_default();
            assert!(message.contains("Request refused") && message.contains(hint), "{message}");
        }
    }
}
