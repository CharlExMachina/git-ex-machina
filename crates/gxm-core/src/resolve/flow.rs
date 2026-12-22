//! Resolving as a machine: one [`Flow`], and one [`step`] that turns what happened (the person
//! pressed something, git or the agent answered) into [`Effect`]s for the window to carry out.
//!
//! The phases: merging (fetch, merge, read every conflict), resolving (by side, by hand, or by
//! the agent), then committing and pushing, or aborting. Each answer from off the UI thread
//! carries the attempt that asked for it, and counts only while that attempt is the one waited
//! on.
//!
//! One thing touches the files at a time. Saves run one after another, each also looking at what
//! else changed ([`Effect::Sync`]), and committing, aborting and asking the agent wait for the
//! last of them. Nothing is committed until the person has seen and chosen all of it
//! ([`Merge::decided`]).

mod step;
#[cfg(test)]
mod tests;

pub use step::step;

use std::sync::Arc;

use super::began::Refused;
use super::merge::{self, Committed, Synced};
use super::{By, Change, Choice, Merge, Side, Target, Todo, lockfile, prompt};
use crate::env::Env;
use crate::forge::Forge;
use crate::harness::Ending;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Nothing to resolve: the window is closed, or was never opened.
    Closed,
    /// Fetching the base, merging it, reading the conflicts.
    Merging(u64),
    /// The merge wouldn't start, and why.
    Failed(String),
    Resolving,
    Committing(u64),
    /// The merge is committed here and not pushed yet.
    Committed {
        commit: String,
        /// The push under way, if one is.
        pushing: Option<u64>,
        /// What a hook added to the commit: it's pushed only when the person says so.
        unseen: Vec<Change>,
    },
    Aborting(u64),
    /// The worktree isn't in the middle of this merge any more, and why.
    Over(String),
}

/// The coding agent, while it's asked to help.
#[derive(Clone, Debug, PartialEq)]
pub enum Agent {
    Idle,
    /// Its process is starting.
    Starting {
        name: String,
        conflicts: usize,
    },
    /// At work since `since` (the window's clock), its latest event `last`.
    Working {
        name: String,
        conflicts: usize,
        since: f64,
        last: String,
    },
    /// Done; the files are read again to see what it resolved.
    Rereading {
        name: String,
        conflicts: usize,
        ending: Ending,
    },
}

/// Whether what's in the window is on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Disk {
    /// As far as anyone knows.
    #[default]
    Saved,
    /// This attempt is saving it, and reading what `by` changed; `again` when more was resolved
    /// since it started.
    Saving { attempt: u64, by: By, again: bool },
    /// It couldn't be saved. Nothing is committed until it is.
    Failed,
}

