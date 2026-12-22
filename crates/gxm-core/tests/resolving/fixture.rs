//! A small repository whose `feat` branch conflicts with main, in a worktree of its own, and
//! the steps a person takes there, for the tests of what resolving must never do.
#![expect(clippy::unwrap_used, reason = "a fixture that can't be built stops its test there")]

use std::path::{Path, PathBuf};

use gxm_core::env::Env;
use gxm_core::git;
use gxm_core::resolve::merge::{self, Saved, Synced};
use gxm_core::resolve::{By, Conflict, Effect, Event, Flow, Merge, Side, Target, flow};
use gxm_world::fixtures::ANA;
use gxm_world::{Author, World};

/// One file: its text at the fork, on `feat`, and on main. None: it isn't there.
pub type Text<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>);

pub const A: Text = ("a.txt", Some("1\n2\n3\n4\n5\n"), Some("1\n2\nours\n4\n5\n"), Some("1\n2\ntheirs\n4\n5\n"));
/// Changed on main alone: git merges it by itself.
pub const CLEAN: Text = ("clean.txt", Some("x\ny\nz\n"), Some("x\ny\nz\n"), Some("x\ny\nmain's z\n"));

pub struct Fixture {
    pub world: World,
    pub target: Target,
}

impl Fixture {
    /// `feat` and main with these files, both pushed, and `feat` in its worktree.
    pub fn new(files: &[Text]) -> Fixture {
        Fixture::with(files, |_| {})
    }

    /// [`Fixture::new`], with `config` run on the repository first (its settings).
    pub fn with(files: &[Text], config: impl Fn(&dyn Fn(&[&str]) -> String)) -> Fixture {
        let world = World::new();
        let repo = world.repo("github.com", "studio", "tiny").path().to_path_buf();
        config(&|args| world.git(&repo, args));
        let put = |which: fn(&Text) -> Option<String>| {
            for f in files {
                let at = repo.join(f.0);
                match which(f) {
                    Some(text) => {
                        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                        std::fs::write(&at, text).unwrap();
                    }
                    None => {
                        std::fs::remove_file(&at).ok();
                    }
                }
            }
        };
        let commit = |who: Author, message: &str| world.open(&repo).commit(who, world.env().now(), message, &[]);
        put(|f| f.1.map(str::to_owned));
        commit(ANA, "Start");
        world.git(&repo, &["checkout", "--quiet", "-b", "feat"]);
        put(|f| f.2.map(str::to_owned));
        commit(ANA, "Ours");
        world.git(&repo, &["push", "--quiet", "-u", "origin", "feat"]);
        world.git(&repo, &["checkout", "--quiet", "main"]);
        put(|f| f.3.map(str::to_owned));
        commit(ANA, "Theirs");
        world.git(&repo, &["push", "--quiet", "-u", "origin", "main"]);
        let worktree = world.env().home.join("worktrees/feat");
        world.git(&repo, &["worktree", "add", "--quiet", worktree.to_str().unwrap(), "feat"]);
        let target = Target {
            repo,
            worktree,
            worktree_name: "feat".to_owned(),
            local: "feat".to_owned(),
            branch: "feat".to_owned(),
            base: "main".to_owned(),
            remote: "origin".to_owned(),
            number: 7,
            title: "A feature".to_owned(),
        };
        Fixture { world, target }
    }

    pub fn env(&self) -> &Env {
        self.world.env()
    }

    pub fn dir(&self) -> &Path {
        &self.target.worktree
    }

    pub fn git(&self, args: &[&str]) -> String {
        self.world.git(self.dir(), args)
    }

    pub fn try_git(&self, args: &[&str]) -> Result<String, git::GitError> {
        git::run(self.env(), self.dir(), args)
    }

    pub fn write(&self, path: &str, text: &str) {
        std::fs::write(self.dir().join(path), text).unwrap();
    }

