use gxm_core::harness::{Catalog, Model};
use rune::{El, TextEdit, row, text};

use super::{parts, profiles::Editing};
use crate::keys;
use crate::settings::{Event, What};
use crate::state::App;
use crate::theme::{Theme, ty};
use crate::ui::Variant;

fn selected<'a>(c: &'a Catalog, name: Option<&str>) -> Option<&'a Model> {
    match name {
        Some(id) => c.models.iter().find(|m| m.id == id),
        None => c.models.iter().find(|m| m.id.is_empty()).or(c.models.first()),
    }
}

pub(super) fn effort_refused(e: &Editing) -> Option<String> {
    let catalog = e.catalog?.as_ref().ok()?;
    let level = e.typed.effort.as_ref()?;
    let model = selected(catalog, e.typed.model.as_deref())?;
    (!model.efforts.contains(level)).then(|| format!("{} doesn’t offer {level}. Choose another effort.", model.name))
}

pub(super) fn run_defaults(s: &App, t: &Theme, e: &Editing) -> El {
    let h = e.h;
    let loading = s.settings.reading.contains(&What::Models(h));
    let load = parts::button(
        t,
        "load-models",
        if loading { "Loading…" } else { "Load models" },
        Variant::Secondary,
        !e.busy && e.checked,
        move |s| s.settings_event(Event::LoadModels(h)),
    )
    .help("Ask this agent for its models. This may run startup hooks.");
    let field = parts::field(
        t,
        "agent-model",
        &e.draft.model,
        "Agent default",
        !e.busy,
        false,
        |s| &mut s.settings.profile.model,
        None,
    );
    let mut rows =
        vec![parts::labelled(t, "Model", row().grow(1.0).min_w(0.0).gap(8.0).center_y().child(field).child(load))];
    let mut chosen = None;
    match e.catalog {
        Some(Ok(c)) => {
            chosen = selected(c, e.typed.model.as_deref());
            rows.push(models(t, c, e));
            if let Some(id) = &e.typed.model
                && chosen.is_none()
            {
                let why = format!("{} doesn’t list {id}. Choose a listed model before running this profile.", h.name());
                rows.push(text(why).font(ty::HINT).color(t.removed).wrap());
            }
        }
        Some(Err(why)) => rows.push(text(why.clone()).font(ty::HINT).color(t.removed).wrap()),
        None if !e.checked => rows.push(parts::note(t, "Save the profile before loading models for this account.")),
        None => {}
    }
    rows.push(parts::labelled(t, "Effort", efforts(t, chosen, e)));
    parts::group(t, "Run defaults", rows).key(keys::AGENT_MODELS)
}

fn models(t: &Theme, catalog: &Catalog, e: &Editing) -> El {
    let mut row = row().w_full().gap(4.0).center_y().flex_wrap();
    let default = catalog
        .models
        .iter()
        .find(|m| m.id.is_empty())
        .map_or_else(|| format!("{} default", e.h.name()), |m| m.name.clone());
    let choices = std::iter::once(("", default.as_str()))
        .chain(catalog.models.iter().filter(|m| !m.id.is_empty()).map(|m| (m.id.as_str(), m.name.as_str())));
    for (id, name) in choices {
        let key = if id.is_empty() { "default" } else { id };
        let active = id == e.typed.model.as_deref().unwrap_or_default();
        let variant = if active { Variant::Secondary } else { Variant::Ghost };
        let selected = selected(catalog, (!id.is_empty()).then_some(id));
        let keep = selected.is_some_and(|model| model.efforts.contains(&e.draft.effort.text));
        let value = id.to_owned();
        row = row.child(parts::button(t, &format!("model-{key}"), name, variant, !e.busy, move |s| {
            s.settings.profile.model = TextEdit::new(&value);
            if !keep {
                s.settings.profile.effort = TextEdit::default();
            }
        }));
    }
    row
}

fn efforts(t: &Theme, model: Option<&Model>, e: &Editing) -> El {
    let Some(model) = model else {
        return parts::field(
            t,
            "agent-effort",
            &e.draft.effort,
            "Agent default",
            !e.busy,
            false,
            |s| &mut s.settings.profile.effort,
            None,
        );
    };
    let mut choices = row().grow(1.0).min_w(0.0).gap(4.0).center_y().flex_wrap();
    for level in std::iter::once("").chain(model.efforts.iter().map(String::as_str)) {
        let label = if level.is_empty() { "Default" } else { level };
        let variant = if e.draft.effort.text == level { Variant::Secondary } else { Variant::Ghost };
        let value = level.to_owned();
        choices = choices.child(parts::button(t, &format!("effort-{label}"), label, variant, !e.busy, move |s| {
            s.settings.profile.effort = TextEdit::new(&value);
        }));
    }
    if model.efforts.is_empty() {
        choices = choices.child(parts::note(t, &format!("{} has no effort levels.", model.name)));
    }
    choices
}
