use std::collections::BTreeMap;
use std::path::PathBuf;

use gxm_core::harness::Capability;
use rune::{Key, KeyEvent, TextEdit, Tx, Waker};

use super::{Chat, Input, Panel, Phase};
use crate::state::App;

#[derive(Default)]
pub struct Desk {
    pub current: Option<PathBuf>,
    chats: BTreeMap<PathBuf, Chat>,
    waker: Option<Waker>,
}

impl Desk {
    pub fn set_waker(&mut self, waker: Waker) {
        for chat in self.chats.values_mut() {
            chat.jobs.set_waker(&waker);
            chat.waker = Some(waker.clone());
        }
        self.waker = Some(waker);
    }

    pub fn active(&self) -> Option<&Chat> {
        self.chats.get(self.current.as_ref()?)
    }

    pub fn active_mut(&mut self) -> Option<&mut Chat> {
        self.chats.get_mut(self.current.as_ref()?)
    }

    pub fn running(&self) -> impl Iterator<Item = &Chat> {
        self.chats.values().filter(|chat| chat.flow.active())
    }

    pub fn busy(&self) -> bool {
        self.chats.values().any(|chat| chat.after.is_some() || chat.jobs.busy())
    }

    #[cfg(test)]
    pub fn owns(&self, dir: &std::path::Path) -> bool {
        self.chats.get(dir).is_some_and(|c| c.flow.active())
    }
}

impl Chat {
    fn release_if_idle(&mut self) {
        if self.flow.phase == Phase::Idle && !self.flow.active() && self.supports(Capability::Resume) {
            self.input(Input::Close);
        }
    }
}

pub trait Host: 'static {
    fn chat(&mut self) -> Option<&mut Chat>;
    fn edit(&mut self, field: impl FnOnce(&mut Chat) -> &mut TextEdit) -> &mut TextEdit;

    fn act(&mut self, f: impl FnOnce(&mut Chat)) {
        if let Some(chat) = self.chat() {
            f(chat);
        }
    }
}

impl Host for App {
    fn chat(&mut self) -> Option<&mut Chat> {
        self.chats.active_mut()
    }
    fn edit(&mut self, field: impl FnOnce(&mut Chat) -> &mut TextEdit) -> &mut TextEdit {
        self.chats.active_mut().map_or(&mut self.scratch, field)
    }
}

impl App {
    /// The physical folder of the checkout git acts in, where Agent chat works too.
    fn chat_dir(&self) -> Option<PathBuf> {
        self.checkout.clone().or_else(|| self.repo().map(|r| r.summary.worktree.clone()))
    }

    pub fn open_chat(&mut self) {
        if let Some(dir) = self.chat_dir() {
            self.chat_in(dir);
        }
    }

    pub fn chat_in(&mut self, dir: PathBuf) {
        self.add_menu = false;
        self.chats.current = Some(dir.clone());
        if let Some(chat) = self.chats.chats.get_mut(&dir) {
            if chat.flow.phase == Phase::Draft {
                chat.refresh();
            }
        } else {
            let chat = Chat::new(&self.env, dir.clone(), self.chats.waker.clone());
            self.chats.chats.insert(dir, chat);
        }
        self.hold_chats();
    }

    /// Holds the chat whose worktree the resolve window's agent has, until it's done there.
    pub(crate) fn hold_chats(&mut self) {
        let taken = self.agent_at.as_ref().map(|a| &a.worktree);
        for (dir, chat) in &mut self.chats.chats {
            chat.held = taken == Some(dir);
        }
    }

    pub fn back_from_chat(&mut self) {
        if let Some(chat) = self.chats.active_mut() {
            chat.panel = Panel::None;
            chat.release_if_idle();
        }
        self.chats.current = None;
    }

    pub fn chat_key(&mut self, key: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(chat) = self.chats.active_mut() else { return false };
        if key.key == Key::Escape {
            if chat.panel != Panel::None {
                chat.panel = Panel::None;
            } else {
                self.back_from_chat();
            }
            return true;
        }
        if key.key == Key::Enter && key.mods.cmd && chat.panel == Panel::None && chat.flow.can_send() {
            chat.input(Input::Send);
            tx.scroll_to_bottom("agent-transcript");
            return true;
        }
        false
    }

    pub fn land_chats(&mut self, tx: &mut Tx) -> bool {
        let mut changed = false;
        let mut reread = false;
        let mut finished = false;
        let selected = self.chat_dir();
        for (dir, chat) in &mut self.chats.chats {
            let was_busy = chat.flow.active();
            let waiting = chat.flow.asks.is_empty();
            if !chat.poll() {
                continue;
            }
            changed = true;
            if was_busy && !chat.flow.active() {
                finished = true;
                reread |= selected.as_ref() == Some(dir);
            }
            if self.chats.current.as_ref() != Some(dir) {
                if waiting && !chat.flow.asks.is_empty() {
                    self.toasts.show(&format!("Agent needs your answer in {}", self.env.tilde(dir)), tx);
                }
                chat.release_if_idle();
            }
        }
        if reread {
            self.reload_repo();
        }
        // An agent may have changed any checkout in the work list, whichever one is shown.
        if finished {
            self.read_work();
        }
        changed
    }
}

pub(crate) fn shutdown(app: &mut App, _: &mut Tx) {
    app.settings_jobs.probes.cancel();
    app.chats.chats.clear();
    app.chats.current = None;
}
