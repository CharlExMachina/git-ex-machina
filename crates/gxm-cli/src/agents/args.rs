//! The options `gxm agents run` and `chat` take, read strictly: an unknown or misplaced flag is
//! an error, never part of the prompt, and never more access than was asked for.

use std::path::{Path, PathBuf};

use gxm_core::harness::{Harness, History, RuntimeMode};

use super::USAGE;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub dir: PathBuf,
    /// None: the preferred one.
    pub agent: Option<Harness>,
    pub mode: RuntimeMode,
    pub planning: bool,
    pub profile: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub history: History,
    pub images: Vec<PathBuf>,
    /// The words after the options, joined; empty when none were given.
    pub prompt: String,
}

/// `None` when the person asked for help. Relative paths are read from `cwd`, as the shell
/// that typed them would, and `~` is `home`.
pub fn parse(args: &[String], home: &Path, cwd: &Path) -> Result<Option<Options>, String> {
    let (mut dir, mut agent, mut mode, mut full) = (None, None, None, None);
    let (mut model, mut effort, mut resume, mut images) = (None, None, None, Vec::new());
    let mut profile = None;
    let mut plan = None;
    let (mut fork, mut through) = (None, None);
    let mut words: Vec<String> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            words.extend(rest.by_ref().cloned());
            break;
        }
        if !arg.starts_with('-') {
            words.push(arg.clone());
            if let Some(flag) = rest.as_slice().iter().find(|w| w.starts_with('-')) {
                return Err(format!(
                    "{flag} comes after the prompt: put options first, or -- before a prompt that has words starting with -"
                ));
            }
            words.extend(rest.by_ref().cloned());
            break;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (arg.as_str(), None),
        };
        let mut value = |what: &str| -> Result<String, String> {
            let v = match inline {
                Some(v) => v,
                None => match rest.next() {
                    Some(v) if !v.starts_with('-') => v.as_str(),
                    Some(v) => return Err(format!("{name} takes {what}, not {v:?}")),
                    None => return Err(format!("{name} takes {what}")),
                },
            };
            if v.trim().is_empty() {
                return Err(format!("{name} takes {what}"));
            }
            Ok(v.to_owned())
        };
        match (name, inline) {
            ("--in", _) => once(&mut dir, name, value("a folder")?)?,
            ("--agent", _) => once(&mut agent, name, named(&value("an agent name")?)?)?,
            ("--profile", _) => once(&mut profile, name, value("a profile name")?)?,
            ("--mode", _) => once(&mut mode, name, runtime_mode(&value("a mode")?)?)?,
            ("--model", _) => once(&mut model, name, word(name, value("a model")?)?)?,
            ("--effort", _) => once(&mut effort, name, word(name, value("an effort level")?)?)?,
            ("--resume", _) => once(&mut resume, name, word(name, value("a session")?)?)?,
            ("--fork", _) => once(&mut fork, name, word(name, value("a session")?)?)?,
            ("--through", _) => once(&mut through, name, word(name, value("a checkpoint")?)?)?,
            ("--image", _) => images.push(resolve(home, cwd, &value("an image file")?)),
            ("--plan", None) => once(&mut plan, name, ())?,
            ("--full-access", None) => once(&mut full, name, ())?,
            ("--help" | "-h", None) => return Ok(None),
            _ => return Err(format!("unknown option {arg:?}: put -- before a prompt that starts with -\n\n{USAGE}")),
        }
    }
    if profile.is_some() && agent.is_none() {
        return Err("Use --agent NAME with --profile.".into());
    }
    let mode = match (mode, full) {
        (Some(_), Some(())) => return Err("--full-access is --mode full-access: give only one".to_owned()),
        (Some(m), None) => m,
        (None, Some(())) => RuntimeMode::FullAccess,
        (None, None) => RuntimeMode::default(),
    };
    let history = match (resume, fork, through) {
        (Some(_), Some(_), _) => return Err("Choose either --resume or --fork.".into()),
        (_, None, Some(_)) => return Err("--through needs --fork.".into()),
        (Some(id), None, None) => History::Resume(id),
        (None, Some(session), through) => History::Fork { session, through },
        _ => History::New,
    };
    Ok(Some(Options {
        dir: dir.map_or_else(|| cwd.to_owned(), |d| resolve(home, cwd, &d)),
        agent,
        profile,
        planning: plan.is_some(),
        mode,
        model,
        effort,
        history,
        images,
        prompt: words.join(" "),
    }))
}

pub fn named(name: &str) -> Result<Harness, String> {
    Harness::from_id(name).ok_or_else(|| {
        let names = Harness::ALL.map(Harness::id).join(", ");
        format!("no agent harness named {name:?} ({names})")
    })
}

pub fn runtime_mode(id: &str) -> Result<RuntimeMode, String> {
    RuntimeMode::ALL.into_iter().find(|m| m.id() == id).ok_or_else(|| {
        let ids: Vec<&str> = RuntimeMode::ALL.iter().map(|m| m.id()).collect();
        format!("no mode named {id:?} ({})", ids.join(", "))
    })
}

fn once<T>(slot: &mut Option<T>, name: &str, value: T) -> Result<(), String> {
    if slot.replace(value).is_some() {
        return Err(format!("{name} was given twice"));
    }
    Ok(())
}

