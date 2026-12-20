use std::collections::HashMap;

use serde_json::{Value, json};

use super::super::session::Said;
use super::super::{Answer, ApprovalKind, Ask, AskId, Choice, Event, Question, Request};

#[derive(Default)]
pub(super) struct Controls(HashMap<AskId, Pending>);

struct Pending {
    native: String,
    reply: Reply,
}

enum Reply {
    Tool { input: Value, rule: Option<Value> },
    Questions(Value),
    Elicitation(Value),
}

impl Controls {
    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn receive(&mut self, frame: &Value) -> Vec<Said> {
        let id = &frame["request_id"];
        let Some(native) = id.as_str().filter(|s| !s.is_empty()) else {
            return vec![error(id, "Missing request id")];
        };
        if self.0.values().any(|p| p.native == native) {
            return Vec::new();
        }
        let req = &frame["request"];
        let parsed = match req["subtype"].as_str() {
            Some("can_use_tool") => tool(req),
            Some("elicitation") => elicitation(req),
            _ => None,
        };
        let Some((request, reply)) = parsed else {
            return vec![
                error(id, "Unsupported Claude Code request"),
                Said::Event(Event::Warning(
                    "Claude Code asked for an unsupported interaction. The request was declined.".into(),
                )),
            ];
        };
        let id = AskId::fresh();
        self.0.insert(id, Pending { native: native.to_owned(), reply });
        vec![Said::Event(Event::Ask(Ask { id, request }))]
    }

    pub fn cancel(&mut self, frame: &Value) -> Vec<Said> {
        let Some(id) = self.0.iter().find(|(_, p)| frame["request_id"] == p.native).map(|(id, _)| *id) else {
            return Vec::new();
        };
        self.0.remove(&id);
        vec![Said::Event(Event::Resolved(id))]
    }

    pub fn answer(&mut self, id: AskId, answer: Answer) -> Vec<Said> {
        let Some(pending) = self.0.remove(&id) else { return Vec::new() };
        let response = match (pending.reply, answer) {
            (Reply::Tool { input, .. }, Answer::Allow) => json!({"behavior":"allow","updatedInput":input}),
            (Reply::Tool { input, rule: Some(rule) }, Answer::AllowSession) => {
                json!({"behavior":"allow","updatedInput":input,"updatedPermissions":[rule]})
            }
            (Reply::Questions(mut input), Answer::Submit(answers)) => {
                input["answers"] =
                    Value::Object(answers.into_iter().map(|(k, v)| (k, Value::String(v.join(", ")))).collect());
                json!({"behavior":"allow","updatedInput":input})
            }
            (Reply::Elicitation(schema), Answer::Submit(values)) => {
                let mut content = serde_json::Map::new();
                for (name, answers) in values {
                    let prop = &schema["properties"][&name];
                    let Some(value) = form_value(prop, &answers) else {
                        return vec![
                            success(&pending.native, &json!({"action":"decline"})),
                            Said::Event(Event::Warning(format!("Invalid value for {name}. Request declined."))),
                        ];
                    };
                    content.insert(name, value);
                }
                json!({"action":"accept","content":content})
            }
            (Reply::Elicitation(_), Answer::Allow) => json!({"action":"accept","content":{}}),
            (Reply::Elicitation(_), Answer::Cancel) => json!({"action":"cancel"}),
            (Reply::Elicitation(_), _) => json!({"action":"decline"}),
            (_, answer) => {
                json!({"behavior":"deny","message":"Declined by the user.","interrupt":answer == Answer::Cancel})
            }
        };
        vec![success(&pending.native, &response)]
    }
}

pub(super) fn error(id: &Value, why: &str) -> Said {
    Said::Reply(
        json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":why}}).to_string(),
    )
}

fn success(id: &str, response: &Value) -> Said {
    Said::Reply(
        json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":response}})
            .to_string(),
    )
}

