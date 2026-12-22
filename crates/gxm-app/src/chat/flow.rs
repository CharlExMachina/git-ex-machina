//! One conversation, whether it lives beside Git history or in Resolve. Only a
//! confirmed end releases a writer. A queued prompt follows a successful turn.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;

use gxm_core::harness::{
    Answer, AskId, Cause, Command, Ending, Event, History, Inspection, Prompt, RuntimeMode, Start, Usage,
};
use rune::TextEdit;

use super::answer::Response;
use super::feed::{Feed, Speaker};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Draft,
    Starting,
    Working,
    Idle,
    Updating,
    Interrupting,
    Closing,
}

impl Phase {
    pub fn busy(self) -> bool {
        !matches!(self, Self::Draft | Self::Idle)
    }

    /// Whether the agent hears an answer. A background agent can ask with no turn running.
    pub fn answers(self) -> bool {
        matches!(self, Self::Working | Self::Idle | Self::Updating)
    }
}

#[derive(Default)]
pub struct Flow {
    pub phase: Phase,
    pub history: History,
    pub mode: RuntimeMode,
    pub planning: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub feed: Feed,
    pub asks: VecDeque<Response>,
    pub session: Option<String>,
    pub usage: Option<Usage>,
    pub tasks: BTreeMap<String, String>,
    pub queue: VecDeque<Prompt>,
    pub prompt: TextEdit,
    pub images: Vec<PathBuf>,
    pub error: Option<String>,
    pub last: Option<Ending>,
    pub(super) pending: Option<(usize, Prompt)>,
    /// The agent began a turn of its own before it could read the pending prompt.
    pub(super) overtaken: bool,
}

pub enum Input {
    Send,
    Steer,
    Answer(AskId, Answer),
    Mode(RuntimeMode),
    Plan(bool),
    Model(String),
    Compact,
    Inspect(Inspection),
    Interrupt,
    StopTask(String),
    Close,
    Received(Event),
    Rejected(String),
}

pub enum Effect {
    Open(Prompt),
    Send(Command),
    Interrupt,
    Stop,
}

