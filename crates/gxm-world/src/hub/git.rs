//! Git over HTTP, as GitHub serves it: the world's `github.com` repositories at
//! `/owner/name.git`. All of them are private, so every request signs in with the token.

use std::io::Write as _;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};

use base64::Engine as _;

use super::server::{Reply, Request};
use super::{Hub, State, TOKEN};

impl Hub {
    /// Who git signed in as, in order, as `user:password`.
    pub fn git_sign_ins(&self) -> Vec<String> {
        self.lock().git_sign_ins.clone()
    }
}

/// The answer to a request git made, or None for any other request.
pub(super) fn answer(state: &Mutex<State>, req: &Request) -> Option<Reply> {
    let (path, query) = req.path.split_once('?').unwrap_or((&req.path, ""));
    let (repository, ask) = path.trim_start_matches('/').split_once(".git/")?;
    let sign_in = req.authorization.as_deref().and_then(|a| a.strip_prefix("Basic ")).and_then(|basic| {
        let decoded = base64::engine::general_purpose::STANDARD.decode(basic).ok()?;
        String::from_utf8(decoded).ok()
    });
    let (env, bare) = {
        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
        s.git_sign_ins.extend(sign_in.clone());
        (s.env.clone(), s.remotes.join("github.com").join(format!("{repository}.git")))
    };
    let text = |status, says: &str| {
        Some(Reply { status, body: says.as_bytes().to_vec(), kind: "text/plain".to_owned(), paced: false })
    };
    if sign_in.is_none_or(|s| s.split_once(':').is_none_or(|(_, password)| password != TOKEN)) {
        return text(401, "Invalid username or token.");
    }
    let advertise = ask == "info/refs";
    let service = if advertise { query.strip_prefix("service=git-") } else { ask.strip_prefix("git-") };
    let Some(service @ ("upload-pack" | "receive-pack")) = service.filter(|_| bare.is_dir()) else {
        return text(404, "Repository not found.");
    };
    let mut args = vec![service, "--stateless-rpc"];
    let mut body = Vec::new();
    if advertise {
        args.push("--advertise-refs");
        let line = format!("# service=git-{service}\n");
        body = format!("{:04x}{line}0000", line.len() + 4).into_bytes();
    }
    args.push(".");
    let mut git = gxm_core::git::command(&env, &bare, &args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("gxm-world couldn't run git {service}: {e}"));
    if let Some(mut stdin) = git.stdin.take() {
        // Git may finish without reading everything it was sent.
        stdin.write_all(&req.body).ok();
    }
    let said = git.wait_with_output().unwrap_or_else(|e| panic!("gxm-world couldn't read git {service}: {e}"));
    body.extend(said.stdout);
    let kind = format!("application/x-git-{service}-{}", if advertise { "advertisement" } else { "result" });
    Some(Reply { status: 200, body, kind, paced: false })
}
