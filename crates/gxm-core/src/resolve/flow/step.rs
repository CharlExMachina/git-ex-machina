//! The transitions of a [`Flow`]: what each [`Event`] changes, and the [`Effect`]s it asks for.

use super::{Agent, Disk, Effect, Event, Flow, Next, Phase};
use crate::harness::Ending;
use crate::resolve::began::Refused;
use crate::resolve::merge::{Committed, Saved, Synced};
use crate::resolve::{By, Choice, Gone, Merge, Side, Target, markers};

/// One transition.
pub fn step(f: &mut Flow, event: Event) -> Vec<Effect> {
    match event {
        Event::Open(target) => open(f, target),
        Event::Merged(a, result) if f.phase == Phase::Merging(a) => {
            match result {
                Ok(m) => {
                    f.merge = Some(m);
                    f.phase = Phase::Resolving;
                    f.show_next(0);
                }
                Err(why) => {
                    f.phase = Phase::Failed(why);
                    return Vec::new();
                }
            }
            vec![Effect::Refill]
        }
        Event::Go(n) => {
            if n >= f.merge.as_ref().map_or(0, Merge::total) {
                return Vec::new();
            }
            f.see();
            f.show(n);
            f.see();
            vec![Effect::Refill]
        }
        Event::Step(by) => {
            let total = f.merge.as_ref().map_or(0, Merge::total) as isize;
            if total == 0 {
                return Vec::new();
            }
            f.see();
            f.show((f.current as isize + by).rem_euclid(total) as usize);
            f.see();
            vec![Effect::Refill]
        }
        Event::Next => {
            f.see();
            f.show_next(f.current + 1);
            f.see();
            vec![Effect::Refill]
        }
        Event::Inspect(path) => {
            f.see();
            if f.merge.as_ref().is_some_and(|m| m.change(&path).is_some()) {
                f.looking = Some(path);
            }
            Vec::new()
        }
        Event::Choose(..) | Event::LeaveRest => choose(f, &event),
        Event::Typed(text) => {
            if let Some(c) = f.shown() {
                c.draft = text;
            }
            Vec::new()
        }
        Event::Take(side) => {
            let Some(c) = f.shown() else { return Vec::new() };
            c.resolve(c.side(side), By::Side(side));
            f.changed()
        }
        Event::Resolve(text) => resolve(f, &text),
        Event::UseMine => {
            let Some(c) = f.shown() else { return Vec::new() };
            let Some(mine) = c.yours.take() else { return Vec::new() };
            // Marked, it was never finished: it goes back to the pane, to go on with.
            if markers::has_markers(&mine) {
                c.draft = Some(mine);
                return vec![Effect::Refill];
            }
            c.resolve(mine, By::Hand);
            f.changed()
        }
        Event::Reset => {
            let Some(c) = f.shown() else { return Vec::new() };
            if c.draft.take().is_some() {
                f.error = None;
                return vec![Effect::Refill];
            }
            c.resolution = None;
            f.changed()
        }
        Event::Restore(path, back) => {
            let file = f.merge.as_mut().filter(|_| f.phase == Phase::Resolving);
            let Some(file) = file.and_then(|m| m.files.iter_mut().find(|x| x.path == path && x.gone != Gone::No))
            else {
                return Vec::new();
            };
            file.gone = if back { Gone::Back } else { Gone::Yes };
            f.changed()
        }
        Event::LetGo(path) => {
            if let Some(file) = f.merge.as_mut().and_then(|m| m.files.iter_mut().find(|x| x.path == path)) {
                file.kept.clear();
            }
            Vec::new()
        }
        Event::Rewrite(path) => {
            if !f.editable() {
                return Vec::new();
            }
            f.when_saved(Next::Rewrite(path))
        }
        Event::Rewritten(a, result) if f.rewriting.as_ref().is_some_and(|(b, _)| *b == a) => {
            f.rewriting = None;
            if let Err(why) = result {
                f.refused(why);
            }
            if f.phase == Phase::Resolving { f.sync(By::Tool) } else { Vec::new() }
        }
        Event::Look => {
            if f.phase == Phase::Resolving && f.agent == Agent::Idle && f.rewriting.is_none() {
                f.sync(By::Outside)
            } else {
                Vec::new()
            }
        }
        Event::Synced(a, result) => synced(f, a, result),
        Event::Commit => {
            if !f.committable() {
                return Vec::new();
            }
            f.when_saved(Next::Commit)
        }
        Event::Committed(a, result) if f.phase == Phase::Committing(a) => match result {
            Ok(Committed { commit, unseen }) => {
                let held = !unseen.is_empty();
                f.phase = Phase::Committed { commit, pushing: None, unseen };
                if held {
                    f.error = Some("The merge is committed here, but a hook changed it on the way in. Look at what it added, then push.".to_owned());
                    return Vec::new();
                }
                push(f)
            }
            Err(why) => {
                f.phase = Phase::Resolving;
                f.refused(why);
                // A hook may have changed files as it refused; what's unseen is to be shown.
                if f.phase == Phase::Resolving { f.sync(By::Outside) } else { Vec::new() }
            }
        },
        Event::Push => push(f),
        Event::Pushed(a, result) => {
            let Phase::Committed { commit, pushing, .. } = &mut f.phase else { return Vec::new() };
            if *pushing != Some(a) {
                return Vec::new();
            }
            *pushing = None;
            let short: String = commit.chars().take(7).collect();
            match result {
                Ok(()) => {
                    let said = |t: &Target| format!("Merged {} into {} and pushed it", t.base, t.branch);
                    over(f, said)
                }
                Err(why) => {
                    f.error = Some(format!("The merge is committed here as {short}, but the push was refused: {why}"));
                    Vec::new()
                }
            }
        }
        Event::Abort => {
            if !f.editable() {
                return Vec::new();
            }
            f.when_saved(Next::Abort)
        }
        Event::Aborted(a, result) if f.phase == Phase::Aborting(a) => match result {
            Ok(aside) => over(f, |t| {
                let was = format!("Merge aborted: {} is as it was", t.worktree_name);
                match aside.as_slice() {
                    [] => was,
                    [one] => format!("{was}. {one} changed meanwhile: it's in a stash"),
                    more => format!("{was}. {} files changed meanwhile: they're in a stash", more.len()),
                }
            }),
            Err(why) => {
                f.phase = Phase::Resolving;
                let why = match why {
                    Refused::Git(why) => Refused::Git(format!("Couldn't abort the merge: {why}")),
                    other => other,
                };
                f.refused(why);
                Vec::new()
            }
        },
        Event::Close => close(f),
        Event::Ask(name) => {
            if !f.editable() || f.merge.as_ref().map_or(0, Merge::open) == 0 {
                return Vec::new();
            }
            f.when_saved(Next::Ask(name))
        }
        Event::AgentStarted(result) => {
            let Agent::Starting { name, conflicts } = f.agent.clone() else { return Vec::new() };
            match result {
                Ok(since) => f.agent = Agent::Working { name, conflicts, since, last: String::new() },
                Err(why) => {
                    f.agent = Agent::Idle;
                    f.agent_said = Some(format!("{name} couldn't start: {why}"));
                }
            }
            Vec::new()
        }
        Event::AgentSaid(line) => {
            if let Agent::Working { last, .. } = &mut f.agent
                && !line.trim().is_empty()
            {
                *last = line;
            }
            Vec::new()
        }
        Event::AgentEnded(ending) => {
            let Agent::Working { name, conflicts, .. } = f.agent.clone() else { return Vec::new() };
            f.agent = Agent::Rereading { name, conflicts, ending };
            f.sync(By::Agent)
        }
        Event::Stop => match f.agent {
            Agent::Starting { .. } | Agent::Working { .. } => vec![Effect::StopAgent],
            _ => Vec::new(),
        },
        // An answer for an attempt no longer waited on.
        Event::Merged(..) | Event::Rewritten(..) | Event::Committed(..) | Event::Aborted(..) => Vec::new(),
    }
}

