use crate::harness::{Event, Step, StepStatus, session::Said};
use serde_json::{Value, json};

pub(super) fn mode(on: bool, model: &str, effort: Option<&str>) -> Value {
    let mut settings = json!({"model":model});
    if let Some(effort) = effort {
        settings["reasoning_effort"] = json!(effort);
    }
    json!({"mode":if on {"plan"} else {"default"},"settings":settings})
}

pub(super) fn steps(items: &Value) -> Vec<Said> {
    let steps: Vec<_> = items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let status = match item["status"].as_str()? {
                "completed" => StepStatus::Completed,
                "inProgress" => StepStatus::Active,
                "pending" => StepStatus::Pending,
                _ => return None,
            };
            Some(Step { text: item["step"].as_str()?.to_owned(), status })
        })
        .collect();
    if steps.is_empty() { Vec::new() } else { vec![Said::Event(Event::Plan(steps))] }
}