/// Models, effort levels and session ids are single words.
fn word(name: &str, value: String) -> Result<String, String> {
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("{name} takes one word, not {value:?}"));
    }
    Ok(value)
}

pub(super) fn resolve(home: &Path, cwd: &Path, typed: &str) -> PathBuf {
    match typed.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => cwd.join(typed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> Result<Options, String> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        parse(&args, Path::new("/home/ana"), Path::new("/home/ana/code/site")).map(|o| o.expect("not help"))
    }

    #[test]
    fn folders_and_images_are_read_from_where_the_terminal_is() {
        let o = read(&["--in", "app", "--image", "../shot.png", "--image=~/a.png", "Fix", "it"]).unwrap();
        assert_eq!(o.dir, Path::new("/home/ana/code/site/app"));
        assert_eq!(o.images, [Path::new("/home/ana/code/site/../shot.png"), Path::new("/home/ana/a.png")]);
        assert_eq!(o.prompt, "Fix it");
        assert_eq!(read(&["--in", "~", "x"]).unwrap().dir, Path::new("/home/ana"));
        assert_eq!(read(&["--in=/srv/w", "x"]).unwrap().dir, Path::new("/srv/w"));
        assert_eq!(read(&["x"]).unwrap().dir, Path::new("/home/ana/code/site"));
    }

    #[test]
    fn every_option_lands_where_it_says() {
        assert!(read(&["--plan", "go"]).is_ok());
        assert!(read(&["--plan", "--plan", "go"]).is_err());
        let o = read(&[
            "--agent",
            "codex",
            "--mode",
            "auto-accept-edits",
            "--model",
            "gpt-5",
            "--effort",
            "high",
            "--resume",
            "01a0",
            "--",
            "--explain",
            "this",
        ])
        .unwrap();
        assert_eq!(o.agent, Some(Harness::Codex));
        assert_eq!(o.mode, RuntimeMode::AutoAcceptEdits);
        assert_eq!(
            (o.model.as_deref(), o.effort.as_deref(), o.history.source()),
            (Some("gpt-5"), Some("high"), Some("01a0"))
        );
        assert_eq!(o.prompt, "--explain this");
        assert_eq!(read(&["--full-access", "go"]).unwrap().mode, RuntimeMode::FullAccess);
        assert_eq!(read(&["go"]).unwrap().mode, RuntimeMode::ApprovalRequired);
        assert_eq!(read(&[]).unwrap().prompt, "");
    }

    #[test]
    fn a_stray_flag_is_an_error_not_a_grant_or_a_word() {
        let refused = |args: &[&str]| read(args).expect_err(&format!("{args:?} is refused"));
        assert!(refused(&["please", "use", "--full-access"]).starts_with("--full-access comes after the prompt"));
        assert!(refused(&["--model", "--full-access", "go"]).contains("--model takes a model, not \"--full-access\""));
        assert!(refused(&["--fullaccess", "go"]).starts_with("unknown option \"--fullaccess\""));
        assert!(refused(&["-", "go"]).starts_with("unknown option \"-\""));
        assert!(refused(&["--full-access=no", "go"]).starts_with("unknown option"));
        assert_eq!(
            refused(&["--mode", "full-access", "--full-access", "go"]),
            "--full-access is --mode full-access: give only one"
        );
        assert_eq!(
            refused(&["--mode", "yolo", "go"]),
            "no mode named \"yolo\" (supervised, auto-accept-edits, auto, full-access)"
        );
        assert_eq!(refused(&["--agent", "codex", "--agent", "claude-code", "go"]), "--agent was given twice");
        assert_eq!(refused(&["--agent", "gemini", "go"]), "no agent harness named \"gemini\" (claude-code, codex)");
        assert_eq!(refused(&["--model=", "go"]), "--model takes a model");
        assert_eq!(refused(&["--in", " ", "go"]), "--in takes a folder");
        assert_eq!(refused(&["--effort"]), "--effort takes an effort level");
        assert_eq!(refused(&["--model", "gpt 5", "go"]), "--model takes one word, not \"gpt 5\"");
        let help = parse(&["--agent".to_owned(), "codex".to_owned(), "-h".to_owned()], Path::new("/"), Path::new("/"));
        assert_eq!(help, Ok(None));
    }
}

#[cfg(test)]
mod fork {
    use super::*;

    #[test]
    fn a_checkpoint_belongs_to_a_fork_and_never_overwrites_the_parent() {
        let parse_args = |words: &[&str]| {
            parse(&words.iter().map(|s| s.to_string()).collect::<Vec<_>>(), Path::new("/home"), Path::new("/here"))
        };
        let opts = parse_args(&["--fork", "s1", "--through", "m1", "next"]).unwrap().unwrap();
        assert_eq!(opts.history, History::Fork { session: "s1".into(), through: Some("m1".into()) });
        assert!(parse_args(&["--resume", "s1", "--fork", "s2", "go"]).is_err());
        assert!(parse_args(&["--resume", "s1", "--through", "m1", "go"]).is_err());
        assert!(parse_args(&["--through", "m1", "go"]).is_err());
    }
}
