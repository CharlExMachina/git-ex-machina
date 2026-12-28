//! A fake GitHub for a world: its GraphQL API, served on 127.0.0.1, holding pull requests,
//! reviews, threads and checks that fixtures put there, and recording the reviews the app
//! sends, so a journey can check what reached "GitHub". It also publishes git-ex-machina's own
//! releases, for the app to update itself from ([`releases`]), and serves git over HTTP to
//! whoever signs in ([`git`]).
//!
//! Only the network edge is fake. The commits a pull request points at are real commits in the
//! world's repositories, and the app reads its diff from git.

mod actions;
pub mod admin;
mod git;
mod graphql;
mod notes;
mod pull;
mod releases;
mod rest;
mod rest_more;
mod server;

use std::sync::{Arc, Mutex, MutexGuard};

use jiff::Timestamp;

use crate::World;

pub use actions::{job_id, run_id};

/// The token the world's app presents; any other is refused with a 401. A world starts signed
/// in with it, kept as a sign-in keeps it; a sign-in through the hub hands it out again.
pub const TOKEN: &str = "gxm-world-token";
/// The token a sign-in that asked for `delete_repo` too hands out: the one that may delete a
/// repository.
pub const TOKEN_DELETE: &str = "gxm-world-token-delete";
/// The one-time code every sign-in shows.
pub const USER_CODE: &str = "WDJB-MJHT";
/// How many times the app asks (a second apart) before the person has answered on
/// "github.com": long enough for a replay, in real time, to copy the code while it shows.
const POLLS_BEFORE_ANSWER: u32 = 6;

/// What the person does on github.com with a sign-in code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Approve,
    Decline,
}

/// A person on the fake GitHub.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub login: &'static str,
    pub name: &'static str,
}

pub const ANA: Person = Person { login: "ana-ruiz", name: "Ana Ruiz" };
pub const KENJI: Person = Person { login: "kenji-mori", name: "Kenji Mori" };
pub const LEA: Person = Person { login: "lea-brandt", name: "Lea Brandt" };

/// A pull request as the fake holds it.
#[derive(Clone, Debug)]
pub struct PullData {
    pub number: u64,
    pub title: String,
    pub body: String,
    pub merged: bool,
    /// Opened as a draft, not yet ready for review.
    pub draft: bool,
    pub author: Person,
    pub head_ref: String,
    pub fork_owner: Option<&'static str>,
    pub head_sha: String,
    pub base_ref: String,
    pub merge_commit: Option<String>,
    pub created: Timestamp,
    pub commits: u32,
    /// Who's asked to review it, and when they were last asked.
    pub requested: Vec<Request>,
    pub reviews: Vec<ReviewData>,
    pub comments: Vec<CommentData>,
    pub threads: Vec<ThreadData>,
    pub checks: Vec<CheckData>,
}

impl PullData {
    /// An open pull request from `head`, at `head_sha`, into main, with nothing said on it yet and
    /// no checks.
    pub fn new(number: u64, author: Person, head: &str, head_sha: &str, created: Timestamp) -> PullData {
        PullData {
            number,
            title: format!("Pull {number}"),
            body: String::new(),
            merged: false,
            draft: false,
            author,
            head_ref: head.to_owned(),
            fork_owner: None,
            head_sha: head_sha.to_owned(),
            base_ref: "main".to_owned(),
            merge_commit: None,
            created,
            commits: 1,
            requested: Vec::new(),
            reviews: Vec::new(),
            comments: Vec::new(),
            threads: Vec::new(),
            checks: Vec::new(),
        }
    }

    /// `author` submits `verdict` on its current commit at `at`.
    pub fn review(&mut self, author: Person, verdict: Verdict, at: Timestamp) {
        self.reviews.push(ReviewData {
            commit: Some(self.head_sha.clone()),
            id: format!("PRR_{}_{}", self.number, self.reviews.len()),
            author,
            verdict: Some(verdict),
            body: String::new(),
            at,
            sent: Vec::new(),
        });
    }
}

/// A review asked of someone.
#[derive(Clone, Debug)]
pub struct Request {
    pub person: Person,
    pub at: Timestamp,
}

#[derive(Clone, Debug)]
pub struct ReviewData {
    pub commit: Option<String>,
    pub id: String,
    pub author: Person,
    /// None while the review is pending (being written, not yet submitted).
    pub verdict: Option<Verdict>,
    pub body: String,
    pub at: Timestamp,
    /// What the app sent with it, for journeys to check.
    pub sent: Vec<SentComment>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Comment,
    Approve,
    RequestChanges,
}

