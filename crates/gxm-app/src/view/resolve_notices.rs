//! What's to be said about the conflict shown before its sides, each with what the person can do
//! about it: someone else changed it after they had resolved it, or deleted its file; a result
//! of theirs lost its place; a lockfile can be written again.

use gxm_core::resolve::{Conflict, Event, File, Gone, Merge};
use rune::{El, col, icon, row, text};

use crate::icons;
use crate::keys;
use crate::resolve_window::ResolveWindow;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};

/// How much of what the person had is shown: enough to know it by.
const LINES: usize = 4;

pub fn all(s: &ResolveWindow, t: &Theme, m: &Merge, f: &File, c: &Conflict) -> Vec<El> {
    let mut found = Vec::new();
    let path = &f.path;
    let press = |key: &'static str, label: &str, variant: Variant, event: fn(String) -> Event| {
        let path = path.clone();
        if s.flow.editable() {
            ui::button(t, variant, None, label, None)
                .key(key)
                .on_press_tx(move |s: &mut ResolveWindow, tx| s.send(event(path.clone()), Some(tx)))
        } else {
            ui::button_disabled(t, None, label).key(key)
        }
    };
    if f.gone == Gone::Asked {
        let buttons = vec![
            press(keys::RESOLVE_LET_DELETE, "Delete it in the merge", Variant::Danger, |p| Event::Restore(p, false)),
            press(keys::RESOLVE_PUT_BACK, "Put it back", Variant::Primary, |p| Event::Restore(p, true)),
        ];
        found.push(notice(t, format!("{path} was deleted outside this window."), None, buttons));
    }
    if f.gone == Gone::Yes {
        let buttons =
            vec![press(keys::RESOLVE_PUT_BACK, "Put it back", Variant::Secondary, |p| Event::Restore(p, true))];
        found.push(notice(t, format!("The merge deletes {path}."), None, buttons));
    }
    if let Some(mine) = &c.yours {
        let said = "This changed outside this window after you had resolved it. You had:".to_owned();
        let buttons = vec![press(keys::RESOLVE_USE_MINE, "Put mine back", Variant::Secondary, |_| Event::UseMine)];
        found.push(notice(t, said, Some(mine), buttons));
    }
    for (n, kept) in f.kept.iter().enumerate() {
        let of = kept.scope.as_ref().map(|s| format!(" for {s}")).unwrap_or_default();
        let said = format!("The file was rewritten, and what you had{of} has no place in it any more. You had:");
        let last = n + 1 == f.kept.len();
        let go = || press(keys::RESOLVE_LET_GO, "Let it go", Variant::Secondary, Event::LetGo);
        found.push(notice(t, said, Some(&kept.text), if last { vec![go()] } else { Vec::new() }));
    }
    if let Some(lock) = m.lockfiles.iter().find(|l| l.path == *path) {
        found.push(match (&lock.how, &s.flow.rewriting) {
            (Ok(command), Some(_)) => notice(t, format!("Running {command}…"), None, Vec::new()),
            (Ok(command), None) => {
                let base = s.flow.target.as_ref().map(|t| t.base.as_str()).unwrap_or_default();
                let said =
                    format!("A generated file. {command} can write it again from {base}'s: it installs nothing.");
                let run = press(keys::RESOLVE_REWRITE, "Write it again", Variant::Secondary, Event::Rewrite);
                notice(t, said, None, vec![run])
            }
            (Err(why), _) => notice(t, format!("A generated file. {why}."), None, Vec::new()),
        });
    }
    found
}

fn notice(t: &Theme, said: String, text_kept: Option<&str>, buttons: Vec<El>) -> El {
    let line = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(&icons::EYE, 14.0).color(t.accent))
        .child(text(said).font(ty::BODY).color(t.ink).wrap().grow(1.0).min_w(0.0))
        .children(buttons);
    let mut all = col()
        .key(keys::RESOLVE_NOTICE)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(6.0)
        .radius(size::RADIUS_MD)
        .fill(t.accent_soft)
        .child(line);
    if let Some(kept) = text_kept {
        let mut lines: Vec<String> = kept.lines().take(LINES).map(str::to_owned).collect();
        let more = kept.lines().count().saturating_sub(LINES);
        if more > 0 {
            lines.push(format!("… and {more} more"));
        }
        let code = lines.into_iter().map(|l| text(l).font(ty::MONO).color(t.ink).truncate()).collect::<Vec<_>>();
        all = all.child(col().w_full().pl(22.0).children(code));
    }
    all
}
