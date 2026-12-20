use std::collections::BTreeMap;

use gxm_core::harness::{Answer, Ask, Request};
use rune::TextEdit;

pub struct Response {
    pub ask: Ask,
    pub fields: Vec<Field>,
    pub sending: bool,
    pub confirm_always: bool,
    pub reason: TextEdit,
}

#[derive(Default)]
pub struct Field {
    pub chosen: Vec<String>,
    pub text: TextEdit,
}

impl Response {
    pub fn new(ask: Ask) -> Self {
        let count = match &ask.request {
            Request::Questions(qs) => qs.len(),
            Request::Approval { .. } => 0,
        };
        Self {
            ask,
            fields: (0..count).map(|_| Field::default()).collect(),
            sending: false,
            confirm_always: false,
            reason: TextEdit::default(),
        }
    }

    pub fn choose(&mut self, index: usize, value: &str) {
        let Request::Questions(questions) = &self.ask.request else { return };
        let Some(q) = questions.get(index) else { return };
        let Some(field) = self.fields.get_mut(index) else { return };
        if field.chosen.iter().any(|v| v == value) {
            field.chosen.retain(|v| v != value);
        } else {
            if !q.multiple {
                field.chosen.clear();
                field.text = TextEdit::default();
            }
            field.chosen.push(value.to_owned());
        }
    }

    pub fn submit(&self) -> Option<Answer> {
        let Request::Questions(questions) = &self.ask.request else { return None };
        let mut values = BTreeMap::new();
        for (q, field) in questions.iter().zip(&self.fields) {
            let mut selected = field.chosen.clone();
            if q.free_text && !field.text.text.trim().is_empty() {
                if !q.multiple {
                    selected.clear();
                }
                selected.push(field.text.text.clone());
            }
            if !selected.is_empty() {
                values.insert(q.id.clone(), selected);
            }
        }
        let answer = Answer::Submit(values);
        self.ask.accepts(&answer).then_some(answer)
    }
}