#[derive(Clone, Debug)]
pub struct CommentData {
    pub author: Person,
    pub body: String,
    pub at: Timestamp,
    /// The review a thread comment belongs to; a pending review's comments aren't public yet.
    pub review: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ThreadData {
    pub id: String,
    pub path: String,
    pub line: u32,
    /// `LEFT` or `RIGHT`, as GitHub names a diff's sides.
    pub side: &'static str,
    pub resolved: bool,
    pub comments: Vec<CommentData>,
}

#[derive(Clone, Debug)]
pub struct CheckData {
    pub name: String,
    pub passed: bool,
    pub title: String,
    pub seconds: i64,
    /// Asked to run again and not finished yet: GitHub shows it queued.
    pub queued: bool,
    /// Which of the pull request's workflow runs it's a job of, counting from 0.
    pub workflow: u32,
    /// That run's workflow, `CI`, and what started it, `pull_request`, as GitHub names them.
    pub workflow_name: &'static str,
    pub event: &'static str,
    /// What reports it. The workflow fields above mean something only for a GitHub Actions job.
    pub reporter: Reporter,
}

impl CheckData {
    /// A finished job of the pull request's CI.
    pub fn new(name: &str, passed: bool) -> CheckData {
        CheckData {
            name: name.to_owned(),
            passed,
            title: String::new(),
            seconds: 60,
            queued: false,
            workflow: 0,
            workflow_name: "CI",
            event: "pull_request",
            reporter: Reporter::Actions,
        }
    }
}

/// What reports a check, which decides how GitHub's answer describes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reporter {
    /// A job of the pull request's GitHub Actions run `workflow`, with its id ([`job_id`]).
    Actions,
    /// The same, but GitHub's answer leaves the job's id out.
    ActionsUnnumbered,
    /// Another app's check run. It has an id of its own and no workflow run, and its id names no
    /// GitHub Actions job.
    App,
    /// A commit status, as older integrations report.
    Status,
}

/// A comment a review carried: a new thread on a line, or a reply to `thread`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentComment {
    pub path: String,
    pub line: Option<u32>,
    pub body: String,
    pub thread: Option<String>,
}

/// A submitted review, for checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentReview {
    pub author: String,
    pub verdict: Verdict,
    pub body: String,
    pub comments: Vec<SentComment>,
}

