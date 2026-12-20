use gxm_core::harness::{Capability, Harness, Inspection, RuntimeMode, display};
use rune::{El, ScrollSpec, col, el, icon, row, text};

use super::{button, when};
use crate::chat::{Change, Chat, Host, Input, Panel, Phase};
use crate::icons;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};

pub(super) fn show<S: Host>(chat: &Chat, t: &Theme) -> El {
    let (heading, items) = match chat.panel {
        Panel::Profiles => ("Choose an agent", profiles::<S>(chat, t)),
        Panel::Models => ("Model and effort", models::<S>(chat, t)),
        Panel::Modes => ("Permissions", modes::<S>(chat, t)),
        Panel::ConfirmAccess => ("Allow full access?", confirm::<S>(t)),
        Panel::Tasks => ("Background tasks", tasks::<S>(chat, t)),
        Panel::Tools => ("Session tools", tools::<S>(chat, t)),
        Panel::History => ("Earlier chats", history::<S>(chat, t)),
        Panel::None => return el(),
    };
    let head = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(text(heading).font(ty::DISPLAY_SM).color(t.ink))
        .child(el().grow(1.))
        .child(button::<S>(t, "agent-close-panel", "Done", Variant::Secondary, true, |c| c.panel = Panel::None));
    let mut content = col().w_full().max_w(720.).grow(1.).min_h(0.).pt(24.).gap(12.).child(head);
    if let Some(reason) = &chat.flow.error {
        content = content.child(text(display::clean(reason)).font(ty::BODY).color(t.removed).wrap());
    }
    content.child(col().w_full().grow(1.).min_h(0.).gap(8.).scroll(ScrollSpec { stick_bottom: false }).children(items))
}

fn note(t: &Theme, detail: &str) -> El {
    text(detail.to_owned()).font(ty::BODY).color(t.ink_muted).wrap_anywhere()
}

fn choice<S: Host>(
    t: &Theme,
    key: &str,
    name: &str,
    detail: &str,
    selected: bool,
    enabled: bool,
    apply: impl Fn(&mut Chat) + 'static,
) -> El {
    let mut label = col()
        .grow(1.)
        .min_w(0.)
        .gap(4.)
        .child(text(display::exact(name)).font(ty::BODY_SEMI).color(t.ink).wrap_anywhere());
    if !detail.is_empty() {
        label = label.child(note(t, &display::exact(detail)));
    }
    let mut b = row()
        .role("button")
        .key(key)
        .w_full()
        .padding(14.)
        .gap(12.)
        .center_y()
        .radius(size::RADIUS_MD)
        .fill(if selected { t.accent_soft } else { t.control })
        .child(label);
    if selected {
        b = b.child(icon(&icons::CHECK, 16.).color(t.accent));
    }
    when(b, enabled).on_press(move |s: &mut S| s.act(&apply))
}

fn profiles<S: Host>(chat: &Chat, t: &Theme) -> Vec<El> {
    let Some(agents) = &chat.agents else { return vec![note(t, "Checking agents…")] };
    let mut items =
        vec![note(t, "Switching starts a new chat in this worktree. Your preference in Settings stays the same.")];
    for h in Harness::ALL {
        items.push(ui::label(t, h.name()));
        for (n, p) in agents.settings.profiles(h).into_iter().enumerate() {
            let Some(status) = agents.status(&p) else { continue };
            let enabled = status.usable();
            let detail = match &status.auth {
                gxm_core::harness::Auth::SignedIn(Some(who)) if enabled => who.as_str(),
                _ if enabled => "Signed in",
                _ => status.problem.as_deref().unwrap_or("Check sign-in in Agent settings"),
            };
            let name = p.name.clone();
            items.push(choice::<S>(
                t,
                &format!("agent-profile-{}-{n}", h.id()),
                &name,
                detail,
                chat.profile.as_ref() == Some(&p),
                enabled,
                move |c| c.change(Change::Switch(p.clone())),
            ));
        }
    }
    items
}

