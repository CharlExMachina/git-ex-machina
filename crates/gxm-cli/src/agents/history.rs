use std::io::Write;

use gxm_core::env::Env;
use gxm_core::harness::{self, History, Transcript};

use super::{args, screen, setup};

pub(super) fn run(env: &Env, args: &[String], out: &mut impl Write) -> Result<(), String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut rest = args.iter().skip(1);
    let session = if args[0] == "history" {
        Some(rest.next().filter(|id| !id.starts_with('-')).ok_or("history takes a session id")?)
    } else {
        None
    };
    let (mut agent, mut profile, mut dir, mut json) = (None, None, None, false);
    while let Some(flag) = rest.next() {
        let mut value = || {
            rest.next()
                .filter(|s| !s.starts_with('-') && !s.trim().is_empty())
                .ok_or_else(|| format!("{flag} takes a value"))
        };
        match flag.as_str() {
            "--agent" if agent.is_none() => agent = Some(args::named(value()?)?),
            "--profile" if profile.is_none() => profile = Some(value()?.as_str()),
            "--in" if dir.is_none() => dir = Some(args::resolve(&env.home, &cwd, value()?)),
            "--json" if !json => json = true,
            _ => return Err(format!("Unknown or repeated option {flag:?}. Use --agent, --profile, --in or --json.")),
        }
    }
    if profile.is_some() && agent.is_none() {
        return Err("Use --agent NAME with --profile.".into());
    }
    let settings = harness::settings(env)?;
    let provider = match agent.or(settings.preferred) {
        Some(h) => setup::selected(&settings, h, profile)?,
        None => super::agent(env, None, None).map_err(|error| error.message)?,
    };
    let dir = dir.unwrap_or(cwd);
    let text = if let Some(id) = session {
        let past = provider.transcript(env, &dir, &History::Resume(id.clone()))?;
        if json {
            return screen::json_line(out, &serde_json::to_string_pretty(&past).map_err(|e| e.to_string())?);
        }
        display(&past, provider.harness.name(), true)
    } else {
        let list = provider.sessions(env, &dir)?;
        if json {
            return screen::json_line(out, &serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?);
        }
        if list.is_empty() {
            format!("No {} sessions in {}.\n", provider.harness.name(), env.tilde(&dir))
        } else {
            list.iter().map(|s| format!("{}  {}\n", s.id, s.title)).collect()
        }
    };
    out.write_all(screen::clean(&text).as_bytes()).map_err(|e| e.to_string())
}

pub(super) fn display(past: &Transcript, agent: &str, checkpoints: bool) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    for turn in &past.turns {
        if !turn.prompt.is_empty() {
            writeln!(text, "You  {}", turn.prompt).ok();
        }
        if !turn.reply.is_empty() {
            writeln!(text, "{agent}  {}", turn.reply).ok();
        }
        if checkpoints && let Some(id) = &turn.checkpoint {
            writeln!(text, "  Checkpoint {id}").ok();
        }
        text.push('\n');
    }
    text
}
