//! Someone who only downloaded the desktop app also has the same terminal interface.

use std::process::Command;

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
