//! The repository sidebar: the traffic-light bar (with + for adding or cloning a repository),
//! the filter, pinned repositories, the rest, and, at the foot, the GitHub account beside the
//! update's icon button.

use gxm_core::work::rules;
use gxm_core::work::{Item, Staleness, Tone};
use rune::{El, ScrollSpec, col, icon, row, text};

use super::bar;
use crate::icons;
use crate::keys;
use crate::sheet::Event;
use crate::state::{App, RepoEntry, View};
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};

/// Room for the window's traffic lights, which macOS draws inside the window (three 12-point
/// lights 8 apart). Elsewhere the window manager draws its own title bar, so there's none.
pub const LIGHTS_W: f32 = if cfg!(target_os = "macos") { 52.0 } else { 0.0 };

pub fn sidebar(s: &App, t: &Theme) -> El {
    let mut top = bar(t).px(12.0).key(keys::SIDEBAR_BAR);
    if LIGHTS_W > 0.0 {
        top = top.child(rune::el().w(LIGHTS_W).h(12.0).key("traffic-lights"));
    }
    let top = top
        .child(rune::el().grow(1.0))
        .child(
            ui::button(t, Variant::Ghost, Some(&icons::SIDEBAR), "", None)
                .key(keys::SIDEBAR_TOGGLE)
                .help("Hide the sidebar (⌃⌘S)")
                .on_press(|s: &mut App| s.sidebar_open = false),
        )
        .child(
            ui::button(t, Variant::Ghost, Some(&icons::PLUS), "", None)
                .key(keys::ADD_REPO)
                .label("Add or clone a repository".to_owned())
                .help("Add a repository from this computer, or clone one")
                .on_press(|s: &mut App| s.add_menu = !s.add_menu),
        );
    let filter = row().pt(12.0).px(8.0).child(
        ui::search_field(
            t,
            &s.filter,
            "Filter repositories",
            "⌘K",
            keys::REPO_FILTER,
            |s: &mut App| &mut s.filter,
            |f| f,
        )
        .grow(1.0),
    );
    let mut list = col().w_full();
    if s.view == View::Work {
        list = list
            .child(row().pt(18.0).px(16.0).pb(8.0).child(ui::label(t, "Everywhere")))
            .child(col().px(8.0).child(all_work(s, t)));
    }
    for (title, pinned) in [("Pinned", true), ("Repositories", false)] {
        let repos = s.visible_repos(pinned);
        if repos.is_empty() {
            continue;
        }
        list = list.child(row().pt(18.0).px(16.0).pb(8.0).child(ui::label(t, title)));
        let mut rows = col().px(8.0).key(format!("section-{}", title.to_lowercase()));
        for (i, r) in repos {
            rows = rows.child(repo_row(s, i, r, t));
        }
        list = list.child(rows);
    }
    // One row: who's signed in, and in the window's corner, updates.
    let mut foot = row().w_full().gap(8.0).center_y().child(super::account::control(s, t)).child(rune::el().grow(1.0));
    let mut under = None;
    if let Some((update, below)) = super::update::control(s, t) {
        foot = foot.child(update);
        under = below;
    }
    let mut footer =
        col().w_full().padding(12.0).gap(8.0).border_sides([1.0, 0.0, 0.0, 0.0], t.line).border_layout().child(foot);
    if let Some(under) = under {
        footer = footer.child(under);
    }
    col()
        .fill(t.chrome)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.line)
        .border_layout()
        .child(top)
        .child(filter)
        .child(col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list))
        .child(row().px(12.0).py(8.0).child(super::settings::app_button(s, t)))
        .child(footer)
}

/// `RepoRow`: 36 tall, 8 a side, radius 6, gap 10; the selected one raised.
fn repo_row(s: &App, i: usize, r: &RepoEntry, t: &Theme) -> El {
    let st = &r.summary.status;
    let lane = t.lane(i + 1);
    let branch = st.branch.as_deref().unwrap_or("detached");
    let meta = row()
        .gap(4.0)
        .center_y()
        .child(icon(&icons::BRANCH, 11.0).color(t.ink_muted))
        .child(text(branch.to_owned()).font(ty::REPO_META).color(t.ink_muted).truncate())
        .child(text(format!("· {}", r.summary.owner())).font(ty::REPO_META).color(t.ink_muted));
    let waiting = if s.view == View::Work { waiting(s, r) } else { None };
    let quiet = waiting.as_ref().is_some_and(|(_, badge)| badge.is_none());
    let meta = match &waiting {
        Some((words, _)) => text(words.clone()).font(ty::REPO_META).color(t.ink_muted).truncate(),
        None => meta,
    };
    let name = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(r.summary.name.clone()).font(ty::REPO_NAME).color(t.ink).truncate())
        .child(meta);
    let mut side = row().gap(6.0).center_y();
    if let Some((_, badge)) = waiting {
        side = side.children(badge.map(|(n, tone)| ui::count(t, n, tone)));
    } else {
        if st.ahead > 0 {
            side = side.child(
                text(format!("↑{}", st.ahead))
                    .font(ty::MONO_11)
                    .color(t.ink_muted)
                    .help(format!("{} to push", st.ahead)),
            );
        }
        if st.behind > 0 {
            side = side.child(
                text(format!("↓{}", st.behind))
                    .font(ty::MONO_11)
                    .color(t.ink_muted)
                    .help(format!("{} to pull", st.behind)),
            );
        }
        if st.changed > 0 {
            side = side.child(ui::changes(t, st.changed));
        }
    }
    let mut row_el = row()
        .key(keys::repo(&r.summary.name))
        .h(size::ROW_REPO)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(size::RADIUS_SM)
        .child(ui::tile(t, &r.summary.name, lane))
        .child(name)
        .child(side)
        .on_press(move |s: &mut App| {
            s.select_repo(i);
            s.show_everywhere(false);
        });
    if quiet {
        row_el = row_el.opacity(0.55);
    }
    if s.selected_repo == Some(i) && !(s.view == View::Work && s.work.everywhere) {
        row_el = row_el.fill(t.raised);
        for sh in t.shadow_lifted() {
            row_el = row_el.box_shadow(sh);
        }
    } else {
        row_el = row_el.hover(t.control_hover);
    }
    row_el
}

