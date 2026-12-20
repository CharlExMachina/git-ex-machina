//! The terminal side of a session: Ctrl-C, typed lines and the agent's events meet in one loop
//! that feeds [`Talk`] and carries out what it returns. gxm doesn't die of a signal mid-session:
//! it ends the session first, so no agent is left working with no one watching.

use std::collections::VecDeque;
use std::io::{self, BufRead as _, IsTerminal as _, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_signal::Signal;
use futures_lite::{StreamExt as _, future};
use gxm_core::env::Env;
use gxm_core::harness::{Command, Profile, Session, Start, Startup};
use nix::sys::termios::{self, LocalFlags, SetArg, Termios};

use super::args::Options;
use super::talk::{Input, Out, Talk};

/// How long a turn may go without a word from the agent.
const SILENCE: Duration = Duration::from_secs(3600);

enum Msg {
    /// The session has events.
    Woke,
    /// The session's worker is gone.
    Gone,
    Line(u64, String),
    Closed,
    Signal(Signal),
}

pub fn converse(env: &Env, cwd: &Path, o: Options, chat: bool, out: &mut impl Write) -> Result<(), super::Failed> {
    let (signals, scoped) = Signals::catch(env)?;
    let env = &scoped;
    let agent = super::agent(env, o.agent, o.profile.as_deref())?;
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let (tx, rx) = mpsc::channel();
    let mut echo = Echo::default();
    if chat || interactive {
        read_lines(tx.clone(), echo.request.clone());
    }
    let place = env.tilde(&o.dir);
    let resolve = |images: &mut Vec<std::path::PathBuf>| {
        for image in images {
            *image = super::args::resolve(&env.home, cwd, &image.to_string_lossy());
        }
    };
    let mut start = Start {
        dir: o.dir,
        prompt: o.prompt,
        mode: o.mode,
        planning: o.planning,
        history: o.history,
        model: o.model,
        effort: o.effort,
        images: o.images,
    };
    let mut talk = Talk::new(&agent, &start.dir, chat, interactive, !start.prompt.is_empty());
    if chat && start.history.source().is_some() {
        match agent.transcript(env, &start.dir, &start.history) {
            Ok(past) => {
                let text = super::history::display(&past, agent.harness.name(), false);
                out.write_all(super::screen::clean(&text).as_bytes()).map_err(|e| e.to_string())?;
                talk.restore(past);
            }
            Err(e) => {
                writeln!(out, "History preview unavailable. {}", super::screen::clean(&e))
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    let mut session = None;
    if !start.prompt.is_empty() {
        session = Some(signals.open(env, &agent, &start, chat, &tx)?);
    }
    let mut outs = talk.greet(&place);
    let mut pending = VecDeque::new();
    let mut heard = Instant::now();
    loop {
        echo.sync(&talk)?;
        for o in outs.drain(..) {
            match o {
                Out::Print(text) => {
                    out.write_all(text.as_bytes()).and_then(|()| out.flush()).map_err(|e| e.to_string())?;
                }
                Out::Open(mut prompt) => {
                    start.prompt = prompt.text;
                    resolve(&mut prompt.images);
                    start.images.append(&mut prompt.images);
                    session = Some(signals.open(env, &agent, &start, chat, &tx)?);
                }
                // An ended session says so with its last event.
                Out::Send(mut command) => {
                    if let Command::Prompt(prompt) = &mut command {
                        resolve(&mut prompt.images);
                    }
                    if let Some(s) = &session {
                        s.send(command)?;
                    }
                }
                Out::Interrupt => session.iter().for_each(Session::interrupt),
                Out::Stop => session.iter().for_each(Session::stop),
                Out::Exit(result) => return result,
            }
        }
        let Some(input) = pending.pop_front() else {
            let wait = if talk.awaits_agent() { SILENCE.saturating_sub(heard.elapsed()) } else { SILENCE };
            match rx.recv_timeout(wait) {
                Ok(Msg::Woke) => {
                    heard = Instant::now();
                    pending.extend(events(session.as_ref()));
                }
                Ok(Msg::Gone) | Err(RecvTimeoutError::Disconnected) => {
                    pending.extend(events(session.as_ref()));
                    pending.push_back(Input::Gone);
                }
                Ok(Msg::Line(id, line)) if id == echo.active() => pending.push_back(Input::Line(line)),
                Ok(Msg::Line(..)) => continue,
                Ok(Msg::Closed) => pending.push_back(Input::Closed),
                Ok(Msg::Signal(Signal::Int)) => pending.push_back(Input::Interrupt),
                Ok(Msg::Signal(_)) => pending.push_back(Input::Terminate),
                Err(RecvTimeoutError::Timeout) => pending.push_back(Input::Silence),
            }
            continue;
        };
        let waited = talk.awaits_agent();
        outs = talk.step(input);
        // The agent's silence counts from when it's next owed a word.
        if !waited && talk.awaits_agent() {
            heard = Instant::now();
        }
    }
}

/// What the session has said since it last woke this loop.
fn events(session: Option<&Session>) -> impl Iterator<Item = Input> + '_ {
    std::iter::from_fn(move || session?.try_event()).map(Input::Event)
}

/// Lines typed, until the input closes. Bytes that aren't UTF-8 are kept as replacement marks.
fn read_lines(tx: Sender<Msg>, request: Arc<AtomicU64>) {
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        loop {
            let mut bytes = Vec::new();
            match stdin.read_until(b'\n', &mut bytes) {
                Ok(0) | Err(_) => {
                    tx.send(Msg::Closed).ok();
                    return;
                }
                Ok(_) => {
                    let line = String::from_utf8_lossy(&bytes);
                    let id = request.load(Ordering::Acquire);
                    if tx.send(Msg::Line(id, line.trim_end_matches(['\n', '\r']).to_owned())).is_err() {
                        return;
                    }
                }
            }
        }
    });
}

/// Says when the session has events, and when its worker is gone.
struct Waker(Sender<Msg>);

impl Waker {
    fn ring(&self) {
        self.0.send(Msg::Woke).ok();
    }
}

impl Drop for Waker {
    fn drop(&mut self) {
        self.0.send(Msg::Gone).ok();
    }
}

pub fn discovery(env: &Env) -> Result<Env, String> {
    Signals::catch(env).map(|(_, env)| env)
}

/// Catch signals without blocking them in the agent or its tools. Until a
/// session takes ownership, Stop applies to every step of the launch.
struct Signals(Arc<Mutex<Option<Sender<Msg>>>>);

impl Signals {
    fn catch(env: &Env) -> Result<(Signals, Env), String> {
        let startup = Startup::default();
        let scoped = startup.bind(env);
        let mut caught = async_signal::Signals::new([Signal::Int, Signal::Term, Signal::Hup])
            .map_err(|e| format!("couldn't take over Ctrl-C: {e}"))?;
        let to = Arc::new(Mutex::new(None::<Sender<Msg>>));
        let slot = Arc::clone(&to);
        std::thread::spawn(move || {
            while let Some(Ok(signal)) = future::block_on(caught.next()) {
                let live = slot.lock().unwrap_or_else(PoisonError::into_inner);
                match &*live {
                    Some(tx) => {
                        tx.send(Msg::Signal(signal)).ok();
                    }
                    None => {
                        startup.cancel();
                        std::process::exit(128 + signal as i32);
                    }
                }
            }
        });
        Ok((Signals(to), scoped))
    }

    fn open(&self, env: &Env, agent: &Profile, start: &Start, chat: bool, tx: &Sender<Msg>) -> Result<Session, String> {
        let waker = Waker(tx.clone());
        let wake = Box::new(move || waker.ring());
        let session = agent.open(env, start, wake, chat)?;
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx.clone());
        Ok(session)
    }
}

