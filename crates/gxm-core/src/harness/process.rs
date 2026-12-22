//! A CLI may start tool processes that keep working or hold either pipe open after its exit.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead as _, Read};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, getpgid};

const MAX_LINE: u64 = 32 * 1024 * 1024;
const TAIL: usize = 8192;

pub(super) struct Process {
    pub child: Child,
    pub group: Group,
    stderr: mpsc::Receiver<String>,
}

#[derive(Clone, Debug)]
pub(super) struct Group(Arc<Mutex<Option<Owner>>>);

#[derive(Debug)]
struct Owner {
    leader: Pid,
    tools: BTreeMap<Pid, BTreeSet<Pid>>,
}

impl Owner {
    fn remember_tools(&mut self) {
        if getpgid(Some(self.leader)) != Ok(self.leader) {
            return;
        }
        #[cfg(target_os = "linux")]
        if std::path::Path::new("/proc/thread-self/children").exists() {
            return self.collect(thread_children);
        }
        self.collect(ps_children());
    }

    fn collect(&mut self, children: impl Fn(Pid) -> Vec<Pid>) {
        let mut pending = vec![self.leader];
        let mut seen = BTreeSet::from([self.leader]);
        while let Some(parent) = pending.pop() {
            for pid in children(parent) {
                if !seen.insert(pid) {
                    continue;
                }
                pending.push(pid);
                // Never target a group just because a child joined it. Its
                // leader must itself be a descendant of this session.
                if let Ok(group) = getpgid(Some(pid)) {
                    if group == pid && pid.as_raw() > 1 {
                        self.tools.entry(group).or_default();
                    }
                    if let Some(members) = self.tools.get_mut(&group) {
                        members.insert(pid);
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn thread_children(pid: Pid) -> Vec<Pid> {
    let mut ids = Vec::new();
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else { return ids };
    // The thread that spawned the child may be a runtime worker.
    for task in tasks.flatten() {
        if let Ok(text) = std::fs::read_to_string(task.path().join("children")) {
            ids.extend(text.split_whitespace().filter_map(|s| s.parse().ok()).map(Pid::from_raw));
        }
    }
    ids
}

fn ps_children() -> impl Fn(Pid) -> Vec<Pid> {
    let mut by_parent = BTreeMap::<Pid, Vec<Pid>>::new();
    if let Ok(output) = Command::new("/bin/ps").env_clear().args(["-axo", "pid=,ppid="]).output() {
        for row in String::from_utf8_lossy(&output.stdout).lines() {
            let mut ids = row.split_whitespace().filter_map(|s| s.parse().ok()).map(Pid::from_raw);
            if let (Some(pid), Some(parent)) = (ids.next(), ids.next()) {
                by_parent.entry(parent).or_default().push(pid);
            }
        }
    }
    move |pid| by_parent.get(&pid).cloned().unwrap_or_default()
}

fn running(tool: Pid, members: &BTreeSet<Pid>) -> bool {
    members.iter().any(|pid| getpgid(Some(*pid)) == Ok(tool))
}

impl Group {
    /// An agent that exits by itself leaves its tools with no parent to find them by, so they're
    /// noted while it runs. A finished tool is forgotten: its id can become another program's.
    pub fn track(&self, working: bool) {
        if let Some(owner) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            owner.tools.retain(|tool, members| running(*tool, members));
            if working {
                owner.remember_tools();
            }
        }
    }

    /// Once interrupted, the provider can exit and leave tools reparented.
    pub fn closing(&self) {
        if let Some(owner) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            owner.remember_tools();
        }
    }

    pub fn kill(&self) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut owner) = slot.take() {
            owner.remember_tools();
            for (tool, members) in owner.tools {
                if running(tool, &members) {
                    killpg(tool, Signal::SIGKILL).ok();
                }
            }
            killpg(owner.leader, Signal::SIGKILL).ok();
        }
    }
}

/// One launch may run the login shell, a status check and a catalog probe before
/// starting a session. Cancelling it also prevents any later step from spawning.
#[derive(Clone, Debug)]
pub struct Startup(Arc<Mutex<Option<Vec<Group>>>>);

static DESKTOP: OnceLock<Startup> = OnceLock::new();

/// Arm process-wide cleanup before opening any desktop windows. Use the returned
/// function only when a forced exit will skip all the windows' shutdown handlers.
pub fn emergency_shutdown() -> impl FnOnce() {
    let desktop = DESKTOP.get_or_init(Startup::default);
    move || desktop.cancel()
}

impl Default for Startup {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Some(Vec::new()))))
    }
}

impl Startup {
    pub fn bind(&self, env: &crate::env::Env) -> crate::env::Env {
        let mut scoped = env.clone();
        scoped.agent_startup = Some(self.clone());
        scoped
    }

    pub fn cancel(&self) {
        if let Some(groups) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            for group in groups {
                group.kill();
            }
        }
    }
}

impl Process {
    pub fn spawn(env: &crate::env::Env, cmd: &mut Command) -> io::Result<Self> {
        let mut scopes = [env.agent_startup.as_ref(), DESKTOP.get()]
            .map(|scope| scope.map(|s| s.0.lock().unwrap_or_else(|e| e.into_inner())));
        if scopes.iter().flatten().any(|scope| scope.is_none()) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Agent startup was cancelled."));
        }
        let mut child =
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn()?;
        let owner = Owner { leader: Pid::from_raw(child.id() as i32), tools: BTreeMap::new() };
        let group = Group(Arc::new(Mutex::new(Some(owner))));
        for groups in scopes.iter_mut().flatten().filter_map(|scope| scope.as_mut()) {
            groups.retain(|group| group.0.lock().unwrap_or_else(|e| e.into_inner()).is_some());
            groups.push(group.clone());
        }
        drop(scopes);
        let (tx, stderr) = mpsc::channel();
        if let Some(mut err) = child.stderr.take() {
            std::thread::spawn(move || {
                let mut bytes = Vec::with_capacity(TAIL);
                let mut chunk = [0; TAIL];
                while let Ok(n) = err.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    bytes.drain(..(bytes.len() + n).saturating_sub(TAIL));
                    bytes.extend_from_slice(&chunk[..n]);
                }
                tx.send(String::from_utf8_lossy(&bytes).into_owned()).ok();
            });
        }
        Ok(Self { child, group, stderr })
    }

    pub fn finish(&mut self, grace: Duration) -> (Option<i32>, String) {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        self.group.kill();
        let code = self.child.wait().ok().and_then(|status| status.code());
        (code, self.stderr.recv_timeout(Duration::from_millis(100)).unwrap_or_default())
    }

    pub fn exited(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub fn read_lines(&mut self, mut on_line: impl FnMut(io::Result<String>) -> bool + Send + 'static) {
        let Some(reader) = self.child.stdout.take() else { return };
        std::thread::spawn(move || {
            let mut reader = io::BufReader::new(reader);
            loop {
                let mut line = String::new();
                match reader.by_ref().take(MAX_LINE + 1).read_line(&mut line) {
                    Ok(0) => break,
                    Ok(n) if n as u64 > MAX_LINE => {
                        on_line(Err(io::Error::other("agent message exceeds 32 MiB")));
                        break;
                    }
                    Ok(_) => {
                        line.truncate(line.trim_end_matches(['\r', '\n']).len());
                        if !on_line(Ok(line)) {
                            break;
                        }
                    }
                    Err(e) => {
                        on_line(Err(e));
                        break;
                    }
                }
            }
        });
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.group.kill();
        self.child.wait().ok();
    }
}
