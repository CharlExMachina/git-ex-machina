//! Running the `git` executable.
//!
//! Network operations and writes go through the user's own `git` so their ssh config, credential
//! helpers and hooks behave exactly as on the command line. The one exception is GitHub over
//! HTTPS: signed in, git asks us for the token first (see [`crate::auth::git_credential`]).
//! Reads go through it too for now; a faster reader (gix) replaces them only when a perf budget
//! asks for it.

use std::ffi::OsString;
use std::fmt;
use std::path::Path;
use std::process::Command;

use crate::env::{Clock, Env};

/// Variables from the developer's shell that would change what git does. Removed in isolated
/// environments.
const LEAKY_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_SSH",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "SSH_AUTH_SOCK",
    "XDG_CONFIG_HOME",
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
];

/// A failed git invocation, with what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    /// `git` couldn't be started (not installed, not on `PATH`).
    Spawn { message: String },
    /// git ran and failed.
    Failed { args: String, code: Option<i32>, stderr: String },
    /// git's output wasn't what we asked for.
    Parse { what: &'static str, line: String },
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GitError::Spawn { message } => write!(f, "couldn't run git: {message}"),
            GitError::Failed { args, code, stderr } => {
                let code = code.map_or_else(|| "a signal".to_owned(), |c| c.to_string());
                write!(f, "`git {args}` exited with {code}: {}", stderr.trim())
            }
            GitError::Parse { what, line } => write!(f, "couldn't read {what} from git: {line:?}"),
        }
    }
}

impl std::error::Error for GitError {}

/// A command for `git -C repo args...` in `env`.
pub fn command(env: &Env, repo: &Path, args: &[&str]) -> Command {
    env.off_ui_thread(&format_args!("`git {}`", args.join(" ")));
    let mut cmd = Command::new("git");
    if is_network_command(args)
        && env.forge.github_token.is_some()
        && let Some(helper) = &env.git_credential_helper
    {
        // For GitHub alone, and only for this run. The empty value drops the helpers configured
        // before ours, so a stale password in the Keychain can't win over the sign-in.
        let key = format!("credential.{}.helper", env.forge.github_web.trim_end_matches('/'));
        cmd.arg("-c").arg(format!("{key}="));
        cmd.arg("-c").arg(format!("{key}=!{}", shell_quoted(helper)));
        // The helper is this program again: in a sandbox, it answers from the same sandbox.
        cmd.envs(env.child_vars());
    }
    cmd.arg("-C").arg(repo).args(args);
    if env.isolated {
        for var in LEAKY_VARS {
            cmd.env_remove(var);
        }
    }
    cmd.envs(env.git_vars.iter().map(|(k, v)| (k, v)));
    // On a fixed clock, what git records happens at that time too, so a commit made in a test
    // or a recording dates the same on every run.
    if let (true, Clock::Fixed(at)) = (env.isolated, env.clock) {
        let date = format!("@{} +0000", at.as_second());
        cmd.env("GIT_AUTHOR_DATE", &date).env("GIT_COMMITTER_DATE", &date);
    }
    cmd
}

/// Whether git talks to a remote for `args`, and may need to sign in to it.
fn is_network_command(args: &[&str]) -> bool {
    matches!(args.first().copied(), Some("clone" | "fetch" | "pull" | "push" | "ls-remote"))
}

/// `command` as one line of shell, each word in single quotes: an app's path has spaces.
fn shell_quoted(command: &[OsString]) -> String {
    let quoted = command.iter().map(|word| format!("'{}'", word.to_string_lossy().replace('\'', r"'\''")));
    quoted.collect::<Vec<_>>().join(" ")
}

