use crate::harness::{Catalog, Event, Step, StepStatus, session::Said};
use serde_json::{Value, json};

/// Collaboration settings override the thread, even on ordinary turns. Carry the
/// configured effort forward unless a different model cannot use it.
pub(super) fn configure(
    params: &mut Value,
    planning: bool,
    model: Option<&str>,
    catalog: Option<&Catalog>,
    explicit: Option<&str>,
    inherited: Option<&str>,
) {
    let selected = catalog.and_then(|c| c.models.iter().find(|m| Some(m.id.as_str()) == model));
    let effort =
        explicit.or_else(|| inherited.filter(|level| selected.is_none_or(|m| m.efforts.iter().any(|e| e == level))));
    if let Some(level) = effort {
        params["effort"] = json!(level);
    }
    if let Some(model) = model {
        params["model"] = json!(model);
        let mut settings = json!({"model":model});
        if let Some(level) = effort {
            settings["reasoning_effort"] = json!(level);
        }
        params["collaborationMode"] = json!({"mode":if planning {"plan"} else {"default"},"settings":settings});
    }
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