/// What the person asked for while a save was still running.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Next {
    Commit,
    Abort,
    Ask(String),
    Rewrite(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Flow {
    pub phase: Phase,
    pub target: Option<Target>,
    pub merge: Option<Merge>,
    /// The conflict shown, counting across files.
    pub current: usize,
    /// The other change shown in its place, by its path.
    pub looking: Option<String>,
    /// What went wrong last.
    pub error: Option<String>,
    pub disk: Disk,
    /// The lockfile its tool is writing again.
    pub rewriting: Option<(u64, String)>,
    pub agent: Agent,
    /// What the agent's last run came to.
    pub agent_said: Option<String>,
    next: Option<Next>,
    attempts: u64,
}

impl Default for Flow {
    fn default() -> Self {
        Flow {
            phase: Phase::Closed,
            target: None,
            merge: None,
            current: 0,
            looking: None,
            error: None,
            disk: Disk::Saved,
            rewriting: None,
            agent: Agent::Idle,
            agent_said: None,
            next: None,
            attempts: 0,
        }
    }
}

#[derive(Debug)]
pub enum Event {
    /// Resolve this pull request's conflicts: start, or show the merge already under way.
    Open(Target),
    Merged(u64, Result<Merge, String>),
    /// Show conflict `n`.
    Go(usize),
    /// The next conflict (`1`) or the previous one (`-1`), across files, wrapping.
    Step(isize),
    /// Show the next thing the person hasn't looked at or decided.
    Next,
    /// Show what changed in this file, besides the conflicts.
    Inspect(String),
    /// Take a change, or leave it out: the very one that was on screen.
    Choose(Change, Choice),
    /// Leave out every change not decided yet.
    LeaveRest,
    /// The result pane holds this for the conflict shown (None: just what it was given).
    Typed(Option<String>),
    /// Resolve the conflict shown with a side.
    Take(Side),
    /// Resolve it with what the result pane holds, and show the next one to look at.
    Resolve(String),
    /// Put back what the person had for it before someone else changed it.
    UseMine,
    /// Drop what's typed; or, with nothing typed, back to its markers.
    Reset,
    /// The conflicted file at this path was deleted: write it again, or let the merge delete it.
    Restore(String, bool),
    /// The person has what they need of their results that lost their place in this file.
    LetGo(String),
    /// Have its tool write this lockfile again.
    Rewrite(String),
    Rewritten(u64, Result<(), Refused>),
    /// Look at the worktree again: the window has the person's attention, or a save failed.
    Look,
    Synced(u64, Result<Synced, Refused>),
    Commit,
    Committed(u64, Result<Committed, Refused>),
    /// Push the commit: again, or for the first time when a hook added to it.
    Push,
    Pushed(u64, Result<(), String>),
    Abort,
    /// Aborted, with the files set aside in a stash first.
    Aborted(u64, Result<Vec<String>, Refused>),
    /// The person dismissed the window.
    Close,
    /// Ask the agent called `name` to resolve what's open.
    Ask(String),
    /// Its process started (at the window's clock), or didn't.
    AgentStarted(Result<f64, String>),
    /// One of its events, on one line.
    AgentSaid(String),
    AgentEnded(Ending),
    /// The person stops the agent.
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Bring the window up.
    Show,
    Merge(u64, Target),
    /// Save the files as they now stand and see what changed ([`super::merge::sync`]).
    Sync(u64, Target, Merge),
    Rewrite(u64, Target, Merge, String),
    Commit(u64, Target, Merge),
    /// Push this commit to the remote named.
    Push(u64, Target, String, String),
    Abort(u64, Target, Merge),
    /// Start the agent in the worktree with this prompt.
    StartAgent(Target, String),
    StopAgent,
    /// The conflict shown, or its resolution, changed: show it afresh in the result pane.
    Refill,
    Close,
    /// Tell the main window: say this, and read the work again.
    Done(String),
}

impl Effect {
    /// Does the ones that are git's and the files', and returns what came of it for [`step`]:
    /// None for the window's own. It blocks, so off the UI thread. `forge` is asked for only when
    /// a merge begins.
    pub fn run(self, env: &Env, forge: impl FnOnce() -> Option<Arc<dyn Forge>>) -> Option<Event> {
        Some(match self {
            Effect::Merge(a, t) => Event::Merged(a, merge::begin(env, &t, forge().as_deref())),
            Effect::Sync(a, t, m) => Event::Synced(a, merge::sync(env, &t, &m)),
            Effect::Rewrite(a, t, m, path) => Event::Rewritten(a, lockfile::rewrite(env, &t, &m, &path)),
            Effect::Commit(a, t, m) => Event::Committed(a, merge::commit(env, &t, &m)),
            Effect::Push(a, t, remote, commit) => Event::Pushed(a, merge::push(env, &t, &remote, &commit)),
            Effect::Abort(a, t, m) => Event::Aborted(a, merge::abort(env, &t, &m)),
            Effect::Show
            | Effect::StartAgent(..)
            | Effect::StopAgent
            | Effect::Refill
            | Effect::Close
            | Effect::Done(_) => return None,
        })
    }
}

impl Flow {
    /// The conflicts can be changed by hand: nothing else is at work on the files.
    pub fn editable(&self) -> bool {
        self.phase == Phase::Resolving && self.agent == Agent::Idle && self.rewriting.is_none() && self.next.is_none()
    }

    /// Everything is seen and chosen, and nothing failed to be saved: the merge can be
    /// committed, as soon as the last save is done.
    pub fn committable(&self) -> bool {
        self.editable() && self.disk != Disk::Failed && self.merge.as_ref().is_some_and(Merge::decided)
    }

    /// Everything in the window is on disk.
    pub fn saved(&self) -> bool {
        self.disk == Disk::Saved && self.merge.as_ref().is_some_and(|m| m.files.iter().all(super::File::saved))
    }

    /// The person asked for the commit, and it waits for the last save.
    pub fn about_to_commit(&self) -> bool {
        self.next == Some(Next::Commit)
    }

    /// The change shown in place of a conflict.
    pub fn inspected(&self) -> Option<&Change> {
        self.merge.as_ref()?.change(self.looking.as_deref()?)
    }

    fn attempt(&mut self) -> u64 {
        self.attempts += 1;
        self.attempts
    }

    /// The conflict shown, when it can be changed by hand.
    fn shown(&mut self) -> Option<&mut super::Conflict> {
        let n = self.current;
        if !self.editable() || self.looking.is_some() {
            return None;
        }
        self.merge.as_mut()?.conflict_mut(n)
    }

    /// Saves what's in the window and looks at the worktree: now, or once the save under way is
    /// done. Files are written one save at a time, so an older one never lands on a newer.
    fn sync(&mut self, by: By) -> Vec<Effect> {
        match &mut self.disk {
            Disk::Saving { again, .. } => {
                *again = true;
                return Vec::new();
            }
            // Tried again: it says so if it fails again.
            Disk::Failed => self.error = None,
            Disk::Saved => {}
        }
        let (Some(t), Some(m)) = (self.target.clone(), self.merge.clone()) else { return Vec::new() };
        let attempt = self.attempt();
        self.disk = Disk::Saving { attempt, by, again: false };
        vec![Effect::Sync(attempt, t, m)]
    }

    /// The person changed a conflict: save it, and show it.
    fn changed(&mut self) -> Vec<Effect> {
        self.error = None;
        let mut effects = self.sync(By::Outside);
        effects.push(Effect::Refill);
        effects
    }

    /// Does `next` now, or once the save under way is done.
    fn when_saved(&mut self, next: Next) -> Vec<Effect> {
        if matches!(self.disk, Disk::Saving { .. }) {
            self.next = Some(next);
            return Vec::new();
        }
        self.carry_on(next)
    }

    fn carry_on(&mut self, next: Next) -> Vec<Effect> {
        let (Some(t), Some(m)) = (self.target.clone(), self.merge.clone()) else { return Vec::new() };
        let ready = match &next {
            Next::Commit => self.committable(),
            Next::Abort => true,
            Next::Ask(_) => self.saved() && m.open() > 0,
            Next::Rewrite(_) => self.saved(),
        };
        if !ready {
            // What the last save found has been said, when it was about a conflict.
            let changed = || "Something changed since you looked: see it first.".to_owned();
            self.error.get_or_insert_with(changed);
            return Vec::new();
        }
        self.error = None;
        let a = self.attempt();
        match next {
            Next::Commit => {
                self.phase = Phase::Committing(a);
                vec![Effect::Commit(a, t, m)]
            }
            Next::Abort => {
                self.phase = Phase::Aborting(a);
                vec![Effect::Abort(a, t, m)]
            }
            Next::Ask(name) => {
                let text = prompt::build(&t, &m);
                self.agent = Agent::Starting { name, conflicts: m.open() };
                self.agent_said = None;
                self.looking = None;
                vec![Effect::StartAgent(t, text)]
            }
            Next::Rewrite(path) => {
                self.rewriting = Some((a, path.clone()));
                vec![Effect::Rewrite(a, t, m, path)]
            }
        }
    }

    /// Shows the next thing to look at, from conflict `from` on; what's shown stays when there's
    /// nothing left.
    fn show_next(&mut self, from: usize) {
        match self.merge.as_ref().and_then(|m| m.todo(from).into_iter().next()) {
            Some(Todo::Conflict(n)) => self.show(n),
            Some(Todo::Change(path)) => self.looking = Some(path),
            None => {}
        }
    }

    fn show(&mut self, n: usize) {
        self.current = n;
        self.looking = None;
    }

    /// The person has the conflict shown in front of them, and acts: it's seen.
    fn see(&mut self) {
        if let Some(r) = self.shown().and_then(|c| c.resolution.as_mut()) {
            r.seen = true;
        }
    }

    /// The merge isn't what's in the worktree any more.
    fn refused(&mut self, why: Refused) {
        match why {
            Refused::Gone(why) => self.phase = Phase::Over(why),
            Refused::Unseen(why) | Refused::Git(why) => self.error = Some(why),
        }
    }
}
