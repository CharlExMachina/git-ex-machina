use std::process::Command;

use gxm_world::World;

#[test]
fn an_agent_opened_under_another_client_gets_a_distinct_identity() {
    let w = World::new();
    let bin = w.install_tool("codex", "#!/bin/sh\necho \"$CODEX_INTERNAL_ORIGINATOR_OVERRIDE/$CODEX_SESSION_ID/$CODEX_TOOL_CALL_ID/$CODEX_THREAD_ID/$CLAUDE_CODE_ENTRYPOINT/$CLAUDE_CODE_SESSION_ID/$CLAUDECODE\"\n");
    let output = Command::new(env!("CARGO_BIN_EXE_gxm"))
        .env_clear()
        .envs(w.env().child_vars())
        .env_remove(gxm_core::env::ISOLATED_VAR)
        .env("PATH", bin.parent().unwrap())
        .env("SHELL", "/bin/sh")
        .env("CODEX_INTERNAL_ORIGINATOR_OVERRIDE", "outer")
        .env("CODEX_SESSION_ID", "session")
        .env("CODEX_TOOL_CALL_ID", "tool")
        .env("CODEX_THREAD_ID", "thread")
        .env("CLAUDE_CODE_ENTRYPOINT", "other")
        .env("CLAUDE_CODE_SESSION_ID", "outer")
        .env("CLAUDECODE", "1")
        .current_dir(w.code())
        .args(["agents", "login", "codex"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "//////\n");
}
