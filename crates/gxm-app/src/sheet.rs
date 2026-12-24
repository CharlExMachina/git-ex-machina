//! Add an existing working copy or initialize a folder where it is. Account and update
//! sheets have machines of their own. Cloning opens a separate window.

use std::path::{Path, PathBuf};

use gxm_core::env::Env;
use gxm_core::init::{self, Plan};
use gxm_core::repo::RepoSummary;
use gxm_core::workspace::{self, AddError};
use rune::{FileDialogOptions, Latest, TextEdit, Tx, Waker};

use crate::keys;
use crate::state::{App, RepoEntry};

pub enum Sheet {
    Closed,
    /// Signing in to GitHub, or who's signed in.
    Account(crate::account::SignIn),
    Add(Phase),
    Init {
        offer: Offer,
        phase: Phase,
    },
    /// An update is in place: restart into it, with its notes, and why a restart failed.
    Update {
        error: Option<String>,
    },
}

impl Sheet {
    fn phase(&self) -> Option<&Phase> {
        match self {
            Sheet::Closed | Sheet::Account(_) | Sheet::Update { .. } => None,
            Sheet::Add(phase) | Sheet::Init { phase, .. } => Some(phase),
        }
    }
}

/// A folder without git, and what it already holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub folder: PathBuf,
    pub survey: init::Folder,
}

/// Why an add didn't open a repository.
pub enum Refusal {
    /// What went wrong, to show.
    Said(String),
    /// Add found a folder without git: it can become a repository.
    NotARepo(Box<Offer>),
}

/// What the sheets' fields hold. They outlive a sheet, so an edit that lands as one closes has
/// somewhere to go; opening a sheet sets them afresh.
pub struct Fields {
    /// Add's folder.
    pub path: TextEdit,
    /// Init's name for the repository (the README's heading, its name on GitHub).
    pub name: TextEdit,
    pub readme: TextEdit,
    /// The README is still the one made from the name, so it follows the name.
    pub readme_follows: bool,
    pub write_readme: bool,
    pub write_ignore: bool,
    /// Track the folder's binary files with Git LFS. Off until the person turns it on: it needs
    /// `git-lfs` wherever the repository goes, and counts against the host's LFS quota.
    pub use_lfs: bool,
}

