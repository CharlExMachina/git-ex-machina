//! A single agent run in the merge's worktree. The conflict resolver owns the prompt and
//! waits for the process to exit before rereading files. Only approvals and questions
//! require input from the person.

mod answer;
mod session;
mod turn;

pub(crate) use answer::Response;
pub(crate) use session::AgentSession;
pub(crate) use turn::{Input, Phase};

use gxm_core::harness::{Ending, RuntimeMode};
use gxm_core::resolve::flow;
use gxm_core::resolve::{Event, Target};
use rune::{TextEdit, Tx};

use crate::resolve_window::{AgentAt, Note, ResolveWindow};

/// How often the window looks again for a usable agent while there's none: often while none is
/// installed (a look on the path), seldom while one is but can't be used (asking it starts it).
const RECHECK: f64 = 1.0;
const RECHECK_INSTALLED: f64 = 10.0;

/// The agent, and its run on the conflicts while there is one.
#[derive(Default)]
pub struct Solver {
    pub(crate) session: Option<AgentSession>,
    /// What the agent said as it finished: what it kept of each conflict, and why.
    pub summary: String,
    run: Option<Run>,
    /// When to look for an agent again, while there's none to use.
    recheck: Option<f64>,
    scratch: TextEdit,
}

/// From Ask until the agent's process has gone.
#[derive(Default)]
struct Run {
    /// What it's to be asked, once the look for it is done.
    prompt: Option<String>,
    /// The machine knows it's at work.
    started: bool,
    /// How its turn went, while its process is closing.
    ending: Option<Ending>,
    /// It's waiting for the person's answer.
    asking: bool,
}

impl Solver {
    /// The agent wants an answer before it goes on.
    pub fn asking(&self) -> bool {
        self.session.as_ref().is_some_and(|c| !c.flow.asks.is_empty())
    }

    /// Something runs off the UI thread. An agent at work isn't counted: it takes as long as it
    /// takes.
    pub fn busy(&self) -> bool {
        self.session.as_ref().is_some_and(AgentSession::busy)
    }
}

/// It may write the worktree's files. For anything else it has to ask, where its harness can
/// tell the two apart; otherwise it asks for everything.
fn mode(session: &AgentSession) -> RuntimeMode {
    let edits = RuntimeMode::AutoAcceptEdits;
    let has = session.harness().is_some_and(|h| h.driver().modes().contains(&edits));
    if has { edits } else { RuntimeMode::ApprovalRequired }
}

/// How its last turn ended, a failure with what to do about it.
fn ending(session: &AgentSession) -> Option<Ending> {
    match (&session.flow.last, &session.flow.error) {
        (Some(Ending::Failed(_)), Some(said)) => Some(Ending::Failed(said.clone().into())),
        (last, _) => last.clone(),
    }
}

impl ResolveWindow {
    pub(crate) fn edit_answer(&mut self, field: impl FnOnce(&mut AgentSession) -> &mut TextEdit) -> &mut TextEdit {
        self.solver.session.as_mut().map_or(&mut self.solver.scratch, field)
    }

    /// Looks for the agent to use in the merge's worktree: the one App settings › Agents has now,
    /// still installed and signed in.
    pub fn look_for_agent(&mut self) {
        let Some(dir) = self.flow.target.as_ref().map(|t| t.worktree.clone()) else { return };
        match &mut self.solver.session {
            Some(session) if session.dir == dir => session.refresh(),
            old => *old = Some(AgentSession::new(&self.env, dir, self.waker.clone())),
        }
        self.solver.recheck = None;
    }

    /// Asks the agent, as soon as it's known to be there to ask.
    pub(crate) fn ask_agent(&mut self, target: Target, prompt: String) {
        self.solver.summary.clear();
        self.solver.run = Some(Run { prompt: Some(prompt), ..Run::default() });
        self.link.notes.post(Note::Agent(Some(AgentAt { worktree: target.worktree, asking: false })));
    }

    /// Stops it: before it has started, at once; then the turn; then, asked again, its process.
    pub(crate) fn stop_agent(&mut self) {
        let unasked = self.solver.run.as_mut().and_then(|r| r.prompt.take()).is_some();
        if let Some(session) = self.solver.session.as_mut().filter(|_| !unasked) {
            let turn = matches!(session.flow.phase, Phase::Starting | Phase::Working);
            session.input(if turn { Input::Interrupt } else { Input::Close });
        }
    }

