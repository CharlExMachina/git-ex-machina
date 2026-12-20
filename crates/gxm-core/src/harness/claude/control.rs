use std::collections::HashMap;

use serde_json::{Value, json};

use super::super::form::Form;
use super::super::session::Said;
use super::super::{Answer, ApprovalKind, Ask, AskId, Choice, Event, Grants, Question, Request, Step, StepStatus};

#[derive(Default)]
pub(super) struct Controls(HashMap<AskId, Pending>);

struct Pending {
    native: String,
    reply: Reply,
}

enum Reply {
    Tool { input: Value, rule: Option<Value> },
    Questions(Value),
    Elicitation(Form),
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
        if req["subtype"] == "can_use_tool" && req["tool_name"] == "ExitPlanMode" {
            let mut out = vec![success(
                native,
                &json!({
                    "behavior":"deny",
                    "message":"Stop here for review. Wait for a later implementation request."
                }),
            )];
            let input = &req["input"];
            let plan = if input["type"] == "record" { &input["value"]["plan"] } else { &input["plan"] };
            let event = match plan.as_str().filter(|text| !text.trim().is_empty()) {
                Some(text) => Event::Proposal(text.to_owned()),
                None => Event::Warning(
                    "Claude Code requested implementation without a plan to review. It was declined.".into(),
                ),
            };
            out.push(Said::Event(event));
            return out;
        }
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
            (Reply::Tool { .. }, Answer::DenyWithReason(why)) => {
                json!({"behavior":"deny","message":format!("The user declined this tool call and said:\n{}", why.trim())})
            }
            (Reply::Questions(mut input), Answer::Submit(answers)) => {
                input["answers"] =
                    Value::Object(answers.into_iter().map(|(k, v)| (k, Value::String(v.join(", ")))).collect());
                json!({"behavior":"allow","updatedInput":input})
            }
            (Reply::Elicitation(form), Answer::Submit(values)) => match form.content(&values) {
                Ok(content) => json!({"action":"accept","content":content}),
                Err(why) => {
                    self.0.insert(id, Pending { native: pending.native, reply: Reply::Elicitation(form) });
                    return vec![Said::Event(Event::Warning(why))];
                }
            },
            (Reply::Elicitation(_), Answer::Allow) => json!({"action":"accept","content":{}}),
            (Reply::Elicitation(_), Answer::Cancel) => json!({"action":"cancel"}),
            (Reply::Elicitation(_), _) => json!({"action":"decline"}),
            (Reply::Questions(_), _) => json!({"behavior":"deny","message":"The user skipped this question."}),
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

pub(super) fn request(id: &str, request: &Value) -> Said {
    Said::Reply(json!({"type":"control_request","request_id":id,"request":request}).to_string())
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
                required: true,
                secret: false,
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
        Request::Approval { kind, detail, grants: Grants::with_session(rule.is_some()) },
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
    } else {
        let form = Form::read(schema).ok()?;
        let questions = form.questions(&detail);
        if !questions.is_empty() {
            return Some((Request::Questions(questions), Reply::Elicitation(form)));
        }
    }
    Some((
        Request::Approval { kind: ApprovalKind::Elicitation, detail, grants: Grants::Once },
        Reply::Elicitation(Form::default()),
    ))
}

pub(super) fn todos(input: &Value) -> Vec<Said> {
    let steps: Vec<_> = input["todos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|todo| {
            let status = match todo["status"].as_str()? {
                "completed" => StepStatus::Completed,
                "in_progress" => StepStatus::Active,
                "pending" => StepStatus::Pending,
                _ => return None,
            };
            Some(Step { text: todo["content"].as_str()?.to_owned(), status })
        })
        .collect();
    if steps.is_empty() { Vec::new() } else { vec![Said::Event(Event::Plan(steps))] }
}

#[cfg(test)]
mod tests {
    use super::super::super::Command;
    use super::super::super::session::Protocol;
    use super::super::stream::Stream;
    use super::*;

    fn ask(s: &mut Stream, request: &Value) -> Ask {
        let said = s.line(&json!({"type":"control_request","request_id":"r","request":request}).to_string());
        let [Said::Event(Event::Ask(ask))] = &said[..] else { panic!("no request: {said:?}") };
        ask.clone()
    }

    fn decision(said: &[Said]) -> Value {
        let [Said::Reply(line)] = said else { panic!("one reply: {said:?}") };
        serde_json::from_str::<Value>(line).unwrap()["response"]["response"].clone()
    }

    #[test]
    fn a_denial_tells_claude_code_why_and_a_plain_one_is_unchanged() {
        let push = json!({"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"git push --force"}});
        let mut s = Stream::new("Ship it");
        let a = ask(&mut s, &push);
        let why = Answer::DenyWithReason("  Push to a branch, not main.\n".into());
        assert!(a.accepts(&why));
        assert!(!a.accepts(&Answer::DenyWithReason(" \n".into())), "a blank reason is no reason");
        assert_eq!(
            decision(&s.command(Command::Answer(a.id, why))),
            json!({"behavior":"deny","message":"The user declined this tool call and said:\nPush to a branch, not main."})
        );
        let b = ask(&mut s, &push);
        assert_eq!(
            decision(&s.command(Command::Answer(b.id, Answer::Deny))),
            json!({"behavior":"deny","message":"Declined by the user.","interrupt":false})
        );
        let link = ask(
            &mut s,
            &json!({"subtype":"elicitation","mode":"url","mcp_server_name":"docs","message":"Sign in",
                "url":"https://docs.example/login"}),
        );
        assert!(!link.accepts(&Answer::DenyWithReason("Not now".into())), "an MCP decline carries no message");
    }
}