/// What's waiting in a repository, as its row says it in the Work view: `oldest PR 23d` and
/// a count in the oldest one's colour. None until its work has been read.
fn waiting(s: &App, r: &RepoEntry) -> Option<(String, Option<(usize, Tone)>)> {
    let work = s.work.of(&r.summary.path)?.work.as_ref()?;
    // Without its provider, only worktrees could be listed: say nothing rather than "nothing".
    if work.entries.is_empty() {
        return work.open.is_some().then(|| ("nothing open".to_owned(), None));
    }
    let now = s.env.now();
    let oldest_pull = work.entries.iter().filter(|e| matches!(e.item, Item::Pull(_))).map(|e| e.since).min();
    let oldest = work.entries.iter().map(|e| e.since).min()?;
    let words = match oldest_pull {
        Some(at) => format!("oldest PR {}", rules::age(at, now)),
        None => format!("worktree edited {}", rules::age(oldest, now)),
    };
    Some((words, Some((work.entries.len(), Staleness::of(oldest, now).tone()))))
}

/// The Work view's entry for every repository's open work at once.
fn all_work(s: &App, t: &Theme) -> El {
    let now = s.env.now();
    let works: Vec<_> = s.work.repos.iter().filter_map(|r| r.work.as_ref()).collect();
    let open = works.iter().filter(|w| !w.entries.is_empty()).count();
    let count: usize = works.iter().map(|w| w.entries.len()).sum();
    let oldest = works.iter().flat_map(|w| w.entries.iter().map(|e| e.since)).min();
    let meta = match open {
        1 => "1 repository".to_owned(),
        n => format!("{n} repositories"),
    };
    let mut el = row()
        .key(keys::ALL_WORK)
        .h(size::ROW_REPO)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(size::RADIUS_SM)
        .child(
            row()
                .size(22.0, 22.0)
                .radius(size::RADIUS_SM)
                .center()
                .fill(t.accent)
                .child(icon(&icons::WORKTREE, 13.0).color(t.on_accent)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text("All open work").font(ty::REPO_NAME).color(t.ink))
                .child(text(meta).font(ty::REPO_META).color(t.ink_muted)),
        )
        .children(oldest.map(|at| ui::count(t, count, Staleness::of(at, now).tone())))
        .on_press(|s: &mut App| s.show_everywhere(true));
    if s.work.everywhere {
        el = el.fill(t.raised);
        for sh in t.shadow_lifted() {
            el = el.box_shadow(sh);
        }
    } else {
        el = el.hover(t.control_hover);
    }
    el
}

/// Where the + menu opens: under the sidebar's bar, inside the sidebar.
const MENU_AT: (f32, f32) = (8.0, size::TOOLBAR - 2.0);
const MENU_W: f32 = size::SIDEBAR - 16.0;

/// The + menu over the window: Add (a repository on this computer) and Clone. Escape or a click
/// outside closes it.
pub fn add_menu(t: &Theme) -> Vec<El> {
    let item = |glyph, title: &str, about: &str| {
        row()
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(10.0)
            .center_y()
            .radius(size::RADIUS_SM)
            .role("menuitem")
            .hover(t.control_hover)
            .child(icon(glyph, 14.0).color(t.ink_muted))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(title.to_owned()).font(ty::BODY_STRONG).color(t.ink))
                    .child(text(about.to_owned()).font(ty::CAPTION).color(t.ink_muted).truncate()),
            )
    };
    let mut menu = col()
        .key(keys::ADD_MENU)
        .role("menu")
        .label("Add or clone a repository".to_owned())
        .absolute(MENU_AT.0, MENU_AT.1)
        .w(MENU_W)
        .padding(4.0)
        .gap(2.0)
        .radius(size::RADIUS_MD)
        .fill(t.raised)
        .modal(true, |s: &mut App| s.add_menu = false)
        .child(
            item(&icons::PLUS, "Add repository…", "One already on this computer").key(keys::ADD_MENU_ADD).on_press_tx(
                |s: &mut App, tx| {
                    s.add_menu = false;
                    s.sheet_event(Event::OpenAdd, Some(tx));
                },
            ),
        )
        .child(
            item(&icons::FETCH, "Clone repository…", "From GitHub or a URL")
                .key(keys::ADD_MENU_CLONE)
                .on_press(App::open_clone),
        );
    for sh in t.shadow_overlay() {
        menu = menu.box_shadow(sh);
    }
    vec![rune::el().key("add-menu-layer").absolute(0.0, 0.0).w_full().h_full().child(menu)]
}
