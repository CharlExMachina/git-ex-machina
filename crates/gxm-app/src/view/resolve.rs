//! The resolve-conflicts window: the title bar with its progress, the conflicted files down the
//! left with their conflicts and what else changed ([`super::resolve_changes`]), the conflict
//! shown in the middle ([`super::resolve_panes`]), a tick per conflict down the right edge, and
//! Abort merge and Commit merge & push at the foot.
//! While the coding agent works, a strip under the title bar says so.

use gxm_core::harness::display;
use gxm_core::resolve::flow::{Agent, Phase};
use gxm_core::resolve::{By, Conflict, File, Merge};
use rune::{Cx, El, ScrollSpec, col, icon, row, text};

use super::{resolve_changes, resolve_panes};
use crate::icons;
use crate::keys;
use crate::resolve_agent;
use crate::resolve_window::ResolveWindow;
use crate::theme::{Theme, size, ty};
use crate::ui::{self, Variant};
use gxm_core::resolve::Event;

pub fn window(s: &ResolveWindow, cx: &mut Cx<ResolveWindow>) -> El {
    let t = Theme::new(cx.system_dark());
    let root = col().key(keys::RESOLVE_WINDOW).w_full().h_full().fill(t.canvas).label("Resolve conflicts".to_owned());
    let Some(target) = &s.flow.target else { return root };
    let root = root.child(title_bar(s, &t));
    let body = match (&s.flow.phase, &s.flow.merge) {
        (Phase::Failed(why), _) => message(&t, "The merge didn't start", why),
        (Phase::Over(why), _) => message(&t, "This merge is over", why),
        (Phase::Committed { unseen, .. }, _) if !unseen.is_empty() => {
            resolve_changes::added(&t, unseen).grow(1.0).min_h(0.0)
        }
        (_, Some(m)) => row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(sidebar(s, &t, m))
            .child(resolve_panes::centre(s, &t, m).grow(1.0).min_w(0.0).h_full())
            .child(minimap(s, &t, m)),
        (_, None) => col().w_full().grow(1.0).center().gap(8.0).child(
            text(format!("Fetching {} and merging it into {}…", target.base, target.branch))
                .key(keys::RESOLVE_ERROR)
                .font(ty::BODY)
                .color(t.ink_muted),
        ),
    };
    let mut root = root.children(agent_strip(s, &t)).child(body);
    if let Some(m) = s.flow.merge.as_ref().filter(|_| !matches!(s.flow.phase, Phase::Over(_))) {
        root = root.child(footer(s, &t, m));
    }
    root
}

/// `Resolve conflicts · #118 Load avatars in parallel` over where the merge is, and on the
/// right how many are resolved, with a thin bar.
fn title_bar(s: &ResolveWindow, t: &Theme) -> El {
    let Some(target) = &s.flow.target else { return row() };
    let lights = super::sidebar::LIGHTS_W;
    let words = col()
        .min_w(0.0)
        .grow(1.0)
        .child(
            text(format!("Resolve conflicts · #{} {}", target.number, target.title))
                .key(keys::RESOLVE_TITLE)
                .font(ty::BODY_STRONG)
                .color(t.ink)
                .truncate(),
        )
        .child(
            text(format!("Merging {} into {} · worktree {}", target.base, target.branch, target.worktree_name))
                .key(keys::RESOLVE_SUBTITLE)
                .font(ty::CAPTION)
                .color(t.ink_muted)
                .truncate(),
        );
    let mut bar = super::bar(t).pl(if lights > 0.0 { 12.0 + lights + 12.0 } else { 20.0 }).pr(20.0).child(words);
    if let Some(m) = &s.flow.merge {
        let (total, done) = (m.total(), m.total() - m.open());
        let share = if total == 0 { 1.0 } else { done as f32 / total as f32 };
        let mut track = row().w(size::RESOLVE_PROGRESS).h(4.0).radius(2.0).fill(t.line);
        if share > 0.0 {
            track = track.child(rune::el().w(size::RESOLVE_PROGRESS * share).h(4.0).radius(2.0).fill(t.added));
        }
        bar = bar.child(
            col()
                .key(keys::RESOLVE_PROGRESS)
                .gap(5.0)
                .child(text(format!("{done} of {total} resolved")).font(ty::CAPTION_STRONG).color(t.ink).truncate())
                .child(track),
        );
    }
    bar
}

