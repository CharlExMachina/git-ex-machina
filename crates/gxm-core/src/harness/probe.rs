//! Asking a harness about itself, briefly: its `--version`, or a short conversation over its
//! own protocol (a handshake that says who's signed in), each with a deadline, as T3 Code's
//! provider probes do (`snapshotProbe.ts`).

use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use super::ConfigBinding;
use super::process::Process;
use crate::env::Env;

/// How long `--version` may take (T3 Code allows 20 seconds; a cold `npx` shim is slow).
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a handshake that reads the account may take.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(25);

/// Why a probe got no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The program couldn't be started.
    Spawn(String),
    /// It didn't answer in time.
    Timeout,
    /// It exited before answering, with this code and the end of what it said.
    Exited(Option<i32>, String),
}

/// What a conversation does after a line: send these, and whether it has what it needs.
pub type Turn = (Vec<String>, bool);

/// The harness's environment: the person's own, or (isolated) only the sandbox's home and path,
/// so a test's harness can't see the developer's keys, tools or `~/.claude`.
pub fn command(env: &Env, program: &Path) -> Command {
    let mut cmd = Command::new(program);
    if env.isolated {
        cmd.env_clear().envs(env.git_vars.iter().map(|(k, v)| (k, v)));
    }
    for name in [
        "APPDIR",
        "APPIMAGE",
        "APPIMAGE_EXTRACT_AND_RUN",
        "ARGV0",
        "OWD",
        "GXM_GITHUB_TOKEN",
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_SESSION_ID",
        "CODEX_INTERNAL_ORIGINATOR_OVERRIDE",
        "CODEX_SESSION_ID",
        "CODEX_TOOL_CALL_ID",
        "CODEX_THREAD_ID",
    ] {
        cmd.env_remove(name);
    }
    if matches!(env.install.bundle, Some(crate::env::Bundle::AppImage(_))) {
        cmd.env_remove("LD_LIBRARY_PATH").env_remove("LD_PRELOAD");
    }
    if let Some((name, dir)) = &env.agent_config {
        for key in super::Harness::ALL.into_iter().flat_map(|h| h.driver().account_variables()) {
            cmd.env_remove(key);
        }
        match name {
            ConfigBinding::Environment(key) => cmd.env(key, dir),
            ConfigBinding::Argument(flag) => cmd.arg(flag).arg(dir),
        };
    }
    cmd.env("HOME", &env.home);
    if let Ok(path) = std::env::join_paths(&env.path) {
        cmd.env("PATH", path);
    }
    cmd
}

fn open(env: &Env, program: &Path, args: &[&str]) -> Result<Process, Fault> {
    env.off_ui_thread(&format_args!("checking {}", program.display()));
    let mut cmd = command(env, program);
    Process::spawn(env, cmd.args(args).current_dir(&env.home)).map_err(|e| Fault::Spawn(e.to_string()))
}

pub fn version(env: &Env, program: &Path, timeout: Duration) -> Result<String, Fault> {
    output(env, program, &["--version"], timeout)
}

