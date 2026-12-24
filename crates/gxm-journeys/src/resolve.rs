//! Resolving a pull request's conflicts with its base: the Work row's Resolve conflicts merges
//! main into the pull request's worktree and opens every conflict in a window of its own. The
//! person aborts once and the worktree is as it was; opens it again, walks the conflicts by
//! keyboard and by the sidebar, settles two by hand, hands the rest to their coding agent and
//! looks over what it wrote. Meanwhile an editor and a tool change the worktree, and the push is
//! refused once: nothing goes in, or away, that the person didn't see.

use gxm_app::keys;
use gxm_core::git;
use gxm_world::World;
use gxm_world::fixtures::agents;

use crate::{Journey, Press};

fn mockup_world(w: &World) {
    gxm_world::fixtures::mockup(w);
}

const ATLAS: &str = "atlas-web";
const BRANCH: &str = "perf/avatar-loading";

/// #118's worktree.
fn worktree(w: &World) -> std::path::PathBuf {
    gxm_world::fixtures::worktrees_dir(w).join("avatar-loading")
}

/// The worktree has no merge under way, nothing uncommitted, and HEAD where GitHub has the
/// branch.
fn untouched(w: &World) -> Result<(), String> {
    let wt = worktree(w);
    let status = w.git(&wt, &["status", "--porcelain"]);
    if !status.trim().is_empty() {
        return Err(format!("the worktree has changes:\n{status}"));
    }
    if git::run(w.env(), &wt, &["rev-parse", "--quiet", "--verify", "MERGE_HEAD"]).is_ok() {
        return Err("a merge is still under way".to_owned());
    }
    let head = w.git(&wt, &["rev-parse", "HEAD"]);
    let pushed = w.remote_head("github.com", "studio", ATLAS, BRANCH);
    if head.trim() == pushed.trim() { Ok(()) } else { Err(format!("HEAD is {head}, GitHub has {pushed}")) }
}

/// A file in the worktree, as it is now.
fn read(w: &World, file: &str) -> Result<String, String> {
    std::fs::read_to_string(worktree(w).join(file)).map_err(|e| format!("{file}: {e}"))
}

/// An editor open on cache.rs saves its own idea of the conflict the person has resolved, and a
/// change near the end of the file, far from it.
fn editor_saves(w: &World) {
    let at = worktree(w).join("src/avatars/cache.rs");
    let mut saved = std::fs::read_to_string(&at).unwrap_or_else(|e| panic!("cache.rs: {e}"));
    for (was, now) in [("cache.evict_on_release(); // 2", "cache.evict_now(); // 2"), (LAST_LINE, "// scratch\n")] {
        assert!(saved.contains(was), "cache.rs doesn't have {was:?}");
        saved = saved.replace(was, now);
    }
    std::fs::write(&at, saved).unwrap_or_else(|e| panic!("cache.rs: {e}"));
}

/// The last line of cache.rs.
const LAST_LINE: &str = "    // avatar cache 60\n";

const NOTES: &str = "docs/merge-notes.md";

/// A tool writes a file of its own beside the merge, and stages it.
fn tool_stages(w: &World) {
    let at = worktree(w).join(NOTES);
    std::fs::create_dir_all(at.with_file_name("")).unwrap_or_else(|e| panic!("docs: {e}"));
    std::fs::write(&at, "# Merge notes\n\nLeft here by a tool.\n").unwrap_or_else(|e| panic!("{NOTES}: {e}"));
    w.git(&worktree(w), &["add", NOTES]);
}