impl Default for Fields {
    fn default() -> Self {
        Fields {
            path: TextEdit::new(""),
            name: TextEdit::new(""),
            readme: TextEdit::new(""),
            readme_follows: true,
            write_readme: true,
            write_ignore: true,
            use_lfs: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Editing { error: Option<String> },
    Working,
}

impl Phase {
    pub fn editing(&self) -> bool {
        matches!(self, Phase::Editing { .. })
    }
}

pub enum Event {
    OpenAdd,
    Submit,
    /// Escape, a click outside, or Cancel.
    Dismiss,
    /// Init's name changed; the README's heading follows it until the README is edited.
    NameEdited,
    ReadmeEdited,
    ToggleReadme,
    ToggleIgnore,
    ToggleLfs,
    /// Choose a folder to add.
    Choose,
    /// What the folder chooser answered: the folder picked, `None` when cancelled, or why it
    /// couldn't show.
    Chosen(Result<Option<PathBuf>, String>),
    Landed(Result<Box<RepoEntry>, Refusal>),
}

pub enum Effect {
    Focus(&'static str),
    /// Show the system's folder chooser, titled `title`, starting in `start`.
    ChooseFolder {
        title: &'static str,
        start: PathBuf,
    },
    Add(PathBuf),
    Init {
        folder: PathBuf,
        plan: Plan,
    },
    StopSignIn,
    Open(Box<RepoEntry>),
}

/// One transition. `env` reads typed paths; `into` is where a new clone goes by default.
pub fn step(sheet: &mut Sheet, fields: &mut Fields, event: Event, env: &Env, into: &Path) -> Vec<Effect> {
    let editing = Phase::Editing { error: None };
    let fail = |why: &str| Phase::Editing { error: Some(why.to_owned()) };
    let working = sheet.phase().is_some_and(|p| !p.editing());
    match (sheet, event) {
        (_, Event::OpenAdd) if working => vec![],
        (sheet, Event::OpenAdd) => {
            *sheet = Sheet::Add(editing);
            fields.path = TextEdit::new(format!("{}/", env.tilde(into)));
            vec![Effect::Focus(keys::ADD_PATH)]
        }
        (Sheet::Add(phase), Event::Submit) if phase.editing() => {
            if fields.path.text.trim().is_empty() {
                *phase = fail("Type the folder's path");
                return vec![];
            }
            *phase = Phase::Working;
            vec![Effect::Add(env.expand(&fields.path.text))]
        }
        (Sheet::Add(phase), Event::Choose) if phase.editing() => {
            let start = chooser_start(env, &fields.path.text, false);
            vec![Effect::ChooseFolder { title: "Choose the repository's folder", start }]
        }
        // Picking the folder is choosing it: it's added straight away. A real chooser answers a
        // full path, which `join` keeps; a replay's script names one from the home folder.
        (Sheet::Add(phase), Event::Chosen(Ok(Some(folder)))) if phase.editing() => {
            let folder = env.home.join(folder);
            fields.path = TextEdit::new(env.tilde(&folder));
            *phase = Phase::Working;
            vec![Effect::Add(folder)]
        }
        (Sheet::Add(phase), Event::Chosen(Ok(None))) if phase.editing() => vec![Effect::Focus(keys::ADD_PATH)],
        (Sheet::Add(phase), Event::Chosen(Err(why))) if phase.editing() => {
            *phase = fail(&format!("The folder chooser couldn't open ({why}). Type the folder's path instead."));
            vec![]
        }
        (Sheet::Init { offer, phase }, Event::Submit) if phase.editing() => {
            *phase = Phase::Working;
            let plan = Plan {
                readme: (fields.write_readme && !offer.survey.has_readme).then(|| fields.readme.text.clone()),
                ignore: offer.survey.kind.filter(|_| fields.write_ignore && !offer.survey.has_ignore),
                lfs: if fields.use_lfs && offer.survey.lfs { offer.survey.binary.clone() } else { Vec::new() },
            };
            vec![Effect::Init { folder: offer.folder.clone(), plan }]
        }
        (Sheet::Init { phase, .. }, Event::NameEdited) if phase.editing() && fields.readme_follows => {
            fields.readme = TextEdit::new(init::readme(&fields.name.text));
            vec![]
        }
        (Sheet::Init { .. }, Event::ReadmeEdited) => {
            fields.readme_follows = false;
            vec![]
        }
        (Sheet::Init { phase, .. }, Event::ToggleReadme) if phase.editing() => {
            fields.write_readme = !fields.write_readme;
            vec![]
        }
        (Sheet::Init { phase, .. }, Event::ToggleIgnore) if phase.editing() => {
            fields.write_ignore = !fields.write_ignore;
            vec![]
        }
        (Sheet::Init { offer, phase }, Event::ToggleLfs) if phase.editing() && offer.survey.lfs => {
            fields.use_lfs = !fields.use_lfs;
            vec![]
        }
        (sheet @ Sheet::Account(_), Event::Dismiss) => {
            *sheet = Sheet::Closed;
            vec![Effect::StopSignIn]
        }
        (sheet, Event::Dismiss) if !working => {
            *sheet = Sheet::Closed;
            vec![]
        }
        (sheet, Event::Landed(Ok(entry))) if working => {
            *sheet = Sheet::Closed;
            vec![Effect::Open(entry)]
        }
        (sheet @ Sheet::Add(_), Event::Landed(Err(Refusal::NotARepo(offer)))) if working => {
            let name = offer.folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            fields.readme = TextEdit::new(init::readme(&name));
            fields.name = TextEdit::new(name);
            fields.readme_follows = true;
            fields.write_readme = !offer.survey.has_readme;
            fields.write_ignore = offer.survey.kind.is_some() && !offer.survey.has_ignore;
            fields.use_lfs = false;
            *sheet = Sheet::Init { offer: *offer, phase: editing };
            vec![Effect::Focus(keys::INIT_NAME)]
        }
        (sheet, Event::Landed(Err(refusal))) if working => {
            let said = match refusal {
                Refusal::Said(said) => said,
                Refusal::NotARepo(offer) => format!("{} isn't a git repository", env.tilde(&offer.folder)),
            };
            if let Sheet::Add(phase) | Sheet::Init { phase, .. } = sheet {
                *phase = Phase::Editing { error: Some(said) };
            }
            vec![]
        }
        _ => vec![],
    }
}

/// Where the folder chooser starts for a typed path: the folder it names when `names_folder`,
/// it ends in `/` or it is the home folder; else the folder it's in, so `~/code/lantern` starts beside
/// lantern.
pub(crate) fn chooser_start(env: &Env, typed: &str, names_folder: bool) -> PathBuf {
    let typed = typed.trim();
    let path = env.expand(typed);
    let named = names_folder || typed.is_empty() || typed == "~" || typed.ends_with('/');
    let folder = if named { path } else { path.parent().map_or(path.clone(), Path::to_path_buf) };
    // Without the trailing separator a typed folder keeps.
    folder.components().collect()
}

/// The work a sheet sends off the UI thread.
#[derive(Default)]
pub struct SheetJobs {
    job: Latest<Result<Box<RepoEntry>, Refusal>>,
}

impl SheetJobs {
    pub fn set_waker(&self, waker: Waker) {
        self.job.set_waker(waker);
    }
}

impl App {
    /// Feeds `event` to the sheet and carries out what it asks for. `tx` is there when the
    /// event came from a control, so focus can move.
    pub fn sheet_event(&mut self, event: Event, tx: Option<&mut Tx>) {
        let into = self.clone_into();
        let mut tx = tx;
        for effect in step(&mut self.sheet, &mut self.fields, event, &self.env, &into) {
            match effect {
                Effect::Focus(key) => {
                    if let Some(tx) = tx.as_deref_mut() {
                        tx.focus(key, true);
                    }
                }
                Effect::ChooseFolder { title, start } => {
                    if let Some(tx) = tx.as_deref_mut() {
                        let options =
                            FileDialogOptions { title: title.to_owned(), directory: Some(start), ..Default::default() };
                        tx.open_folder(options, |s: &mut App, picked, tx| {
                            s.sheet_event(Event::Chosen(picked.map_err(|e| e.to_string())), Some(tx));
                        });
                    }
                }
                Effect::Add(path) => self.sheet_jobs.job.request((self.env.clone(), path), |(env, path)| {
                    match workspace::add_repo(&env, &path) {
                        Ok(top) => open(&env, &top).map_err(Refusal::Said),
                        Err(AddError::NotARepo(folder)) => {
                            Err(Refusal::NotARepo(Box::new(Offer { survey: init::survey(&env, &folder), folder })))
                        }
                        Err(e) => Err(Refusal::Said(add_message(&env, &e))),
                    }
                }),
                Effect::Init { folder, plan } => {
                    self.sheet_jobs.job.request((self.env.clone(), folder, plan), |(env, folder, plan)| {
                        init::create(&env, &folder, &plan).map_err(|e| Refusal::Said(e.to_string()))?;
                        add_and_open(&env, &folder).map_err(Refusal::Said)
                    });
                }
                Effect::StopSignIn => self.account_jobs.stop(),
                Effect::Open(entry) => self.open_repo(*entry),
            }
        }
    }

    /// Selects `entry`'s repository, adding it to the sidebar unless it's there already.
    pub(crate) fn open_repo(&mut self, entry: RepoEntry) {
        let i = match self.repos.iter().position(|r| r.summary.path == entry.summary.path) {
            Some(i) => i,
            None => {
                self.repos.push(entry);
                self.read_work();
                self.repos.len() - 1
            }
        };
        self.select_repo(i);
    }

    /// Where a clone goes unless the person says otherwise: beside the repository added last,
    /// else `~/code`.
    pub fn clone_into(&self) -> PathBuf {
        self.repos
            .iter()
            .rev()
            .find_map(|r| r.summary.path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| self.env.home.join("code"))
    }

    /// Takes a finished add or initialization. True when the state changed.
    pub fn land_sheet(&mut self, tx: &mut Tx) -> bool {
        let Some(result) = self.sheet_jobs.job.take() else { return false };
        self.sheet_event(Event::Landed(result), Some(tx));
        true
    }
}

/// Record a new working copy and read it for the sidebar.
pub(crate) fn add_and_open(env: &Env, folder: &Path) -> Result<Box<RepoEntry>, String> {
    let top = workspace::add_repo(env, folder).map_err(|e| add_message(env, &e))?;
    open(env, &top)
}

fn open(env: &Env, top: &Path) -> Result<Box<RepoEntry>, String> {
    let summary = RepoSummary::read(env, top).map_err(|e| e.to_string())?;
    Ok(Box::new(RepoEntry { summary, pinned: false }))
}

fn add_message(env: &Env, e: &AddError) -> String {
    match e {
        AddError::Missing(path) => format!("Nothing is at {}", env.tilde(path)),
        AddError::NotAFolder(path) => format!("{} is a file, not a folder", env.tilde(path)),
        AddError::NotARepo(path) => format!("{} isn't a git repository", env.tilde(path)),
        AddError::Workspace(e) => e.to_string(),
    }
}
