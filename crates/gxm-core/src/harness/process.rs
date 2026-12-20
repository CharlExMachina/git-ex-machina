//! A CLI may start tool processes that keep working or hold either pipe open after its exit.

use std::io::{self, BufRead as _, Read};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

const MAX_LINE: u64 = 32 * 1024 * 1024;
const TAIL: usize = 8192;

pub(super) struct Process {
    pub child: Child,
    pub group: Group,
    stderr: mpsc::Receiver<String>,
}

#[derive(Clone, Debug)]
pub(super) struct Group(Arc<Mutex<Option<Pid>>>);

impl Group {
    pub fn kill(&self) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(group) = slot.take() {
            killpg(group, Signal::SIGKILL).ok();
        }
    }
}

/// One launch may run the login shell, a status check and a catalog probe before
/// starting a session. Cancelling it also prevents any later step from spawning.
#[derive(Clone, Debug)]
pub struct Startup(Arc<Mutex<Option<Vec<Group>>>>);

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
        let mut startup = env.agent_startup.as_ref().map(|s| s.0.lock().unwrap_or_else(|e| e.into_inner()));
        if matches!(startup.as_deref(), Some(None)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Agent startup was cancelled."));
        }
        let mut child =
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0).spawn()?;
        let group = Group(Arc::new(Mutex::new(Some(Pid::from_raw(child.id() as i32)))));
        if let Some(Some(groups)) = startup.as_deref_mut() {
            groups.retain(|group| group.0.lock().unwrap_or_else(|e| e.into_inner()).is_some());
            groups.push(group.clone());
        }
        drop(startup);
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
