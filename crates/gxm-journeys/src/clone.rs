//! Finding and cloning a repository on a signed-in GitHub account.

use gxm_app::keys;
use gxm_world::World;

use crate::{Journey, Press};

pub(super) fn remote_site(w: &World) {
    use gxm_world::days;
    use gxm_world::fixtures::{KENJI, LEA};

    let site = w.repo("github.com", "studio", "site");
    site.commit(KENJI, w.ago(days(20)), "Scaffold the site", &["index.html"]);
    site.commit(LEA, w.ago(days(12)), "Add the pricing page", &["pricing.html"]);
    site.commit(KENJI, w.ago(days(1)), "Publish the landing page", &["index.html"]);
    site.push("main");
    // Only GitHub has it: the working copy that built it goes.
    std::fs::remove_dir_all(site.path()).unwrap_or_else(|e| panic!("remove site's working copy: {e}"));
}

/// The signed-in account offers projects from more than one page, including two with the
/// same name. A pasted URL and a selection are independent drafts.
pub(super) fn clone_from_github() -> Journey {
    Journey::new(
        "clone_from_github",
        "Find an organization repository by name and clone it without pasting its URL.",
        |w| {
            remote_site(w);
            // Keep a real checkout running until the journey has tested the busy controls,
            // even when a video replay runs more slowly than its input script.
            let hook = w.install_tool(
                "post-checkout",
                r#"#!/bin/sh
i=0
while [ -d "$HOME" ] && [ ! -f "$HOME/checkout-ready" ] && [ "$i" -lt 1200 ]; do
    i=$((i+1))
    sleep 0.05
done
"#,
            );
            w.git(&w.code(), &["config", "--global", "core.hooksPath", &hook.with_file_name("").display().to_string()]);
            w.hub().repositories(&[
                ("ana-ruiz/field-notes", false),
                ("studio/lantern", false),
                ("ana-ruiz/site", false),
                ("studio/site", true),
            ]);
        },
    )
    .tap(keys::EMPTY_CLONE)
    .see_in(keys::CLONE_WINDOW, "ana-ruiz")
    .gone(keys::CLONE_URL)
    .tap(keys::CLONE_REPOS)
    .see("ana-ruiz/field-notes")
    .see("studio/lantern")
    .see("Private")
    .mark("repositories")
    .press(Press::ESCAPE)
    .gone("search")
    .see_in(keys::CLONE_WINDOW, "ana-ruiz")
    .tap(keys::CLONE_REPOS)
    .type_text("/site")
    .not_see("studio/lantern")
    .see("ana-ruiz/site")
    .see("studio/site")
    .tap_text("studio/site")
    // Signed in is enough to clone: HTTPS, unless SSH is asked for.
    .see_in(keys::CLONE_PLAN, "https://github.com/studio/site.git")
    .see_in(keys::CLONE_PLAN, "~/code/site")
    .see_in(keys::CLONE_HTTPS, "HTTPS")
    .tap(keys::CLONE_SSH)
    .see_in(keys::CLONE_PLAN, "git@github.com:studio/site.git")
    .mark("over-ssh")
    // A pasted address says which it is, and can be switched too.
    .tap(keys::CLONE_MANUAL)
    .gone(keys::CLONE_SSH)
    .type_text("https://gitlab.com/design-team/field-notes-from-the-northern-atlantic-expedition")
    .see_in(keys::CLONE_PLAN, "https://gitlab.com/design-team/field-notes-from-the-northern-atlantic-expedition.git")
    .tap(keys::CLONE_SSH)
    .see_in(keys::CLONE_PLAN, "git@gitlab.com:design-team/field-notes-from-the-northern-atlantic-expedition.git")
    .mark("manual")
    // Another address is another choice.
    .tap(keys::CLONE_URL)
    .press(Press::cmd("a"))
    .type_text("studio/lantern")
    .see_in(keys::CLONE_PLAN, "https://github.com/studio/lantern.git")
    // An SSH address stays as it's written. A host only this computer's SSH config knows has
    // no HTTPS address to switch to.
    .press(Press::cmd("a"))
    .type_text("git@github.com:studio/lantern.git")
    .see_in(keys::CLONE_PLAN, "git@github.com:studio/lantern.git")
    .see_in(keys::CLONE_SSH, "SSH")
    .press(Press::cmd("a"))
    .type_text("git@github.com-work:studio/lantern.git")
    .see_in(keys::CLONE_PLAN, "git@github.com-work:studio/lantern.git")
    .gone(keys::CLONE_HTTPS)
    // The repository picked keeps its own choice.
    .tap(keys::CLONE_GITHUB)
    .see_in(keys::CLONE_PLAN, "git@github.com:studio/site.git")
    .tap(keys::CLONE_HTTPS)
    .see_in(keys::CLONE_PLAN, "https://github.com/studio/site.git")
    .mark("selected")
    .tap(keys::CLONE_CONFIRM)
    .wait_for(keys::CLONE_CONFIRM, "Cloning…")
    .tap(keys::CLONE_CANCEL)
    .press(Press::ESCAPE)
    .tap(keys::CLONE_CONFIRM)
    .see_in(keys::CLONE_CONFIRM, "Cloning…")
    .gone(keys::CLONE_HTTPS)
    .wait_for(keys::CLONE_PROGRESS, "100%")
    .mark("cloning")
    .outside("the checkout finishes", |w| {
        std::fs::write(w.env().home.join("checkout-ready"), "").unwrap_or_else(|e| panic!("finish checkout: {e}"));
    })
    .wait_for(keys::repo("site"), "main · studio")
    .gone(keys::CLONE_WINDOW)
    .world_check("site is saved with the selected origin", |w| {
        let ws = gxm_core::workspace::Workspace::load(w.env()).map_err(|e| e.to_string())?;
        let path = w.code().join("site");
        let url = w.git(&path, &["config", "--get", "remote.origin.url"]);
        if ws.repos.iter().any(|r| r.path == path) && url.trim() == "https://github.com/studio/site.git" {
            Ok(())
        } else {
            Err(format!("workspace {:?}, origin {url:?}", ws.repos))
        }
    })
    .mark("cloned")
    // A failed listing is recoverable, and never strands someone with a URL.
    .outside("GitHub is temporarily unavailable", |w| {
        w.hub().script("CloneRepositories", Some(r#"{"errors":[{"message":"GitHub is temporarily unavailable"}]}"#));
    })
    .tap(keys::ADD_REPO)
    .tap(keys::ADD_MENU_CLONE)
    .wait_for(keys::CLONE_WINDOW, "GitHub is temporarily unavailable")
    .tap(keys::CLONE_MANUAL)
    .type_text("studio/lantern")
    .see_in(keys::CLONE_PLAN, "~/code/lantern")
    .tap(keys::CLONE_GITHUB)
    .outside("GitHub answers again", |w| w.hub().script("CloneRepositories", None))
    .tap(keys::CLONE_RETRY)
    .tap(keys::CLONE_REPOS)
    .type_text("field-notes")
    .press(Press::ENTER)
    .see_in(keys::CLONE_PLAN, "~/code/field-notes")
    .tap(keys::CLONE_MANUAL)
    .see_in(keys::CLONE_URL, "studio/lantern")
    .tap(keys::CLONE_CANCEL)
    .gone(keys::CLONE_WINDOW)
}
