use std::collections::HashSet;
use std::path::Path;

use serde_json::{Value, json};

use super::{Codex, already_initialized, client, initialized, refusal, request, response};
use crate::env::Env;
use crate::harness::history::{ABSENT, append, check_id, title};
use crate::harness::{Archive, Exchange, PastSession, Transcript, probe};

impl Archive for Codex {
    fn list(&self, env: &Env, program: &Path, dir: &Path) -> Result<Vec<PastSession>, String> {
        let mut sessions = Vec::new();
        let mut seen = HashSet::new();
        pages(env, program, "thread/list", threads(dir), |row| {
            if let Some(id) = session_id(row, dir)
                && seen.insert(id.to_owned())
            {
                let first = row["name"].as_str().filter(|s| !s.is_empty()).or(row["preview"].as_str());
                sessions.push(PastSession {
                    id: id.into(),
                    title: title(first.unwrap_or_default()),
                    updated: row["updatedAt"].as_i64().unwrap_or(0),
                });
            }
        })?;
        Ok(sessions)
    }

    fn check_session(&self, env: &Env, program: &Path, dir: &Path, id: &str) -> Result<(), String> {
        // A bare thread id does not scope a read to this worktree or account.
        let mut query = threads(dir);
        query["includedThreadIds"] = json!([id]);
        let mut found = false;
        pages(env, program, "thread/list", query, |row| {
            found |= session_id(row, dir) == Some(id);
        })?;
        found.then_some(()).ok_or_else(|| ABSENT.into())
    }

    fn read(&self, env: &Env, program: &Path, dir: &Path, id: &str) -> Result<Transcript, String> {
        self.check_session(env, program, dir, id)?;
        let params = json!({"threadId":id, "limit":25,"itemsView":"summary","sortDirection":"desc","deferImages":true});
        let mut turns = Vec::new();
        let mut seen = HashSet::new();
        pages(env, program, "thread/turns/list", params, |row| {
            if let Some(turn_id) = row["id"].as_str()
                && seen.insert(turn_id.to_owned())
                && let Some(turn) = exchange(row, turn_id)
            {
                turns.push(turn);
            }
        })?;
        turns.reverse();
        Ok(Transcript { id: id.into(), turns })
    }
}

fn threads(dir: &Path) -> Value {
    json!({
        "cwd":dir,
        "currentAccountOnly":true,
        "sortKey":"updated_at",
        "sourceKinds":["cli","vscode","exec","appServer"],
        "limit":50
    })
}

fn session_id<'a>(row: &'a Value, dir: &Path) -> Option<&'a str> {
    if Path::new(row["cwd"].as_str()?) != dir || !row["parentThreadId"].is_null() {
        return None;
    }
    row["id"].as_str().filter(|id| check_id(id).is_ok())
}

fn exchange(row: &Value, id: &str) -> Option<Exchange> {
    let mut turn = Exchange::default();
    for item in row["items"].as_array()? {
        match item["type"].as_str() {
            Some("userMessage") => {
                for part in item["content"].as_array().into_iter().flatten() {
                    match part["type"].as_str() {
                        Some("text") => append(&mut turn.prompt, part["text"].as_str().unwrap_or_default()),
                        Some("image" | "localImage") => append(&mut turn.prompt, "[Image]"),
                        _ => {}
                    }
                }
            }
            Some("agentMessage" | "plan") => append(&mut turn.reply, item["text"].as_str().unwrap_or_default()),
            _ => {}
        }
    }
    if row["status"] == "completed" && check_id(id).is_ok() {
        turn.checkpoint = Some(id.into());
    }
    (!turn.prompt.is_empty() || !turn.reply.is_empty()).then_some(turn)
}

fn pages(
    env: &Env,
    program: &Path,
    method: &str,
    mut params: Value,
    mut add: impl FnMut(&Value),
) -> Result<(), String> {
    let mut id = 1;
    let mut cursors = HashSet::new();
    let mut error = None;
    let mut info = client();
    info["capabilities"] = json!({"experimentalApi":true});
    let opening = vec![request(id, "initialize", info)];
    probe::converse(env, program, &["app-server"], opening, probe::AUTH_TIMEOUT, |line| {
        let Some(reply) = response(line).filter(|v| v["id"] == id) else { return (Vec::new(), false) };
        if let Some(reason) = refusal(&reply).filter(|_| id != 1 || !already_initialized(&reply)) {
            error = Some(format!("Codex couldn't read history: {reason}"));
            return (Vec::new(), true);
        }
        let mut next = Vec::new();
        if id == 1 {
            next.push(initialized());
        } else {
            let result = &reply["result"];
            let Some(rows) = result["data"].as_array() else {
                error = Some("Codex returned an unreadable history page.".to_owned());
                return (Vec::new(), true);
            };
            rows.iter().for_each(&mut add);
            let Some(cursor) = result["nextCursor"].as_str().filter(|c| !c.is_empty()) else {
                return (Vec::new(), true);
            };
            if !cursors.insert(cursor.to_owned()) {
                error = Some("Codex repeated a history page.".to_owned());
                return (Vec::new(), true);
            }
            params["cursor"] = json!(cursor);
        }
        id += 1;
        next.push(request(id, method, params.clone()));
        (next, false)
    })
    .map_err(|fault| match fault {
        probe::Fault::Timeout => "Codex took too long to read history.".to_owned(),
        probe::Fault::Exited(_, _) => "Codex exited while reading history.".to_owned(),
        probe::Fault::Spawn(reason) => format!("Couldn't open Codex history: {reason}"),
    })?;
    error.map_or(Ok(()), Err)
}
