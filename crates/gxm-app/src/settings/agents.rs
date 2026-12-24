use std::path::PathBuf;

use gxm_core::env::Env;
use gxm_core::harness::{Harness, HarnessStatus, Profile, Settings};
use rune::TextEdit;

/// The profile open in App settings › Agents, as the person is typing it.
#[derive(Default)]
pub struct ProfileDraft {
    pub harness: Option<Harness>,
    /// The name it's saved under; None while it's being added.
    pub saved: Option<String>,
    pub name: TextEdit,
    pub binary: TextEdit,
    pub config: TextEdit,
    pub model: TextEdit,
    pub effort: TextEdit,
    /// Forgetting it waits for the person to confirm.
    pub forgetting: bool,
}

impl ProfileDraft {
    pub fn edit(env: &Env, profile: &Profile) -> Self {
        let path = |p: &PathBuf| TextEdit::new(env.tilde(p));
        Self {
            harness: Some(profile.harness),
            saved: Some(profile.name.clone()),
            name: TextEdit::new(&profile.name),
            binary: profile.binary.as_ref().map(path).unwrap_or_default(),
            config: profile.config_dir.as_ref().map(path).unwrap_or_default(),
            model: TextEdit::new(profile.model.as_deref().unwrap_or_default()),
            effort: TextEdit::new(profile.effort.as_deref().unwrap_or_default()),
            forgetting: false,
        }
    }

    pub fn add(harness: Harness) -> Self {
        Self { harness: Some(harness), ..Self::default() }
    }

    pub fn profile(&self, env: &Env, harness: Harness) -> Profile {
        let value = |s: &TextEdit| (!s.text.trim().is_empty()).then(|| s.text.trim().to_owned());
        let path =
            |s: &TextEdit| value(s).map(|p| if p.starts_with("~/") || p == "~" { env.expand(&p) } else { p.into() });
        Profile {
            harness,
            name: self.name.text.trim().to_owned(),
            binary: path(&self.binary),
            config_dir: path(&self.config),
            model: value(&self.model),
            effort: value(&self.effort),
        }
    }
}

/// Where a profile signs in: its harness's executable and config folder. Profiles that differ
/// only in model or effort share one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    harness: Harness,
    binary: Option<PathBuf>,
    config_dir: Option<PathBuf>,
}

impl Account {
    pub fn of(p: &Profile) -> Account {
        Account { harness: p.harness, binary: p.binary.clone(), config_dir: p.config_dir.clone() }
    }
}

/// The agent harnesses found on this computer, in the order the page lists them, the one the
/// person chose, if they did, and whether each saved profile's account is signed in.
#[derive(Clone, Debug)]
pub struct Agents {
    /// Each harness, as the profile it runs finds it.
    pub statuses: Vec<HarnessStatus>,
    pub settings: Settings,
    accounts: Vec<(Account, HarnessStatus)>,
}

impl Agents {
    /// Presets share an account probe. Limit simultaneous CLI launches even with many accounts.
    pub fn read(env: &Env, settings: Settings) -> Agents {
        let mut probes: Vec<(Account, Profile)> = Vec::new();
        for p in Harness::ALL.into_iter().flat_map(|h| settings.profiles(h)) {
            let account = Account::of(&p);
            if !probes.iter().any(|(a, _)| *a == account) {
                probes.push((account, p));
            }
        }
        let mut accounts = Vec::with_capacity(probes.len());
        for batch in probes.chunks(4) {
            std::thread::scope(|scope| {
                let jobs: Vec<_> = batch.iter().map(|(a, p)| (a.clone(), scope.spawn(move || p.status(env)))).collect();
                for (account, job) in jobs {
                    accounts.push((account, job.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))));
                }
            });
        }
        let found = |p: &Profile| accounts.iter().find(|(a, _)| *a == Account::of(p)).map(|(_, s)| s.clone());
        let statuses = Harness::ALL
            .into_iter()
            .map(|h| settings.active(h))
            .map(|p| found(&p).unwrap_or_else(|| p.status(env)))
            .collect();
        Agents { statuses, settings, accounts }
    }

    /// How `profile`'s account was found, if it's a saved one.
    pub fn status(&self, profile: &Profile) -> Option<&HarnessStatus> {
        self.accounts.iter().find(|(a, _)| *a == Account::of(profile)).map(|(_, s)| s)
    }

    /// A saved choice keeps prompts on the selected account, even when it signs out.
    pub fn preferred(&self) -> Option<Harness> {
        gxm_core::harness::pick(self.settings.preferred, &self.statuses)
    }
}