/// Why there's nothing to resolve here, and Close.
fn message(t: &Theme, title: &str, why: &str) -> El {
    col()
        .w_full()
        .grow(1.0)
        .center()
        .gap(12.0)
        .padding(40.0)
        .child(text(title.to_owned()).font(ty::TITLE).color(t.ink))
        .child(text(why.to_owned()).key(keys::RESOLVE_ERROR).font(ty::BODY).color(t.ink_muted).wrap())
        .child(close(t))
}

fn close(t: &Theme) -> El {
    ui::button(t, Variant::Secondary, None, "Close", None)
        .key(keys::RESOLVE_CLOSE)
        .on_press_tx(|s: &mut ResolveWindow, tx| s.send(Event::Close, Some(tx)))
}

/// Where a conflict stands, as its dot and tick show it: open, resolved but still to be looked
/// at, or settled.
fn stands(t: &Theme, f: &File, i: usize, c: &Conflict) -> rune::Color {
    match () {
        () if f.conflict_settled(i) => t.added,
        () if c.resolution.is_some() => t.accent,
        () => t.removed,
    }
}

/// How long ago, for the agent's strip: `12s ago`, `3m ago`.
fn since(secs: f64) -> String {
    let secs = secs.max(0.0) as u64;
    if secs < 5 {
        return "just now".to_owned();
    }
    if secs < 60 { format!("{secs}s ago") } else { format!("{}m ago", secs / 60) }
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

/// The coding agent: at work (who, on how many, since when, what it's doing, what it may do
/// without asking, and Stop), or what its run came to and what it said of it.
fn agent_strip(s: &ResolveWindow, t: &Theme) -> Option<El> {
    let strip = || {
        row()
            .key(keys::AGENT_STATUS)
            .w_full()
            .px(20.0)
            .py(8.0)
            .gap(10.0)
            .center_y()
            .fill(t.agent_soft())
            .border_sides([0.0, 0.0, 1.0, 0.0], t.line)
            .border_layout()
    };
    let session = s.solver.session.as_ref();
    let phase = session.map(|c| c.flow.phase);
    let busy = |said: String, doing: &str| {
        let mut line = strip()
            .child(rune::el().size(8.0, 8.0).radius(4.0).fill(t.agent()))
            .child(text(said).font(ty::BODY_STRONG).color(t.ink))
            .child(text(display::exact(doing)).font(ty::MONO_11).color(t.ink_muted).truncate().grow(1.0).min_w(0.0));
        if let Some(mode) = session.map(|c| c.flow.mode) {
            line = line.child(text(mode.name()).font(ty::CAPTION).color(t.ink_muted).help(mode.summary()));
        }
        line.child(stop(t, phase))
    };
    let resolving = |name: &str, n: usize| format!("{name} is resolving {}", plural(n, "conflict"));
    match &s.flow.agent {
        Agent::Starting { .. } | Agent::Working { .. } if stopping(phase) => Some(busy("Stopping…".to_owned(), "")),
        Agent::Starting { name, conflicts } => Some(busy(resolving(name, *conflicts), "Starting…")),
        Agent::Working { name, .. } if s.solver.asking() => Some(busy(format!("{name} needs your answer"), "")),
        Agent::Working { name, conflicts, since: at, last } => {
            Some(busy(format!("{} · started {}", resolving(name, *conflicts), since(s.now - at)), last))
        }
        Agent::Rereading { name, .. } => {
            Some(strip().child(text(format!("Reading what {name} wrote…")).font(ty::BODY_STRONG).color(t.ink)))
        }
        Agent::Idle => s.flow.agent_said.as_ref().map(|said| {
            let mut words = col().grow(1.0).min_w(0.0).gap(4.0).child(text(said).font(ty::BODY).color(t.ink).wrap());
            if !s.solver.summary.is_empty() {
                let summary = text(s.solver.summary.clone()).font(ty::CAPTION).color(t.ink_muted).wrap_anywhere();
                let shown = col().w_full().max_h(size::AGENT_SUMMARY).scroll(ScrollSpec { stick_bottom: false });
                words = words.child(shown.child(summary));
            }
            strip().child(icon(&icons::SPARKLE, 14.0).color(t.agent())).child(words)
        }),
    }
}

fn stopping(phase: Option<resolve_agent::Phase>) -> bool {
    matches!(phase, Some(resolve_agent::Phase::Interrupting | resolve_agent::Phase::Closing))
}

/// Stop: its turn; then, if that takes too long, its process.
fn stop(t: &Theme, phase: Option<resolve_agent::Phase>) -> El {
    let label = if phase == Some(resolve_agent::Phase::Interrupting) { "Stop now" } else { "Stop" };
    if phase == Some(resolve_agent::Phase::Closing) {
        return ui::button_disabled(t, None, label).key(keys::AGENT_STOP);
    }
    ui::button(t, Variant::Secondary, None, label, None)
        .key(keys::AGENT_STOP)
        .help("Stop the agent: what it already wrote stays, for you to review")
        .on_press_tx(|s: &mut ResolveWindow, tx| s.send(Event::Stop, Some(tx)))
}

/// Every conflicted file, with what's left in it, and its conflicts under it: the line, then
/// what it sits in. Files to resolve elsewhere, and what else changed, at the end.
fn sidebar(s: &ResolveWindow, t: &Theme, m: &Merge) -> El {
    let mut list =
        col().w_full().px(10.0).pt(12.0).pb(12.0).gap(2.0).child(ui::label(t, "Conflicted files").mb(6.0).ml(6.0));
    let mut n = 0;
    for file in &m.files {
        let open = file.open();
        let settled = file.answered() && (0..file.conflicts.len()).all(|i| file.conflict_settled(i));
        let state = if open == 0 && !settled {
            row()
                .gap(5.0)
                .center_y()
                .child(rune::el().size(6.0, 6.0).radius(3.0).fill(t.accent))
                .child(text("to look at").font(ty::CAPTION).color(t.accent))
        } else if open == 0 {
            row()
                .gap(4.0)
                .center_y()
                .child(icon(&icons::CHECK, 12.0).color(t.added))
                .child(text("done").font(ty::CAPTION).color(t.added))
        } else {
            row()
                .gap(5.0)
                .center_y()
                .child(rune::el().size(6.0, 6.0).radius(3.0).fill(t.removed))
                .child(text(format!("{open} left")).font(ty::CAPTION).color(t.removed))
        };
        list = list.child(
            row()
                .key(keys::resolve_file(&file.path))
                .w_full()
                .h(size::ROW_FILE)
                .px(6.0)
                .gap(8.0)
                .center_y()
                .child(text(file.path.clone()).font(ty::MONO_SM).color(t.ink).truncate().grow(1.0).min_w(0.0))
                .child(state),
        );
        for (i, c) in file.conflicts.iter().enumerate() {
            let here = n == s.flow.current && s.flow.looking.is_none();
            let dot = stands(t, file, i, c);
            let at = n;
            let mut line = row()
                .key(keys::resolve_conflict(n))
                .w_full()
                .h(26.0)
                .pl(16.0)
                .pr(6.0)
                .gap(8.0)
                .center_y()
                .radius(size::RADIUS_SM)
                .child(rune::el().size(6.0, 6.0).radius(3.0).fill(dot))
                .child(text(format!(":{}", file.line_of(i))).font(ty::MONO_11).color(t.ink_muted))
                .child(
                    text(c.scope.clone().unwrap_or_default())
                        .font(ty::MONO_11)
                        .color(t.ink_faint)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .on_press_tx(move |s: &mut ResolveWindow, tx| s.send(Event::Go(at), Some(tx)));
            if let Some(r) = &c.resolution {
                line = match r.by {
                    By::Agent => line.child(text("agent").font(ty::CAPTION).color(t.agent())),
                    By::Tool => line.child(text("tool").font(ty::CAPTION).color(t.ink_faint)),
                    By::Outside => line.child(text("outside").font(ty::CAPTION).color(t.ink_faint)),
                    By::Side(_) | By::Hand => line,
                };
                if file.conflict_settled(i) {
                    line = line.child(icon(&icons::CHECK, 12.0).color(t.added));
                }
            }
            line = if here { line.fill(t.raised).box_shadow(t.ring_here()) } else { line.hover(t.control_hover) };
            list = list.child(line);
            n += 1;
        }
    }
    for e in &m.elsewhere {
        list = list.child(elsewhere(t, &e.path, &format!("Resolve it in a terminal: {}", e.why)));
    }
    list = list.children(resolve_changes::section(s, t, m));
    let hint = row()
        .w_full()
        .px(16.0)
        .py(10.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.line)
        .border_layout()
        .child(text("⌥↓ next conflict · ⌥↑ previous").font(ty::HINT).color(t.ink_faint));
    col()
        .key(keys::RESOLVE_FILES)
        .w(size::RESOLVE_SIDEBAR)
        .h_full()
        .fill(t.chrome)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.line)
        .border_layout()
        .child(col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(list))
        .child(hint)
}

/// A conflicted file the window can't show, and why.
fn elsewhere(t: &Theme, path: &str, note: &str) -> El {
    col()
        .key(keys::resolve_file(path))
        .w_full()
        .px(6.0)
        .py(4.0)
        .gap(2.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(text(path.to_owned()).font(ty::MONO_SM).color(t.ink).truncate().grow(1.0).min_w(0.0))
                .child(icon(&icons::X, 12.0).color(t.accent)),
        )
        .child(text(note.to_owned()).font(ty::CAPTION).color(t.ink_faint).wrap())
}

/// A tick per conflict down the right edge: green once resolved, red while open, larger for the
/// one shown. Each jumps to its conflict.
fn minimap(s: &ResolveWindow, t: &Theme, m: &Merge) -> El {
    let mut strip = col()
        .key(keys::RESOLVE_MINIMAP)
        .label(plural(m.total(), "conflict"))
        .w(size::RESOLVE_MINIMAP)
        .h_full()
        .pt(14.0)
        .gap(8.0)
        .center()
        .fill(t.chrome)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.line)
        .border_layout();
    let mut ticks = col().gap(8.0).center();
    let mut n = 0;
    for file in &m.files {
        for (i, c) in file.conflicts.iter().enumerate() {
            let color = stands(t, file, i, c);
            let (w, h) = if n == s.flow.current { (10.0, 6.0) } else { (6.0, 3.0) };
            let at = n;
            ticks = ticks.child(
                row()
                    .size(size::RESOLVE_MINIMAP, 10.0)
                    .center()
                    .child(rune::el().size(w, h).radius(1.5).fill(color))
                    .on_press_tx(move |s: &mut ResolveWindow, tx| s.send(Event::Go(at), Some(tx))),
            );
            n += 1;
        }
    }
    strip = strip.child(ticks).child(rune::el().grow(1.0));
    strip
}

