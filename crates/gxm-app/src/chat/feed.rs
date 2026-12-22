use std::collections::HashMap;

use gxm_core::harness::{Event, Prompt, Tail, Transcript, display};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    You,
    Instruction,
    Agent,
    Plan,
    Activity,
    Problem,
}

pub struct Entry {
    pub speaker: Speaker,
    pub text: String,
    pub checkpoint: Option<String>,
    pub output: Tail,
    pub expanded: bool,
}

impl Entry {
    fn new(speaker: Speaker, text: &str) -> Self {
        Self { speaker, text: display::clean(text), checkpoint: None, output: Tail::default(), expanded: false }
    }
}

#[derive(Default)]
pub struct Feed {
    pub entries: Vec<Entry>,
    streams: HashMap<String, usize>,
    tools: HashMap<String, usize>,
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
            for position in self.streams.values_mut().chain(self.tools.values_mut()).filter(|p| **p > index) {
                *position -= 1;
            }
        }
    }

    pub fn push(&mut self, speaker: Speaker, body: &str) {
        if !body.trim().is_empty() {
            self.entries.push(Entry::new(speaker, body));
        }
    }

    pub fn record(&mut self, event: &Event) {
        match event {
            Event::Delta { item, text } | Event::Message { item, text } => {
                let index = *self.streams.entry(item.clone()).or_insert_with(|| {
                    self.entries.push(Entry::new(Speaker::Agent, ""));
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
            Event::SteerRejected { text, reason } => {
                let text = display::clean(text);
                let body = format!("Not sent · {text}\n{}", display::clean(reason));
                if let Some(entry) =
                    self.entries.iter_mut().rev().find(|e| e.speaker == Speaker::Instruction && e.text == text)
                {
                    entry.speaker = Speaker::Problem;
                    entry.text = body;
                } else {
                    self.push(Speaker::Problem, &body);
                }
            }
            Event::Tool(tool) => {
                if !tool.id.is_empty() {
                    self.tools.insert(tool.id.clone(), self.entries.len());
                }
                self.push(Speaker::Activity, &event.line());
            }
            Event::ToolOutput { id, text } => {
                if let Some(entry) = self.tools.get(id).and_then(|&n| self.entries.get_mut(n)) {
                    entry.output = Tail::of(&format!("{}\n{text}", entry.output.text()));
                }
            }
            Event::ToolEnded(end) => {
                let speaker = if end.quiet() { Speaker::Activity } else { Speaker::Problem };
                let n = self.tools.remove(&end.tool.id).unwrap_or_else(|| {
                    self.entries.push(Entry::new(speaker, ""));
                    self.entries.len() - 1
                });
                let entry = &mut self.entries[n];
                entry.speaker = speaker;
                entry.text = display::clean(&end.headline());
                if !end.output.is_empty() {
                    entry.output = end.output.clone();
                }
            }
            Event::Thinking { text, .. } => self.push(Speaker::Activity, &format!("∴ {text}")),
            Event::Proposal(text) => self.push(Speaker::Plan, text),
            Event::Checkpoint(id) => self.checkpoint(id),
            Event::Started { .. } | Event::Ask(_) | Event::Resolved(_) | Event::Usage(_) => {}
            Event::TurnEnded(_) | Event::Ended(_) => {
                self.streams.clear();
                self.tools.clear();
            }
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
            self.tools.clear();
        }
    }

    pub fn reset_checkpoints(&mut self) {
        for e in &mut self.entries {
            e.checkpoint = None;
        }
    }
}