/// Tie hidden input to the active question so a remote cancellation cannot turn an
/// answer into the next chat prompt. Restore echo even on error or interruption.
#[derive(Default)]
struct Echo {
    request: Arc<AtomicU64>,
    original: Option<Termios>,
}

impl Echo {
    fn active(&self) -> u64 {
        self.request.load(Ordering::Acquire)
    }

    fn sync(&mut self, talk: &Talk) -> Result<(), String> {
        let id = talk.hidden().map_or(0, |id| id.key());
        if id == self.active() {
            return Ok(());
        }
        self.restore().map_err(|e| format!("Could not restore terminal echo: {e}"))?;
        if id != 0 {
            let fail = |e| format!("Cannot hide this answer: {e}");
            let original = termios::tcgetattr(std::io::stdin()).map_err(fail)?;
            let mut masked = original.clone();
            masked.local_flags.remove(LocalFlags::ECHO);
            masked.local_flags.insert(LocalFlags::ECHONL);
            termios::tcsetattr(std::io::stdin(), SetArg::TCSANOW, &masked).map_err(fail)?;
            self.original = Some(original);
        }
        self.request.store(id, Ordering::Release);
        Ok(())
    }

    fn restore(&mut self) -> nix::Result<()> {
        if let Some(original) = &self.original {
            termios::tcsetattr(std::io::stdin(), SetArg::TCSAFLUSH, original)?;
            self.original = None;
        }
        Ok(())
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        self.restore().ok();
    }
}
