//! One agent's profiles: which one runs, each one's executable and config folder, the account it
//! signs in to with the provider's own command, and the model and effort it runs with.

use gxm_core::env::Env;
use gxm_core::harness::{Auth, Catalog, Harness, HarnessStatus, Profile};
use rune::{El, col, row, text};

use super::{copy_command, parts, status_icon};
use crate::keys;
use crate::settings::{Account, Action, Agents, Event, Found, ProfileDraft, Section, What};
use crate::state::App;
use crate::theme::{Theme, ty};
use crate::ui::{self, Variant};

/// What the editor knows about the profile on screen.
pub(super) struct Editing<'a> {
    pub h: Harness,
    pub catalog: Option<&'a Result<Catalog, String>>,
    env: &'a Env,
    pub draft: &'a ProfileDraft,
    /// As typed.
    pub typed: Profile,
    /// As saved, when it's saved.
    pub saved: Option<Profile>,
    /// The account on screen is the saved one, so what was read about it holds.
    pub checked: bool,
    pub busy: bool,
}

pub(super) fn editor(s: &App, t: &Theme, agents: &Agents, h: Harness) -> Vec<El> {
    let m = &s.settings;
    let draft = &m.profile;
    let typed = draft.profile(&s.env, h);
    let saved = m.editing();
    let checked = saved.as_ref().is_some_and(|p| Account::of(p) == Account::of(&typed));
    let checking = m.reading.contains(&What::Agents);
    let busy = m.writing.is_some() || checking || m.reading.contains(&What::Models(h));
    let catalog = match m.found.get(&What::Models(h)) {
        Some(Found::Models(account, result)) if checked && account == &Account::of(&typed) => Some(result),
        _ => None,
    };
    let e = Editing { h, draft, typed, saved, checked, busy, catalog, env: &s.env };
    vec![
        parts::controls(vec![
            text(format!("{} profiles", h.name())).font(ty::BODY_STRONG).color(t.ink).grow(1.0),
            parts::button(t, "close-profiles", "Back to agents", Variant::Ghost, m.writing.is_none(), |s| {
                s.settings.profile = ProfileDraft::default();
            }),
        ]),
        choices(t, agents, &e),
        parts::group(t, "Profile", fields(t, &e)),
        account(t, agents, &e, checking),
        super::models::run_defaults(s, t, &e),
        actions(t, agents, &e),
    ]
}

/// Every saved profile, the one that runs marked, and adding another.
fn choices(t: &Theme, agents: &Agents, e: &Editing) -> El {
    let active = agents.settings.active(e.h).name;
    let mut choices = row().w_full().gap(6.0).center_y().flex_wrap();
    for p in agents.settings.profiles(e.h) {
        let open = e.draft.saved.as_deref() == Some(p.name.as_str());
        let label = if p.name == active { format!("{} · active", p.name) } else { p.name.clone() };
        let variant = if open { Variant::Secondary } else { Variant::Ghost };
        choices = choices.child(parts::button(t, &format!("profile-{}", p.name), &label, variant, !e.busy, move |s| {
            s.settings.profile = ProfileDraft::edit(&s.env, &p);
        }));
    }
    let h = e.h;
    let adding = e.draft.saved.is_none();
    let variant = if adding { Variant::Secondary } else { Variant::Ghost };
    choices.child(parts::button(t, "add-profile", "Add profile", variant, !e.busy && !adding, move |s| {
        s.settings.profile = ProfileDraft::add(h);
    }))
}

fn fields(t: &Theme, e: &Editing) -> Vec<El> {
    let enabled = !e.busy;
    let mut fields = Vec::new();
    // Default is what runs when nothing else was chosen, so it keeps its name.
    if e.draft.saved.as_deref() != Some("Default") {
        fields.push(parts::labelled(
            t,
            "Name",
            parts::field(
                t,
                "profile-name",
                &e.draft.name,
                "Work",
                enabled,
                false,
                |s| &mut s.settings.profile.name,
                None,
            ),
        ));
    }
    let find = format!("Find {} automatically", e.h.driver().binary());
    fields.push(parts::labelled(
        t,
        "Executable",
        parts::field(
            t,
            "agent-binary",
            &e.draft.binary,
            &find,
            enabled,
            false,
            |s| &mut s.settings.profile.binary,
            None,
        ),
    ));
    let home = format!("Default {}", e.h.driver().config_binding().key());
    fields.push(parts::labelled(
        t,
        "Config folder",
        parts::field(t, "agent-home", &e.draft.config, &home, enabled, false, |s| &mut s.settings.profile.config, None),
    ));
    fields.push(parts::note(t, "Use a separate config folder for each account."));
    fields
}