impl Flow {
    pub fn status(&self) -> &'static str {
        match self.phase {
            Phase::Draft => "Ready",
            Phase::Starting => match self.history {
                History::New => "Starting…",
                History::Resume(_) => "Resuming…",
                History::Fork { .. } => "Forking…",
            },
            Phase::Working => "Working…",
            Phase::Idle => "Up to date",
            Phase::Updating => "Updating…",
            Phase::Interrupting | Phase::Closing => "Stopping…",
        }
    }

    pub fn start(&self, dir: PathBuf, prompt: Prompt) -> Start {
        Start {
            dir,
            prompt: prompt.text,
            images: prompt.images,
            mode: self.mode,
            planning: self.planning,
            history: self.history.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
        }
    }

    pub fn active(&self) -> bool {
        self.phase.busy() || !self.tasks.is_empty() || !self.asks.is_empty()
    }

    pub fn can_send(&self) -> bool {
        matches!(self.phase, Phase::Draft | Phase::Idle | Phase::Working | Phase::Starting)
            && !self.prompt.text.trim().is_empty()
            && self.asks.is_empty()
    }

    pub fn step(&mut self, input: Input) -> Option<Effect> {
        match input {
            Input::Received(event) => self.receive(event),
            Input::Rejected(reason) => {
                self.error = Some(reason);
                if self.phase == Phase::Starting {
                    self.restore();
                    self.unsent();
                    self.phase = Phase::Draft;
                } else if self.phase == Phase::Updating {
                    self.phase = Phase::Idle;
                } else if let Some(form) = self.asks.front_mut() {
                    form.sending = false;
                }
                None
            }
            Input::Send if self.can_send() => {
                let prompt = Prompt {
                    text: std::mem::take(&mut self.prompt).text.clone(),
                    images: std::mem::take(&mut self.images),
                };
                if self.phase.busy() {
                    self.queue.push_back(prompt);
                    None
                } else {
                    Some(self.send(prompt))
                }
            }
            Input::Steer if self.phase == Phase::Working && self.can_send() && self.images.is_empty() => {
                let text = std::mem::take(&mut self.prompt).text.clone();
                self.feed.push(Speaker::Instruction, &text);
                Some(Effect::Send(Command::Steer(text)))
            }
            Input::Answer(id, answer) if self.phase.answers() => {
                let ask = self.asks.front_mut()?;
                if ask.ask.id != id || ask.sending || !ask.ask.accepts(&answer) {
                    return None;
                }
                ask.sending = true;
                Some(Effect::Send(Command::Answer(id, answer)))
            }
            Input::StopTask(id) if self.tasks.contains_key(&id) && self.phase != Phase::Closing => {
                Some(Effect::Send(Command::StopTask(id)))
            }
            Input::Interrupt if matches!(self.phase, Phase::Working | Phase::Starting) => {
                self.unsent();
                if self.phase == Phase::Starting {
                    self.phase = Phase::Closing;
                    Some(Effect::Stop)
                } else {
                    self.phase = Phase::Interrupting;
                    Some(Effect::Interrupt)
                }
            }
            Input::Close if !matches!(self.phase, Phase::Draft | Phase::Closing) => {
                self.unsent();
                self.phase = Phase::Closing;
                Some(Effect::Stop)
            }
            Input::Plan(on) if self.phase == Phase::Draft => {
                self.planning = on;
                None
            }
            Input::Mode(mode) if self.phase == Phase::Draft && !self.planning => {
                self.mode = mode;
                None
            }
            Input::Mode(mode) if self.phase == Phase::Idle && !self.planning => self.change(Command::SetMode(mode)),
            Input::Plan(on) if self.phase == Phase::Idle => self.change(Command::SetPlanning(on)),
            Input::Model(model) if self.phase == Phase::Idle => self.change(Command::SetModel(model)),
            Input::Inspect(topic) if self.phase == Phase::Idle => self.change(Command::Inspect(topic)),
            Input::Compact if self.phase == Phase::Idle => {
                self.phase = Phase::Working;
                self.feed.push(Speaker::Activity, "Compacting the conversation…");
                Some(Effect::Send(Command::Compact))
            }
            _ => None,
        }
    }

    fn change(&mut self, command: Command) -> Option<Effect> {
        self.phase = Phase::Updating;
        self.error = None;
        Some(Effect::Send(command))
    }

    fn send(&mut self, prompt: Prompt) -> Effect {
        self.error = None;
        self.last = None;
        self.pending = Some((self.feed.entries.len(), prompt.clone()));
        self.overtaken = false;
        self.feed.prompt(&prompt);
        if self.phase == Phase::Draft {
            self.phase = Phase::Starting;
            Effect::Open(prompt)
        } else {
            self.phase = Phase::Working;
            Effect::Send(Command::Prompt(prompt))
        }
    }

    fn restore(&mut self) {
        if let Some((index, prompt)) = self.pending.take() {
            self.feed.retract(index);
            if self.prompt.text.is_empty() && self.images.is_empty() {
                self.prompt = TextEdit::new(prompt.text);
                self.images = prompt.images;
            } else {
                self.queue.push_front(prompt);
            }
        }
    }

    fn unsent(&mut self) {
        for prompt in self.queue.drain(..) {
            self.feed.push(Speaker::Problem, &format!("Not sent · {}", prompt.text));
        }
    }

    fn receive(&mut self, event: Event) -> Option<Effect> {
        if self.phase == Phase::Closing && !matches!(event, Event::Ended(_) | Event::Resolved(_)) {
            return None;
        }
        self.feed.record(&event);
        match event {
            Event::Continuation if matches!(self.phase, Phase::Idle | Phase::Updating) => {
                self.last = None;
                self.phase = Phase::Working;
            }
            Event::Continuation => self.overtaken = self.pending.is_some(),
            Event::Started { session } => {
                if self.history.source().is_some_and(|before| before != session) {
                    self.feed.reset_checkpoints();
                }
                self.history = History::Resume(session.clone());
                self.session = Some(session);
                if self.phase == Phase::Starting {
                    self.phase = Phase::Working;
                }
            }
            Event::Ask(ask) => {
                self.asks.retain(|r| r.ask.id != ask.id);
                self.asks.push_back(Response::new(ask));
                if self.phase == Phase::Starting {
                    self.phase = Phase::Working;
                }
            }
            Event::Resolved(id) => self.asks.retain(|a| a.ask.id != id),
            Event::Usage(u) => self.usage = Some(u),
            Event::Task(update) => update.apply(&mut self.tasks),
            Event::ModeChanged(mode) => {
                self.mode = mode;
                self.confirm();
            }
            Event::PlanningChanged(active) => {
                self.planning = active;
                self.confirm();
            }
            Event::ModelChanged(model) => {
                self.model = Some(model);
                self.confirm();
            }
            Event::SettingRejected(_) | Event::ReportFailed(_) | Event::Report(_) => self.confirm(),
            Event::SteerRejected { text, .. } if self.prompt.text.is_empty() && self.images.is_empty() => {
                self.prompt = TextEdit::new(text);
            }
            Event::PromptRejected(_) if std::mem::take(&mut self.overtaken) => {
                if let Some((index, prompt)) = self.pending.take() {
                    self.feed.retract(index);
                    self.queue.push_front(prompt);
                }
            }
            Event::PromptRejected(_) => {
                self.restore();
                self.unsent();
                self.phase = Phase::Idle;
            }
            // The turn the agent began by itself. The pending prompt is next.
            Event::TurnEnded(_) if std::mem::take(&mut self.overtaken) => {}
            Event::TurnEnded(ending) => {
                let send = ending == Ending::Completed && self.phase != Phase::Interrupting;
                self.finish(ending, Phase::Idle);
                if send && let Some(prompt) = self.queue.pop_front() {
                    return Some(self.send(prompt));
                }
            }
            Event::Ended(ending) => {
                self.tasks.clear();
                self.asks.clear();
                // Asked to stop, its process can die before it says so.
                let ending = match ending {
                    Ending::Completed => self.last.take().unwrap_or(ending),
                    Ending::Failed(_) if self.phase == Phase::Closing => self.last.take().unwrap_or(Ending::Stopped),
                    ending => ending,
                };
                if self.session.is_none() {
                    self.restore();
                }
                self.session = None;
                self.finish(ending, Phase::Draft);
                self.unsent();
            }
            _ => {}
        }
        None
    }

    fn confirm(&mut self) {
        if self.phase == Phase::Updating {
            self.phase = Phase::Idle;
        }
    }

    fn finish(&mut self, ending: Ending, phase: Phase) {
        if let Ending::Failed(why) = &ending {
            self.error = Some(match why.cause {
                Cause::SignIn => format!("Sign in again with this profile in Settings → Agents. {why}"),
                Cause::Limit { .. } => format!("Usage limit reached. {why}"),
                Cause::Other => why.to_string(),
            });
        }
        if ending != Ending::Completed {
            self.unsent();
        }
        self.pending = None;
        self.overtaken = false;
        self.last = Some(ending);
        self.phase = phase;
    }
}