/// Runs git and returns its stdout.
pub fn run(env: &Env, repo: &Path, args: &[&str]) -> Result<String, GitError> {
    let out = command(env, repo, args).output().map_err(|e| GitError::Spawn { message: e.to_string() })?;
    if !out.status.success() {
        return Err(GitError::Failed {
            args: args.join(" "),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Causes a person can act on, by what git or ssh says.
const KNOWN: &[(&[&str], &str)] = &[
    (
        &["Host key verification failed"],
        "SSH couldn't verify this host's key. Trust the host in a terminal first, or switch to HTTPS.",
    ),
    (&["Permission denied (publickey"], "SSH key was rejected by the remote. Check your SSH key or switch to HTTPS."),
    (&["Repository not found"], "Repository not found, or your account doesn't have access."),
    (
        &["could not read Username", "Authentication failed", "terminal prompts disabled"],
        "Authentication failed. Sign in to GitHub or check your credentials.",
    ),
];

/// What comes before the cause: progress, and notes about the connection.
const NOISE: &[&str] = &[
    "Cloning into ",
    "Warning: Permanently added",
    "** ",
    "From ",
    "remote: Enumerating",
    "remote: Counting",
    "Receiving objects",
    "Resolving deltas",
];

/// Why git failed, in a sentence, from what it wrote to stderr: a cause we know, else git's
/// `fatal:` or `error:` line, else its first line. Where git only says that the remote hung up
/// or refused, the reason is what ssh or the remote said before it.
pub fn reason(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect();
    if let Some((_, known)) = KNOWN.iter().find(|(says, _)| says.iter().any(|s| stderr.contains(s))) {
        return (*known).to_owned();
    }
    let fatal = |l: &str| l.strip_prefix("fatal: ").or_else(|| l.strip_prefix("error: ")).map(str::to_owned);
    let vague = |l: &&str| {
        l.starts_with("fatal: ")
            && (l.ends_with("Could not read from remote repository.")
                || l.ends_with("The requested URL returned error: 403"))
    };
    let before = lines.iter().position(vague).map_or(&[][..], |at| &lines[..at]);
    let said_before = before.iter().filter(|l| !NOISE.iter().any(|n| l.starts_with(n))).find_map(|l| {
        let l = l.strip_prefix("remote:").unwrap_or(l).trim();
        let l = l.strip_prefix("ERROR: ").unwrap_or(l);
        // GitLab frames its message in rules of `=`.
        l.contains(char::is_alphanumeric).then(|| l.to_owned())
    });
    said_before
        .or_else(|| lines.iter().find_map(|l| fatal(l)))
        .or_else(|| lines.first().map(|l| (*l).to_owned()))
        .unwrap_or_else(|| "git failed".to_owned())
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::process::Stdio;

    use super::*;

    /// What git would sign in with for `url`, given the options `command` puts before `-C`.
    /// Git itself reads them, so the quoting and the order are proven, not compared.
    fn signs_in(env: &Env, args: &[&str], url: &str) -> String {
        let cmd = command(env, &env.home, args);
        let options: Vec<_> = cmd.get_args().take_while(|a| *a != "-C").collect();
        let mut git = Command::new("git");
        git.args(options).args(["credential", "fill"]).current_dir(&env.home);
        for (key, value) in cmd.get_envs() {
            match value {
                Some(value) => git.env(key, value),
                None => git.env_remove(key),
            };
        }
        let mut git = git.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        git.stdin.take().unwrap().write_all(format!("url={url}\n\n").as_bytes()).unwrap();
        String::from_utf8(git.wait_with_output().unwrap().stdout).unwrap()
    }

    #[test]
    fn git_signs_in_to_github_with_our_token_and_elsewhere_as_it_always_did() {
        let home = tempfile::tempdir().unwrap();
        let mut env = Env::sandbox(home.path(), jiff::Timestamp::UNIX_EPOCH);
        // The person's own helper, with a password for everywhere that has since expired.
        let script = |name: &str, body: &str| {
            let path = home.path().join(name);
            std::fs::write(&path, body).unwrap();
            path
        };
        let own = script("own.sh", "echo username=ana; echo password=stale\n");
        std::fs::write(
            home.path().join(".gitconfig"),
            format!("[credential]\n\thelper = \"!sh '{}'\"\n", own.display()),
        )
        .unwrap();
        // Ours sits on a path a shell would split, and says what it was given.
        let ours = script(
            "Ana's Git App.sh",
            "echo username=x-access-token; echo \"password=$1 $2 $GXM_ISOLATED $GXM_GITHUB_TOKEN $GXM_CONFIG_DIR\"\n",
        );
        let github = "https://github.com/studio/site.git";
        let own_password = "username=ana\npassword=stale\n";
        assert!(signs_in(&env, &["fetch"], github).ends_with(own_password), "no helper of ours");
        env = env.with_git_credential_helper(vec!["sh".into(), ours.into(), "git-credential".into()]);
        assert!(signs_in(&env, &["fetch"], github).ends_with(own_password), "signed out");

        env.forge.github_token = Some("secret-token".to_owned());
        let sandboxed = format!("password=git-credential get 1 secret-token {}\n", env.config_dir.display());
        for args in [&["clone"][..], &["fetch", "--prune"], &["pull"], &["push"], &["ls-remote"]] {
            let answer = signs_in(&env, args, github);
            assert!(answer.contains("username=x-access-token\n") && answer.ends_with(&sandboxed), "{args:?}: {answer}");
            // The command line is there for every process on the computer to read.
            let cmd = command(&env, home.path(), args);
            assert!(cmd.get_args().all(|a| !a.to_string_lossy().contains("secret-token")), "{cmd:?}");
        }
        for elsewhere in
            ["https://gitlab.com/a/b.git", "https://github.com.example.com/a/b.git", "http://github.com/a/b"]
        {
            assert!(signs_in(&env, &["fetch"], elsewhere).ends_with(own_password), "{elsewhere}");
        }
        assert!(signs_in(&env, &["status"], github).ends_with(own_password), "only what talks to a remote");
        assert!(signs_in(&env, &[], github).ends_with(own_password));

        // Outside a sandbox, the token stays out of git's environment too.
        env.isolated = false;
        let cmd = command(&env, home.path(), &["fetch"]);
        assert!(!format!("{cmd:?}").contains("secret-token"), "{cmd:?}");
    }

    #[test]
    fn a_failure_gives_its_cause_rather_than_that_the_remote_hung_up() {
        const HUNG_UP: &str = "fatal: Could not read from remote repository.\n\n\
            Please make sure you have the correct access rights\nand the repository exists.\n";
        let after = |said: &str| reason(&format!("Cloning into '/home/ana/code/site'...\n{said}\n{HUNG_UP}"));

        let host_key = "SSH couldn't verify this host's key. Trust the host in a terminal first, or switch to HTTPS.";
        assert_eq!(after("No ED25519 host key is known for github.com.\nHost key verification failed."), host_key);
        let key = "SSH key was rejected by the remote. Check your SSH key or switch to HTTPS.";
        assert_eq!(after("git@github.com: Permission denied (publickey)."), key);
        assert_eq!(after("git@gitlab.com: Permission denied (publickey,keyboard-interactive)."), key);
        let missing = "Repository not found, or your account doesn't have access.";
        assert_eq!(after("ERROR: Repository not found."), missing);
        assert_eq!(
            reason("remote: Repository not found.\nfatal: repository 'https://github.com/a/b.git/' not found\n"),
            missing
        );
        let sign_in = "Authentication failed. Sign in to GitHub or check your credentials.";
        for said in [
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
            "fatal: could not read Password for 'https://ana@github.com': terminal prompts disabled",
            "remote: Invalid username or token.\nfatal: Authentication failed for 'https://github.com/a/b.git/'",
        ] {
            assert_eq!(reason(said), sign_in);
        }

        // Anything else ssh or the remote says is the cause as it stands.
        for (said, cause) in [
            (
                "ssh: Could not resolve hostname github.com: nodename nor servname provided, or not known",
                "ssh: Could not resolve hostname github.com: nodename nor servname provided, or not known",
            ),
            (
                "Warning: Permanently added 'github.com' (ED25519) to the list of known hosts.\r\n\
                 ssh: connect to host github.com port 22: Operation timed out",
                "ssh: connect to host github.com port 22: Operation timed out",
            ),
            (
                "** WARNING: connection is not using a post-quantum key exchange algorithm.\n\
                 ERROR: Permission to studio/site.git denied to ana-ruiz.",
                "Permission to studio/site.git denied to ana-ruiz.",
            ),
            (
                "remote: \nremote: ========\nremote: \nremote: ERROR: The project you were looking for could not be found.\n\
                 remote: \nremote: ========",
                "The project you were looking for could not be found.",
            ),
            (
                "remote: Enumerating objects: 5, done.\rremote: Counting objects:  20% (1/5)\rReceiving objects:  45%\n\
                 client_loop: send disconnect: Broken pipe",
                "client_loop: send disconnect: Broken pipe",
            ),
        ] {
            assert_eq!(after(said), cause);
        }
        assert_eq!(reason(HUNG_UP), "Could not read from remote repository.", "with nothing better to say");
        assert_eq!(
            reason(
                "remote: Permission to studio/site.git denied to ana-ruiz.\n\
                 fatal: unable to access 'https://github.com/studio/site.git/': The requested URL returned error: 403"
            ),
            "Permission to studio/site.git denied to ana-ruiz.",
            "the same refusal over HTTPS"
        );

        // Failures with nothing to do with the connection read as they always did.
        assert_eq!(
            reason("warning: something\nfatal: Not possible to fast-forward, aborting.\n"),
            "Not possible to fast-forward, aborting."
        );
        assert_eq!(
            reason("To github.com:studio/site.git\n ! [rejected] main -> main\nerror: failed to push some refs\n"),
            "failed to push some refs"
        );
        assert_eq!(
            reason("fatal: unable to access 'https://github.com/a/b.git/': Could not resolve host: github.com"),
            "unable to access 'https://github.com/a/b.git/': Could not resolve host: github.com"
        );
        assert_eq!(reason("\n  a hook said no\nand why\n"), "a hook said no");
        assert_eq!(reason(" \n"), "git failed");
    }
}
