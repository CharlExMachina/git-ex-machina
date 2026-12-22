//! The agent's requests at the terminal, and which one a typed line answers. A request can close
//! while someone types its answer, and that line must not answer the next one or reach the agent.

use gxm_core::harness::{Answer, Ask, AskId, Capability, Command, Event};

use super::super::ask::{Asking, Taken};
use super::command::Typed;
use super::{Out, Talk};

impl Talk {
    /// The request a line typed now would answer.
    pub fn asked(&self) -> Option<AskId> {
        self.asks.front().filter(|_| self.interactive).map(Asking::id)
    }

    /// Whether what's typed for it must stay off the screen.
    pub fn hidden(&self) -> bool {
        self.interactive && self.asks.front().is_some_and(Asking::hidden)
    }

    pub(super) fn ask(&mut self, ask: Ask) {
        let asking = Asking::new(ask, self.supports(Capability::DenyReason));
        if !self.interactive {
            let (text, answer) = asking.unattended(self.agent.name());
            self.say(&text);
            self.acts.push(Out::Send(Command::Answer(asking.id(), answer)));
            return;
        }
        self.asks.push_back(asking);
        if self.asks.len() == 1 {
            self.show_ask();
        } else {
            self.say("  (another request is waiting for you)");
        }
    }

    fn show_ask(&mut self) {
        if let Some(text) = self.asks.front().map(|a| a.show(self.agent.name())) {
            self.say(&text);
        }
    }

    /// Settled without this terminal: answered elsewhere, or the turn moved on.
    pub(super) fn resolved(&mut self, id: AskId) {
        let Some(at) = self.asks.iter().position(|a| a.id() == id) else { return };
        let closed = self.asks.remove(at);
        if at == 0 {
            self.closed_ask = closed;
            self.say("  closed without your answer");
            self.show_ask();
        }
    }

    pub(super) fn answer(&mut self, answer: Answer) {
        let Some(asking) = self.asks.pop_front() else { return };
        self.say(asking.said(&answer));
        self.acts.push(Out::Send(Command::Answer(asking.id(), answer)));
        self.show_ask();
    }

    /// Whether a line was meant for the request that closed under it. It's never shown again:
    /// it can be a private answer.
    pub(super) fn meant_for_closed(&mut self, text: &str) -> bool {
        let Some(closed) = self.closed_ask.take() else { return false };
        match Typed::read(text) {
            Some(Typed::Cancel) => true,
            Some(_) => false,
            None => !self.asks.is_empty() || closed.could_mean(text),
        }
    }

    pub(super) fn stale(&mut self) {
        self.closed_ask = None;
        self.say("  That request closed before your answer, so nothing was sent.");
        self.show_ask();
    }

    /// Takes a line as the answer to the request on screen, if there is one.
    pub(super) fn take(&mut self, text: &str) -> bool {
        let Some(asking) = self.asks.front_mut() else { return false };
        match asking.take(text) {
            Taken::Again(why) => self.say(&format!("  {why}")),
            Taken::Next(question) => self.say(&question),
            Taken::Answer(answer) => self.answer(answer),
        }
        true
    }

    /// The agent wouldn't take the prompt. If it had just begun a turn of its own, the prompt
    /// waits for that turn like any other message.
    pub(super) fn prompt_rejected(&mut self, e: &Event) {
        let sent = self.sent.take();
        if std::mem::take(&mut self.overtaken)
            && let Some(prompt) = sent
        {
            self.queue.push_front(super::Queued::Prompt(prompt));
            self.phase = super::Phase::Working;
            self.say("  queued until this turn ends: the agent had started one of its own");
            return;
        }
        if !self.interactive {
            return self.over(&e.line(), false);
        }
        self.say(&e.line());
        if self.phase == super::Phase::Sent {
            self.phase = super::Phase::Idle;
            self.next();
        }
    }
}
