use gxm_core::harness::{Catalog, Harness};
use rune::{El, TextEdit, row, text};

use super::parts;
use crate::settings::{Action, Agents, Event, Found, ProfileDraft, What};
use crate::state::App;
use crate::theme::{Theme, ty};
use crate::ui::Variant;

pub(super) fn editor(s: &App, t: &Theme, agents: &Agents, h: Harness) -> Vec<El> {
    let m = &s.settings;
    let draft = &m.profile;
    let active = agents.settings.active(h);
    let selected = draft.profile(&s.env, h);
    let same_account = selected.config_dir == active.config_dir && selected.binary == active.binary && !draft.new;
    let loading = m.reading.contains(&What::Models(h));
    let busy = m.writing.is_some() || m.reading.contains(&What::Agents) || loading;
    let mut out = vec![parts::controls(vec![
        text(format!("{} profiles", h.name())).font(ty::BODY_STRONG).color(t.ink).grow(1.0),
        parts::button(t, "close-profiles", "Back to agents", Variant::Ghost, true, |s| {
            s.settings.profile = ProfileDraft::default();
        }),
    ])];
    let mut choices = row().w_full().gap(6.0).center_y().flex_wrap();
    for (i, p) in agents.settings.profiles(h).into_iter().enumerate() {
        let current = !draft.new && p.name == selected.name;
        let label = if p.name == active.name { format!("{} · active", p.name) } else { p.name.clone() };
        choices = choices.child(parts::button(
            t,
            &format!("profile-{i}"),
            &label,
            if current { Variant::Secondary } else { Variant::Ghost },
            !busy,
            move |s| {
                s.settings.profile = ProfileDraft::edit(&s.env, &p);
            },
        ));
    }
    choices = choices.child(parts::button(
        t,
        "add-profile",
        "Add profile",
        Variant::Secondary,
        !busy && !draft.new,
        move |s| {
            s.settings.profile = ProfileDraft { new: true, harness: Some(h), ..ProfileDraft::default() };
        },
    ));
    out.push(choices);
    let mut fields = Vec::new();
    if draft.new {
        fields.push(parts::labelled(
            t,
            "Name",
            parts::field(t, "profile-name", &draft.name, "Work", !busy, false, |s| &mut s.settings.profile.name, None),
        ));
    }
    fields.push(parts::labelled(
        t,
        "Executable",
        parts::field(
            t,
            "agent-binary",
            &draft.binary,
            &format!("Find {} automatically", h.driver().binary()),
            !busy,
            false,
            |s| &mut s.settings.profile.binary,
            None,
        ),
    ));
    fields.push(parts::labelled(
        t,
        "Config folder",
        parts::field(
            t,
            "agent-home",
            &draft.config,
            &format!("Default {}", h.driver().config_binding().key()),
            !busy,
            false,
            |s| &mut s.settings.profile.config,
            None,
        ),
    ));
    fields.push(parts::note(t, "Use a separate config folder for another account. Sign in with the agent’s own CLI."));
    out.push(parts::group(t, "Installation", fields));

    let mut models = vec![parts::labelled(
        t,
        "Model",
        row()
            .grow(1.0)
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(parts::field(
                t,
                "agent-model",
                &draft.model,
                "Agent default",
                !busy,
                false,
                |s| &mut s.settings.profile.model,
                None,
            ))
            .child(
                parts::button(
                    t,
                    "load-models",
                    if loading { "Loading…" } else { "Load models" },
                    Variant::Secondary,
                    !busy && same_account,
                    move |s| {
                        s.settings_event(Event::LoadModels(h));
                    },
                )
                .help("Ask the saved agent for available models. This can run its startup hooks."),
            ),
    )];
    let catalog = match m.found.get(&What::Models(h)) {
        Some(Found::Models(catalog)) if same_account => Some(catalog),
        _ => None,
    };
    if let Some(c) = catalog {
        models.push(model_buttons(t, c, draft, !busy));
    } else if !same_account {
        models.push(parts::note(t, "Save the profile before loading models for this account."));
    } else if let Some(e) = m.errors.get(&What::Models(h)) {
        models.push(text(e.clone()).font(ty::HINT).color(t.removed).wrap());
    }
    let efforts = catalog.and_then(|c| c.models.iter().find(|m| m.id == draft.model.text)).map(|m| &m.efforts);
    let effort = match efforts.filter(|e| !e.is_empty()) {
        Some(levels) => {
            let mut buttons = row().grow(1.0).min_w(0.0).gap(4.0).center_y().flex_wrap();
            for value in std::iter::once("").chain(levels.iter().map(String::as_str)) {
                let label = if value.is_empty() { "Default" } else { value };
                let variant = if draft.effort.text == value { Variant::Secondary } else { Variant::Ghost };
                let id = value.to_owned();
                buttons =
                    buttons.child(parts::button(t, &format!("effort-{label}"), label, variant, !busy, move |s| {
                        s.settings.profile.effort = TextEdit::new(&id);
                    }));
            }
            buttons
        }
        None => parts::field(
            t,
            "agent-effort",
            &draft.effort,
            "Agent default",
            !busy,
            false,
            |s| &mut s.settings.profile.effort,
            None,
        ),
    };
    models.push(parts::labelled(t, "Effort", effort));
    out.push(parts::group(t, "Run defaults", models));
    let duplicate = draft.new && agents.settings.profile(h, &selected.name).is_some();
    let invalid_effort =
        efforts.is_some_and(|values| !draft.effort.text.is_empty() && !values.contains(&draft.effort.text));
    let label = if !draft.new && selected.name != active.name { "Use profile" } else { "Save profile" };
    let mut controls = parts::controls(vec![parts::button(
        t,
        "save-profile",
        label,
        Variant::Primary,
        !busy && !duplicate && !invalid_effort && !selected.name.is_empty(),
        move |s| {
            s.settings_do(Action::SaveProfile(selected.clone()));
        },
    )]);
    if invalid_effort {
        controls = controls.child(text("Choose an effort supported by this model.").font(ty::HINT).color(t.removed));
    } else if duplicate {
        controls = controls.child(text("This profile name is already in use.").font(ty::HINT).color(t.removed));
    } else {
        controls = controls.child(parts::note(t, &format!("Applies to the next {} session.", h.name())));
    }
    out.push(controls);
    out
}

fn model_buttons(t: &Theme, catalog: &Catalog, draft: &ProfileDraft, enabled: bool) -> El {
    let mut buttons = row().w_full().pl(108.0).gap(6.0).center_y().flex_wrap();
    for (i, model) in catalog.models.iter().enumerate() {
        let variant = if draft.model.text == model.id { Variant::Secondary } else { Variant::Ghost };
        let id = model.id.clone();
        buttons = buttons.child(parts::button(t, &format!("model-{i}"), &model.name, variant, enabled, move |s| {
            s.settings.profile.model = TextEdit::new(&id);
            s.settings.profile.effort = TextEdit::default();
        }));
    }
    buttons
}
