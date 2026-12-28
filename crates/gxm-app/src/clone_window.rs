//! Clone in a separate window. The main window supplies the signed-in account, the token git
//! signs in with and a suggested parent folder, and receives the working copy only once git has
//! finished.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};

use gxm_core::clone::{self, CloneError, Transport};
use gxm_core::env::Env;
use gxm_core::forge::account::{GitHubAccount, Repository};
use gxm_core::git::GitError;
use rune::{AppSpec, FileDialogOptions, Key, Latest, TextEdit, Tx, Waker, WindowHandle};
use rune_kit::ComboboxState;

use crate::ops::Ops;
use crate::sheet::{self, Sheet};
use crate::state::{App, RepoEntry};
use crate::windows::Mailbox;
use crate::{keys, theme};

pub const KEY: &str = "clone";
pub const SIZE: (f32, f32) = (680.0, 396.0);
const MIN_SIZE: (f32, f32) = (440.0, 340.0);

type Account = Option<Arc<GitHubAccount>>;
type Outcome = Result<Box<RepoEntry>, String>;

enum Command {
    Open { into: PathBuf, account: Account, github_token: Option<String> },
    Account { account: Account, github_token: Option<String> },
}

#[derive(Clone, Default)]
pub struct CloneLink {
    inbox: Mailbox<Command>,
    pub done: Mailbox<Outcome>,
    window: Arc<OnceLock<WindowHandle>>,
}

impl CloneLink {
    pub(crate) fn account_changed(&self, account: Account, github_token: Option<String>) {
        self.inbox.post(Command::Account { account, github_token });
    }
}

impl App {
    pub fn open_clone(&mut self) {
        self.add_menu = false;
        self.clone_link.inbox.post(Command::Open {
            into: self.clone_into(),
            account: self.account.clone(),
            github_token: self.env.forge.github_token.clone(),
        });
    }

    pub(crate) fn land_cloned(&mut self, tx: &mut Tx) -> bool {
        // A repository's settings or an operation can still be using the current selection.
        if self.settings.open || !matches!(self.sheet, Sheet::Closed) || self.ops.running().is_some() {
            return false;
        }
        let results = self.clone_link.done.take();
        let changed = !results.is_empty();
        for result in results {
            match result {
                Ok(entry) => self.open_repo(*entry),
                Err(why) => self.toasts.show(&format!("Clone failed. {why}"), tx),
            }
        }
        changed
    }
}

/// Each request owns a fresh channel. Dropping the receiver retires earlier pages, even
/// when a sign-out and a network reply arrive together.
#[derive(Default)]
struct Discovery {
    pages: Option<mpsc::Receiver<Vec<Repository>>>,
    request: Latest<Result<(), String>>,
}

pub struct CloneWindow {
    pub env: Env,
    link: CloneLink,
    pub shown: bool,
    pub(crate) account: Account,
    pub(crate) manual: bool,
    pub(crate) url: TextEdit,
    pub(crate) into: TextEdit,
    pub(crate) picker: ComboboxState,
    pub(crate) repos: Vec<Repository>,
    pub(crate) selected: Option<usize>,
    /// How a repository picked from GitHub is cloned.
    pub(crate) github_transport: Transport,
    /// How the typed address is cloned, when it isn't the way the address says.
    pub(crate) manual_transport: Option<Transport>,
    pub(crate) list_error: Option<String>,
    discovery: Discovery,
    pub(crate) error: Option<String>,
    pub(crate) progress: Option<String>,
    running: Option<(clone::Source, PathBuf)>,
    job: Latest<Outcome>,
    steps: Mailbox<String>,
    stopping: Arc<AtomicBool>,
    waker: Option<Waker>,
}

impl CloneWindow {
    pub fn new(mut env: Env, link: CloneLink) -> Self {
        env.claim_ui_thread();
        Self {
            env,
            link,
            shown: false,
            account: None,
            manual: true,
            url: TextEdit::new(""),
            into: TextEdit::new(""),
            picker: ComboboxState::default(),
            repos: Vec::new(),
            selected: None,
            github_transport: Transport::default(),
            manual_transport: None,
            list_error: None,
            discovery: Discovery::default(),
            error: None,
            progress: None,
            running: None,
            job: Latest::default(),
            steps: Mailbox::default(),
            stopping: Arc::default(),
            waker: None,
        }
    }

