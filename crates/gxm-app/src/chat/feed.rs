use std::collections::HashMap;

use gxm_core::harness::{Event, Prompt, Transcript, display};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    You,
    Agent,
    Plan,
    Activity,
    Problem,
}

pub struct Entry {
    pub speaker: Speaker,
    pub text: String,
    pub checkpoint: Option<String>,
}

#[derive(Default)]
pub struct Feed {
    pub entries: Vec<Entry>,
    streams: HashMap<String, usize>,
}

impl Feed {
    pub fn restore(&mut self, transcript: Transcript) {
        *self = Self::default();
        for turn in transcript.turns {
            self.push(Speaker::You, &turn.prompt);
            self.push(Speaker::Agent, &turn.reply);
            if let Some(id) = turn.checkpoint {
                self.checkpoint(&id);
            }
        }
    }

    pub fn prompt(&mut self, prompt: &Prompt) {
        let mut text = prompt.text.clone();
        for image in &prompt.images {
            text.push_str("\n+ ");
            text.push_str(&image.file_name().unwrap_or_default().to_string_lossy());
        }
        self.push(Speaker::You, &text);
    }

    pub fn retract(&mut self, index: usize) {
        if self.entries.get(index).is_some_and(|e| e.speaker == Speaker::You) {
            self.entries.remove(index);
            for position in self.streams.values_mut().filter(|position| **position > index) {
                *position -= 1;
            }
        }
    }

    pub fn push(&mut self, speaker: Speaker, body: &str) {
        if !body.trim().is_empty() {
            self.entries.push(Entry { speaker, text: display::clean(body), checkpoint: None });
        }
    }

    pub fn record(&mut self, event: &Event) {
        match event {
            Event::Delta { item, text } | Event::Message { item, text } => {
                let index = *self.streams.entry(item.clone()).or_insert_with(|| {
                    self.entries.push(Entry { speaker: Speaker::Agent, text: String::new(), checkpoint: None });
                    self.entries.len() - 1
                });
                if let Some(entry) = self.entries.get_mut(index) {
                    if matches!(event, Event::Delta { .. }) {
                        entry.text.push_str(&display::clean(text));
                    } else {
                        entry.text = display::clean(text);
                        self.streams.remove(item);
                    }
                }
            }
            Event::Text(text) => self.push(Speaker::Agent, text),
            Event::Proposal(text) => self.push(Speaker::Plan, text),
            Event::Checkpoint(id) => self.checkpoint(id),
            Event::Started { .. } | Event::Ask(_) | Event::Resolved(_) | Event::Usage(_) => {}
            Event::TurnEnded(_) | Event::Ended(_) => self.streams.clear(),
            Event::Warning(_) | Event::ReportFailed(_) | Event::PromptRejected(_) | Event::SettingRejected(_) => {
                self.push(Speaker::Problem, &event.line());
            }
            _ => self.push(Speaker::Activity, &event.line()),
        }
    }

    fn checkpoint(&mut self, id: &str) {
        if let Some(entry) = self.entries.last_mut() {
            entry.checkpoint = Some(id.to_owned());
        }
    }

    pub fn through(&mut self, id: &str) {
        if let Some(i) = self.entries.iter().position(|entry| entry.checkpoint.as_deref() == Some(id)) {
            self.entries.truncate(i + 1);
            self.streams.clear();
        }
    }

    pub fn reset_checkpoints(&mut self) {
        for e in &mut self.entries {
            e.checkpoint = None;
        }
    }
}
