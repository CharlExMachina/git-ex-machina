//! The resolve window's agent: the app's own agent chat ([`Chat`]), embedded for one turn at a
//! time. The chat checks the agent, starts it, shows what it asks for and stops it, here as in
//! Agent chat. The machine ([`flow`]) hears that it started, what it's doing and, once its
//! process has gone, how it ended: only then are the files read again.

use gxm_core::harness::{Ending, RuntimeMode};
use gxm_core::resolve::flow;
use gxm_core::resolve::{Event, Target};
use rune::{TextEdit, Tx};

use crate::chat::{Change, Chat, Host, Input, Phase, Speaker};
use crate::resolve_window::{AgentAt, Note, ResolveWindow};

/// How often the window looks again for a usable agent while there's none: often while none is
/// installed (a look on the path), seldom while one is but can't be used (asking it starts it).
const RECHECK: f64 = 1.0;
const RECHECK_INSTALLED: f64 = 10.0;

/// The agent, and its run on the conflicts while there is one.
#[derive(Default)]
pub struct Solver {
    /// The chat in the merge's worktree.
    pub chat: Option<Chat>,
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
    pub fn asking(&self) -> Option<&Chat> {
        self.chat.as_ref().filter(|c| !c.flow.asks.is_empty())
    }

    /// Something runs off the UI thread. An agent at work isn't counted: it takes as long as it
    /// takes.
    pub fn busy(&self) -> bool {
        self.chat.as_ref().is_some_and(|c| c.jobs.busy())
    }
}

/// It may write the worktree's files. For anything else it has to ask, where its harness can
/// tell the two apart; otherwise it asks for everything.
fn mode(chat: &Chat) -> RuntimeMode {
    let edits = RuntimeMode::AutoAcceptEdits;
    let has = chat.harness().is_some_and(|h| h.driver().modes().contains(&edits));
    if has { edits } else { RuntimeMode::ApprovalRequired }
}

/// The last thing the agent said or did, as one line.
fn latest(chat: &Chat) -> Option<String> {
    let entry = chat.flow.feed.entries.last().filter(|e| e.speaker != Speaker::You)?;
    entry.text.lines().rfind(|l| !l.trim().is_empty()).map(str::to_owned)
}

/// How its last turn ended, a failure with what to do about it.
fn ending(chat: &Chat) -> Option<Ending> {
    match (&chat.flow.last, &chat.flow.error) {
        (Some(Ending::Failed(_)), Some(said)) => Some(Ending::Failed(said.clone().into())),
        (last, _) => last.clone(),
    }
}

impl Host for ResolveWindow {
    fn chat(&mut self) -> Option<&mut Chat> {
        self.solver.chat.as_mut()
    }

    fn edit(&mut self, field: impl FnOnce(&mut Chat) -> &mut TextEdit) -> &mut TextEdit {
        self.solver.chat.as_mut().map_or(&mut self.solver.scratch, field)
    }
}

impl ResolveWindow {
    /// Looks for the agent to use in the merge's worktree: the one Settings › Agents has now,
    /// still installed and signed in.
    pub fn look_for_agent(&mut self) {
        let Some(dir) = self.flow.target.as_ref().map(|t| t.worktree.clone()) else { return };
        match &mut self.solver.chat {
            Some(chat) if chat.dir == dir => chat.refresh(),
            old => *old = Some(Chat::following_settings(&self.env, dir, self.waker.clone())),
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
        if let Some(chat) = self.solver.chat.as_mut().filter(|_| !unasked) {
            let turn = matches!(chat.flow.phase, Phase::Starting | Phase::Working);
            chat.input(if turn { Input::Interrupt } else { Input::Close });
        }
    }

    /// Starts the agent the person asked, and no other: Settings may have changed since.
    fn start_agent(&mut self, prompt: String) -> Result<(), String> {
        let Some(chat) = self.solver.chat.as_mut() else { return Err("Check Settings › Agents.".to_owned()) };
        let now = chat.harness().map_or("no agent", |h| h.name());
        if let flow::Agent::Starting { name, .. } = &self.flow.agent
            && name != now
        {
            return Err(format!("Settings › Agents has {now} now. Ask again to use it."));
        }
        chat.flow.mode = mode(chat);
        chat.flow.prompt = TextEdit::new(prompt);
        chat.input(Input::Send);
        if chat.flow.phase != Phase::Starting {
            return Err(chat.problem().unwrap_or("Check Settings › Agents.").to_owned());
        }
        // The prompt spells out every conflict, which the person has in front of them: beside a
        // request it's told in one line.
        if let (Some(asked), Some(t)) = (chat.flow.feed.entries.last_mut(), &self.flow.target) {
            asked.text = format!("Resolve the conflicts left in {}.", t.worktree_name);
        }
        Ok(())
    }

    /// Takes what the agent said since the last poll, and tells the machine. True when anything
    /// changed.
    pub(crate) fn hear_agent(&mut self, now: f64, tx: &mut Tx) -> bool {
        let Some(chat) = &mut self.solver.chat else { return false };
        let changed = chat.poll();
        let looking = chat.jobs.opening();
        let Some(run) = &mut self.solver.run else {
            self.look_again(now, tx);
            return changed;
        };
        let mut refused = None;
        if let Some(prompt) = run.prompt.take_if(|_| !looking) {
            refused = self.start_agent(prompt).err();
        }
        let (Some(chat), Some(run)) = (&mut self.solver.chat, &mut self.solver.run) else { return changed };
        if run.prompt.is_some() {
            return changed;
        }
        let mut heard = Vec::new();
        let f = &chat.flow;
        let over = f.phase == Phase::Draft;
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
            heard.extend(latest(chat).map(Event::AgentSaid));
        }
        let asking = !f.asks.is_empty();
        if asking != run.asking {
            run.asking = asking;
            let worktree = chat.dir.clone();
            self.link.notes.post(Note::Agent(Some(AgentAt { worktree, asking })));
            if let Some(t) = self.flow.target.as_ref().filter(|_| asking && !self.shown) {
                let said = format!("The agent resolving #{}'s conflicts needs your answer", t.number);
                self.link.notes.post(Note::Asks(said));
            }
        }
        // Its turn is over, and nothing it left running can start another: its process goes too.
        if f.phase == Phase::Idle && !f.active() {
            // It never took the prompt, and its last word is why.
            let untaken = || Ending::Failed(latest(chat).unwrap_or_default().into());
            run.ending = Some(ending(chat).unwrap_or_else(untaken));
            chat.input(Input::Close);
        }
        if over {
            let ending = run.ending.take().or_else(|| ending(chat)).unwrap_or(Ending::Stopped);
            let said = chat.flow.feed.entries.iter().rfind(|e| e.speaker == Speaker::Agent);
            self.solver.summary = said.map(|e| e.text.trim().to_owned()).unwrap_or_default();
            // The next run starts afresh, with whichever agent is the one to use by then.
            chat.change(Change::New);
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
        let Some(chat) = self.solver.chat.as_mut().filter(|_| self.shown) else { return };
        if chat.jobs.opening() {
            return;
        }
        if chat.ready() {
            self.solver.recheck = None;
            return;
        }
        let installed = chat.agents.as_ref().is_some_and(|a| a.statuses.iter().any(|s| s.installed()));
        let at = *self.solver.recheck.get_or_insert(now + if installed { RECHECK_INSTALLED } else { RECHECK });
        if now >= at {
            self.solver.recheck = None;
            chat.refresh();
        } else {
            tx.wake_at(at);
        }
    }
}
