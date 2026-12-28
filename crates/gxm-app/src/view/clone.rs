//! The clone window. The title bar and actions stay in reach while long addresses and
//! paths wrap in the scrolling form.

use gxm_core::clone::Transport;
use rune::{Cx, El, ScrollSpec, col, icon, row, text};
use rune_kit::{Combobox, ComboboxOption, Kit, Loader, PaletteSeed};

use crate::clone_window::CloneWindow;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};
use crate::{icons, keys};

pub(crate) fn window(s: &CloneWindow, cx: &mut Cx<CloneWindow>) -> El {
    let t = Theme::new(cx.system_dark());
    let root = col().w_full().h_full().fill(t.raised);
    if !s.shown {
        return root;
    }
    let kit = Kit::from_palette(PaletteSeed { bg: t.raised, fg: t.ink, accent: t.accent });
    let mut layer = Vec::new();
    let title = "Clone a repository";
    let bar =
        super::bar(&t).key(keys::CLONE_TOOLBAR).justify_center().child(text(title).font(ty::BODY_STRONG).color(t.ink));
    let mut fields = col().w_full().gap(16.0);
    if let Some(account) = &s.account {
        let (key, label) =
            if s.manual { (keys::CLONE_GITHUB, "Choose from GitHub") } else { (keys::CLONE_MANUAL, "Enter URL") };
        fields = fields.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(format!("GitHub · {}", account.user.login))
                        .font(ty::BODY_STRONG)
                        .color(t.ink)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    ui::button(&t, Variant::Secondary, None, label, None)
                        .key(key)
                        .on_press_tx(|s: &mut CloneWindow, tx| s.switch(!s.manual, tx)),
                ),
        );
    }
    if s.manual {
        fields = fields.child(ui::field(
            &t,
            &s.url,
            "Repository URL",
            "Paste a URL or type owner/name for GitHub",
            keys::CLONE_URL,
            |s: &mut CloneWindow| &mut s.url,
            // Another address is another choice of HTTPS or SSH.
            |field| {
                handlers(field).on_input_change(|s: &mut CloneWindow, _| {
                    s.error = None;
                    s.manual_transport = None;
                })
            },
        ));
    } else {
        let width = cx.layout_size(keys::CLONE_REPOS).map_or(400.0, |size| size[0]);
        fields = fields.child(repositories(s, &t, &kit, width, &mut layer));
    }
    let choose = ui::button(&t, Variant::Secondary, Some(&icons::FOLDER), "Choose…", None)
        .key(keys::CLONE_CHOOSE)
        .on_press_tx(CloneWindow::choose_folder);
    fields = fields.child(ui::field_beside(
        &t,
        &s.into,
        "Into",
        "~/code",
        keys::CLONE_INTO,
        |s: &mut CloneWindow| &mut s.into,
        handlers,
        Some(choose),
    ));
    if s.cloning() {
        fields = fields.inert().opacity(0.65);
    }
    let mut form = col().w_full().padding(20.0).gap(16.0).child(fields);
    let plan = s.plan();
    if let Some((source, destination)) = &plan {
        form = form.child(
            col()
                .key(keys::CLONE_PLAN)
                .w_full()
                .gap(6.0)
                .padding(12.0)
                .radius(size::RADIUS_SM)
                .fill(t.canvas)
                .child(path(&t, "From", source.url.clone()))
                .child(path(&t, "To", s.env.tilde(destination))),
        );
    }
    if let Some(why) = &s.error {
        form = form.child(text(why.clone()).key(keys::CLONE_ERROR).font(ty::CAPTION).color(t.removed).wrap_anywhere());
    }
    let body = col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(form);
    root.key(keys::CLONE_WINDOW)
        .label(title)
        .child(bar)
        .child(body)
        .child(footer(s, &t, &kit, plan.is_some()))
        .children(layer)
}

fn handlers(field: El) -> El {
    field
        .on_input_key(CloneWindow::on_key)
        .on_submit(|s: &mut CloneWindow, _| s.submit())
        .on_input_change(|s: &mut CloneWindow, _| s.error = None)
}