fn tool(req: &Value) -> Option<(Request, Reply)> {
    let name = req["tool_name"].as_str()?;
    let input = &req["input"];
    input.as_object()?;
    if name == "AskUserQuestion" {
        let mut questions = Vec::new();
        for q in input["questions"].as_array()? {
            let id = q["question"].as_str()?.to_owned();
            if id.is_empty() || questions.iter().any(|q: &Question| q.id == id) {
                return None;
            }
            let options = q["options"]
                .as_array()?
                .iter()
                .map(|o| {
                    Some(Choice {
                        label: o["label"].as_str()?.into(),
                        description: o["description"].as_str().unwrap_or_default().into(),
                    })
                })
                .collect::<Option<_>>()?;
            questions.push(Question {
                prompt: id.clone(),
                id,
                options,
                multiple: q["multiSelect"] == true,
                free_text: true,
            });
        }
        return (!questions.is_empty()).then(|| (Request::Questions(questions), Reply::Questions(input.clone())));
    }
    let kind = match name {
        "Bash" | "PowerShell" => ApprovalKind::Command,
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => ApprovalKind::Edit,
        _ => ApprovalKind::Tool,
    };
    let mut detail = match (name, input["command"].as_str()) {
        ("Bash" | "PowerShell", Some(command)) => format!("{name}\n{command}"),
        _ => format!("{name}\n{}", serde_json::to_string_pretty(input).ok()?),
    };
    for key in ["blocked_path", "decision_reason"] {
        if let Some(reason) = req[key].as_str().filter(|s| !s.is_empty()) {
            detail.push('\n');
            detail.push_str(reason);
        }
    }
    // A suggestion may change permission mode or write to user settings. Only offer a single
    // tool rule, explicitly scoped to this session and displayed in full.
    let rule = req["permission_suggestions"].as_array().into_iter().flatten().find_map(|suggestion| {
        let [rule] = suggestion["rules"].as_array()?.as_slice() else { return None };
        if suggestion["type"] != "addRules" || suggestion["behavior"] != "allow" || rule["toolName"] != name {
            return None;
        }
        let pattern = rule["ruleContent"].as_str()?.trim();
        if pattern.is_empty() {
            return None;
        }
        detail.push_str(&format!("\nSession rule: {name}({pattern})"));
        Some(json!({"type":"addRules","behavior":"allow","destination":"session","rules":[rule]}))
    });
    Some((
        Request::Approval { kind, detail, allow_session: rule.is_some() },
        Reply::Tool { input: input.clone(), rule },
    ))
}

fn elicitation(req: &Value) -> Option<(Request, Reply)> {
    let server = req["mcp_server_name"].as_str()?;
    let message = req["message"].as_str()?;
    let mut detail = format!("{server} · {message}");
    let schema = &req["requested_schema"];
    if req["mode"] == "url" {
        let url = req["url"].as_str()?;
        if !(url.starts_with("https://")
            || url.starts_with("http://localhost:")
            || url.starts_with("http://127.0.0.1:"))
        {
            return None;
        }
        detail.push_str(&format!("\n{url}"));
    } else if let Some(fields) = schema["properties"].as_object().filter(|p| !p.is_empty()) {
        let mut questions = Vec::new();
        for (name, field) in fields {
            let title = field["title"].as_str().unwrap_or(name);
            let multiple = field["type"] == "array";
            let inner = if multiple { &field["items"] } else { field };
            let options = if inner["type"] == "boolean" {
                vec!["true", "false"]
            } else {
                match inner["type"].as_str()? {
                    "string" | "number" | "integer" => {}
                    _ => return None,
                }
                inner["enum"].as_array().into_iter().flatten().map(Value::as_str).collect::<Option<_>>()?
            };
            let free_text = options.is_empty();
            let options = options
                .into_iter()
                .map(|label| Choice { label: label.to_owned(), description: String::new() })
                .collect();
            questions.push(Question {
                id: name.clone(),
                prompt: format!("{detail}\n{title}"),
                options,
                multiple,
                free_text,
            });
        }
        return Some((Request::Questions(questions), Reply::Elicitation(schema.clone())));
    } else if schema.get("properties").is_none() {
        return None;
    }
    Some((
        Request::Approval { kind: ApprovalKind::Elicitation, detail, allow_session: false },
        Reply::Elicitation(Value::Null),
    ))
}

fn form_value(schema: &Value, answers: &[String]) -> Option<Value> {
    let first = answers.first()?;
    match schema["type"].as_str()? {
        "boolean" => first.parse::<bool>().ok().map(Value::Bool),
        "integer" => first.parse::<i64>().ok().map(Value::from),
        "number" => first.parse::<serde_json::Number>().ok().map(Value::Number),
        "string" => Some(Value::String(first.clone())),
        "array" => answers
            .iter()
            .map(|s| form_value(&schema["items"], std::slice::from_ref(s)))
            .collect::<Option<_>>()
            .map(Value::Array),
        _ => None,
    }
}
