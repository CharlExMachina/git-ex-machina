//! Project chat. The request, composer and provider controls also drive a
//! conversation embedded in another workflow.

mod composer;
mod panels;
mod request;
mod transcript;

use gxm_core::harness::{Auth, Capability, Ending, History, RuntimeMode, display};
use rune::{El, ScrollSpec, col, el, icon, row, text};

use crate::chat::{Change, Chat, Host, Input, Panel, Phase};
use crate::icons;
use crate::state::App;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};

pub(super) fn entry(s: &App, t: &Theme) -> El {
    let running = s.chats.running().count();
    let button = ui::button(
        t,
        Variant::Secondary,
        Some(&icons::SPARKLE),
        "Agent chat",
        (running > 0).then(|| running.to_string()),
    )
    .key("agent-chat")
    .w_full()
    .help("Open agent chat for this repository (⇧⌘A)");
    let mut area =
        col()
            .px(12.0)
            .pb(12.0)
            .gap(6.0)
            .w_full()
            .child(when(button, s.repo().is_some(), |s: &mut App, _| s.open_chat()));
    for chat in s.chats.running().take(3) {
        let dir = chat.dir.clone();
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        let status = if chat.flow.asks.is_empty() { "Working" } else { "Needs you" };
        area = area.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .py(4.0)
                .role("button")
                .key(format!("agent-running-{}", dir.display()))
                .child(text(status).font(ty::CAPTION_STRONG).color(t.accent))
                .child(text(name.into_owned()).font(ty::CAPTION).color(t.ink).truncate())
                .on_press(move |s: &mut App| s.chat_in(dir.clone())),
        );
    }
    area
}

pub(super) fn workspace(s: &App, chat: &Chat, t: &Theme) -> El {
    let mut side =
        col().w(size::SIDEBAR).h_full().fill(t.chrome).border_sides([0., 1., 0., 0.], t.line).border_layout().child(
            super::bar(t).pl(super::sidebar::LIGHTS_W + 12.).child(
                ui::button(t, Variant::Ghost, Some(&icons::BACK), "Back to Git", None)
                    .key("agent-back")
                    .help("Return to the repository. A running agent continues in the background.")
                    .on_press(|s: &mut App| s.back_from_chat()),
            ),
        );
    let new = button::<App>(t, "agent-new", "New chat", Variant::Secondary, !chat.flow.active(), |c| {
        c.change(Change::New);
    });
    let mut conversations = row().w_full().gap(6.).child(new.grow(1.));
    if chat.supports(Capability::Resume) && chat.harness().is_some_and(|h| h.driver().archive().is_some()) {
        let earlier = button::<App>(
            t,
            "agent-history",
            "Earlier chats",
            Variant::Ghost,
            chat.ready() && !chat.flow.active(),
            |c| {
                c.toggle(Panel::History);
            },
        );
        conversations = conversations.child(earlier.grow(1.));
    }
    let details = col()
        .w_full()
        .gap(12.)
        .padding(14.)
        .child(controls::<App>(chat, t))
        .child(ui::label(t, "Conversations"))
        .child(conversations);
    let refresh =
        ui::icon_button(t, Variant::Ghost, &icons::REFRESH, None, "Check agents again", false).key("agent-refresh");
    let settings = ui::button(t, Variant::Ghost, Some(&icons::SETTINGS), "Agent settings", None)
        .grow(1.)
        .key("agent-settings")
        .on_press(|s: &mut App| {
            s.open_settings();
            s.settings_event(crate::settings::Event::Pick(crate::settings::Section::Agents));
        });
    let check = when(refresh, !chat.jobs.busy() && !chat.flow.active(), |s: &mut App, _| s.act(Chat::refresh));
    side = side
        .child(col().w_full().grow(1.).min_h(0.).scroll(ScrollSpec { stick_bottom: false }).child(details))
        .child(row().padding(12.).w_full().gap(6.).center_y().child(settings).child(check));
    let place = s.env.tilde(&chat.dir);
    let head = super::bar(t)
        .px(20.)
        .child(icon(&icons::BRANCH, 15.).color(t.ink_muted))
        .child(
            text(display::exact(&place))
                .key("agent-place")
                .font(ty::BODY_STRONG)
                .color(t.ink)
                .truncate()
                .min_w(0.)
                .help(place),
        )
        .child(el().grow(1.))
        .child(status(chat, t));
    let main = col().grow(1.).min_w(0.).h_full().fill(t.canvas).child(head).child(body::<App>(chat, t));
    row().w_full().h_full().child(side).child(main)
}

pub fn status(chat: &Chat, t: &Theme) -> El {
    let f = &chat.flow;
    let (state, color) = if !f.asks.is_empty() {
        ("Needs your answer", t.accent)
    } else if f.phase.busy() {
        (f.status(), t.accent)
    } else if !f.tasks.is_empty() {
        ("Running in background", t.accent)
    } else if chat.jobs.opening() {
        ("Checking…", t.ink_muted)
    } else if f.error.is_some() {
        ("Check details", t.removed)
    } else if !chat.ready() {
        ("Setup required", t.ink_muted)
    } else if f.last == Some(Ending::Stopped) {
        ("Stopped", t.ink_muted)
    } else if f.last == Some(Ending::Completed) {
        ("Done", t.added)
    } else {
        ("Ready", t.added)
    };
    let mut line = row().gap(10.).center_y().key("agent-state");
    if let Some(u) = f.usage {
        line = line.child(
            text(format!("{} in · {} out", u.input, u.output)).font(ty::MONO_SM).color(t.ink_muted).help(format!(
                "{} cached tokens · {}",
                u.cached,
                u.window.map_or("context size unavailable".into(), |w| format!("{w} context window"))
            )),
        );
    }
    line.child(el().w(6.).h(6.).radius(size::PILL).fill(color)).child(text(state).font(ty::CAPTION_STRONG).color(color))
}

