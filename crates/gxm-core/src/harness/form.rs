//! The two native transports use the same MCP form schema. Labels are for people,
//! values and types belong to the server.

use super::{Choice, Question};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
pub(super) struct Form(Vec<Field>);

impl Form {
    pub fn read(schema: &Value) -> Result<Self, String> {
        let props = schema["properties"].as_object().ok_or("a form without fields")?;
        let mut required = HashSet::new();
        if let Some(keys) = schema.get("required") {
            for key in keys.as_array().ok_or("invalid required fields")? {
                let name = key.as_str().filter(|name| props.contains_key(*name)).ok_or("missing required field")?;
                required.insert(name);
            }
        }
        props
            .iter()
            .map(|(key, s)| Field::read(key, s, required.contains(key.as_str())))
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn questions(&self, heading: &str) -> Vec<Question> {
        self.0.iter().enumerate().map(|(i, f)| f.question((i == 0).then_some(heading))).collect()
    }

    pub fn content(&self, values: &BTreeMap<String, Vec<String>>) -> Result<Value, String> {
        let mut content = serde_json::Map::new();
        for f in &self.0 {
            match values.get(&f.key) {
                Some(items) => {
                    content.insert(f.key.clone(), f.value(items)?);
                }
                None if f.required => return Err(format!("{} needs an answer.", f.label)),
                None => {}
            }
        }
        Ok(Value::Object(content))
    }
}

/// One field of an MCP form.
struct Field {
    key: String,
    label: String,
    kind: FieldKind,
    required: bool,
    secret: bool,
}

enum FieldKind {
    Text,
    Number {
        integer: bool,
    },
    Flag,
    /// Values by the label a person reads for each.
    Pick {
        choices: Vec<(String, String)>,
        many: bool,
    },
}

const YES: &str = "Yes";
const NO: &str = "No";

impl Field {
    fn read(key: &str, s: &Value, required: bool) -> Result<Field, String> {
        let label = s["title"].as_str().or(s["description"].as_str()).unwrap_or(key).to_owned();
        let kind = match s["type"].as_str() {
            Some("boolean") => FieldKind::Flag,
            Some("number") => FieldKind::Number { integer: false },
            Some("integer") => FieldKind::Number { integer: true },
            Some("string") => choices(s).map_or(FieldKind::Text, |choices| FieldKind::Pick { choices, many: false }),
            Some("array") => {
                let choices = choices(&s["items"]).ok_or_else(|| format!("a list field, {key}, with no choices"))?;
                FieldKind::Pick { choices, many: true }
            }
            _ => return Err(format!("a field, {key}, of a kind it doesn't know")),
        };
        Ok(Field {
            key: key.to_owned(),
            label,
            kind,
            required,
            secret: s["format"] == "password" || s["writeOnly"] == true,
        })
    }

    fn question(&self, head: Option<&str>) -> Question {
        let prompt = head.map_or_else(|| self.label.clone(), |h| format!("{h}\n{}", self.label));
        let (labels, multiple, free_text) = match &self.kind {
            FieldKind::Text | FieldKind::Number { .. } => (Vec::new(), false, true),
            FieldKind::Flag => (vec![YES, NO], false, false),
            FieldKind::Pick { choices, many } => (choices.iter().map(|(l, _)| l.as_str()).collect(), *many, false),
        };
        let options = labels.into_iter().map(|l| Choice { label: l.to_owned(), description: String::new() }).collect();
        Question {
            id: self.key.clone(),
            prompt,
            options,
            multiple,
            free_text,
            required: self.required,
            secret: self.secret,
        }
    }

    /// The answer as the value the server's schema asks for.
    fn value(&self, items: &[String]) -> Result<Value, String> {
        let first = items.first().map(|i| i.trim()).ok_or_else(|| format!("{} needs an answer", self.label))?;
        match &self.kind {
            FieldKind::Text => Ok(json!(first)),
            FieldKind::Number { integer: true } => {
                first.parse::<i64>().map(Value::from).map_err(|_| self.needs("a whole number"))
            }
            FieldKind::Number { integer: false } => {
                let n = first.parse::<f64>().ok().and_then(serde_json::Number::from_f64);
                n.map(Value::Number).ok_or_else(|| self.needs("a number"))
            }
            FieldKind::Flag => match first {
                YES => Ok(Value::Bool(true)),
                NO => Ok(Value::Bool(false)),
                _ => Err(self.needs("Yes or No")),
            },
            FieldKind::Pick { choices, many } => {
                let value = |item: &String| choices.iter().find(|(l, _)| l == item).map(|(_, v)| json!(v));
                let values = items
                    .iter()
                    .map(value)
                    .collect::<Option<Vec<Value>>>()
                    .ok_or_else(|| self.needs("one of its choices"))?;
                Ok(if *many { Value::Array(values) } else { values.into_iter().next().unwrap_or_default() })
            }
        }
    }

    fn needs(&self, what: &str) -> String {
        format!("{} needs {what}.", self.label)
    }
}

/// An enum's values with the label a person reads for each: `oneOf`/`anyOf` titles,
/// `enumNames`, or the values themselves. None when there are none.
fn choices(s: &Value) -> Option<Vec<(String, String)>> {
    let pairs: Vec<(String, String)> = match s["oneOf"].as_array().or(s["anyOf"].as_array()) {
        Some(options) => options
            .iter()
            .filter_map(|o| {
                let v = o["const"].as_str()?;
                Some((o["title"].as_str().unwrap_or(v).to_owned(), v.to_owned()))
            })
            .collect(),
        None => {
            let names = s["enumNames"].as_array();
            let values = s["enum"].as_array()?.iter().enumerate();
            values
                .filter_map(|(i, v)| {
                    let v = v.as_str()?;
                    let name = names.and_then(|n| n.get(i)).and_then(Value::as_str).unwrap_or(v);
                    Some((name.to_owned(), v.to_owned()))
                })
                .collect()
        }
    };
    // A label must name one value, or an answer can't be read back.
    let labels: HashSet<&String> = pairs.iter().map(|(l, _)| l).collect();
    let pairs =
        if labels.len() == pairs.len() { pairs } else { pairs.into_iter().map(|(_, v)| (v.clone(), v)).collect() };
    (!pairs.is_empty()).then_some(pairs)
}