fn modes<S: Host>(chat: &Chat, t: &Theme) -> Vec<El> {
    let mut items = Vec::new();
    for mode in RuntimeMode::ALL {
        let allowed = chat.harness().is_some_and(|h| h.driver().modes().contains(&mode))
            && chat.catalog.as_ref().is_none_or(|c| c.modes.contains(&mode));
        let detail = if allowed { mode.summary() } else { "Unavailable in this profile" };
        items.push(choice::<S>(
            t,
            &format!("agent-mode-{}", mode.id()),
            mode.name(),
            detail,
            chat.flow.mode == mode,
            allowed,
            move |c| {
                if mode == RuntimeMode::FullAccess && c.flow.mode != mode {
                    c.panel = Panel::ConfirmAccess;
                } else {
                    c.panel = Panel::None;
                    c.input(Input::Mode(mode));
                }
            },
        ));
    }
    items
}

fn confirm<S: Host>(t: &Theme) -> Vec<El> {
    vec![
        note(
            t,
            "The agent can run commands, edit files outside this worktree and access the network without asking. Only grant this in a trusted environment.",
        ),
        row()
            .gap(10.)
            .child(button::<S>(t, "agent-cancel-access", "Cancel", Variant::Secondary, true, |c| c.panel = Panel::None))
            .child(button::<S>(t, "agent-confirm-access", "Allow full access", Variant::Danger, true, |c| {
                c.panel = Panel::None;
                c.input(Input::Mode(RuntimeMode::FullAccess));
            })),
    ]
}

fn models<S: Host>(chat: &Chat, t: &Theme) -> Vec<El> {
    if chat.jobs.models.is_pending() {
        return vec![note(t, "Reading models from the agent…")];
    }
    let Some(catalog) = &chat.catalog else { return vec![] };
    let draft = chat.flow.phase == Phase::Draft;
    let selected = chat.selected_model();
    let mut items = Vec::new();
    if draft {
        let model = match selected {
            Some(id) => catalog.models.iter().find(|m| m.id == id),
            None => catalog.models.iter().find(|m| m.id.is_empty()).or(catalog.models.first()),
        };
        if let Some(m) = model.filter(|m| !m.efforts.is_empty()) {
            let mut levels = row().w_full().flex_wrap().gap(6.);
            for value in std::iter::once(None).chain(m.efforts.iter().map(Some)) {
                let name = value.map_or("Default", String::as_str);
                let chosen = chat.selected_effort() == value.map(String::as_str);
                let level = value.cloned();
                levels = levels.child(button::<S>(
                    t,
                    &format!("agent-effort-{name}"),
                    name,
                    if chosen { Variant::Primary } else { Variant::Secondary },
                    true,
                    move |c| {
                        if level.is_none() && c.selected_effort().is_some() && c.flow.model.is_none() {
                            c.flow.model = Some(c.selected_model().unwrap_or("default").to_owned());
                        }
                        c.flow.effort.clone_from(&level);
                    },
                ));
            }
            items.push(ui::label(t, "Effort"));
            items.push(levels);
        }
    } else {
        items.push(note(t, "A model change applies to the next turn. Choose effort at the start of a new chat."));
    }
    items.push(ui::search_field(
        t,
        &chat.search,
        "Filter models",
        "",
        "agent-search",
        |s: &mut S| s.edit(|c| &mut c.search),
        |f| f,
    ));
    let search = chat.search.text.to_lowercase();
    if search.is_empty() {
        items.push(choice::<S>(
            t,
            "agent-model-default",
            if draft { "Profile defaults" } else { "Agent default" },
            "",
            if draft { chat.flow.model.is_none() } else { selected.is_none() },
            true,
            |c| c.model(None),
        ));
    }
    for (i, m) in catalog.models.iter().enumerate() {
        if !m.name.to_lowercase().contains(&search) && !m.id.to_lowercase().contains(&search) {
            continue;
        }
        if m.id.is_empty() && !draft {
            continue;
        }
        let id = m.id.clone();
        let enabled = draft || chat.selected_effort().is_none_or(|e| m.efforts.iter().any(|v| v == e));
        items.push(choice::<S>(
            t,
            &format!("agent-model-{i}"),
            &m.name,
            if enabled { &m.id } else { "Choose another effort in a new chat" },
            chat.flow.model.is_some() && selected.unwrap_or_default() == m.id,
            enabled,
            move |c| c.model(Some(id.clone())),
        ));
    }
    items
}

