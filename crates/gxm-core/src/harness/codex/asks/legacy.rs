//! The app-server also supports v1 approvals. These carry argv or the patch
//! itself, and use ReviewDecision on the way back.
use std::path::Path;

use serde_json::{Value, json};

use crate::harness::Request;

pub(super) fn denied() -> Value {
    json!({ "decision": {"denied": {"rejection": "User declined the request."}} })
}

pub(super) fn command(p: &Value, cwd: &Path) -> Option<Request> {
    let mut params = p.clone();
    let args = p["command"].as_array()?;
    if args.first()?.as_str()?.trim().is_empty() || !args.iter().all(Value::is_string) || p["cwd"].as_str()?.is_empty()
    {
        return None;
    }
    params["command"] = json!(format!("Command and arguments: {}", p["command"]));
    super::command(&params, cwd).ok().map(|(request, _)| request)
}

pub(super) fn patch(p: &Value, cwd: &Path) -> Option<Request> {
    let changes = p["fileChanges"].as_object()?;
    if changes.is_empty() || !(p["grantRoot"].is_null() || p["grantRoot"].is_string()) {
        return None;
    }
    let mut parts = Vec::new();
    for (path, change) in changes {
        let path = json!(path);
        let detail = match change["type"].as_str()? {
            "add" => format!("Add {path}\n{}", change["content"].as_str()?),
            "delete" => format!("Delete {path}\n{}", change["content"].as_str()?),
            "update" => {
                let rename = match &change["move_path"] {
                    Value::Null => String::new(),
                    Value::String(to) => format!(" → {}", json!(to)),
                    _ => return None,
                };
                format!("Edit {path}{rename}\n{}", change["unified_diff"].as_str()?)
            }
            _ => return None,
        };
        parts.push(detail);
    }
    Some(super::edit(p, cwd, parts.join("\n")))
}