/// Abort merge, with what it does; then what's left, and Commit merge & push. Once it's
/// committed: Close, and Push.
fn footer(s: &ResolveWindow, t: &Theme, m: &Merge) -> El {
    let f = &s.flow;
    let committed = matches!(f.phase, Phase::Committed { .. });
    let changed = !m.changes.is_empty();
    let (first, does) = match &f.phase {
        Phase::Committed { pushing: None, .. } => (close(t), "leaves the merge committed here, and not pushed"),
        _ if committed => (ui::button_disabled(t, None, "Close").key(keys::RESOLVE_CLOSE), ""),
        _ if changed => (abort(s, t), "puts the worktree back; tracked files changed since then go in a stash"),
        _ => (abort(s, t), "puts the worktree back exactly as it was"),
    };
    let mut foot = col().w_full();
    if let Some(e) = &f.error {
        foot = foot.child(row().w_full().px(20.0).pt(10.0).child(
            text(e.clone()).key(keys::RESOLVE_ERROR).font(ty::CAPTION).color(t.removed).wrap().grow(1.0).min_w(0.0),
        ));
    }
    let mut line = row()
        .w_full()
        .px(20.0)
        .py(12.0)
        .gap(12.0)
        .center_y()
        .child(first)
        .child(text(does).font(ty::CAPTION).color(t.ink_faint).truncate().min_w(0.0))
        .child(rune::el().grow(1.0));
    if !committed {
        let (left, ink) = left(s, t, m);
        line = line.child(text(left).key(keys::RESOLVE_LEFT).font(ty::CAPTION_STRONG).color(ink));
        if m.open() == 0 && f.editable() && !m.todo(0).is_empty() {
            line = line.child(
                ui::button(t, Variant::Secondary, None, "Show next", None)
                    .key(keys::RESOLVE_LOOK)
                    .help("The next thing to look at before the merge can be committed")
                    .on_press_tx(|s: &mut ResolveWindow, tx| s.send(Event::Next, Some(tx))),
            );
        }
    }
    let also = m.began.unpushed.len();
    if also > 0 {
        line = line.child(
            text(format!("also pushes {}", plural(also, "earlier commit")))
                .key(keys::RESOLVE_PUSHES)
                .font(ty::CAPTION)
                .color(t.ink_muted)
                .help(m.began.unpushed.join("\n")),
        );
    }
    foot.key(keys::RESOLVE_FOOTER)
        .fill(t.chrome)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.line)
        .border_layout()
        .child(line.child(commit(s, t, m)))
}

