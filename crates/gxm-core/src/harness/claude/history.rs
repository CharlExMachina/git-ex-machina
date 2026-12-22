//! The read-only project transcripts documented by Claude Code. Listing reads only
//! to the first prompt, and opening a transcript never launches a session or hooks.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Read as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use super::ClaudeCode;
use crate::env::Env;
use crate::harness::history::{ABSENT, append, check_id, title};
use crate::harness::{Archive, Driver, Exchange, PastSession, Transcript};

impl Archive for ClaudeCode {
    fn list(&self, env: &Env, _program: &Path, dir: &Path) -> Result<Vec<PastSession>, String> {
        let mut sessions = Vec::new();
        for project in projects(env, dir)? {
            for entry in fs::read_dir(project).map_err(|e| unreadable(&e))? {
                let entry = entry.map_err(|e| unreadable(&e))?;
                let path = entry.path();
                if path.extension().is_none_or(|e| e != "jsonl") {
                    continue;
                }
                let Some(id) = path.file_stem().and_then(|s| s.to_str()).filter(|id| check_id(id).is_ok()) else {
                    continue;
                };
                if let Some((updated, turns)) = read(&path, dir, id, true)? {
                    let prompt = turns.first().map_or("", |t| &t.prompt);
                    sessions.push(PastSession { id: id.to_owned(), updated, title: title(prompt) });
                }
            }
        }
        Ok(sessions)
    }

    fn check_session(&self, env: &Env, _program: &Path, dir: &Path, id: &str) -> Result<(), String> {
        transcript(env, dir, id, true).map(|_| ())
    }

    fn read(&self, env: &Env, _program: &Path, dir: &Path, id: &str) -> Result<Transcript, String> {
        transcript(env, dir, id, false)
    }
}

fn transcript(env: &Env, dir: &Path, id: &str, preview: bool) -> Result<Transcript, String> {
    check_id(id)?;
    for project in projects(env, dir)? {
        if let Some((_, turns)) = read(&project.join(format!("{id}.jsonl")), dir, id, preview)? {
            return Ok(Transcript { id: id.into(), turns });
        }
    }
    Err(ABSENT.to_owned())
}

fn unreadable(e: &io::Error) -> String {
    format!("Couldn't read Claude Code history: {e}")
}

fn projects(env: &Env, dir: &Path) -> Result<Vec<PathBuf>, String> {
    let binding = ClaudeCode.config_binding();
    let base = env
        .agent_config
        .as_ref()
        .filter(|(key, _)| *key == binding)
        .map(|(_, p)| p.clone())
        .or_else(|| env.provider_dirs.iter().find(|(key, _)| *key == binding.key()).map(|(_, p)| p.clone()))
        .unwrap_or_else(|| env.home.join(".claude"));
    if !base.is_absolute() {
        return Err("Use an absolute CLAUDE_CONFIG_DIR to read Claude Code history.".into());
    }
    let root = base.join("projects");
    let name: String = dir
        .to_str()
        .ok_or("Claude Code history needs a UTF-8 folder name.")?
        .encode_utf16()
        .map(|c| u8::try_from(c).ok().filter(u8::is_ascii_alphanumeric).map_or('-', char::from))
        .collect();
    let mut candidates = Vec::new();
    if name.len() <= 200 {
        let path = root.join(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => candidates.push(path),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(unreadable(&e)),
        }
    } else {
        // The CLI appends a version-dependent hash for long paths. Each file
        // must still match the original, unabridged working directory.
        let entries = match fs::read_dir(root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(candidates),
            Err(e) => return Err(unreadable(&e)),
        };
        for entry in entries {
            let entry = entry.map_err(|e| unreadable(&e))?;
            if entry.file_name().to_string_lossy().starts_with(&name[..200])
                && entry.file_type().map_err(|e| unreadable(&e))?.is_dir()
            {
                candidates.push(entry.path());
            }
        }
    }
    Ok(candidates)
}

fn read(path: &Path, dir: &Path, id: &str, preview: bool) -> Result<Option<(i64, Vec<Exchange>)>, String> {
    let file =
        match OpenOptions::new().read(true).custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK).open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(nix::libc::ELOOP) => {
                return Ok(None);
            }
            Err(e) => return Err(unreadable(&e)),
        };
    let meta = file.metadata().map_err(|e| unreadable(&e))?;
    if !meta.is_file() {
        return Ok(None);
    }
    let updated = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0);
    let mut input = BufReader::new(file.take(meta.len()));
    let mut line = Vec::new();
    let mut messages = Vec::new();
    let mut ancestry = HashMap::new();
    const LIMIT: u64 = 32 * 1024 * 1024;
    loop {
        line.clear();
        let n = input.by_ref().take(LIMIT).read_until(b'\n', &mut line).map_err(|e| unreadable(&e))?;
        if n == 0 {
            break;
        }
        if n as u64 == LIMIT && !line.ends_with(b"\n") {
            input.skip_until(b'\n').map_err(|e| unreadable(&e))?;
            continue;
        }
        let Ok(row) = serde_json::from_slice::<Value>(&line) else { continue };
        if row["isSidechain"] == true || row["sessionId"] != id {
            continue;
        }
        let user = row["type"] == "user";
        if (user || row["type"] == "assistant") && row["cwd"].as_str().map(Path::new) != Some(dir) {
            if messages.is_empty() {
                return Ok(None);
            }
            continue;
        }
        if let Some(parent) = row["parentUuid"].as_str().and_then(|p| ancestry.get(p)).copied() {
            messages.truncate(parent);
        }
        if (user || row["type"] == "assistant") && row["isMeta"] != true && row["isCompactSummary"] != true {
            let body = visible(&row["message"]["content"]);
            if !body.is_empty() {
                let checkpoint = row["uuid"].as_str().filter(|s| check_id(s).is_ok()).map(str::to_owned);
                messages.push((user, body, checkpoint));
                if preview && user {
                    break;
                }
            }
        }
        if let Some(uuid) = row["uuid"].as_str() {
            ancestry.insert(uuid.to_owned(), messages.len());
        }
    }
    let mut turns = Vec::new();
    let mut active = Exchange::default();
    for (user, body, checkpoint) in messages {
        if user {
            if !active.reply.is_empty() {
                turns.push(std::mem::take(&mut active));
            }
            append(&mut active.prompt, &body);
        } else {
            append(&mut active.reply, &body);
            active.checkpoint = checkpoint;
        }
    }
    if !active.prompt.is_empty() || !active.reply.is_empty() {
        turns.push(active);
    }
    Ok((!turns.is_empty()).then_some((updated, turns)))
}

fn visible(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.into();
    }
    let mut body = String::new();
    for part in content.as_array().into_iter().flatten() {
        match part["type"].as_str() {
            Some("text") => append(&mut body, part["text"].as_str().unwrap_or_default()),
            Some("image") => append(&mut body, "[Image]"),
            _ => {}
        }
    }
    body
}