fn open(f: &mut Flow, target: Target) -> Vec<Effect> {
    if !matches!(f.phase, Phase::Closed | Phase::Failed(_) | Phase::Over(_)) {
        let other = f.target.as_ref().is_some_and(|t| t.number != target.number || t.repo != target.repo);
        if let Some(t) = f.target.as_ref().filter(|_| other) {
            f.error = Some(format!(
                "One merge at a time: finish or abort #{}'s, then resolve #{}'s conflicts.",
                t.number, target.number
            ));
        }
        let mut effects = vec![Effect::Show];
        effects.extend(step(f, Event::Look));
        return effects;
    }
    let a = f.attempt();
    *f = Flow { phase: Phase::Merging(a), target: Some(target.clone()), attempts: f.attempts, ..Flow::default() };
    vec![Effect::Show, Effect::Merge(a, target)]
}

fn resolve(f: &mut Flow, text: &str) -> Vec<Effect> {
    if markers::has_markers(text) {
        f.error = Some("The result still has conflict markers.".to_owned());
        return Vec::new();
    }
    let n = f.current;
    if f.shown().is_none() {
        return Vec::new();
    }
    let Some((file, i)) = f.merge.as_mut().and_then(|m| m.all().get(n).copied().map(|(x, i)| (&mut m.files[x], i)))
    else {
        return Vec::new();
    };
    let (text, by) = match &file.conflicts[i].resolution {
        // Someone else's, and the person agrees: it stays as it is, to the byte.
        Some(r) if r.text == text => (r.text.clone(), r.by),
        _ => {
            let text = file.as_lines(i, text);
            let side = |s: &Side| file.conflicts[i].side(*s) == text;
            let by = [Side::Yours, Side::Base, Side::Both].into_iter().find(side).map_or(By::Hand, By::Side);
            (text, by)
        }
    };
    file.conflicts[i].resolve(text, by);
    f.show_next(n + 1);
    f.changed()
}