fn abort(s: &ResolveWindow, t: &Theme) -> El {
    if s.flow.editable() {
        ui::button(t, Variant::Secondary, None, "Abort merge", None)
            .on_press_tx(|s: &mut ResolveWindow, tx| s.send(Event::Abort, Some(tx)))
    } else if matches!(s.flow.phase, Phase::Aborting(_)) {
        ui::button_in(t, Variant::Secondary, None, "Aborting…", None, true).disabled(true)
    } else {
        ui::button_disabled(t, None, "Abort merge")
    }
    .key(keys::ABORT_MERGE)
    .help("git merge --abort: the worktree goes back to its last commit")
}

/// What's left before the merge can be committed.
fn left(s: &ResolveWindow, t: &Theme, m: &Merge) -> (String, rune::Color) {
    let look = m.todo(0).len();
    match m.open() {
        n if n > 0 => (format!("{} left", plural(n, "conflict")), t.ink_muted),
        _ if s.edited() => ("Mark your edit resolved, or reset it".to_owned(), t.accent),
        _ if !m.elsewhere.is_empty() => (plural(m.elsewhere.len(), "file") + " to resolve in a terminal", t.accent),
        _ if look > 0 => (format!("No conflicts left · {look} to look at"), t.accent),
        _ => ("No conflicts left".to_owned(), t.added),
    }
}