fn tasks<S: Host>(chat: &Chat, t: &Theme) -> Vec<El> {
    if chat.flow.tasks.is_empty() {
        return vec![note(t, "No background tasks are running.").key("agent-tasks-empty")];
    }
    let mut items = vec![note(t, "Tasks keep running when you go back to Git. Stop individual tasks here.")];
    for (n, (id, label)) in chat.flow.tasks.iter().enumerate() {
        let info = col()
            .gap(4.)
            .grow(1.)
            .min_w(0.)
            .child(text(display::clean(label)).font(ty::BODY_SEMI).color(t.ink).wrap_anywhere())
            .child(text(display::exact(id)).font(ty::MONO_SM).color(t.ink_muted).wrap_anywhere());
        let mut item = row()
            .key(format!("agent-task-{n}"))
            .w_full()
            .gap(12.)
            .padding(12.)
            .fill(t.raised)
            .radius(size::RADIUS_MD)
            .center_y()
            .child(info);
        if chat.supports(Capability::StopTask) {
            let id = id.clone();
            item = item.child(button::<S>(
                t,
                &format!("agent-stop-task-{n}"),
                "Stop task",
                Variant::Danger,
                matches!(chat.flow.phase, Phase::Working | Phase::Idle),
                move |c| c.input(Input::StopTask(id.clone())),
            ));
        }
        items.push(item);
    }
    items.push(row().child(button::<S>(
        t,
        "agent-end-session",
        "End session and stop all tasks",
        Variant::Danger,
        chat.flow.phase == Phase::Idle,
        |c| c.input(Input::Close),
    )));
    items
}

fn tools<S: Host>(chat: &Chat, t: &Theme) -> Vec<El> {
    let mut items = Vec::new();
    for (feature, topic, key) in [
        (Capability::Usage, Inspection::Usage, "agent-usage"),
        (Capability::Skills, Inspection::Skills, "agent-skills"),
        (Capability::McpStatus, Inspection::Servers, "agent-mcp"),
    ] {
        if chat.supports(feature) {
            items.push(button::<S>(t, key, topic.label(), Variant::Secondary, true, move |c| {
                c.panel = Panel::None;
                c.input(Input::Inspect(topic));
            }));
        }
    }
    if chat.supports(Capability::Compact) {
        items.push(button::<S>(t, "agent-compact", "Compact conversation", Variant::Secondary, true, |c| {
            c.panel = Panel::None;
            c.input(Input::Compact);
        }));
    }
    if chat.flow.tasks.is_empty() && chat.supports(Capability::Fork) && chat.flow.history.source().is_some() {
        items.push(button::<S>(t, "agent-fork", "Fork conversation", Variant::Secondary, true, |c| {
            c.change(Change::Fork(None));
        }));
    }
    items
}

fn history<S: Host>(chat: &Chat, t: &Theme) -> Vec<El> {
    if chat.jobs.sessions.is_pending() {
        return vec![note(t, "Reading this worktree’s history…")];
    }
    if chat.past.is_empty() {
        return vec![note(t, "No earlier chats in this worktree for this profile.")];
    }
    let mut items = vec![
        note(t, "Choose a conversation to read it. The agent resumes when you send a message."),
        ui::search_field(
            t,
            &chat.search,
            "Filter conversations",
            "",
            "agent-search",
            |s: &mut S| s.edit(|c| &mut c.search),
            |f| f,
        ),
    ];
    let search = chat.search.text.to_lowercase();
    for (i, thread) in chat.past.iter().enumerate() {
        if !thread.title.to_lowercase().contains(&search) && !thread.id.contains(&search) {
            continue;
        }
        let id = thread.id.clone();
        items.push(choice::<S>(
            t,
            &format!("agent-resume-{i}"),
            &thread.title,
            &thread.id,
            chat.flow.history.source() == Some(&thread.id),
            true,
            move |c| c.change(Change::Resume(id.clone())),
        ));
    }
    items
}