pub fn controls<S: Host>(chat: &Chat, t: &Theme) -> El {
    let f = &chat.flow;
    let can_change = !f.phase.busy() && !chat.jobs.opening();
    let changeable = |feature| can_change && chat.ready() && (f.phase == Phase::Draft || chat.supports(feature));
    let can_choose = can_change && f.tasks.is_empty() && chat.agents.is_some();
    let name = chat.harness().map_or("Choose agent", |h| h.name());
    let profile = chat.profile.as_ref();
    let account = chat.status().and_then(|s| match &s.auth {
        Auth::SignedIn(who) => who.as_deref(),
        _ => None,
    });
    let detail = match (profile, account) {
        (Some(p), Some(who)) => format!("{} · {who}", p.name),
        (Some(p), None) => p.name.clone(),
        _ => "Select a profile".into(),
    };
    let model = chat.selected_model().unwrap_or("Agent default");
    let effort = chat.selected_effort();
    let mode = if f.planning { "Plan mode" } else { f.mode.name() };
    let mut list = col()
        .gap(9.)
        .w_full()
        .child(ui::label(t, "Agent"))
        .child(option::<S>(t, "agent-provider", name, &detail, can_choose, Panel::Profiles))
        .child(ui::label(t, "Model"))
        .child(
            option::<S>(
                t,
                "agent-model",
                model,
                effort.unwrap_or("Default effort"),
                changeable(Capability::ChangeModel),
                Panel::Models,
            )
            .help("Ask the agent for models. This may run startup hooks."),
        )
        .child(ui::label(t, "Permissions"))
        .child(option::<S>(
            t,
            "agent-mode",
            mode,
            if f.planning {
                "Review before acting"
            } else if f.mode == RuntimeMode::FullAccess {
                "Allow commands and edits"
            } else {
                "Change permissions"
            },
            !f.planning && changeable(Capability::ChangeMode),
            Panel::Modes,
        ));
    if chat.supports(Capability::Plan) {
        list = list.child(when(
            ui::check(t, f.planning, "Plan first").key("agent-plan"),
            can_change && chat.ready(),
            |s: &mut S, _| s.act(|c| c.input(Input::Plan(!c.flow.planning))),
        ));
    }
    if f.session.is_some() {
        let mut actions = row().gap(6.).w_full();
        if [Capability::Usage, Capability::Skills, Capability::McpStatus, Capability::Compact, Capability::Fork]
            .into_iter()
            .any(|feature| chat.supports(feature))
        {
            actions = actions.child(
                button::<S>(t, "agent-tools", "Session tools", Variant::Ghost, !f.phase.busy(), |c| {
                    c.toggle(Panel::Tools);
                })
                .grow(1.),
            );
        }
        if !f.tasks.is_empty() {
            let label = format!("Tasks ({})", f.tasks.len());
            actions =
                actions.child(button::<S>(t, "agent-tasks", &label, Variant::Secondary, f.asks.is_empty(), |c| {
                    c.toggle(Panel::Tasks);
                }));
        }
        list = list.child(actions);
    }
    list
}

fn option<S: Host>(t: &Theme, key: &str, label: &str, detail: &str, enabled: bool, panel: Panel) -> El {
    let control = row()
        .role("button")
        .key(key)
        .w_full()
        .radius(size::RADIUS_MD)
        .padding(10.)
        .gap(6.)
        .fill(t.control)
        .center_y()
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(2.)
                .child(text(display::exact(label)).font(ty::BODY_SEMI).color(t.ink).truncate())
                .child(text(display::exact(detail)).font(ty::CAPTION).color(t.ink_muted).truncate()),
        )
        .child(icon(&icons::CHEVRON, 14.).color(t.ink_muted))
        .help(format!("{} · {}", display::exact(label), display::exact(detail)));
    when(control, enabled, move |s: &mut S, _| s.act(|c| c.toggle(panel)))
}

pub fn body<S: Host>(chat: &Chat, t: &Theme) -> El {
    let mut main = col().w_full().grow(1.).min_h(0.).px(20.).pb(16.).gap(10.).items_center();
    let f = &chat.flow;
    if let Some(ask) = f.asks.front() {
        return main.child(request::card::<S>(chat, ask, t));
    }
    if chat.panel != Panel::None {
        return main.child(panels::show::<S>(chat, t));
    }
    if f.feed.entries.is_empty() {
        main = main.child(transcript::empty::<S>(chat, t));
    } else {
        main = main.child(transcript::log::<S>(chat, t));
    }
    let issue = chat.problem().or(f.error.as_deref());
    if let Some(e) = issue {
        main =
            main.child(text(display::clean(e)).key("agent-problem").font(ty::BODY).color(t.removed).wrap().max_w(820.));
    }
    if matches!(f.history, History::Fork { .. }) {
        main = main
            .child(text("Fork · sends a copy of this history to the same agent").font(ty::CAPTION).color(t.ink_muted));
    }
    main.child(composer::compose::<S>(chat, t))
}

fn button<S: Host>(
    t: &Theme,
    key: &str,
    label: &str,
    variant: Variant,
    enabled: bool,
    action: impl Fn(&mut Chat) + 'static,
) -> El {
    let b = ui::button(t, variant, None, label, None).key(key);
    when(b, enabled, move |s: &mut S, _| s.act(&action))
}

// Rune's disabled flag controls focus and accessibility. A press handler still receives clicks.
fn when<S: 'static>(b: El, enabled: bool, press: impl Fn(&mut S, &mut rune::Tx) + 'static) -> El {
    if enabled { b.on_press_tx(press) } else { b.disabled(true).opacity(0.5) }
}