/// Whether the profile's account is signed in, and the provider's own command that signs in to
/// it, for this executable and config folder even when the profile can't run yet.
fn account(t: &Theme, agents: &Agents, e: &Editing, checking: bool) -> El {
    let status = e.saved.as_ref().filter(|_| e.checked).and_then(|p| agents.status(p));
    let line = match status {
        _ if checking => text("Checking…").font(ty::CAPTION).color(t.ink_muted),
        Some(st) => row().gap(8.0).center_y().child(status_icon(t, st)).child(said(t, e.h, st)),
        None => parts::note(t, "Save this profile to check its account."),
    };
    let command = e.typed.login_command(e.env);
    let sign_in = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            ui::well(t)
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .py(4.0)
                .child(text(command.clone()).font(ty::MONO).color(t.ink).wrap()),
        )
        .child(copy_command(t, "login-profile", "Copy sign-in command", command));
    let again = parts::button(t, "check-profile", "Check again", Variant::Secondary, !e.busy && e.checked, |s| {
        s.settings_event(Event::Pick(Section::Agents));
    });
    let how = format!("Sign in with {}’s own command in a terminal, then check again.", e.h.name());
    col()
        .key(keys::AGENT_ACCOUNT)
        .w_full()
        .gap(12.0)
        .child(ui::label(t, "Sign-in"))
        .child(line)
        .child(sign_in)
        .child(row().w_full().gap(12.0).center_y().child(parts::note(t, &how).grow(1.0).min_w(0.0)).child(again))
}

/// The account's state in words: who's signed in, signed out, or why it can't run.
fn said(t: &Theme, h: Harness, st: &HarnessStatus) -> El {
    let words = match (&st.auth, &st.problem) {
        (Auth::SignedIn(who), None) => {
            let who = who.as_ref().map_or_else(|| "Signed in".to_owned(), |w| format!("Signed in as {w}"));
            st.version.as_ref().map_or(who.clone(), |v| format!("{who} · {} {v}", h.name()))
        }
        (Auth::SignedOut, _) => "Signed out of this account.".to_owned(),
        (_, Some(why)) => why.clone(),
        (_, None) => format!("{} didn’t say who’s signed in.", h.name()),
    };
    let color = if st.usable() { t.ink } else { t.removed };
    text(words).font(ty::CAPTION).color(color).wrap().grow(1.0).min_w(0.0)
}

/// Saving, using and forgetting the profile, with why one is held off.
fn actions(t: &Theme, agents: &Agents, e: &Editing) -> El {
    let h = e.h;
    let typed = e.typed.clone();
    let was = e.draft.saved.clone();
    let runs = agents.settings.active(h).name;
    let active = was.as_deref() == Some(runs.as_str());
    let out = row().key(keys::AGENT_PROFILE_ACTIONS).w_full().gap(8.0).center_y();
    if e.draft.forgetting
        && let Some(saved) = e.saved.clone()
    {
        let keeps = match &saved.config_dir {
            Some(dir) => format!("{} and its sign-in stay on this computer.", e.env.tilde(dir)),
            None => "Its executable and sign-in stay on this computer.".to_owned(),
        };
        let name = saved.name.clone();
        return out
            .child(parts::note(t, &format!("Forget {name}? {keeps}")).grow(1.0).min_w(0.0))
            .child(parts::button(t, "cancel-forget", "Cancel", Variant::Ghost, true, |s| {
                s.settings.profile.forgetting = false;
            }))
            .child(parts::button(
                t,
                "confirm-forget",
                &format!("Forget {name}"),
                Variant::Danger,
                !e.busy,
                move |s| {
                    s.settings.profile.forgetting = false;
                    s.settings_do(Action::ForgetProfile(saved.clone()));
                },
            ));
    }
    let held = held(agents, e);
    let inactive = e.saved.is_some() && !active;
    let can_forget = e.saved.as_ref().is_some_and(|p| p.name != "Default");
    let why_inactive = if !inactive {
        None
    } else if !e.checked {
        Some("Save and check this profile before using it.")
    } else {
        match agents.status(&typed) {
            Some(status) if status.usable() => None,
            Some(status) if status.auth == Auth::SignedOut => Some("Sign in before using this profile."),
            _ => Some("Check the installation before using this profile."),
        }
    };
    let save = |label: &str, variant, activate: bool| {
        let (profile, was) = (typed.clone(), was.clone());
        parts::button(
            t,
            if activate { "use-profile" } else { "save-profile" },
            label,
            variant,
            !e.busy && held.is_none() && (!activate || why_inactive.is_none()),
            move |s| {
                s.settings_do(Action::SaveProfile { profile: profile.clone(), was: was.clone(), activate });
            },
        )
    };
    let mut out = if inactive {
        out.child(save("Use profile", Variant::Primary, true)).child(save("Save profile", Variant::Secondary, false))
    } else {
        out.child(save("Save profile", Variant::Primary, false))
    };
    let next = format!("Applies to the next {} session.", h.name());
    let hint = match held {
        Some(why) => text(why).font(ty::HINT).color(t.removed).wrap(),
        None if active && can_forget => parts::note(t, "Use another profile before forgetting this one."),
        None => parts::note(t, why_inactive.unwrap_or(&next)),
    };
    out = out.child(hint.grow(1.0).min_w(0.0));
    if can_forget {
        out =
            out.child(parts::button(t, "forget-profile", "Forget profile", Variant::Danger, !e.busy && !active, |s| {
                s.settings.profile.forgetting = true;
            }));
    }
    out
}

/// Why the profile can't be saved as it's typed.
fn held(agents: &Agents, e: &Editing) -> Option<String> {
    let name = &e.typed.name;
    if name.is_empty() {
        return Some("Name this profile.".to_owned());
    }
    if e.draft.saved.as_deref() != Some(name.as_str()) && agents.settings.profile(e.h, name).is_some() {
        return Some(format!("Another {} profile is named {name}.", e.h.name()));
    }
    super::models::effort_refused(e)
}