    /// Reads a journey waits on. The clone itself is a write with visible progress.
    pub fn busy(&self) -> bool {
        self.link.inbox.pending() || self.loading()
    }

    pub(crate) fn loading(&self) -> bool {
        self.discovery.pages.is_some()
    }

    pub(crate) fn cloning(&self) -> bool {
        self.running.is_some()
    }

    fn reset_list(&mut self) {
        self.discovery.request.cancel();
        self.discovery.pages = None;
        self.repos.clear();
        self.selected = None;
        self.list_error = None;
        self.picker = ComboboxState::default();
    }

    pub(crate) fn refresh(&mut self) {
        self.reset_list();
        let Some(account) = self.account.clone() else { return };
        let (send, pages) = mpsc::channel();
        self.discovery.pages = Some(pages);
        let wake = self.waker.clone();
        self.discovery.request.request(self.env.clone(), move |env| {
            account
                .repositories(&env, |page| {
                    if send.send(page).is_err() {
                        return false;
                    }
                    if let Some(wake) = &wake {
                        wake();
                    }
                    true
                })
                .map_err(|e| e.to_string())
        });
    }

    fn land_pages(&mut self) -> bool {
        let Some(pages) = &self.discovery.pages else { return false };
        // Take the completion before draining so even the last page is accounted for.
        let finished = self.discovery.request.take();
        let count = self.repos.len();
        for page in pages.try_iter() {
            self.repos.extend(page);
        }
        if let Some(result) = finished {
            self.discovery.pages = None;
            self.list_error = result.err();
            return true;
        }
        count != self.repos.len()
    }

    pub(crate) fn switch(&mut self, manual: bool, tx: &mut Tx) {
        if self.cloning() {
            return;
        }
        self.error = None;
        self.picker.close();
        self.manual = manual || self.account.is_none();
        tx.focus(if self.manual { keys::CLONE_URL } else { keys::CLONE_REPOS }, true);
    }

    pub(crate) fn choose_folder(&mut self, tx: &mut Tx) {
        if self.cloning() {
            return;
        }
        let options = FileDialogOptions {
            title: "Choose where to clone it".into(),
            directory: Some(sheet::chooser_start(&self.env, &self.into.text, true)),
            ..Default::default()
        };
        tx.open_folder(options, |s: &mut Self, picked, tx| {
            if !s.shown || s.cloning() {
                return;
            }
            match picked {
                Ok(Some(folder)) => {
                    s.into = TextEdit::new(s.env.tilde(&s.env.home.join(folder)));
                    s.error = None;
                }
                Ok(None) => {}
                Err(e) => {
                    s.error = Some(format!("Couldn't open the folder chooser ({e}). Type the folder path instead."));
                }
            }
            tx.focus(keys::CLONE_INTO, true);
        });
    }

    pub(crate) fn plan(&self) -> Option<(clone::Source, PathBuf)> {
        if let Some(plan) = &self.running {
            return Some(plan.clone());
        }
        if self.into.text.trim().is_empty() {
            return None;
        }
        let source = if self.manual {
            let typed = clone::source(&self.url.text)?;
            match self.manual_transport {
                Some(transport) => typed.with_transport(transport),
                None => typed,
            }
        } else {
            clone::github(&self.repos.get(self.selected?)?.full_name, self.github_transport)?
        };
        let dest = clone::destination(&self.env.expand(&self.into.text), &source);
        Some((source, dest))
    }

    /// HTTPS or SSH, as it stands. None when there's no choice to make: nothing is typed yet, or
    /// the address only works as it's written.
    pub(crate) fn transport_choice(&self) -> Option<Transport> {
        if !self.manual {
            return Some(self.github_transport);
        }
        let typed = clone::source(&self.url.text).filter(clone::Source::can_switch_transport)?;
        self.manual_transport.or_else(|| typed.transport())
    }

    pub(crate) fn set_transport(&mut self, transport: Transport) {
        self.error = None;
        if self.manual {
            self.manual_transport = Some(transport);
        } else {
            self.github_transport = transport;
        }
    }

