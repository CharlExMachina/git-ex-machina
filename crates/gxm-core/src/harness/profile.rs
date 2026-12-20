//! Profile metadata belongs to the person, never to the repository receiving a prompt.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Catalog, ConfigBinding, Driver, Harness, Start, probe};
use crate::env::{Env, is_executable};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub harness: Harness,
    pub name: String,
    pub binary: Option<PathBuf>,
    pub config_dir: Option<PathBuf>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Profile {
    pub fn default_for(harness: Harness) -> Self {
        Self { harness, name: "Default".into(), binary: None, config_dir: None, model: None, effort: None }
    }

    fn normalize(&mut self, env: &Env) -> Result<(), String> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() || self.name.chars().any(char::is_control) || self.name.len() > 80 {
            return Err("Give this profile a short name.".into());
        }
        for path in [&mut self.binary, &mut self.config_dir].into_iter().flatten() {
            if path.starts_with("~") {
                *path = env.home.join(path.strip_prefix("~").map_err(|e| e.to_string())?);
            }
            if !path.is_absolute() {
                return Err(format!("Use an absolute path or ~/ for {}.", path.display()));
            }
        }
        normalize_option(&mut self.model, "model")?;
        normalize_option(&mut self.effort, "effort")
    }

    pub fn catalog(&self, env: &Env) -> Result<Catalog, String> {
        let (context, program) = self.resolve(env)?;
        self.harness.driver().catalog(&context, &program)
    }

    pub fn login_command(&self) -> String {
        let d = self.harness.driver();
        let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
        let program = self.binary.as_deref().map(quote).unwrap_or_else(|| d.binary().to_owned());
        let start = match (&self.config_dir, d.config_binding()) {
            (Some(dir), ConfigBinding::Environment(name)) => format!("env {name}={} {program}", quote(dir)),
            (Some(dir), ConfigBinding::Argument(flag)) => format!("{program} {flag} {}", quote(dir)),
            (None, _) => program,
        };
        format!("{start} {}", d.login_args().join(" "))
    }

    /// The provider owns the terminal and the entire login exchange.
    pub fn login(&self, env: &Env) -> Result<(), String> {
        self.login_with(env, None)
    }

    pub fn login_with(&self, env: &Env, option: Option<&str>) -> Result<(), String> {
        let d = self.harness.driver();
        if let Some(flag) = option
            && !d.login_flags().contains(&flag)
        {
            return Err(format!("{} does not offer {flag:?} for sign-in.", d.name()));
        }
        let (context, program) = self.resolve(env)?;
        let mut cmd = probe::command(&context, &program);
        let exit = cmd.current_dir(&env.home).args(d.login_args()).args(option).status().map_err(|e| e.to_string())?;
        if exit.success() { Ok(()) } else { Err(format!("{} sign-in ended with {exit}.", self.harness.name())) }
    }

    pub(super) fn resolve(&self, env: &Env) -> Result<(Env, PathBuf), String> {
        env.off_ui_thread(&format_args!("finding {}", self.harness.name()));
        let driver = self.harness.driver();
        let mut context = env.clone();
        // Empty and relative PATH entries can resolve inside an untrusted checkout.
        context.path.retain(|p| p.is_absolute());
        if !env.isolated {
            extend(&mut context.path, env.login_path.get_or_init(|| login_path(env)).iter().cloned());
            extend(
                &mut context.path,
                [
                    env.home.join(".local/bin"),
                    env.home.join(".npm-global/bin"),
                    env.home.join(".bun/bin"),
                    env.home.join(".volta/bin"),
                    env.home.join(".local/share/pnpm"),
                    env.home.join(".cargo/bin"),
                    PathBuf::from("/opt/homebrew/bin"),
                    PathBuf::from("/usr/local/bin"),
                    PathBuf::from("/usr/bin"),
                    PathBuf::from("/bin"),
                ],
            );
        }
        let program = if let Some(path) = &self.binary {
            if !path.is_absolute() || !is_executable(path) {
                return Err(format!("{} is not an executable. Check the {} profile.", path.display(), self.name));
            }
            path.clone()
        } else {
            context.which(driver.binary()).ok_or_else(|| missing(driver))?
        };
        if let Some(home) = &self.config_dir {
            if !home.is_absolute() || (home.exists() && !home.is_dir()) {
                return Err(format!("{} is not a configuration folder.", home.display()));
            }
            context.agent_config = Some((driver.config_binding(), home.clone()));
        }
        Ok((context, program))
    }

    pub(super) fn apply(&self, start: &Start) -> Result<Start, String> {
        let mut request = start.clone();
        let use_profile = request.model.is_none();
        if use_profile {
            request.model.clone_from(&self.model);
            if request.effort.is_none() {
                request.effort.clone_from(&self.effort);
            }
        }
        normalize_option(&mut request.model, "model")?;
        normalize_option(&mut request.effort, "effort")?;
        if request.prompt.trim().is_empty() {
            return Err("Enter a prompt.".into());
        }
        for id in [request.history.source(), request.history.checkpoint()].into_iter().flatten() {
            if id.is_empty()
                || id.starts_with('-')
                || matches!(id, "." | "..")
                || !id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Err("Use the session or checkpoint id the agent returned.".into());
            }
        }
        let dir = request.dir.canonicalize().map_err(|e| format!("{}: {e}", request.dir.display()))?;
        if !dir.is_dir() {
            return Err(format!("{} isn't a folder", dir.display()));
        }
        request.dir = dir;
        for path in &mut request.images {
            *path = path.canonicalize().map_err(|e| format!("{}: {e}", path.display()))?;
            if !path.is_file() {
                return Err(format!("{} isn't an image file.", path.display()));
            }
        }
        Ok(request)
    }
}

