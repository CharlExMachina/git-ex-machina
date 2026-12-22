//! What changed in the worktree besides the conflicts, for the resolve window: a row for each
//! in the sidebar, and the one shown with its lines and whether the merge takes it. And what a
//! hook added to the commit, before it's pushed.

use gxm_core::resolve::changes::{Diff, State};
use gxm_core::resolve::{Change, Choice, Event, Merge};
use rune::{El, ScrollSpec, col, icon, row, text};

use super::cockpit;
use crate::icons;
use crate::keys;
use crate::resolve_window::ResolveWindow;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};

/// The sidebar's list of them, when there are any.
pub fn section(s: &ResolveWindow, t: &Theme, m: &Merge) -> Option<El> {
    if m.changes.is_empty() {
        return None;
    }
    let mut list = col().w_full().gap(2.0).mt(12.0).child(ui::label(t, "Also changed").mb(6.0).ml(6.0));
    for c in &m.changes {
        let state = match c.choice {
            Some(Choice::Take) => text("goes in").font(ty::CAPTION).color(t.added),
            Some(Choice::Leave) => text("stays out").font(ty::CAPTION).color(t.ink_faint),
            None => text("to look at").font(ty::CAPTION).color(t.accent),
        };
        let here = s.flow.looking.as_deref() == Some(c.path.as_str());
        let path = c.path.clone();
        let line = row()
            .key(keys::resolve_changed(&c.path))
            .w_full()
            .h(size::ROW_FILE)
            .px(6.0)
            .gap(8.0)
            .center_y()
            .radius(size::RADIUS_SM)
            .child(ui::status(t, letter(c)))
            .child(text(c.path.clone()).font(ty::MONO_SM).color(t.ink).truncate().grow(1.0).min_w(0.0))
            .child(state)
            .on_press_tx(move |s: &mut ResolveWindow, tx| s.send(Event::Inspect(path.clone()), Some(tx)));
        list =
            list.child(if here { line.fill(t.raised).box_shadow(t.ring_here()) } else { line.hover(t.control_hover) });
    }
    if m.changes.iter().filter(|c| c.choice.is_none() && c.stays()).count() > 1 {
        list = list.child(
            row().mt(6.0).ml(6.0).child(
                ui::button(t, Variant::Secondary, None, "Leave them all out", None)
                    .key(keys::RESOLVE_LEAVE_ALL)
                    .help("They stay in the worktree, uncommitted")
                    .on_press_tx(|s: &mut ResolveWindow, tx| s.send(Event::LeaveRest, Some(tx))),
            ),
        );
    }
    Some(list)
}

fn letter(c: &Change) -> char {
    match (&c.was, &c.now) {
        _ if c.beside() => 'M',
        (None, _) => 'A',
        (_, None) => 'D',
        _ => 'M',
    }
}

/// Where a change stands, and what can be done about it.
fn about(c: &Change) -> &'static str {
    match c.state {
        _ if c.diff == Diff::Unread => "Too much changed to read this one here, so it can only stay out.",
        _ if !c.can_take() && !c.can_leave() && c.state != State::Split => {
            "Its name isn't UTF-8: put it back in a terminal."
        }
        State::Loose | State::Staged => "Changed since the merge began, and not by git.",
        State::OnlyStaged => {
            "This is only staged: the file on disk is as git merged it. Unstage it in a terminal to leave it out."
        }
        State::Split => "It's staged one way, and another way on disk. Stage it whole, or unstage it, in a terminal.",
        State::Resolved => "This conflict was resolved outside this window. Include it once it's right.",
        State::Beside { back: true } => "This file also changed outside its conflicts, and not by git.",
        State::Beside { back: false } => {
            "This file was rewritten, its conflicts too, so it can't be put back from here. Undo that in an editor."
        }
    }
}

/// The change shown: what it is, Include and Leave out, and its lines.
pub fn pane(s: &ResolveWindow, t: &Theme, c: &Change) -> El {
    let choose = |choice: Choice| {
        let seen = c.clone();
        move |s: &mut ResolveWindow, tx: &mut rune::Tx| s.send(Event::Choose(seen.clone(), choice), Some(tx))
    };
    let editable = s.flow.editable();
    let (leave, helps) = if c.beside() {
        ("Put it back", "The file goes back to how it was around its conflicts")
    } else {
        ("Leave out", "It stays in the worktree, uncommitted")
    };
    let leave = if editable && c.can_leave() && c.choice != Some(Choice::Leave) {
        ui::button(t, Variant::Secondary, None, leave, None).on_press_tx(choose(Choice::Leave))
    } else {
        ui::button_disabled(t, None, leave)
    };
    let take = if editable && c.can_take() && c.choice != Some(Choice::Take) {
        ui::button(t, Variant::Secondary, None, "Include in the merge", None).on_press_tx(choose(Choice::Take))
    } else {
        ui::button_disabled(t, None, "Include in the merge")
    };
    let head = row()
        .w_full()
        .h(size::TOOLBAR)
        .px(16.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], t.line)
        .border_layout()
        .child(ui::status(t, letter(c)))
        .child(text(c.path.clone()).font(ty::MONO_SM).color(t.ink).truncate().min_w(0.0))
        .child(text(c.verb()).font(ty::CAPTION).color(t.ink_muted))
        .child(rune::el().grow(1.0))
        .child(leave.key(keys::RESOLVE_LEAVE).help(helps))
        .child(take.key(keys::RESOLVE_INCLUDE).help("The merge commit takes it, as it is now"));
    let said = row()
        .w_full()
        .px(16.0)
        .pt(12.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::EYE, 14.0).color(t.accent))
        .child(text(about(c)).font(ty::BODY).color(t.ink_muted).wrap().grow(1.0).min_w(0.0));
    col().key(keys::RESOLVE_CHANGE).w_full().child(head).child(said).child(scrolled(lines(t, c)))
}

/// What a hook added to the commit on its way in.
pub fn added(t: &Theme, all: &[Change]) -> El {
    let mut list = col().w_full().py(4.0);
    for c in all {
        list = list
            .child(
                row()
                    .w_full()
                    .px(16.0)
                    .pt(12.0)
                    .gap(8.0)
                    .center_y()
                    .child(ui::status(t, letter(c)))
                    .child(text(c.path.clone()).font(ty::MONO_SM).color(t.ink).truncate().min_w(0.0)),
            )
            .child(lines(t, c));
    }
    col().key(keys::RESOLVE_CHANGE).w_full().child(scrolled(list))
}

fn scrolled(body: El) -> El {
    col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(body)
}

fn lines(t: &Theme, c: &Change) -> El {
    let note = |said: &str| col().px(16.0).py(14.0).child(text(said.to_owned()).font(ty::BODY).color(t.ink).wrap());
    match &c.diff {
        Diff::Lines(hunks) => {
            let mut all = col().w_full().px(16.0).py(14.0).gap(12.0);
            for (k, h) in hunks.iter().enumerate() {
                let rows = h.lines.iter().map(|l| cockpit::diff_line(l, t)).collect::<Vec<_>>();
                all = all.child(cockpit::hunk_card(k, h, t).children(rows));
            }
            all
        }
        Diff::Note(said) => note(said),
        Diff::Unread => note("Not read."),
    }
}