fn repositories(s: &CloneWindow, t: &Theme, k: &Kit, width: f32, layer: &mut Vec<El>) -> El {
    let mut field = col().w_full().gap(6.0).child(text("Repository").font(ty::CAPTION_STRONG).color(t.ink_muted));
    let selected = s.selected.and_then(|i| s.repos.get(i));
    let placeholder = match (s.repos.is_empty(), s.loading(), s.list_error.is_some()) {
        (true, true, _) => "Loading repositories…",
        (true, _, true) => "Repositories unavailable",
        (true, _, _) => "No repositories available",
        _ => "Choose a repository",
    };
    let value = selected.map_or(placeholder, |r| &r.full_name);
    let mut trigger = row()
        .key(keys::CLONE_REPOS)
        .role("combobox")
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(size::RADIUS_SM)
        .fill(t.well)
        .hover(t.control_hover)
        .child(
            text(value.to_owned())
                .font(ty::BODY)
                .color(if selected.is_some() { t.ink } else { t.ink_muted })
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    for shadow in t.shadow_well() {
        trigger = trigger.box_shadow(shadow);
    }
    trigger = trigger.child(if s.loading() {
        Loader::new().size(14.0).build(k)
    } else {
        icon(&icons::CHEVRON, 14.0).color(t.ink_muted)
    });
    // The closed trigger only needs the selected name, even for accounts with thousands of repos.
    let mut options = Vec::new();
    if s.picker.is_open() {
        for (i, repo) in s.repos.iter().enumerate() {
            let mut option = ComboboxOption::new(i.to_string(), &repo.full_name);
            if repo.private {
                option.detail = "Private".into();
            }
            options.push(option);
        }
    }
    let picker = Combobox::<CloneWindow>::new("projects", &s.picker, &options, |s| &mut s.picker)
        .label("Repository")
        .current(s.selected.map(|i| i.to_string()).as_deref())
        .trigger(trigger)
        .width(width)
        .max_height(320.0)
        .search_placeholder("Search repositories…")
        .empty_message("No matching repositories")
        .disabled(s.cloning() || s.repos.is_empty())
        .on_choose(|s, id, _| {
            s.selected = id.parse().ok();
            s.error = None;
        })
        .build(k, layer);
    // Rune Kit caps the popover at 320 points but gives its contents the requested
    // width. Keep the surface and its hit area as wide as the repository field.
    if let Some(content) = layer.last_mut() {
        content.set_max_w(width);
    }
    field = field.child(picker);
    if s.list_error.is_some() || (!s.loading() && s.repos.is_empty()) {
        let reason =
            s.list_error.as_deref().unwrap_or("This account has no accessible repositories. You can enter a URL.");
        field = field.child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(reason.to_owned()).font(ty::CAPTION).color(t.ink_muted).grow(1.0).min_w(0.0).wrap_anywhere(),
                )
                .child(
                    ui::button(t, Variant::Secondary, Some(&icons::REFRESH), "Retry", None)
                        .key(keys::CLONE_RETRY)
                        .on_press(CloneWindow::refresh),
                ),
        );
    }
    field
}

fn path(t: &Theme, label: &'static str, value: String) -> El {
    row()
        .w_full()
        .gap(8.0)
        .child(text(label).font(ty::CAPTION).color(t.ink_muted).w(36.0))
        .child(text(value).font(ty::MONO).color(t.ink).wrap_anywhere().selectable(true).grow(1.0).min_w(0.0))
}

/// HTTPS or SSH, for a repository that has both.
fn transports(t: &Theme, current: Transport) -> El {
    let option = |label, key, transport| {
        let on = current == transport;
        let label = ui::segment_label(t, label, on).key(key);
        (label.role("button").on_press(move |s: &mut CloneWindow| s.set_transport(transport)), on)
    };
    ui::segmented(
        t,
        vec![option("HTTPS", keys::CLONE_HTTPS, Transport::Https), option("SSH", keys::CLONE_SSH, Transport::Ssh)],
    )
}

fn footer(s: &CloneWindow, t: &Theme, kit: &Kit, ready: bool) -> El {
    let mut footer = row()
        .key(keys::CLONE_FOOTER)
        .w_full()
        // The height HTTPS or SSH gives it, so it stays put when the choice comes and goes.
        .min_h(61.0)
        .px(20.0)
        .py(16.0)
        .center_y()
        .gap(8.0)
        .justify_end()
        .border_sides([1.0, 0.0, 0.0, 0.0], t.line)
        .border_layout();
    let mut cancel = ui::button(t, Variant::Secondary, None, "Cancel", None).key(keys::CLONE_CANCEL);
    let mut clone = ui::button(t, Variant::Primary, None, if s.cloning() { "Cloning…" } else { "Clone" }, None)
        .key(keys::CLONE_CONFIRM);
    if s.cloning() {
        cancel = cancel.disabled(true).opacity(0.55);
        clone = clone.disabled(true).child(Loader::new().size(14.0).color(t.on_accent).build(kit));
        let step = s.progress.as_deref().unwrap_or("Connecting…");
        footer = footer.child(
            text(step.to_owned())
                .key(keys::CLONE_PROGRESS)
                .font(ty::CAPTION)
                .color(t.ink_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap(),
        );
    } else {
        if let Some(current) = s.transport_choice() {
            footer = footer.child(transports(t, current)).child(row().grow(1.0));
        }
        cancel = cancel.on_press_tx(CloneWindow::cancel);
        clone = if ready { clone.on_press(CloneWindow::submit) } else { clone.disabled(true).opacity(0.55) };
    }
    footer.child(cancel).child(clone)
}