/// Takes changes, or leaves them out. Only what was on screen is chosen: a file that changed
/// again since is asked about again.
fn choose(f: &mut Flow, event: &Event) -> Vec<Effect> {
    if !f.editable() {
        return Vec::new();
    }
    let Some(m) = f.merge.as_mut() else { return Vec::new() };
    match event {
        Event::Choose(seen, choice) => {
            let allowed = match choice {
                Choice::Take => seen.can_take(),
                Choice::Leave => seen.can_leave(),
            };
            let Some(c) = m.changes.iter_mut().find(|c| allowed && c.same(seen)) else { return Vec::new() };
            if c.beside() {
                let Some(file) = m.files.iter_mut().find(|x| x.path == seen.path) else { return Vec::new() };
                match choice {
                    Choice::Take => file.accept(),
                    Choice::Leave => file.put_back(),
                }
                m.look_beside();
                f.looking = None;
                f.show_next(f.current);
                return f.changed();
            }
            c.choice = Some(*choice);
            f.show_next(f.current);
        }
        _ => m.changes.iter_mut().filter(|c| c.choice.is_none() && c.stays()).for_each(|c| {
            c.choice = Some(Choice::Leave);
        }),
    }
    f.error = None;
    vec![Effect::Refill]
}

/// A save is done: each file is saved, or changed by someone else meanwhile.
fn synced(f: &mut Flow, a: u64, result: Result<Synced, Refused>) -> Vec<Effect> {
    let Disk::Saving { attempt, by, again } = f.disk else { return Vec::new() };
    if attempt != a {
        return Vec::new();
    }
    f.disk = Disk::Saved;
    let before = f.merge.as_ref().map_or(0, Merge::open);
    let mut again = again;
    match result {
        Ok(s) => again |= land(f, s, by),
        Err(why) => {
            f.disk = Disk::Failed;
            f.refused(why);
        }
    }
    if let Agent::Rereading { name, conflicts, ending } = f.agent.clone() {
        f.agent = Agent::Idle;
        let solved = before.saturating_sub(f.merge.as_ref().map_or(0, Merge::open));
        f.agent_said = Some(report(&name, conflicts, solved, ending));
        f.show_next(f.current);
    }
    if f.phase != Phase::Resolving {
        f.next = None;
        return Vec::new();
    }
    let mut effects = vec![Effect::Refill];
    if again && f.disk != Disk::Failed {
        effects.extend(f.sync(By::Outside));
    } else if let Some(next) = f.next.take() {
        effects.extend(f.carry_on(next));
    }
    effects
}

