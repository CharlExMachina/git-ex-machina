//! `gxm agents`: the agent harnesses on this computer, and working with one: a prompt run once
//! (`run`) or an ongoing conversation (`chat`), streamed as it happens.

mod args;
mod ask;
mod history;
mod live;
mod screen;
mod setup;
mod talk;

use std::io::Write;

use gxm_core::env::Env;
use gxm_core::harness::{self, Auth, Harness, Profile};

pub const USAGE: &str = "\
Usage:
  gxm agents [--json]             The agent harnesses on this computer, and which is preferred
  gxm agents prefer NAME          Prefer NAME from the list in `gxm agents`
  gxm agents profiles [--json]    Show each agent's profiles and the active one
  gxm agents models NAME [--profile PROFILE] [--json]
                                  Ask the agent for its models, effort levels and modes
  gxm agents login NAME [--profile PROFILE]
                                  Use the agent's sign-in (Codex also takes --device-auth,
                                  Claude Code --claudeai, --console or --sso)
  gxm agents sessions [--agent NAME] [--profile PROFILE] [--in DIR] [--json]
                                  Find earlier conversations in this folder
  gxm agents history SESSION [--agent NAME] [--profile PROFILE] [--in DIR] [--json]
                                  Read messages and fork checkpoints without a model call
  gxm agents run [OPTIONS] [--] PROMPT
                                  Run PROMPT once and stream the session
  gxm agents chat [OPTIONS] [--] [PROMPT]
                                  Talk with the agent: follow-ups, /steer, /interrupt, /quit (/help)

Options (before the prompt):
  --in DIR          The folder to work in (default: the current one)
  --agent NAME      Name in `gxm agents` (default: the preferred one, never another)
  --profile NAME    Use a saved profile for --agent for this session
  --plan            Start in the agent’s native Plan mode for review before implementation
  --mode MODE       supervised (default), auto-accept-edits, auto or full-access
  --full-access     The same as --mode full-access
  --model MODEL     The model, as the agent names it
  --effort LEVEL    How hard it thinks, as the agent names it
  --resume SESSION  Continue an earlier session
  --fork SESSION    Open a new conversation with a copy of the earlier history
  --through ID      Copy up to this checkpoint from /checkpoints (requires --fork)
  --image FILE      Attach an image to the first prompt (again for more)
  --                The prompt follows, even words starting with -
";

pub fn agents(env: &Env, args: &[String], out: &mut impl Write) -> Result<(), String> {
    match args.first().map(String::as_str) {
        None => list(&live::discovery(env)?, false, out),
        Some("--json") if args.len() == 1 => list(&live::discovery(env)?, true, out),
        Some("sessions" | "history") => history::run(&live::discovery(env)?, args, out),
        Some("models") => setup::run(&live::discovery(env)?, args, out),
        Some("login") => setup::run(env, args, out),
        Some("profiles") => setup::profiles(env, &args[1..], out),
        Some("--help" | "-h" | "help") => out.write_all(USAGE.as_bytes()).map_err(|e| e.to_string()),
        Some("prefer") => {
            let [_, name] = args else { return Err(format!("prefer takes one name\n\n{USAGE}")) };
            let h = args::named(name)?;
            harness::prefer(env, h)?;
            writeln!(out, "{} is preferred", h.name()).map_err(|e| e.to_string())
        }
        Some("run") => work(env, &args[1..], false, out),
        Some("chat") => work(env, &args[1..], true, out),
        Some(other) => Err(format!("unknown agents command {other:?}\n\n{USAGE}")),
    }
}

fn work(env: &Env, args: &[String], chat: bool, out: &mut impl Write) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|e| format!("couldn't read the current folder: {e}"))?;
    let Some(o) = args::parse(args, &env.home, &cwd)? else {
        return out.write_all(USAGE.as_bytes()).map_err(|e| e.to_string());
    };
    if o.prompt.trim().is_empty() && !(chat && o.prompt.is_empty()) {
        let command = if chat { "chat" } else { "run" };
        return Err(format!("{command} takes a prompt\n\n{USAGE}"));
    }
    if !o.dir.is_dir() {
        return Err(format!("{} isn't a folder", env.tilde(&o.dir)));
    }
    if let Some(image) = o.images.iter().find(|i| !i.is_file()) {
        return Err(format!("{} isn't a file", env.tilde(image)));
    }
    live::converse(env, &cwd, o, chat, out)
}

/// The harness named, or else the preferred one. Never another in its place.
fn agent(env: &Env, named: Option<Harness>, account: Option<&str>) -> Result<Profile, String> {
    let settings = harness::settings(env)?;
    if let Some(h) = named.or(settings.preferred) {
        let profile = setup::selected(&settings, h, account)?;
        let status = profile.status(env);
        if status.usable() {
            return Ok(profile);
        }
        let reason = status.problem.unwrap_or_else(|| format!("{} isn't ready", h.name()));
        return Err(if named.is_some() {
            reason
        } else {
            format!(
                "{} is preferred but isn't ready: {reason} Name another with --agent, or change it with gxm agents prefer.",
                h.name()
            )
        });
    }
    Harness::ALL
        .into_iter()
        .map(|h| settings.active(h))
        .find(|profile| profile.status(env).usable())
        .ok_or_else(|| "no agent harness is ready: gxm agents says why".to_owned())
}

fn list(env: &Env, json: bool, out: &mut impl Write) -> Result<(), String> {
    let settings = harness::settings(env)?;
    let statuses = settings.statuses(env);
    let preferred = harness::pick(settings.preferred, &statuses);
    let w = |out: &mut dyn Write, s: String| writeln!(out, "{}", screen::clean(&s)).map_err(|e| e.to_string());
    if json {
        let list: Vec<_> = statuses
            .iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.harness.id(),
                    "profile": settings.active(s.harness).name,
                    "name": s.harness.name(),
                    "path": s.path,
                    "version": s.version,
                    "signedIn": matches!(s.auth, Auth::SignedIn(_)),
                    "account": if let Auth::SignedIn(who) = &s.auth { who.clone() } else { None },
                    "usable": s.usable(),
                    "preferred": preferred == Some(s.harness),
                    "problem": s.problem,
                })
            })
            .collect();
        return screen::json_line(out, &serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?);
    }
    for s in &statuses {
        let mark = if preferred == Some(s.harness) { "★" } else { " " };
        let state = match (&s.auth, s.usable()) {
            (Auth::SignedIn(Some(who)), true) => format!("ready, signed in as {who}"),
            (_, true) => "ready".to_owned(),
            (_, false) if s.installed() => "not usable".to_owned(),
            _ => "not installed".to_owned(),
        };
        let version = s.version.as_deref().unwrap_or("-");
        w(out, format!("{mark} {:<12} {:<12} {:<10} {state}", s.harness.id(), s.harness.name(), version))?;
        if let Some(why) = &s.problem {
            w(out, format!("    {why}"))?;
        }
    }
    if statuses.iter().all(|s| !s.installed()) {
        w(
            out,
            "No coding agent found. Install Claude Code or Codex, sign in with its CLI, then run gxm agents again."
                .to_owned(),
        )?;
    }
    Ok(())
}
