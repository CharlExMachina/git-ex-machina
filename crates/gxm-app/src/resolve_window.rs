//! The resolve-conflicts window: a pull request's conflicts with its base, every one at once,
//! in a window of its own beside the main one. The main window opens it on a pull request
//! ([`ResolveLink::open`]); the window runs [`gxm_core::resolve::flow`], carrying out its
//! effects off the UI thread (git, the files; the coding agent is [`crate::resolve_agent`]'s), and
//! tells the main window what came of it ([`ResolveLink::notes`]).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use gxm_core::env::Env;
use gxm_core::forge;
use gxm_core::remote::Remote;
use gxm_core::resolve::{Conflict, Effect, Event, Flow, Target, flow};
use rune::{AppSpec, Key, KeyEvent, Latest, TextEdit, Tx, Waker, WindowHandle};

use crate::resolve_agent::Solver;
use crate::tag_window::Mailbox;
use crate::theme;

/// The window's key among the app's windows (`--window resolve` selects it headless).
pub const KEY: &str = "resolve";
/// Room for the sidebar, two panes side by side and the result under them, on a 1440×900 screen.
pub const SIZE: (f32, f32) = (1360.0, 800.0);
const MIN_SIZE: (f32, f32) = (980.0, 600.0);

/// What the main window asks: resolve this pull request's conflicts.
#[derive(Clone, Debug)]
pub struct Opening {
    pub env: Env,
    pub target: Target,
    /// The repository's remote, whose pull requests say why the base changed.
    pub origin: Option<Remote>,
}

/// What the window tells the main one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    /// It's over (committed and pushed, or aborted): say this, and read the work again.
    Done(String),
    /// The window's agent works in a worktree, or doesn't any more.
    Agent(Option<AgentAt>),
    /// It needs the person's answer while the window is closed: say so.
    Asks(String),
}

/// The worktree the window's agent works in, and whether it's waiting for the person's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentAt {
    pub worktree: PathBuf,
    pub asking: bool,
}

/// How the main window and the resolve window reach each other.
#[derive(Clone, Default)]
pub struct ResolveLink {
    pub open: Mailbox<Box<Opening>>,
    pub notes: Mailbox<Note>,
    /// The native window, once the main window's app has added it; journeys follow
    /// [`ResolveWindow::shown`] instead.
    pub window: Arc<OnceLock<WindowHandle>>,
}

pub struct ResolveWindow {
    pub env: Env,
    pub link: ResolveLink,
    pub flow: Flow,
    /// Its git and its files, off the UI thread ([`Effect::run`]): the machine asks for one thing
    /// at a time, so no answer is ever superseded.
    git: Latest<Option<Event>>,
    /// The window is on screen.
    pub shown: bool,
    /// The result pane: the conflict shown, as it's to be resolved.
    pub result: TextEdit,
    /// What the result pane was filled with; anything else in it was written by hand.
    pub filled: String,
    /// The agent to ask, and its run.
    pub solver: Solver,
    /// The window's clock at its last poll, for how long the agent has been at work.
    pub now: f64,
    origin: Option<Remote>,
    pub(crate) waker: Option<Waker>,
}

impl ResolveWindow {
    pub fn new(mut env: Env, link: ResolveLink) -> ResolveWindow {
        env.claim_ui_thread();
        ResolveWindow {
            env,
            link,
            flow: Flow::default(),
            git: Latest::default(),
            shown: false,
            result: TextEdit::new(""),
            filled: String::new(),
            solver: Solver::default(),
            now: 0.0,
            origin: None,
            waker: None,
        }
    }

    /// Something runs off the UI thread, or the main window has asked for something not yet
    /// taken. An agent at work isn't counted: it takes as long as it takes.
    pub fn busy(&self) -> bool {
        self.git.is_pending() || self.solver.busy() || self.link.open.pending()
    }

    /// The result pane holds something other than what it was filled with.
    pub fn edited(&self) -> bool {
        self.result.text != self.filled
    }

    /// The conflict in the panes.
    pub fn conflict(&self) -> Option<&Conflict> {
        self.flow.merge.as_ref()?.conflict(self.flow.current).map(|(_, c)| c)
    }

    /// Feeds `event` to the machine and carries out what it asks for. What's typed in the result
    /// pane goes first, so nothing that happens next can lose it.
    pub fn send(&mut self, event: Event, tx: Option<&mut Tx>) {
        let mut tx = tx;
        let typed = self.edited().then(|| self.result.text.clone());
        flow::step(&mut self.flow, Event::Typed(typed));
        for effect in flow::step(&mut self.flow, event) {
            self.effect(effect, tx.as_deref_mut());
        }
    }

    fn effect(&mut self, effect: Effect, tx: Option<&mut Tx>) {
        let env = self.env.clone();
        match effect {
            Effect::Show => {
                self.shown = true;
                self.look_for_agent();
                if let Some(window) = self.link.window.get() {
                    window.open();
                }
            }
            Effect::Merge(..)
            | Effect::Sync(..)
            | Effect::Rewrite(..)
            | Effect::Commit(..)
            | Effect::Push(..)
            | Effect::Abort(..) => {
                self.git.request((env, effect, self.origin.clone()), |(env, work, origin)| {
                    work.run(&env, || origin.and_then(|o| forge::connect(&env, &o).ok()))
                });
            }
            Effect::StartAgent(target, prompt) => self.ask_agent(target, prompt),
            Effect::StopAgent => self.stop_agent(),
            Effect::Refill => self.refill(),
            Effect::Close => {
                self.shown = false;
                if let Some(tx) = tx {
                    tx.close_window();
                }
            }
            Effect::Done(said) => self.link.notes.post(Note::Done(said)),
        }
    }