fn normalize_option(value: &mut Option<String>, name: &str) -> Result<(), String> {
    if let Some(v) = value {
        let trimmed = v.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
            *value = None;
        } else if trimmed.starts_with('-') || trimmed.chars().any(char::is_control) {
            return Err(format!("Invalid {name}."));
        } else {
            *v = trimmed.to_owned();
        }
    }
    Ok(())
}

fn missing(d: &dyn Driver) -> String {
    format!("{} (`{}`) was not found on PATH. {}", d.name(), d.binary(), d.install_hint())
}

fn extend(paths: &mut Vec<PathBuf>, extra: impl IntoIterator<Item = PathBuf>) {
    for path in extra {
        if path.is_absolute() && !paths.contains(&path) {
            paths.push(path);
        }
    }
}

fn login_path(env: &Env) -> Vec<PathBuf> {
    let Some(shell) = env.shell.as_deref().filter(|s| s.is_absolute()) else { return Vec::new() };
    let args = match shell.file_name().and_then(|s| s.to_str()) {
        Some("nu") => ["--login", "-c", "^/usr/bin/printenv PATH"].as_slice(),
        Some("sh" | "bash" | "dash" | "zsh" | "ksh" | "fish") => ["-lc", "/usr/bin/printenv PATH"].as_slice(),
        _ => return Vec::new(),
    };
    let Ok(output) = probe::output(env, shell, args, Duration::from_secs(3)) else { return Vec::new() };
    output.lines().last().map(|s| std::env::split_paths(s).collect()).unwrap_or_default()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub preferred: Option<Harness>,
    active: BTreeMap<Harness, String>,
    profiles: Vec<Profile>,
}

impl Settings {
    pub fn active(&self, h: Harness) -> Profile {
        self.active.get(&h).and_then(|name| self.profile(h, name)).unwrap_or_else(|| Profile::default_for(h))
    }

    pub fn profile(&self, h: Harness, name: &str) -> Option<Profile> {
        self.profiles
            .iter()
            .find(|p| p.harness == h && p.name == name)
            .cloned()
            .or_else(|| (name == "Default").then(|| Profile::default_for(h)))
    }

    pub fn profiles(&self, h: Harness) -> Vec<Profile> {
        let mut profiles: Vec<_> = self.profiles.iter().filter(|p| p.harness == h).cloned().collect();
        if !profiles.iter().any(|p| p.name == "Default") {
            profiles.insert(0, Profile::default_for(h));
        }
        profiles
    }
}

pub fn settings(env: &Env) -> Result<Settings, String> {
    let path = env.config_dir.join("agents.json");
    env.off_ui_thread(&format_args!("reading {}", path.display()));
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut saved: Settings = serde_json::from_str(&text).map_err(|e| format!("Check {}: {e}", path.display()))?;
    for profile in &mut saved.profiles {
        profile.normalize(env)?;
    }
    for (h, name) in &saved.active {
        if saved.profile(*h, name).is_none() {
            return Err(format!("Missing {} profile {name}.", h.name()));
        }
    }
    Ok(saved)
}

pub fn choice(env: &Env) -> Option<Harness> {
    settings(env).ok()?.preferred
}

pub fn prefer(env: &Env, harness: Harness) -> Result<(), String> {
    change(env, |s| s.preferred = Some(harness))
}

pub fn configure(env: &Env, mut profile: Profile) -> Result<(), String> {
    profile.normalize(env)?;
    change(env, |s| {
        s.active.insert(profile.harness, profile.name.clone());
        s.profiles.retain(|p| p.harness != profile.harness || p.name != profile.name);
        s.profiles.push(profile);
    })
}

fn change(env: &Env, edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
    let path = env.config_dir.join("agents.json");
    env.off_ui_thread(&format_args!("updating {}", path.display()));
    let why = |e: io::Error| format!("{}: {e}", path.display());
    fs::create_dir_all(&env.config_dir).map_err(why)?;
    let lock =
        OpenOptions::new().create(true).truncate(false).write(true).open(path.with_extension("lock")).map_err(why)?;
    lock.lock().map_err(why)?;
    let mut saved = settings(env)?;
    edit(&mut saved);
    write_json(&path, &saved).map_err(why)
}

pub(super) fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| io::Error::other("missing config directory"))?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&file, value)?;
    writeln!(file)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}