    pub fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.dir().join(path)).unwrap_or_else(|e| format!("({path}: {e})"))
    }

    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"]).trim().to_owned()
    }

    /// What the remote has for `branch`.
    pub fn pushed(&self, branch: &str) -> String {
        self.world.remote_head("github.com", "studio", "tiny", branch)
    }

    /// Someone else pushes a commit to `branch`; its id.
    pub fn someone_pushes(&self, branch: &str) -> String {
        let clone = self.env().home.join("elsewhere");
        self.world
            .git(&self.env().home, &["clone", "--quiet", "-b", branch, "git@github.com:studio/tiny.git", "elsewhere"]);
        let id = self.world.open(&clone).commit(ANA, self.env().now(), "From another computer", &["another.txt"]);
        self.world.git(&clone, &["push", "--quiet", "origin", branch]);
        id
    }

    /// Puts an executable hook in the repository.
    pub fn hook(&self, name: &str, script: &str) {
        let hooks: PathBuf = self.target.repo.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join(name), format!("#!/bin/sh\n{script}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(hooks.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    pub fn begin(&self) -> Merge {
        self.try_begin().unwrap_or_else(|e| panic!("begin: {e}"))
    }

    pub fn try_begin(&self) -> Result<Merge, String> {
        merge::begin(self.env(), &self.target, None)
    }

    /// Resolves every conflict with `side` and saves the files.
    pub fn take_all(&self, m: &mut Merge, side: Side) {
        for n in 0..m.total() {
            let c = m.conflict_mut(n).unwrap();
            c.resolve(c.side(side), By::Side(side));
        }
        self.save(m);
    }

    /// Saves, as the window does, until nothing is left to save.
    pub fn save(&self, m: &mut Merge) {
        for _ in 0..3 {
            let found = merge::sync(self.env(), &self.target, m).unwrap_or_else(|e| panic!("save: {}", e.why()));
            take_in(m, found);
            if m.files.iter().all(|f| f.saved()) {
                return;
            }
        }
        panic!("still not saved: {:?}", m.files);
    }

    /// Commits and pushes, when no hook changed it: the commit, or why not.
    pub fn commit(&self, m: &Merge) -> Result<String, String> {
        let done = merge::commit(self.env(), &self.target, m).map_err(|e| e.why().to_owned())?;
        if done.unseen.is_empty() {
            merge::push(self.env(), &self.target, &m.began.remote, &done.commit)?;
        }
        Ok(done.commit)
    }

    /// Aborts: the files set aside, or why not.
    pub fn abort(&self, m: &Merge) -> Result<Vec<String>, String> {
        merge::abort(self.env(), &self.target, m).map_err(|e| e.why().to_owned())
    }
}

/// Takes in what a save found, as the flow does.
pub fn take_in(m: &mut Merge, found: Synced) {
    for (f, saved) in m.files.iter_mut().zip(found.files) {
        match saved {
            Saved::Yes(saved) => f.landed(&saved),
            Saved::Changed(text) => *f = f.reconcile(&text, By::Outside),
            Saved::Gone => {}
            Saved::Failed(why) => panic!("{}: {why}", f.path),
        }
    }
    (m.elsewhere, m.changes) = (found.elsewhere, found.changes);
}

/// The resolve window without its pixels: the flow, each effect carried out as it's asked for.
pub struct Window<'a> {
    pub on: &'a Fixture,
    pub flow: Flow,
    /// What it told the main window when it was done.
    pub said: Option<String>,
}

impl Window<'_> {
    /// Opens on the fixture's pull request.
    pub fn open(on: &Fixture) -> Window<'_> {
        let mut w = Window { on, flow: Flow::default(), said: None };
        w.send(Event::Open(on.target.clone()));
        w
    }

    /// Sends `event`, and everything that comes of it.
    pub fn send(&mut self, event: Event) {
        let mut events = vec![event];
        while let Some(event) = events.pop() {
            for effect in flow::step(&mut self.flow, event) {
                match effect {
                    Effect::Done(said) => self.said = Some(said),
                    work => events.extend(work.run(self.on.env(), || None)),
                }
            }
        }
    }

    pub fn merge(&self) -> &Merge {
        self.flow.merge.as_ref().unwrap_or_else(|| panic!("no merge: {:?} {:?}", self.flow.phase, self.said))
    }

    /// The conflict shown.
    pub fn shown(&self) -> &Conflict {
        self.merge().conflict(self.flow.current).unwrap().1
    }

    /// Resolves every conflict with `side`.
    pub fn take_all(&mut self, side: Side) {
        for n in 0..self.merge().total() {
            self.send(Event::Go(n));
            self.send(Event::Take(side));
        }
    }

    /// What it says went wrong.
    pub fn error(&self) -> &str {
        self.flow.error.as_deref().unwrap_or_default()
    }

    /// Commits and pushes, which must go through: the commit.
    pub fn commit(&mut self) -> String {
        self.send(Event::Commit);
        assert_eq!(self.said.as_deref(), Some("Merged main into feat and pushed it"), "{:?}", self.flow);
        let head = self.on.head();
        assert_eq!(self.on.pushed("feat"), head);
        head
    }
}
