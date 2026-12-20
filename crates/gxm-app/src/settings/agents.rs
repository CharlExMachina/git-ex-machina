use gxm_core::env::Env;
use gxm_core::harness::{Harness, Profile};
use rune::TextEdit;

#[derive(Default)]
pub struct ProfileDraft {
    pub harness: Option<Harness>,
    pub new: bool,
    pub name: TextEdit,
    pub binary: TextEdit,
    pub config: TextEdit,
    pub model: TextEdit,
    pub effort: TextEdit,
}

impl ProfileDraft {
    pub fn edit(env: &Env, profile: &Profile) -> Self {
        let path = |p: &std::path::PathBuf| TextEdit::new(env.tilde(p));
        Self {
            harness: Some(profile.harness),
            new: false,
            name: TextEdit::new(&profile.name),
            binary: profile.binary.as_ref().map(path).unwrap_or_default(),
            config: profile.config_dir.as_ref().map(path).unwrap_or_default(),
            model: TextEdit::new(profile.model.as_deref().unwrap_or_default()),
            effort: TextEdit::new(profile.effort.as_deref().unwrap_or_default()),
        }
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