    /// The result pane, filled afresh with the conflict shown as it stands, or with what was
    /// typed for it. What already says the same keeps its caret.
    fn refill(&mut self) {
        let (stands, typed) = self.conflict().map(|c| (c.text().to_owned(), c.draft.clone())).unwrap_or_default();
        let text = typed.unwrap_or_else(|| stands.clone());
        if self.result.text != text {
            self.result = TextEdit::new(text);
        }
        self.filled = stands;
    }

    /// Takes what the main window asked for and what finished off the UI thread. True when
    /// the state changed.
    fn land(&mut self, now: f64, tx: &mut Tx) -> bool {
        self.now = now;
        self.env.tell_clock(now);
        let mut changed = false;
        for opening in self.link.open.take() {
            let Opening { mut env, target, origin } = *opening;
            env.claim_ui_thread();
            self.env = env;
            self.origin = origin;
            self.send(Event::Open(target), Some(tx));
            changed = true;
        }
        if let Some(answer) = self.git.take().flatten() {
            self.send(answer, Some(tx));
            changed = true;
        }
        changed |= self.hear_agent(now, tx);
        changed
    }
}

/// ⌥↓ and ⌥↑ step through every conflict, across files.
fn on_key(s: &mut ResolveWindow, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !ev.mods.alt || ev.mods.cmd || ev.mods.ctrl {
        return false;
    }
    let by = match ev.key {
        Key::Down => 1,
        Key::Up => -1,
        _ => return false,
    };
    s.send(Event::Step(by), Some(tx));
    true
}

/// The window, as the main window's app adds it and as headless runs build it. `link` reaches
/// the main window.
pub fn app(link: ResolveLink) -> rune::App<ResolveWindow> {
    let init_link = link;
    rune::App::new(AppSpec {
        poll: Some(|s: &mut ResolveWindow, t, tx| s.land(t, tx)),
        setup: Some(|s: &mut ResolveWindow, waker| {
            s.git.set_waker(waker.clone());
            s.link.open.set_waker(waker.clone());
            s.waker = Some(waker);
        }),
        on_key: Some(on_key),
        min_size: Some(MIN_SIZE),
        fonts: theme::FONTS,
        families: (theme::SANS, theme::MONO),
        ..AppSpec::new(
            "Resolve conflicts",
            SIZE,
            || ResolveWindow::new(Env::from_process(), ResolveLink::default()),
            crate::view::resolve_window,
        )
    })
    .init(move || ResolveWindow::new(Env::from_process(), init_link))
    // Back from an editor or a terminal: what changed there shows before anything's pressed.
    .on_focus(|s, focused, tx| {
        if focused && s.shown {
            s.send(Event::Look, Some(tx));
            s.look_for_agent();
        }
    })
    // Its process goes with the app, as Agent chat's do.
    .on_quit(|s, _| s.solver = Solver::default())
    .chrome(crate::CHROME)
    .font_smoothing(crate::FONT_SMOOTHING)
}

/// The window, added to `main` hidden: it shows when the main window opens it on a pull
/// request. Returns the link the main window's state keeps.
pub fn add_to<S: 'static>(main: &mut rune::App<S>) -> ResolveLink {
    let link = ResolveLink::default();
    let window = app(link.clone()).on_close(|s: &mut ResolveWindow, _| s.send(Event::Close, None));
    let hidden = rune::WindowOptions { visible: false, min_size: Some(MIN_SIZE), ..Default::default() };
    let spec = rune::WindowSpec::from_app(KEY, window).options(hidden);
    let (_, handle) = main.window(spec);
    link.window.get_or_init(|| handle);
    link
}

impl crate::state::App {
    /// Opens the resolve window on `repo`'s pull request `number`, in its worktree.
    pub fn open_resolve(&self, repo: &std::path::Path, number: u64) {
        let Some(r) = self.work.of(repo) else { return };
        let Some(work) = r.work.as_ref() else { return };
        let (Some(p), Ok(to)) = (work.pull(number), work.push_target(number)) else { return };
        let origin = self.repos.iter().find(|e| e.summary.path == repo).and_then(|e| e.summary.origin.clone());
        let target = Target {
            repo: repo.to_path_buf(),
            worktree: to.checkout.path.clone(),
            worktree_name: to.checkout.name.clone(),
            local: to.local_branch.to_owned(),
            branch: to.remote_branch.to_owned(),
            base: p.summary.base_ref.clone(),
            remote: "origin".to_owned(),
            number,
            title: p.summary.title.clone(),
        };
        self.resolve_link.open.post(Box::new(Opening { env: self.env.clone(), target, origin }));
    }

    /// What the resolve window said: a merge pushed or aborted (a toast, and the work read
    /// again), or an agent starting or stopping in a worktree. True when it said anything.
    pub fn land_resolve(&mut self, tx: &mut Tx) -> bool {
        let notes = self.resolve_link.notes.take();
        for note in &notes {
            match note {
                Note::Done(said) => {
                    self.toasts.show(said, tx);
                    self.read_work();
                    self.reload_repo();
                }
                Note::Agent(at) => {
                    self.agent_at.clone_from(at);
                    self.hold_chats();
                }
                Note::Asks(said) => self.toasts.show(said, tx),
            }
        }
        !notes.is_empty()
    }
}