/// Commit merge & push; once it's committed, Push.
fn commit(s: &ResolveWindow, t: &Theme, m: &Merge) -> El {
    let f = &s.flow;
    let at = |label: &str, busy: bool| ui::button_in(t, Variant::Primary, Some(&icons::PUSH), label, None, busy);
    let to = f.target.as_ref().map(|t| format!("{}/{}", m.began.remote, t.branch)).unwrap_or_default();
    match &f.phase {
        Phase::Committing(_) => at("Committing…", true).disabled(true),
        _ if f.about_to_commit() => at("Saving…", true).disabled(true),
        Phase::Committed { pushing: Some(_), .. } => at("Pushing…", true).disabled(true),
        Phase::Committed { commit, unseen, .. } => {
            let short: String = commit.chars().take(7).collect();
            at(if unseen.is_empty() { "Push again" } else { "Push" }, false)
                .help(format!("Push {short}, and nothing after it, to {to}"))
                .on_press_tx(|s: &mut ResolveWindow, tx| s.send(Event::Push, Some(tx)))
        }
        _ if f.committable() && !s.edited() => at("Commit merge & push", false)
            .help(format!("Commit the merge, and push that commit to {to}"))
            .on_press_tx(|s: &mut ResolveWindow, tx| s.send(Event::Commit, Some(tx))),
        _ => {
            let why = if m.open() > 0 { "Resolve every conflict first" } else { "Look at what's left first" };
            ui::button_disabled(t, Some(&icons::PUSH), "Commit merge & push").help(why)
        }
    }
    .key(keys::COMMIT_MERGE)
}
