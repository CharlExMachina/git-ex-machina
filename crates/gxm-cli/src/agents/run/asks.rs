//! The agent's requests at the terminal, and which one a typed line answers. A request can close
//! while someone types its answer, and that line must not answer the next one or reach the agent.

use gxm_core::harness::{Answer, Ask, AskId, Capability};

use super::super::ask::{Asking, Taken};
use super::{Out, Run};

impl Run {
    /// The request a line typed now would answer.
    pub fn asked(&self) -> Option<AskId> {
        self.asks.front().filter(|_| self.interactive).map(Asking::id)
    }

    /// Whether what's typed for it must stay off the screen.
    pub fn hidden(&self) -> bool {
        self.interactive && self.asks.front().is_some_and(Asking::hidden)
    }

    pub(super) fn ask(&mut self, ask: Ask) {
        let asking = Asking::new(ask, self.agent.driver().capabilities().supports(Capability::DenyReason));
        if !self.interactive {
            let (text, answer) = asking.unattended(self.agent.name());
            self.say(&text);
            self.acts.push(Out::Answer(asking.id(), answer));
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
        self.asks.remove(at);
        if at == 0 {
            self.closed_ask = true;
            self.say("  closed without your answer");
            self.show_ask();
        }
    }

    fn answer(&mut self, answer: Answer) {
        let Some(asking) = self.asks.pop_front() else { return };
        self.say(asking.said(&answer));
        self.acts.push(Out::Answer(asking.id(), answer));
        self.show_ask();
    }

    /// A line can race a request closing or a new one appearing. Discard it in
    /// either case, even if it looks like a valid answer to the current request.
    pub(super) fn line(&mut self, text: &str, stale: bool) {
        if !self.interactive {
            return;
        }
        self.screen.typed();
        self.marked = false;
        if std::mem::take(&mut self.closed_ask) || stale {
            self.say("  That request closed before your answer, so nothing was sent.");
            return self.show_ask();
        }
        let Some(asking) = self.asks.front_mut() else {
            if !text.trim().is_empty() {
                self.say("  This run takes one prompt. Ctrl-C stops it.");
            }
            return;
        };
        if text == "/cancel" || (!asking.hidden() && text.trim() == "/cancel") {
            let answer = asking.dismiss();
            return self.answer(answer);
        }
        match asking.take(text) {
            Taken::Again(why) => self.say(&format!("  {why}")),
            Taken::Next(question) => self.say(&question),
            Taken::Answer(answer) => self.answer(answer),
        }
    }
}
