use super::{Talk, argument};
use gxm_core::harness::Transcript;

impl Talk {
    pub(in crate::agents) fn restore(&mut self, past: Transcript) {
        self.previous = Some(past.id);
        self.checkpoints = past.turns.into_iter().filter_map(|turn| turn.checkpoint).collect();
    }

    pub(super) fn restore_points(&mut self, session: &str) {
        if self.previous.take().as_deref() != Some(session) {
            self.checkpoints.clear();
        }
    }

    pub(super) fn show_checkpoints(&mut self) {
        if self.checkpoints.is_empty() {
            self.say("  No completed turns in this chat yet.");
        } else if let Some(session) = self.session.clone().or_else(|| self.previous.clone()) {
            for i in 0..self.checkpoints.len() {
                self.say(&format!(
                    "  {}. --fork {} --through {}",
                    i + 1,
                    argument(&session),
                    argument(&self.checkpoints[i])
                ));
            }
            self.say("  A fork copies the conversation. Files stay as they are.");
        }
    }
}
