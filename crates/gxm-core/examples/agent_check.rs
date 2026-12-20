//! Opt-in, metered smoke check. The installed agent receives only synthetic prompts in a
//! disposable Git repository. No command or file change is approved.

use std::io::Write as _;
use std::time::{Duration, Instant};

use gxm_core::env::Env;
use gxm_core::harness::{self, Answer, Command, Ending, Event, Harness, Session, Start};

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [flag, agent] = &args[..] else {
        return Err("Pass --live and the installed agent name to run three billable turns.".into());
    };
    let h = Harness::from_id(agent).filter(|_| flag == "--live").ok_or("Use --live codex or --live claude-code")?;
    let env = Env::from_process();
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let dir = temp.path().canonicalize().map_err(|e| e.to_string())?;
    gxm_core::git::run(&env, &dir, &["init", "-q"]).map_err(|e| e.to_string())?;
    let marker = format!("M{}", std::process::id());
    let prompt = format!("Remember the marker {marker}. Use no tools. Reply only with READY.");
    let mut start = Start { dir, prompt, ..Start::default() };
    let session = harness::connect(&env, h, &start, Box::new(|| {}))?;
    let id = check(&session, "READY")?.ok_or("agent reported no session id")?;
    let again = "Without tools, repeat only the original marker.".to_owned();
    session.send(Command::Prompt(again.clone().into()))?;
    check(&session, &marker)?;
    session.stop();
    if session.next_event(Duration::from_secs(10)) != Some(Event::Ended(Ending::Completed)) {
        return Err("session failed to close cleanly".into());
    }
    start.history = harness::History::Resume(id);
    start.prompt = again;
    let resumed = harness::start(&env, h, &start, Box::new(|| {}))?;
    check(&resumed, &marker)?;
    let status = gxm_core::git::run(&env, &start.dir, &["status", "--porcelain"]).map_err(|e| e.to_string())?;
    if !status.is_empty() {
        return Err("worktree changed during a read-only check".into());
    }
    writeln!(std::io::stdout(), "{} completed a turn, follow-up and resume in a clean repository.", h.name())
        .map_err(|e| e.to_string())
}

fn check(session: &Session, expected: &str) -> Result<Option<String>, String> {
    let mut id = None;
    let mut actual = String::new();
    let mut streamed = false;
    let deadline = Instant::now() + Duration::from_secs(120);
    while let Some(timeout) = deadline.checked_duration_since(Instant::now()) {
        match session.next_event(timeout) {
            Some(Event::Started { session }) => id = Some(session),
            Some(Event::Ask(ask)) => session.answer(ask.id, Answer::Deny)?,
            Some(Event::Delta { .. }) => streamed = true,
            Some(Event::Message { text, .. } | Event::Text(text)) => actual = text,
            Some(Event::TurnEnded(end) | Event::Ended(end)) => {
                if end != Ending::Completed {
                    return Err(format!("turn did not complete: {end:?}"));
                }
                if actual.trim() != expected {
                    return Err("provider did not return the expected text".into());
                }
                writeln!(std::io::stdout(), "Expected reply received. Streamed: {streamed}")
                    .map_err(|e| e.to_string())?;
                return Ok(id);
            }
            None => break,
            _ => {}
        }
    }
    Err("timed out waiting for the agent".into())
}