pub fn output(env: &Env, program: &Path, args: &[&str], timeout: Duration) -> Result<String, Fault> {
    let mut process = open(env, program, args)?;
    drop(process.child.stdin.take());
    let deadline = Instant::now() + timeout;
    let (tx, rx) = mpsc::sync_channel(8);
    process.read_lines(move |line| tx.send(line).is_ok());
    let mut text = String::new();
    loop {
        match rx.recv_timeout(remaining(deadline)?) {
            Ok(Ok(line)) if text.len() + line.len() < 1024 * 1024 => {
                text.push_str(&line);
                text.push('\n');
            }
            Ok(_) => return Err(Fault::Exited(None, "Invalid provider status output.".into())),
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(Fault::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let (code, stderr) = process.finish(remaining(deadline)?);
    if text.trim().is_empty() {
        text = stderr;
    }
    match code {
        Some(0) => Ok(text),
        None if Instant::now() >= deadline => Err(Fault::Timeout),
        _ => Err(Fault::Exited(code, text)),
    }
}

fn remaining(deadline: Instant) -> Result<Duration, Fault> {
    deadline.checked_duration_since(Instant::now()).ok_or(Fault::Timeout)
}

pub fn converse(
    env: &Env,
    program: &Path,
    args: &[&str],
    opening: Vec<String>,
    timeout: Duration,
    mut on: impl FnMut(&str) -> Turn,
) -> Result<(), Fault> {
    let mut process = open(env, program, args)?;
    let deadline = Instant::now() + timeout;
    let (tx, rx) = mpsc::sync_channel(32);
    process.read_lines(move |line| tx.send(line).is_ok());
    let (send, lines) = mpsc::sync_channel::<Vec<String>>(16);
    if let Some(mut stdin) = process.child.stdin.take() {
        std::thread::spawn(move || {
            for batch in lines {
                for line in batch {
                    if writeln!(stdin, "{line}").and_then(|()| stdin.flush()).is_err() {
                        return;
                    }
                }
            }
        });
    }
    let mut reply = opening;
    loop {
        if !reply.is_empty() && send.try_send(reply).is_err() {
            return Err(Fault::Exited(None, "The agent stopped reading its input.".into()));
        }
        match rx.recv_timeout(remaining(deadline)?) {
            Ok(Ok(line)) => {
                let (response, done) = on(&line);
                if done {
                    return Ok(());
                }
                reply = response;
            }
            Ok(Err(e)) => return Err(Fault::Exited(None, e.to_string())),
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(Fault::Timeout),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                drop(send);
                let (code, why) = process.finish(remaining(deadline)?.min(Duration::from_millis(200)));
                return Err(Fault::Exited(code, why));
            }
        }
    }
}

/// The first `x.y.z` in what `--version` printed (`2.1.3 (Claude Code)`, `codex-cli 0.156.1`).
pub fn parse_version(text: &str) -> Option<String> {
    text.split(|c: char| c.is_whitespace() || c == '/' || c == '(' || c == ')').find_map(|word| {
        let word = word.strip_prefix('v').unwrap_or(word);
        let core = word.split(['-', '+']).next().unwrap_or_default();
        let parts: Vec<&str> = core.split('.').collect();
        let numeric = parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        numeric.then(|| word.trim_end_matches(['.', ',']).to_owned())
    })
}

/// The last thing a failed program said, for a reason a person can act on.
pub fn last_words(text: &str) -> Option<String> {
    text.lines().rev().map(str::trim).find(|l| !l.is_empty()).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_from_what_each_cli_prints() {
        assert_eq!(parse_version("2.1.3 (Claude Code)\n").as_deref(), Some("2.1.3"));
        assert_eq!(parse_version("codex-cli 0.156.1\n").as_deref(), Some("0.156.1"));
        assert_eq!(parse_version("t3code_desktop/0.156.1 (Debian 13.0.0; x86_64)").as_deref(), Some("0.156.1"));
        assert_eq!(parse_version("v1.2.3-beta.1").as_deref(), Some("1.2.3-beta.1"));
        assert_eq!(parse_version("version 12"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn the_last_words_skip_blank_lines() {
        assert_eq!(last_words("warming up\nInvalid API key\n\n").as_deref(), Some("Invalid API key"));
        assert_eq!(last_words("  \n"), None);
    }

    #[test]
    fn a_driver_can_pass_a_profile_directory_as_one_global_argument() {
        let home = tempfile::tempdir().unwrap();
        let mut env = Env::sandbox(home.path(), jiff::Timestamp::UNIX_EPOCH);
        let dir = home.path().join("Another profile");
        env.agent_config = Some((ConfigBinding::Argument("--data-dir"), dir.clone()));
        let mut cmd = command(&env, Path::new("agent"));
        cmd.args(["acp", "--stdio"]);
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, ["--data-dir", dir.to_str().unwrap(), "acp", "--stdio"]);
    }
}