struct State {
    /// Where the world's remotes are, and git's environment there: merging happens in them.
    remotes: std::path::PathBuf,
    env: gxm_core::env::Env,
    now: Timestamp,
    viewer: Person,
    repos: Vec<(String, String, Vec<PullData>)>,
    accessible: Vec<(String, bool)>,
    next_id: u32,
    /// How the coming sign-ins go, in order; any past these are approved.
    sign_ins: std::collections::VecDeque<Answer>,
    /// The sign-in under way: its answer, how many more asks see "pending", and whether it
    /// asked for `delete_repo`.
    signing_in: Option<(Answer, u32, bool)>,
    /// Each repository's settings, made when first asked for (see [`admin`]).
    settings: Vec<((String, String), admin::Settings)>,
    /// Repositories renamed: their old name and the new one.
    renamed: Vec<((String, String), String)>,
    /// git-ex-machina's releases, oldest first.
    releases: Vec<releases::ReleaseData>,
    /// How many of the coming downloads arrive damaged.
    damaged: u32,
    /// The API root, for the download links a release hands out.
    url: String,
    /// The checks asked to run again, in order: `owner/name`, the pull request, the check.
    reruns: Vec<(String, u64, String)>,
    /// Every ask that reached GitHub Actions, refused ones too: `owner/name`, `jobs/<id>`.
    asked: Vec<(String, String)>,
    /// Pull requests whose checks answer each next page with the same cursor: `owner/name`, the
    /// number, and how many such pages it has answered.
    looping: Vec<(String, u64, u32)>,
    /// Reviews asked of teams.
    team_requests: Vec<TeamRequest>,
    /// Pull requests GitHub is still working out whether it can merge: `owner/name`, the number.
    computing: Vec<(String, u64)>,
    /// Forks: their owner and name, and who owns the repository of that name they came from.
    parents: Vec<((String, String), String)>,
    /// The token may not read the organisation, so any question about a team fails.
    no_org_access: bool,
    /// Operations answered with a fixed body, whatever is asked: the operation (empty for every
    /// one) and the body.
    scripted: Vec<(String, String)>,
    /// Every ask to run a check again is refused with this status and message.
    refuse_reruns: Option<(u16, &'static str)>,
    git_sign_ins: Vec<String>,
}

/// A review asked of a team.
struct TeamRequest {
    repo: String,
    number: u64,
    team: &'static str,
    at: Timestamp,
}

/// The world's GitHub. Stops when the world is dropped.
pub struct Hub {
    state: Arc<Mutex<State>>,
    server: server::Server,
}

impl Hub {
    pub(crate) fn start(env: gxm_core::env::Env, remotes: std::path::PathBuf) -> Hub {
        let now = env.now();
        let state = Arc::new(Mutex::new(State {
            remotes,
            env,
            now,
            viewer: ANA,
            repos: Vec::new(),
            accessible: Vec::new(),
            next_id: 1,
            sign_ins: std::collections::VecDeque::new(),
            signing_in: None,
            settings: Vec::new(),
            renamed: Vec::new(),
            releases: Vec::new(),
            damaged: 0,
            url: String::new(),
            reruns: Vec::new(),
            asked: Vec::new(),
            looping: Vec::new(),
            team_requests: Vec::new(),
            computing: Vec::new(),
            parents: Vec::new(),
            no_org_access: false,
            scripted: Vec::new(),
            refuse_reruns: None,
            git_sign_ins: Vec::new(),
        }));
        let shared = Arc::clone(&state);
        let server = server::Server::start(move |req| {
            if let Some(reply) = git::answer(&shared, &req) {
                return reply;
            }
            let body = String::from_utf8_lossy(&req.body);
            // Signing in, and a public repository's releases, are done without a token.
            if req.method == "POST" && req.path.starts_with("/login/") {
                let mut s = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                return sign_in(&mut s, &req.path, &body).into();
            }
            // The photo host must never see the API token.
            if req.method == "GET" && req.path == "/avatar.png" && req.authorization.is_none() {
                let photo = include_bytes!("avatar.png");
                return server::Reply {
                    status: 200,
                    body: photo.to_vec(),
                    content_type: "image/png".to_owned(),
                    paced: false,
                };
            }
            // Releases are public, as GitHub's are: no token.
            if req.method == "GET" && (req.path.starts_with("/releases/") || req.path.ends_with("/releases/latest")) {
                let mut s = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                return releases::answer(&mut s, &req.path);
            }
            let token = req.authorization.as_deref().and_then(|a| a.strip_prefix("bearer "));
            if token != Some(TOKEN) && token != Some(TOKEN_DELETE) {
                return (401, r#"{"message":"Bad credentials"}"#.to_owned()).into();
            }
            let mut s = shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if req.method == "POST" && req.path == "/graphql" {
                let scripted = s
                    .scripted
                    .iter()
                    .find(|(op, _)| op.is_empty() || body.contains(&format!("\"operationName\":\"{op}\"")));
                if let Some((_, body)) = scripted {
                    return (200, body.clone()).into();
                }
                return (200, graphql::answer(&mut s, &body).to_string()).into();
            }
            if let Some(answer) = actions::answer(&mut s, &req.method, &req.path) {
                return answer.into();
            }
            rest::answer(&mut s, &req.method, &req.path, &body, token == Some(TOKEN_DELETE)).into()
        })
        .unwrap_or_else(|e| panic!("gxm-world couldn't start its GitHub: {e}"));
        let hub = Hub { state, server };
        let url = hub.url();
        hub.lock().url = url;
        hub
    }

    /// The hub of `w`.
    pub fn of(w: &World) -> &Hub {
        w.hub()
    }

    /// The API root the app talks to.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.server.port)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// How the next sign-ins go, in order.
    pub fn answer_sign_ins(&self, answers: &[Answer]) {
        self.lock().sign_ins.extend(answers);
    }

    /// Publishes git-ex-machina `version` with these notes, carrying `bytes` as this machine's
    /// build, named `asset` (see `gxm_core::update::asset_name`).
    pub fn publish(&self, version: &str, notes: &str, asset: &str, bytes: Vec<u8>) {
        self.lock().releases.push(releases::ReleaseData {
            version: version.to_owned(),
            notes: notes.to_owned(),
            asset: asset.to_owned(),
            bytes,
        });
    }

    /// The next `n` downloads of a build arrive damaged: their bytes don't match the digest.
    pub fn damage_downloads(&self, n: u32) {
        self.lock().damaged = n;
    }

    /// Adds a pull request to `owner/name`.
    pub fn add_pull(&self, owner: &str, name: &str, pull: PullData) {
        let mut s = self.lock();
        match s.repos.iter_mut().find(|(o, n, _)| o == owner && n == name) {
            Some((_, _, pulls)) => pulls.push(pull),
            None => s.repos.push((owner.to_owned(), name.to_owned(), vec![pull])),
        }
    }

    /// Who's signed in to the world's GitHub from now on (Ana unless a fixture says otherwise).
    pub fn set_viewer(&self, viewer: Person) {
        self.lock().viewer = viewer;
    }

    /// `owner/name`'s settings as they stand, once anything has read or set them.
    pub fn settings(&self, owner: &str, name: &str) -> Option<admin::Settings> {
        self.lock().settings_mut(owner, name).map(|s| s.clone())
    }

    /// The viewer's accessible GitHub repositories, by full name and whether private.
    pub fn repositories(&self, repos: &[(&str, bool)]) {
        self.lock().accessible = repos.iter().map(|(name, private)| ((*name).to_owned(), *private)).collect();
    }

    /// Changes `owner/name`'s settings, as a fixture sets a repository up.
    pub fn edit_settings(&self, owner: &str, name: &str, edit: impl FnOnce(&mut admin::Settings)) {
        let mut s = self.lock();
        match s.settings_mut(owner, name) {
            Some(settings) => edit(settings),
            None => panic!("the world has no repository {owner}/{name} to set up"),
        }
    }

    /// Whether a pull request has been merged, and the commit merging made.
    pub fn merged(&self, owner: &str, name: &str, number: u64) -> Option<String> {
        let s = self.lock();
        graphql::find(&s, owner, name, number).filter(|p| p.merged).and_then(|p| p.merge_commit.clone())
    }

    /// Asks `person` to review a pull request at `at`, again if they were asked before.
    pub fn request_review(&self, owner: &str, name: &str, number: u64, person: Person, at: Timestamp) {
        self.edit_pull(owner, name, number, |p| {
            p.requested.retain(|r| r.person != person);
            p.requested.push(Request { person, at });
        });
    }

    /// Asks `team` of the owning organisation to review a pull request at `at`.
    pub fn request_team(&self, owner: &str, name: &str, number: u64, team: &'static str, at: Timestamp) {
        self.lock().team_requests.push(TeamRequest { repo: format!("{owner}/{name}"), number, team, at });
    }

    /// The token may not read the organisation from now on, as one made without `read:org`:
    /// GitHub then refuses any query that asks about a team.
    pub fn deny_org_access(&self) {
        self.lock().no_org_access = true;
    }

    /// Whether GitHub is still working out if a pull request can merge, as it is for a while after
    /// every push.
    pub fn set_computing(&self, owner: &str, name: &str, number: u64, computing: bool) {
        let mut s = self.lock();
        let which = (format!("{owner}/{name}"), number);
        s.computing.retain(|c| *c != which);
        if computing {
            s.computing.push(which);
        }
    }

    /// Makes `owner/name` a fork of `parent`'s repository of the same name.
    pub fn fork(&self, owner: &str, name: &str, parent: &str) {
        self.lock().parents.push(((owner.to_owned(), name.to_owned()), parent.to_owned()));
    }

    /// Answers the GraphQL `operation` (every one, when it's empty) with exactly `body` from now
    /// on, as a broken GitHub or a proxy in between might. None goes back to real answers.
    pub fn script(&self, operation: &str, body: Option<&str>) {
        let mut s = self.lock();
        s.scripted.retain(|(op, _)| op != operation);
        s.scripted.extend(body.map(|b| (operation.to_owned(), b.to_owned())));
    }

    /// Refuses every ask to run a check again with `status` and GitHub's `message`, from now on.
    pub fn refuse_reruns(&self, status: u16, message: &'static str) {
        self.lock().refuse_reruns = Some((status, message));
    }

    /// Changes a pull request as someone on github.com does.
    pub fn edit_pull(&self, owner: &str, name: &str, number: u64, edit: impl FnOnce(&mut PullData)) {
        let mut s = self.lock();
        let p = graphql::find_mut(&mut s, owner, name, number)
            .unwrap_or_else(|| panic!("the world's GitHub has no {owner}/{name}#{number}"));
        edit(p);
    }

    /// Points a pull request at a new head commit, as a push to its branch does.
    pub fn moved(&self, owner: &str, name: &str, number: u64, head_sha: &str) {
        self.edit_pull(owner, name, number, |p| head_sha.clone_into(&mut p.head_sha));
    }

    /// The checks asked to run again on a pull request, in order, by name.
    pub fn reruns(&self, owner: &str, name: &str, number: u64) -> Vec<String> {
        let repo = format!("{owner}/{name}");
        self.lock().reruns.iter().filter(|(r, n, _)| *r == repo && *n == number).map(|(_, _, c)| c.clone()).collect()
    }

    /// What reached GitHub Actions on `owner/name`, in order, refused asks too: `jobs/<id>` for
    /// one job, `runs/<id>` for a workflow run's failed jobs.
    pub fn actions_asked(&self, owner: &str, name: &str) -> Vec<String> {
        let repo = format!("{owner}/{name}");
        self.lock().asked.iter().filter(|(r, _)| *r == repo).map(|(_, a)| a.clone()).collect()
    }

    /// From now on, a pull request's checks answer every next page with the cursor they were
    /// asked with, as a broken GitHub might. A client that trusts it would never finish; past a
    /// hundred pages the fake gives up with an error instead of answering it forever.
    pub fn loop_check_pages(&self, owner: &str, name: &str, number: u64) {
        self.lock().looping.push((format!("{owner}/{name}"), number, 0));
    }

    /// The reviews submitted on a pull request, oldest first.
    pub fn reviews(&self, owner: &str, name: &str, number: u64) -> Vec<SentReview> {
        let s = self.lock();
        let Some(p) = graphql::find(&s, owner, name, number) else { return Vec::new() };
        p.reviews
            .iter()
            .filter_map(|r| {
                Some(SentReview {
                    author: r.author.login.to_owned(),
                    verdict: r.verdict?,
                    body: r.body.clone(),
                    comments: r.sent.clone(),
                })
            })
            .collect()
    }
}

/// The device flow's two endpoints: a code, then "pending" until the scripted answer.
fn sign_in(s: &mut State, path: &str, form: &str) -> (u16, String) {
    match path {
        "/login/device/code" => {
            let answer = s.sign_ins.pop_front().unwrap_or(Answer::Approve);
            let delete = form.split('&').any(|f| f.starts_with("scope=") && f.contains("delete_repo"));
            s.signing_in = Some((answer, POLLS_BEFORE_ANSWER, delete));
            let body = format!(
                r#"{{"device_code":"device-1","user_code":"{USER_CODE}","verification_uri":"https://github.com/login/device","expires_in":900,"interval":1}}"#
            );
            (200, body)
        }
        "/login/oauth/access_token" => match &mut s.signing_in {
            Some((_, polls, _)) if *polls > 0 => {
                *polls -= 1;
                (200, r#"{"error":"authorization_pending"}"#.to_owned())
            }
            Some((Answer::Approve, _, delete)) => {
                let (token, scope) =
                    if *delete { (TOKEN_DELETE, "repo,read:org,delete_repo") } else { (TOKEN, "repo,read:org") };
                s.signing_in = None;
                (200, format!(r#"{{"access_token":"{token}","token_type":"bearer","scope":"{scope}"}}"#))
            }
            Some((Answer::Decline, _, _)) => {
                s.signing_in = None;
                (200, r#"{"error":"access_denied"}"#.to_owned())
            }
            None => (200, r#"{"error":"expired_token"}"#.to_owned()),
        },
        _ => (404, r#"{"message":"Not Found"}"#.to_owned()),
    }
}

/// The ids of the people the world's GitHub knows; anyone else gets one from their login.
const PEOPLE: &[(&str, u64)] = &[("ana-ruiz", 1), ("kenji-mori", 2), ("lea-brandt", 3), ("jo-park", 4), ("sam-lee", 5)];

/// A login's id on the world's GitHub.
pub(crate) fn user_id(login: &str) -> u64 {
    PEOPLE
        .iter()
        .find(|(l, _)| *l == login)
        .map_or_else(|| 100 + login.bytes().map(u64::from).sum::<u64>(), |(_, id)| *id)
}

/// The login an id belongs to, for the people the world knows.
pub(crate) fn login_of(id: u64) -> Option<String> {
    PEOPLE.iter().find(|(_, i)| *i == id).map(|(l, _)| (*l).to_owned())
}