/// The project's own check before a push.
fn pre_push(w: &World, script: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    let common = w.git(&worktree(w), &["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    let hook = std::path::Path::new(common.trim()).join("hooks/pre-push");
    std::fs::create_dir_all(hook.with_file_name("")).unwrap_or_else(|e| panic!("hooks: {e}"));
    std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap_or_else(|e| panic!("pre-push: {e}"));
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap_or_else(|e| panic!("pre-push: {e}"));
}

pub fn resolve_conflicts() -> Journey {
    let pull = keys::work_pull(ATLAS, 118);
    let action = keys::work_action(ATLAS, 118);
    Journey::new(
        "resolve_conflicts",
        "Someone whose pull request conflicts with main opens every conflict in one window: they abort once and find the worktree untouched, then walk the conflicts, settle two themselves, ask their coding agent to solve the rest, look over what it wrote and what else changed meanwhile, and commit the merge and push it, again when the push is refused.",
        mockup_world,
    )
    .wait_for(pull.clone(), "Load avatars in parallel")
    .see_in(action.clone(), "Resolve conflicts")
    // The toolbar is for this repository. The sidebar is for the whole app.
    .see_in(keys::SETTINGS, "Repository settings")
    .see_in(keys::APP_SETTINGS, "App settings")
    // Resolve conflicts merges main into the worktree and opens every conflict at once.
    .tap(action.clone())
    .wait_for(keys::RESOLVE_FILES, "src/theme/motion.rs")
    .see_in(keys::RESOLVE_TITLE, "Resolve conflicts · #118 Load avatars in parallel")
    .see_in(keys::RESOLVE_SUBTITLE, "Merging main into perf/avatar-loading · worktree avatar-loading")
    .see_in(keys::RESOLVE_PROGRESS, "0 of 4 resolved")
    // The sidebar: each file with what's left in it, each conflict at its line and in its
    // function, where there is one.
    .see_in(keys::resolve_file("src/avatars/cache.rs"), "1 left")
    .see_in(keys::resolve_conflict(0), ":49")
    .see_in(keys::resolve_conflict(0), "fn load_missing")
    .see_in(keys::resolve_conflict(1), ":40")
    .see_in(keys::resolve_conflict(1), "fn collapse")
    .see_in(keys::resolve_conflict(2), ":5")
    .see_in(keys::resolve_conflict(3), ":10")
    .see_in(keys::resolve_conflict(3), "mod springs")
    .see_in(keys::RESOLVE_FILES, "⌥↓ next conflict · ⌥↑ previous")
    // The first conflict: both sides, and why main changed it.
    .see_in(keys::RESOLVE_NAV, "Conflict 1 of 4")
    .see_in(keys::RESOLVE_PLACE, "src/avatars/cache.rs:49")
    .see_in(keys::RESOLVE_YOURS, "Yours · perf/avatar-loading")
    .see_in(keys::RESOLVE_YOURS, "let loaded = pool.load_all(missing); // 49")
    .see_in(keys::RESOLVE_THEIRS, "main · #129 Fix avatar cache eviction · Lea Brandt")
    .see_in(keys::RESOLVE_THEIRS, "cache.evict_on_release(); // 1")
    .see_in(keys::RESOLVE_WHY, "Why main changed this: #129 Fix avatar cache eviction. Released as v0.4.0. Merged Nov 9.")
    .see_in(keys::RESOLVE_LEFT, "4 conflicts left")
    .see_in(keys::RESOLVE_MINIMAP, "4 conflicts")
    .mark("conflicts")
    // Abort puts the worktree back exactly as it was.
    .see_in(keys::RESOLVE_FOOTER, "puts the worktree back exactly as it was")
    .tap(keys::ABORT_MERGE)
    .wait_for(keys::TOASTS, "Merge aborted")
    .gone(keys::RESOLVE_WINDOW)
    .world_check("the worktree is exactly as it was before the merge", untouched)
    .see_in(keys::work_tile(&pull), "avatar-loading")
    .mark("aborted")
    // Again, for real this time.
    .tap(action)
    .wait_for(keys::RESOLVE_FILES, "src/theme/motion.rs")
    // ⌥↓ and ⌥↑ step through every conflict, across files; the sidebar jumps.
    .press(Press::alt("Down"))
    .see_in(keys::RESOLVE_NAV, "Conflict 2 of 4")
    .see_in(keys::RESOLVE_PLACE, "src/sidebar.rs:40")
    .press(Press::alt("Down"))
    .see_in(keys::RESOLVE_PLACE, "src/theme/brass.json:5")
    .press(Press::alt("Up"))
    .see_in(keys::RESOLVE_NAV, "Conflict 2 of 4")
    .tap(keys::resolve_conflict(3))
    .see_in(keys::RESOLVE_NAV, "Conflict 4 of 4")
    .see_in(keys::RESOLVE_PLACE, "src/theme/motion.rs:10")
    .see_in(keys::RESOLVE_WHY, "Why main changed this: Spring the sidebar collapse")
    .see_in(keys::RESOLVE_WHY, "no pull request")
    .mark("jumped")
    // Main's eviction fix wins the first conflict.
    .tap(keys::resolve_conflict(0))
    .tap(keys::USE_MAIN)
    .see_in(keys::RESOLVE_PROGRESS, "1 of 4 resolved")
    .see_in(keys::resolve_file("src/avatars/cache.rs"), "done")
    .see_in(keys::RESOLVE_RESULT, "cache.evict_on_release(); // 2")
    .world_check("cache.rs takes main's lines, with no conflict markers left", |w| {
        let text = read(w, "src/avatars/cache.rs")?;
        if text.contains("<<<<<<<") || text.contains("pool.load_all") || !text.contains("evict_on_release(); // 2") {
            return Err(format!("cache.rs holds:\n{text}"));
        }
        Ok(())
    })
    // Their editor, open on the same file, saves its own version of it.
    .outside("their editor saves cache.rs its own way", editor_saves)
    // The motion one, written by hand.
    .tap(keys::resolve_conflict(3))
    .tap(keys::RESOLVE_RESULT)
    .press(Press::cmd("a"))
    .type_text("pub const AVATAR_FADE: Spring = SMOOTH;")
    .see_in(keys::RESOLVE_EDITED, "edited")
    .tap(keys::MARK_RESOLVED)
    .see_in(keys::RESOLVE_PROGRESS, "2 of 4 resolved")
    .see_in(keys::RESOLVE_NAV, "Conflict 2 of 4")
    .world_check("motion.rs holds what was written by hand", |w| {
        let text = read(w, "src/theme/motion.rs")?;
        if text.contains("<<<<<<<") || !text.contains("\npub const AVATAR_FADE: Spring = SMOOTH;\n// motion 12") {
            return Err(format!("motion.rs holds:\n{text}"));
        }
        Ok(())
    })
    .see_in(keys::RESOLVE_LEFT, "2 conflicts left")
    .mark("resolving")
    // The editor's version wasn't overwritten, and isn't taken for theirs either: both are here.
    .see_in(keys::RESOLVE_ERROR, "src/avatars/cache.rs changed outside this window. Look at it again.")
    .see_in(keys::resolve_file("src/avatars/cache.rs"), "to look at")
    .tap(keys::resolve_conflict(0))
    .see_in(keys::RESOLVE_RESULT, "cache.evict_now(); // 2")
    .see_in(keys::RESOLVE_NOTICE, "This changed outside this window after you had resolved it. You had:")
    .see_in(keys::RESOLVE_NOTICE, "cache.evict_on_release(); // 2")
    .mark("changed-outside")
    .tap(keys::RESOLVE_USE_MINE)
    .gone(keys::RESOLVE_NOTICE)
    .see_in(keys::resolve_file("src/avatars/cache.rs"), "done")
    // It changed the end of the file too, where no conflict shows it.
    .see_in(keys::resolve_changed("src/avatars/cache.rs"), "to look at")
    .tap(keys::resolve_changed("src/avatars/cache.rs"))
    .see_in(keys::RESOLVE_CHANGE, "This file also changed outside its conflicts, and not by git.")
    .see_in(keys::RESOLVE_CHANGE, "// scratch")
    .mark("beside-the-conflicts")
    .see_in(keys::RESOLVE_LEAVE, "Put it back")
    .tap(keys::RESOLVE_LEAVE)
    .gone(keys::RESOLVE_CHANGE)
    .world_check("cache.rs is main's again, to its last line", |w| {
        let text = read(w, "src/avatars/cache.rs")?;
        if text.contains("evict_now") || !text.contains("evict_on_release(); // 2") || !text.ends_with(LAST_LINE) {
            return Err(format!("cache.rs holds:\n{text}"));
        }
        Ok(())
    })
    // No agent on this computer yet: the button says where to add one.
    .see_in(keys::ASK_AGENT, "No agent harness yet. Add Claude Code or Codex in App settings › Agents.")
    .tap(keys::ASK_AGENT)
    .gone(keys::AGENT_STATUS)
    // Claude Code, installed and signed in from a terminal, is found without asking.
    .outside("installs Claude Code and signs in, in a terminal", agents::claude_resolver)
    .wait_for(keys::ASK_AGENT, "Ask Claude Code to solve 2 conflicts")
    // A moment to read it; the video's replay, which installs Claude Code by the clock, gets
    // the same moment to find it.
    .wait(1.5)
    .tap(keys::ASK_AGENT)
    // It may edit the files. A command, it has to ask about, and the person sees which.
    .wait_for(keys::AGENT_STATUS, "Claude Code needs your answer")
    .see_in(keys::AGENT_STATUS, "Auto-accept edits")
    .see_in("agent-request", "Claude Code wants to run a command")
    .see_in("agent-request", "cargo check")
    .see_in("agent-request", "avatar-loading")
    .see_in(keys::ABORT_MERGE, "Abort merge")
    .mark("agent-asks")
    .tap("agent-allow")
    .wait_for(keys::AGENT_STATUS, "Claude Code is resolving 2 conflicts")
    .wait_for(keys::AGENT_STATUS, "cargo check")
    .see_in(keys::AGENT_STATUS, "started")
    .see_in(keys::AGENT_STOP, "Stop")
    .gone("agent-request")
    .mark("agent-working")
    .outside("Claude Code's check finishes", agents::finish_check)
    .wait_for(keys::AGENT_STATUS, "Claude Code finished")
    .see_in(keys::AGENT_STATUS, "I kept both sides in 2 files")
    .see_in(keys::RESOLVE_PROGRESS, "4 of 4 resolved")
    // What it wrote, for review: nothing is committed until each has been looked at.
    .see_in(keys::RESOLVE_LEFT, "No conflicts left · 2 to look at")
    .tap(keys::resolve_conflict(1))
    .see_in(keys::resolve_conflict(1), "agent")
    .see_in(keys::RESOLVE_RESULT, "avatars.prefetch(self.visible_rows()); // 44")
    .see_in(keys::RESOLVE_RESULT, "width.animate_to(target).motion(motion::SMOOTH); // 1")
    .see_in(keys::RESOLVE_LEFT, "1 to look at")
    .mark("agent-done")
    .tap(keys::RESOLVE_LOOK)
    .see_in(keys::RESOLVE_PLACE, "src/theme/brass.json:5")
    .see_in(keys::RESOLVE_LEFT, "No conflicts left")
    .gone(keys::RESOLVE_LOOK)
    // A tool has staged a file of its own: it isn't committed along with the merge.
    .outside("a tool stages a file of its own in the worktree", tool_stages)
    .tap(keys::COMMIT_MERGE)
    .wait_for(keys::RESOLVE_ERROR, "docs/merge-notes.md (new) changed since you looked.")
    .see_in(keys::resolve_changed(NOTES), "to look at")
    .world_check("nothing is committed", |w| {
        let (head, pushed) = (w.git(&worktree(w), &["rev-parse", "HEAD"]), w.remote_head("github.com", "studio", ATLAS, BRANCH));
        if head.trim() == pushed.trim() { Ok(()) } else { Err(format!("HEAD is {head}, GitHub has {pushed}")) }
    })
    .tap(keys::RESOLVE_LOOK)
    .see_in(keys::RESOLVE_CHANGE, "Changed since the merge began, and not by git.")
    .see_in(keys::RESOLVE_CHANGE, "Left here by a tool.")
    .mark("not-the-merges")
    .tap(keys::RESOLVE_LEAVE)
    .see_in(keys::resolve_changed(NOTES), "stays out")
    // Commit merge & push: the project's own check refuses the push. The merge is here, and
    // says so.
    .outside("the project's check before a push starts to fail", |w| {
        pre_push(w, "echo '1 test failed: sidebar::springs' >&2; exit 1");
    })
    .tap(keys::COMMIT_MERGE)
    .wait_for(keys::RESOLVE_ERROR, "The merge is committed here as")
    .see_in(keys::RESOLVE_ERROR, "1 test failed: sidebar::springs")
    .see_in(keys::RESOLVE_FOOTER, "leaves the merge committed here, and not pushed")
    .mark("push-refused")
    // Tried again, it goes to GitHub, and the window closes.
    .outside("the check passes again", |w| pre_push(w, "exit 0"))
    .see_in(keys::COMMIT_MERGE, "Push again")
    .tap(keys::COMMIT_MERGE)
    .wait_for(keys::TOASTS, "Merged main into perf/avatar-loading and pushed it")
    .gone(keys::RESOLVE_WINDOW)
    .world_check("GitHub's perf/avatar-loading is a merge of main, with no conflict markers", |w| {
        let head = w.remote_head("github.com", "studio", ATLAS, BRANCH);
        let remote = w.remote("github.com", "studio", ATLAS);
        let parents = w.git(&remote, &["rev-list", "--parents", "-n", "1", head.trim()]);
        let main = w.remote_head("github.com", "studio", ATLAS, "main");
        if parents.split_whitespace().nth(2) != Some(main.trim()) {
            return Err(format!("{BRANCH} is {parents}, not a merge of main ({main})"));
        }
        if git::run(w.env(), &remote, &["cat-file", "-e", &format!("{}:{NOTES}", head.trim())]).is_ok() {
            return Err(format!("{NOTES} was pushed along with it"));
        }
        read(w, NOTES).map_err(|e| format!("the tool's file is gone: {e}"))?;
        // git grep finds nothing: it says so by failing.
        match git::run(w.env(), &remote, &["grep", "-n", "-e", "^<<<<<<<", "-e", "^>>>>>>>", head.trim(), "--", "."]) {
            Ok(marked) => Err(format!("conflict markers pushed:\n{marked}")),
            Err(_) => Ok(()),
        }
    })
    // Back on Work, #118 no longer conflicts, and the tool's file is still there to deal with.
    .wait_for(keys::work_tile(&pull), "±1 file uncommitted")
    .not_see("Resolve conflicts")
    .mark("pushed")
}