    pub(crate) fn submit(&mut self) {
        if !self.shown || self.cloning() {
            return;
        }
        let Some((source, dest)) = self.plan() else {
            self.error = Some(
                if self.into.text.trim().is_empty() {
                    "Choose a destination folder."
                } else if self.manual {
                    "Paste a repository URL or type owner/name for GitHub."
                } else {
                    "Choose a repository."
                }
                .into(),
            );
            return;
        };
        self.running = Some((source.clone(), dest.clone()));
        self.error = None;
        self.progress = None;
        let steps = self.steps.clone();
        let stopping = self.stopping.clone();
        self.job.request(self.env.clone(), move |env| {
            let mut heard = |step: &str| steps.post(step.to_owned());
            clone::run(&env, &source.url, &dest, &mut heard, &|| stopping.load(Ordering::Relaxed)).map_err(
                |e| match e {
                    CloneError::Exists(path) => format!("{} already exists. Pick another folder.", env.tilde(&path)),
                    CloneError::Git(GitError::Failed { stderr, .. }) => Ops::reason(&stderr),
                    other => other.to_string(),
                },
            )?;
            sheet::add_and_open(&env, &dest)
        });
    }

    pub(crate) fn on_key(&mut self, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
        if ev.key != Key::Escape || self.picker.is_open() {
            return false;
        }
        self.cancel(tx);
        true
    }

    pub(crate) fn cancel(&mut self, tx: &mut Tx) {
        if !self.cloning() {
            self.hide();
            tx.close_window();
        }
    }

    /// The native close control can hide an active job. Reopening brings that same job
    /// forward and the main window still receives success or failure while it's hidden.
    fn hide(&mut self) {
        self.shown = false;
        if !self.cloning() {
            self.reset_list();
            self.account = None;
            self.url = TextEdit::new("");
            self.github_transport = Transport::default();
            self.manual_transport = None;
            self.error = None;
        }
    }

    fn command(&mut self, command: Command, tx: &mut Tx) {
        match command {
            Command::Open { into, account, github_token } => {
                self.env.forge.github_token = github_token;
                if !self.shown && !self.cloning() {
                    self.into = TextEdit::new(self.env.tilde(&into));
                    self.account = account;
                    self.refresh();
                    self.switch(false, tx);
                }
                self.shown = true;
                if let Some(window) = self.link.window.get() {
                    window.open();
                }
            }
            Command::Account { account, github_token } => {
                self.env.forge.github_token = github_token;
                if self.shown || self.cloning() {
                    self.account = account;
                    self.refresh();
                    self.manual = self.account.is_none() || !self.url.text.is_empty();
                    self.error = None;
                }
            }
        }
    }

    fn land(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        for command in self.link.inbox.take() {
            self.command(command, tx);
            changed = true;
        }
        changed |= self.land_pages();
        if let Some(step) = self.steps.take().pop() {
            self.progress = Some(step);
            changed = true;
        }
        if let Some(result) = self.job.take() {
            self.running = None;
            self.progress = None;
            match result {
                Err(why) if self.shown => self.error = Some(why),
                outcome => {
                    self.link.done.post(outcome);
                    if self.shown {
                        tx.close_window();
                    }
                    self.hide();
                }
            }
            changed = true;
        }
        changed
    }
}

pub fn app(link: CloneLink) -> rune::App<CloneWindow> {
    rune::App::new(AppSpec {
        poll: Some(|s: &mut CloneWindow, _, tx| s.land(tx)),
        setup: Some(|s: &mut CloneWindow, waker| {
            s.link.inbox.set_waker(waker.clone());
            s.steps.set_waker(waker.clone());
            s.job.set_waker(waker.clone());
            s.discovery.request.set_waker(waker.clone());
            s.waker = Some(waker);
        }),
        on_key: Some(CloneWindow::on_key),
        min_size: Some(MIN_SIZE),
        fonts: theme::FONTS,
        families: (theme::SANS, theme::MONO),
        ..AppSpec::new(
            "Clone a repository",
            SIZE,
            || CloneWindow::new(crate::process_env(), CloneLink::default()),
            crate::view::clone::window,
        )
    })
    .init(move || CloneWindow::new(crate::process_env(), link))
    .on_close(|s, _| s.hide())
    .on_quit(|s, _| s.stopping.store(true, Ordering::Relaxed))
    .chrome(crate::CHROME)
    .font_smoothing(crate::FONT_SMOOTHING)
}

pub fn add_to<S: 'static>(main: &mut rune::App<S>) -> CloneLink {
    let link = CloneLink::default();
    link.window.get_or_init(|| crate::windows::on_demand(main, KEY, app(link.clone())));
    link
}

#[cfg(test)]
mod tests;
