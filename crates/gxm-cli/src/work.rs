//! `gxm work [PATH]`: the repository's open work as the app's Work view lists it, as text:
//! pull requests that need the viewer's review, the viewer's own, and worktrees with no pull
//! request yet, each section oldest first, with why each is stuck; then every checkout.

use std::io::Write;
use std::path::PathBuf;

use gxm_core::env::Env;
use gxm_core::forge;
use gxm_core::repo::RepoSummary;
use gxm_core::work::rules::{self, age, review_state};
use gxm_core::work::{Entry, Item, Local, Next, Open, Section, Tone, Work};

pub fn work(env: &Env, args: &[String], out: &mut impl Write) -> Result<(), String> {
    let mut env = env.clone();
    if env.forge.github_token.is_none() {
        env.forge.github_token = gxm_core::auth::token(&env).map_err(|e| e.to_string())?;
    }
    let env = &env;
    let path = args.first().map_or_else(|| PathBuf::from("."), PathBuf::from);
    let summary = RepoSummary::read(env, &path).map_err(|e| e.to_string())?;
    let forge = summary.origin.as_ref().and_then(|o| forge::connect(env, o).ok());
    let local = Local::read(env, &summary.path).map_err(|e| e.to_string())?;
    let remote = forge.as_deref().map(|f| (f.provider().name(), Open::read(env, &local, f)));
    let (open, status) = match remote {
        Some((provider, Ok(open))) => {
            let status = open.branches.as_ref().map(drop).map_err(|e| format!("{provider}: {e}"));
            (Some(open), status)
        }
        Some((provider, Err(e))) => (None, Err(format!("{provider}: {e}"))),
        None => (None, Ok(())),
    };
    let text = render(env, &summary.name, &Work::new(local, open));
    out.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    status
}

fn render(env: &Env, name: &str, work: &Work) -> String {
    let mut s = if let Some(open) = &work.open {
        let worktrees = match work.count(Section::Unproposed) {
            _ if open.branches.is_err() => "couldn't check the worktrees' pull requests".to_owned(),
            1 => "1 worktree with no PR yet".to_owned(),
            n => format!("{n} worktrees with no PR yet"),
        };
        format!(
            "{name} · {} to review · {} yours · {worktrees}\n",
            work.count(Section::Review),
            work.count(Section::Yours)
        )
    } else {
        format!("{name} (not connected to the provider: worktrees only)\n")
    };
    for section in Section::ALL {
        let rows: Vec<&Entry> = work.entries.iter().filter(|e| e.section == section).collect();
        if rows.is_empty() {
            continue;
        }
        s.push_str(&format!("\n{}\n", section.title().to_uppercase()));
        for e in rows {
            s.push_str(&entry(env, work, e));
        }
    }
    s.push_str("\nCHECKOUTS\n");
    for w in &work.local.worktrees {
        let pull = work.for_checkout(w);
        let branch = w.branch.clone().unwrap_or_else(|| "detached".to_owned());
        let branch = pull.map_or(branch.clone(), |p| format!("{branch} · #{}", p.summary.number));
        let conflicts = pull.and_then(|p| work.conflict(p.summary.number)).is_some();
        let state = pull.and_then(|p| work.checkout(p)).map_or_else(|| w.state(&work.local.base), |(_, s)| s);
        s.push_str(&format!(
            "  {} {:<20} {:<40} {}  {}\n",
            mark(w.tone(conflicts)),
            if w.main { "main checkout" } else { &w.name },
            branch,
            state,
            env.tilde(&w.path),
        ));
    }
    s
}

fn entry(env: &Env, work: &Work, e: &Entry) -> String {
    let now = env.now();
    let base = &work.local.base;
    let age = age(e.since, now);
    match &e.item {
        Item::Pull(n) => {
            let Some(p) = work.pull(*n) else { return String::new() };
            let viewer = work.open.as_ref().map_or("", |o| o.viewer.login.as_str());
            let conflict = work.conflict(*n);
            let tile = work
                .checkout(p)
                .map_or_else(|| "no worktree".to_owned(), |(w, state)| format!("worktree {} ({state})", w.name));
            let mut meta = vec![];
            if e.section == Section::Review {
                meta.push(p.summary.author.name.clone());
            }
            meta.push(p.summary.branch_label());
            if let Some((a, r)) = work.open.as_ref().and_then(|o| o.stats.get(n)) {
                meta.push(format!("+{a} −{r}"));
            }
            if e.section == Section::Yours {
                meta.push(review_state(p).0);
            }
            meta.push(tile);
            let action = match e.section {
                Section::Review => "Review".to_owned(),
                _ => match rules::next(p) {
                    Next::ResolveConflicts => "Resolve conflicts".to_owned(),
                    Next::Merge => "Merge".to_owned(),
                    Next::Wait(why) => format!("[{why}]"),
                },
            };
            let mut s = format!("  {age:>4}  #{n} {}\n        {} · → {action}\n", p.summary.title, meta.join(" · "));
            for r in rules::stuck(p, viewer, conflict) {
                s.push_str(&format!("        {} {}\n", mark(r.tone()), r.sentence(now)));
            }
            s
        }
        Item::Worktree(path) => {
            let Some(w) = work.local.worktrees.iter().find(|w| &w.path == path) else { return String::new() };
            let title = w.subject.clone().unwrap_or_else(|| w.branch.clone().unwrap_or_default());
            let mut meta = vec![w.branch.clone().unwrap_or_default()];
            if w.unpushed > 0 {
                meta.push(format!("{} unpushed", w.unpushed));
            }
            meta.push(format!("worktree {} ({})", w.name, w.state(base)));
            let next = if e.section == Section::Unproposed { " · → Open PR" } else { "" };
            format!("  {age:>4}  {title}\n        {} · {}{next}\n", meta.join(" · "), env.tilde(&w.path))
        }
    }
}

/// A tone as a character: red ✕, amber !, green ✓, quiet ·.
fn mark(tone: Tone) -> char {
    match tone {
        Tone::Bad => '✕',
        Tone::Warn => '!',
        Tone::Good => '✓',
        Tone::Quiet => '·',
    }
}