    /// Starts the agent the person asked, and no other: Settings may have changed since.
    fn start_agent(&mut self, prompt: String) -> Result<(), String> {
        let Some(session) = self.solver.session.as_mut() else {
            return Err("Check App settings › Agents.".to_owned());
        };
        let now = session.harness().map_or("no agent", |h| h.name());
        if let flow::Agent::Starting { name, .. } = &self.flow.agent
            && name != now
        {
            return Err(format!("App settings › Agents has {now} now. Ask again to use it."));
        }
        let name = self.flow.target.as_ref().map_or("the worktree", |t| t.worktree_name.as_str());
        session.start(prompt, mode(session), format!("Resolve the conflicts left in {name}."))?;
        Ok(())
    }

    /// Takes what the agent said since the last poll, and tells the machine. True when anything
    /// changed.
    pub(crate) fn hear_agent(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(session) = &mut self.solver.session else { return false };
        let changed = session.poll();
        let looking = session.discovering;
        let Some(run) = &mut self.solver.run else {
            self.look_again(now, tx);
            return changed;
        };
        let mut refused = None;
        if let Some(prompt) = run.prompt.take_if(|_| !looking) {
            refused = self.start_agent(prompt).err();
        }
        let (Some(session), Some(run)) = (&mut self.solver.session, &mut self.solver.run) else { return changed };
        if run.prompt.is_some() {
            return changed;
        }
        let mut heard = Vec::new();
        let f = &session.flow;
        let over = f.phase == Phase::Ready;
        // A run that never got going says why, unless the person stopped it.
        let failed = refused.or_else(|| f.error.clone().filter(|_| over && !run.started));
        let failed_to_start = failed.is_some();
        if let Some(why) = failed {
            heard.push(Event::AgentStarted(Err(why)));
        } else if !run.started && !matches!(f.phase, Phase::Starting | Phase::Closing) {
            run.started = true;
            heard.push(Event::AgentStarted(Ok(now)));
        }
        if changed && run.started {
            heard.extend(session.flow.latest().map(Event::AgentSaid));
        }
        let asking = !f.asks.is_empty();
        if asking != run.asking {
            run.asking = asking;
            let worktree = session.dir.clone();
            self.link.notes.post(Note::Agent(Some(AgentAt { worktree, asking })));
            if let Some(t) = self.flow.target.as_ref().filter(|_| asking && !self.shown) {
                let said = format!("The agent resolving #{}'s conflicts needs your answer", t.number);
                self.link.notes.post(Note::Asks(said));
            }
        }
        // Its turn is over, and nothing it left running can start another: its process goes too.
        if f.phase == Phase::Idle && !f.active() {
            // It never took the prompt, and its last word is why.
            let untaken = || Ending::Failed(session.flow.latest().unwrap_or_default().into());
            run.ending = Some(ending(session).unwrap_or_else(untaken));
            session.input(Input::Close);
        }
        if over {
            let ending = run.ending.take().or_else(|| ending(session)).unwrap_or(Ending::Stopped);
            self.solver.summary = session.flow.reply.trim().to_owned();
            session.reset();
            self.solver.run = None;
            self.link.notes.post(Note::Agent(None));
            if !failed_to_start {
                heard.push(Event::AgentEnded(ending));
            }
        }
        let told = !heard.is_empty();
        for event in heard {
            self.send(event, Some(tx));
        }
        // While it works, its "started 40s ago" moves on.
        if matches!(self.flow.agent, flow::Agent::Working { .. }) {
            tx.wake_at(now.floor() + 1.0);
        }
        changed || told
    }

    /// While there's no agent to use, looks again now and then, so one installed or signed in
    /// meanwhile, in a terminal say, shows up by itself.
    fn look_again(&mut self, now: f64, tx: &mut Tx) {
        let Some(session) = self.solver.session.as_mut().filter(|_| self.shown) else { return };
        if session.discovering {
            return;
        }
        if session.ready() {
            self.solver.recheck = None;
            return;
        }
        let installed = session.agents.as_ref().is_some_and(|a| a.statuses.iter().any(|s| s.installed()));
        let at = *self.solver.recheck.get_or_insert(now + if installed { RECHECK_INSTALLED } else { RECHECK });
        if now >= at {
            self.solver.recheck = None;
            session.refresh();
        } else {
            tx.wake_at(at);
        }
    }
}
