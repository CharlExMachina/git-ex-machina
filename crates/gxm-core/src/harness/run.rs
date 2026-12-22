//! Blocking pipe I/O lives outside the session loop, so a provider stuck on stdin or a
//! grandchild holding stdout open cannot prevent cancellation.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use super::process::{Group, Process};
use super::session::{self, Effect, Input, Machine, Protocol, State};
use super::{Answer, AskId, Command, Ending, Event, Harness, Start};
use crate::env::Env;

const STARTUP: Duration = Duration::from_secs(60);
const SHUTDOWN: Duration = Duration::from_secs(2);
const INTERRUPT: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_millis(25);
const DRAIN: Duration = Duration::from_millis(200);
/// How often a working agent's tools are noted, and how soon after it starts one.
const TRACK: Duration = Duration::from_secs(1);
const LAUNCH: Duration = Duration::from_millis(100);

pub type Wake = Box<dyn Fn() + Send>;

pub struct Session {
    pub harness: Harness,
    inputs: Sender<Input>,
    events: Receiver<Event>,
    group: Group,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("harness", &self.harness).finish_non_exhaustive()
    }
}

impl Session {
    pub fn try_event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn next_event(&self, timeout: Duration) -> Option<Event> {
        self.events.recv_timeout(timeout).ok()
    }

    pub fn send(&self, command: Command) -> Result<(), String> {
        let driver = self.harness.driver();
        driver.capabilities().check_command(&command)?;
        if let Command::SetMode(mode) = &command {
            driver.check_mode(*mode)?;
        }
        self.inputs.send(Input::Command(command)).map_err(|_| "The agent session ended.".to_owned())
    }

    pub fn answer(&self, id: AskId, answer: Answer) -> Result<(), String> {
        self.send(Command::Answer(id, answer))
    }

    /// Interrupt the current turn, retaining an ongoing session when the provider acknowledges it.
    pub fn interrupt(&self) {
        self.inputs.send(Input::Interrupt).ok();
    }

    /// Finish the session. Wait for Ended before starting another writer in the worktree.
    pub fn stop(&self) {
        self.inputs.send(Input::Stop).ok();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // The CLI may exit before the worker sees a queued Stop.
        self.group.kill();
    }
}

pub(super) struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub protocol: Box<dyn Protocol>,
}

pub(super) fn spawn(
    env: &Env,
    harness: Harness,
    start: &Start,
    launch: Launch,
    wake: Wake,
    ongoing: bool,
) -> Result<Session, String> {
    env.off_ui_thread(&format_args!("starting {}", harness.name()));
    let mut cmd = super::probe::command(env, &launch.program);
    cmd.args(&launch.args).current_dir(&start.dir);
    let mut process =
        Process::spawn(env, &mut cmd).map_err(|e| format!("couldn't start {}: {e}", launch.program.display()))?;
    let group = process.group.clone();
    let (inputs, feed) = mpsc::channel();
    let (emit, events) = mpsc::channel();
    let (tx, lines) = mpsc::sync_channel(64);
    process.read_lines(move |line| tx.send(line).is_ok());
    let (write, writes) = mpsc::sync_channel::<String>(64);
    let failures = inputs.clone();
    if let Some(mut stdin) = process.child.stdin.take() {
        std::thread::spawn(move || {
            for line in writes {
                if let Err(e) = writeln!(stdin, "{line}").and_then(|()| stdin.flush()) {
                    failures.send(Input::Failed(format!("Couldn't write to the agent: {e}"))).ok();
                    break;
                }
            }
        });
    }
    let machine = Machine::new(launch.protocol, ongoing);
    std::thread::spawn(move || {
        let track = Instant::now();
        Worker { machine, process, feed, lines, write: Some(write), emit, wake, alarms: Vec::new(), track }.drive();
    });
    Ok(Session { harness, inputs, events, group })
}

struct Worker {
    machine: Machine,
    process: Process,
    feed: Receiver<Input>,
    lines: Receiver<std::io::Result<String>>,
    write: Option<mpsc::SyncSender<String>>,
    emit: Sender<Event>,
    wake: Wake,
    alarms: Vec<(Instant, String)>,
    /// When to note the agent's tools next.
    track: Instant,
}

impl Worker {
    fn drive(mut self) {
        let mut deadline = Some(Instant::now() + STARTUP);
        let mut next = Some(Input::Spawned);
        loop {
            let mut input = next.take().unwrap_or_else(|| self.read(deadline));
            let before = self.machine.state.clone();
            let effects = if let Input::Command(Command::Prompt(prompt)) = &mut input
                && let Err(why) = super::interaction::check_images(&mut prompt.images)
            {
                vec![Effect::Emit(Event::PromptRejected(why))]
            } else {
                session::step(&mut self.machine, input)
            };
            if matches!(self.machine.state, State::Stopping { close: true, .. })
                && !matches!(before, State::Stopping { close: true, .. })
            {
                self.process.group.closing();
            }
            for effect in effects {
                match effect {
                    Effect::Write(line) => {
                        if let Some(stdin) = &self.write
                            && stdin.try_send(line).is_err()
                        {
                            next = Some(Input::Failed("The agent stopped reading its input.".into()));
                        }
                    }
                    Effect::Emit(event) => {
                        if matches!(event, Event::Tool(_)) {
                            self.track = self.track.min(Instant::now() + LAUNCH);
                        }
                        if self.emit.send(event).is_err() {
                            return;
                        }
                        (self.wake)();
                    }
                    Effect::Alarm(after, key) => self.alarms.push((Instant::now() + after, key)),
                    Effect::Finish(ending) => {
                        if !matches!(before, State::Stopping { close: true, .. }) {
                            self.process.group.closing();
                        }
                        self.write = None;
                        let grace = if ending == Ending::Completed { DRAIN } else { Duration::ZERO };
                        self.process.finish(grace);
                        self.emit.send(Event::Ended(ending)).ok();
                        (self.wake)();
                        return;
                    }
                }
            }
            if self.machine.state != before {
                self.track = Instant::now();
                deadline = match self.machine.state {
                    State::Starting | State::Waiting => Some(Instant::now() + STARTUP),
                    // An interrupted chat can continue once the provider finishes closing its tools.
                    State::Stopping { close: false, sent: true } => Some(Instant::now() + INTERRUPT),
                    State::Stopping { .. } if matches!(before, State::Stopping { close: true, .. }) => deadline,
                    State::Stopping { .. } => Some(Instant::now() + SHUTDOWN),
                    _ => None,
                };
            }
        }
    }

    fn read(&mut self, deadline: Option<Instant>) -> Input {
        loop {
            if Instant::now() >= self.track {
                self.process.group.track(self.machine.working());
                self.track = Instant::now() + TRACK;
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return Input::Deadline;
            }
            if let Ok(input) = self.feed.try_recv() {
                return input;
            }
            if let Some(at) = self.alarms.iter().position(|(due, _)| *due <= Instant::now()) {
                return Input::Alarm(self.alarms.swap_remove(at).1);
            }
            match self.lines.recv_timeout(TICK) {
                Ok(Ok(line)) => return Input::Line(line),
                Ok(Err(e)) => return Input::Failed(format!("Couldn't read from the agent: {e}")),
                Err(RecvTimeoutError::Timeout) if matches!(self.process.exited(), Ok(None)) => continue,
                Err(_) => {
                    self.write = None;
                    let (code, stderr) = self.process.finish(DRAIN);
                    return Input::Exited { code, stderr };
                }
            }
        }
    }
}