/// Takes in what a save found. True when something is still to be saved.
fn land(f: &mut Flow, s: Synced, by: By) -> bool {
    let Some(m) = f.merge.as_mut() else { return false };
    let mut failed = Vec::new();
    let mut moved = Vec::new();
    for (file, saved) in m.files.iter_mut().zip(s.files) {
        match saved {
            Saved::Yes(saved) => file.landed(&saved),
            Saved::Changed(text) => {
                *file = file.reconcile(&text, by);
                moved.push(file.path.clone());
            }
            Saved::Gone if file.gone == Gone::No => {
                file.gone = Gone::Asked;
                moved.push(file.path.clone());
            }
            Saved::Gone => {}
            Saved::Failed(why) => failed.push(why),
        }
    }
    let mut changes = s.changes;
    for c in &mut changes {
        if let Some(seen) = m.change(&c.path) {
            c.follow(seen);
        }
    }
    m.changes = changes;
    m.elsewhere = s.elsewhere;
    m.look_beside();
    f.current = f.current.min(m.total().saturating_sub(1));
    if f.looking.as_ref().is_some_and(|path| m.change(path).is_none()) {
        f.looking = None;
    }
    let unsaved = m.files.iter().any(|x| !x.saved());
    if !failed.is_empty() {
        f.disk = Disk::Failed;
        f.error = Some(format!("Couldn't save: {}. Nothing is committed until it is.", failed.join("; ")));
    } else if by == By::Outside && !moved.is_empty() {
        f.error = Some(format!("{} changed outside this window. Look at it again.", moved.join(", ")));
    }
    unsaved
}

/// What the agent's run came to.
fn report(name: &str, asked: usize, solved: usize, ending: Ending) -> String {
    let of = |n: usize| if n == 1 { "1 conflict".to_owned() } else { format!("{n} conflicts") };
    match ending {
        Ending::Completed => {
            format!("{name} finished: it resolved {solved} of {asked}. Review what it wrote, then commit.")
        }
        Ending::Stopped => format!("You stopped {name}. It had resolved {}.", of(solved)),
        Ending::Failed(why) => format!("{name} failed: {why}"),
    }
}

/// Pushes the commit, and only it.
fn push(f: &mut Flow) -> Vec<Effect> {
    let a = f.attempt();
    let remote = f.merge.as_ref().map(|m| m.began.remote.clone());
    let (Some(t), Some(remote), Phase::Committed { commit, pushing, unseen }) =
        (f.target.clone(), remote, &mut f.phase)
    else {
        return Vec::new();
    };
    if pushing.is_some() {
        return Vec::new();
    }
    *pushing = Some(a);
    unseen.clear();
    let commit = commit.clone();
    f.error = None;
    vec![Effect::Push(a, t, remote, commit)]
}

fn close(f: &mut Flow) -> Vec<Effect> {
    match f.phase {
        Phase::Failed(_) => f.phase = Phase::Closed,
        Phase::Over(_) => return over(f, |t| format!("{} is left as it is", t.worktree_name)),
        Phase::Committed { pushing: None, .. } => {
            return over(f, |t| format!("The merge is committed in {}, and not pushed", t.worktree_name));
        }
        _ => {}
    }
    vec![Effect::Close]
}

/// Nothing more to do here: the window closes, and the main window reads the work again.
fn over(f: &mut Flow, said: impl FnOnce(&Target) -> String) -> Vec<Effect> {
    let said = f.target.as_ref().map(said).unwrap_or_default();
    *f = Flow { attempts: f.attempts, ..Flow::default() };
    vec![Effect::Close, Effect::Done(said)]
}
