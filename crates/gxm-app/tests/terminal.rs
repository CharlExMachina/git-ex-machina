//! Someone who only downloaded the desktop app also has the same terminal interface.

use std::process::Command;

use gxm_core::ops::{self, Op};
use gxm_world::World;
use gxm_world::fixtures::agents::{self, Agent};

#[test]
fn the_desktop_binary_can_drive_either_agent_without_a_display() -> Result<(), Box<dyn std::error::Error>> {
    let w = World::new();
    agents::claude(&w, true, Agent::Works);
    agents::codex(&w, true);
    let folder = w.code().join("test site");
    std::fs::create_dir_all(&folder)?;
    for (id, name) in [("codex", "Codex"), ("claude-code", "Claude")] {
        let file = folder.join("README.md");
        std::fs::write(&file, "# Site\n")?;
        let reply = Command::new(env!("CARGO_BIN_EXE_git-ex-machina"))
            .args(["--cli", "agents", "run", "--agent", id, "--in", "test site", "Resolve the conflicts"])
            .envs(w.env().child_vars())
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .current_dir(w.code())
            .output()?;
        assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
        assert!(String::from_utf8(reply.stdout)?.contains("✓ done"));
        assert_eq!(std::fs::read_to_string(file)?, format!("# Site\nResolved by {name}.\n"));
    }
    Ok(())
}

/// The window runs git with the desktop binary as its credential helper, so what it answers is
/// what cloning, fetching, pulling and pushing sign in with.
#[test]
fn the_desktop_binary_signs_git_in_to_github() -> Result<(), Box<dyn std::error::Error>> {
    use gxm_world::fixtures::{ANA, KENJI};
    let w = World::new();
    let kenji = w.repo("github.com", "studio", "site");
    kenji.commit(KENJI, w.ago(gxm_world::days(3)), "Scaffold the site", &["index.html"]);
    kenji.push("main");
    let kenjis = w.root().join("kenji");
    std::fs::rename(kenji.path(), &kenjis)?;
    let kenji = w.open(&kenjis);
    w.github_over_http();

    let app = env!("CARGO_BIN_EXE_git-ex-machina");
    let cloned = Command::new(app)
        .args(["--cli", "clone", "studio/site"])
        .envs(w.env().child_vars())
        .current_dir(w.code())
        .output()?;
    assert!(cloned.status.success(), "{}", String::from_utf8_lossy(&cloned.stderr));

    let mut env =
        w.env().clone().with_git_credential_helper([app, "--cli", "auth", "git-credential"].map(Into::into).to_vec());
    env.forge.github_token = gxm_core::auth::token(&env)?;
    let site = w.open(&w.code().join("site"));
    let theirs = kenji.commit(KENJI, w.ago(gxm_world::days(2)), "Add the pricing page", &["pricing.html"]);
    kenji.push("main");
    ops::run(&env, site.path(), &Op::Fetch)?;
    assert_eq!(site.git(&["rev-parse", "origin/main"]).trim(), theirs);
    ops::run(&env, site.path(), &Op::Pull)?;
    assert_eq!(site.head(), theirs);
    let ours = site.commit(ANA, w.ago(gxm_world::days(1)), "Publish the landing page", &["index.html"]);
    ops::run(&env, site.path(), &Op::Push)?;
    assert_eq!(w.remote_head("github.com", "studio", "site", "main"), ours);
    Ok(())
}
