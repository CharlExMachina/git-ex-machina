//! Login is an interactive invocation of the selected CLI. Only the provider handles credentials.

use std::io::Write;

use gxm_core::env::Env;
use gxm_core::harness::{self, Harness, Profile, Settings};
use serde_json::json;

use super::{
    args,
    screen::{clean, json_line},
};

pub fn selected(settings: &Settings, h: Harness, name: Option<&str>) -> Result<Profile, String> {
    match name {
        Some(name) => settings
            .profile(h, name)
            .ok_or_else(|| format!("No {} profile named {name:?}. Run gxm agents profiles.", h.name())),
        None => Ok(settings.active(h)),
    }
}

pub fn profiles(env: &Env, args: &[String], out: &mut impl Write) -> Result<(), String> {
    let json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return Err("Usage: gxm agents profiles [--json]".into()),
    };
    let settings = harness::settings(env)?;
    let mut items = Vec::new();
    for h in Harness::ALL {
        let active = settings.active(h);
        for p in settings.profiles(h) {
            if json {
                items.push(json!({"agent":h.id(),"name":p.name,"active":p==active,"model":p.model,"effort":p.effort,"binary":p.binary,"configDir":p.config_dir}));
            } else {
                let mark = if p == active { "★" } else { " " };
                line(out, &format!("{mark} {:<12} {}", h.id(), p.name))?;
            }
        }
    }
    if json {
        json_line(out, &json!(items).to_string())?;
    }
    Ok(())
}

pub fn run(env: &Env, args: &[String], out: &mut impl Write) -> Result<(), String> {
    let [action, name, rest @ ..] = args else {
        return Err("Give the agent name, e.g. gxm agents models codex.".into());
    };
    let h = args::named(name)?;
    let login = action == "login";
    let mut profile = None;
    let mut option = None;
    let mut json = false;
    let mut remaining = rest.iter().map(String::as_str);
    while let Some(arg) = remaining.next() {
        match arg {
            "--profile" if profile.is_none() => {
                profile = Some(
                    remaining
                        .next()
                        .filter(|v| !v.starts_with('-') && !v.trim().is_empty())
                        .ok_or("--profile needs a name")?,
                );
            }
            "--json" if !login && !json => json = true,
            flag if login && option.is_none() && h.driver().login_flags().contains(&flag) => option = Some(flag),
            _ => return Err(format!("Invalid or repeated option {arg:?} for {action} {}.", h.id())),
        }
    }
    let p = selected(&harness::settings(env)?, h, profile)?;
    if login {
        return p.login_with(env, option);
    }
    let catalog = p.catalog(env)?;
    if json {
        let models =
            catalog.models.iter().map(|m| json!({"id":m.id,"name":m.name,"efforts":m.efforts})).collect::<Vec<_>>();
        return json_line(out, &json!({"agent":h.id(),"profile":p.name,"models":models,"modes":catalog.modes,"capabilities":h.driver().capabilities()}).to_string());
    }
    line(out, &format!("{} · {}", h.name(), p.name))?;
    let modes = catalog.modes.iter().map(|m| m.id()).collect::<Vec<_>>().join(", ");
    line(out, &format!("Permissions: {modes}"))?;
    for model in catalog.models {
        let id = if model.id.is_empty() { "default" } else { &model.id };
        let effort = if model.efforts.is_empty() { String::new() } else { format!(" · {}", model.efforts.join(", ")) };
        line(out, &format!("  {id}  {}{effort}", model.name))?;
    }
    Ok(())
}

fn line(out: &mut impl Write, text: &str) -> Result<(), String> {
    writeln!(out, "{}", clean(text)).map_err(|e| e.to_string())
}
