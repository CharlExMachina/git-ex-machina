//! The harness drivers against the world's `claude` and `codex`, which speak the real wire
//! formats: finding them, reading who's signed in, running a prompt to the end, and stopping one.

use std::time::Duration;

use gxm_core::harness::{self, Auth, Ending, Event, Harness, RuntimeMode, Session, Start};
use gxm_world::World;
use gxm_world::fixtures::agents::{self, AGENT_EMAIL, Agent};

/// Every event until the session ends.
fn drain(s: &Session) -> Vec<Event> {
    let mut out = Vec::new();
    while let Some(e) = s.next_event(Duration::from_secs(10)) {
        let end = matches!(e, Event::Ended(_));
        out.push(e);
        if end {
            break;
        }
    }
    out
}

fn start(w: &World, h: Harness) -> Session {
    let dir = w.code().join("site");
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("make site: {e}"));
    std::fs::write(dir.join("README.md"), "# site\n").unwrap_or_else(|e| panic!("write README: {e}"));
    let start = Start {
        dir,
        prompt: "Resolve the conflicts".to_owned(),
        mode: RuntimeMode::ApprovalRequired,
        ..Start::default()
    };
    harness::start(w.env(), h, &start, Box::new(|| {})).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn harnesses_are_found_asked_who_is_signed_in_and_chosen() {
    let w = World::new();
    let none = harness::available(w.env());
    assert!(none.iter().all(|s| !s.installed()), "{none:?}");
    assert_eq!(
        none[0].problem.as_deref(),
        Some(
            "Claude Code (`claude`) was not found on PATH. Install it with `npm install -g @anthropic-ai/claude-code`, then sign in with `claude auth login`."
        )
    );
    assert_eq!(harness::preferred(w.env()), None);

    agents::claude(&w, false, Agent::Works);
    agents::codex(&w, false);
    let out = harness::available(w.env());
    assert_eq!((out[0].version.as_deref(), &out[0].auth), (Some(agents::CLAUDE_VERSION), &Auth::SignedOut));
    assert_eq!(
        out[0].problem.as_deref(),
        Some("Claude Code is not authenticated. Run `claude auth login` and try again.")
    );
    assert_eq!((out[1].version.as_deref(), &out[1].auth), (Some(agents::CODEX_VERSION), &Auth::SignedOut));
    assert_eq!(out[1].problem.as_deref(), Some("Codex CLI is not authenticated. Run `codex login` and try again."));
    assert_eq!(harness::preferred(w.env()), None, "nothing signed in is usable");

    agents::claude(&w, true, Agent::Works);
    agents::codex(&w, true);
    let both = harness::available(w.env());
    assert!(both.iter().all(harness::HarnessStatus::usable), "{both:?}");
    assert_eq!(both[0].auth, Auth::SignedIn(Some(AGENT_EMAIL.to_owned())));
    assert_eq!(harness::preferred(w.env()), Some(Harness::ClaudeCode), "the first usable, until one is chosen");
    harness::prefer(w.env(), Harness::Codex).unwrap();
    assert_eq!(harness::preferred(w.env()), Some(Harness::Codex));
}

#[test]
fn a_prompt_runs_to_the_end_in_its_folder_with_either_harness() {
    let w = World::new();
    agents::claude(&w, true, Agent::Works);
    agents::codex(&w, true);

    let claude = drain(&start(&w, Harness::ClaudeCode));
    let lines: Vec<String> = claude.iter().filter_map(Event::transcript_line).collect();
    assert_eq!(
        lines,
        [
            "● started session 7d295979-f2e5-43cb-a9ee-b05f140f3ed8",
            "I'll look at the README first.",
            "→ Read: README.md",
            "✎ edited README.md",
            "Done: README.md says how the conflict was resolved.",
            "✓ done",
        ]
    );
    let readme = std::fs::read_to_string(w.code().join("site/README.md")).unwrap();
    assert_eq!(readme, "# site\nResolved by Claude.\n", "it worked in the folder it was given");

    let codex = drain(&start(&w, Harness::Codex));
    assert!(codex.iter().any(|e| matches!(e, Event::Delta { text, .. } if text == "Resolved")));
    let lines: Vec<String> = codex.iter().filter_map(Event::transcript_line).collect();
    assert_eq!(
        lines,
        [
            "● started session 01a0d5eb-f0c0-7481-a417-5e8871805cbc",
            "→ command: git status",
            "✎ edited README.md",
            "Resolved: README.md says so.",
            "✓ done",
        ]
    );
}

#[test]
fn a_session_the_person_stops_ends_stopped() {
    let w = World::new();
    agents::claude(&w, true, Agent::Lingers);
    let s = start(&w, Harness::ClaudeCode);
    assert!(matches!(s.next_event(Duration::from_secs(10)), Some(Event::Started { .. })));
    assert_eq!(s.next_event(Duration::from_secs(10)), Some(Event::Text("Looking at the conflicts…".to_owned())));
    assert_eq!(s.try_event(), None, "still working");
    s.stop();
    assert_eq!(drain(&s), [Event::Ended(Ending::Stopped)]);
}

#[test]
fn stopping_an_agent_also_stops_its_tools_before_reporting_stopped() {
    let w = World::new();
    w.install_tool("claude", r#"#!/bin/sh
case "$1" in
    --version) echo '2.1.353 (Claude Code)'; exit 0 ;;
    auth) echo '{"loggedIn":true}'; exit 0 ;;
esac
while IFS= read -r line; do
    case "$line" in
        *'"subtype":"initialize"'*)
            id=${line#*\"request_id\":\"}; id=${id%%\"*}
            printf '%s%s%s\n' '{"type":"control_response","response":{"subtype":"success","request_id":"' "$id" '","response":{}}}' ;;
        *'"type":"user"'*)
            (trap '' TERM; /bin/sleep 0.6; echo "late edit" > unwanted) &
            echo '{"type":"system","subtype":"init","session_id":"tool-group","permissionMode":"default"}' ;;
        *'"subtype":"interrupt"'*)
            echo '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"tool-group"}'
            exit 0 ;;
    esac
done
"#);
    let s = start(&w, Harness::ClaudeCode);
    assert!(matches!(s.next_event(Duration::from_secs(5)), Some(Event::Started { .. })));
    s.stop();
    let events = drain(&s);
    assert_eq!(events.last(), Some(&Event::Ended(Ending::Stopped)), "{events:?}");
    std::thread::sleep(Duration::from_millis(750));
    assert!(!w.code().join("site/unwanted").exists(), "a tool edited the worktree after Stop");
}

#[test]
fn closing_a_session_stops_its_separate_tool_groups_and_leaves_other_sessions_alone() {
    use std::os::unix::process::CommandExt as _;

    if std::env::var_os("GXM_IN_TOOL_FIXTURE").is_some() {
        // Claude Code starts a shell in a new process group. The shell can in turn run a tool.
        std::process::Command::new("/bin/sh")
            .args(["-c", "echo ready > running; /bin/sleep 1.5; echo done > finished"])
            .process_group(0)
            .status()
            .unwrap_or_else(|e| panic!("launch nested tool: {e}"));
        return;
    }

    // `then`: what the agent does by itself once its tool is running.
    let launch = |then: &str| {
        let w = World::new();
        let this = std::env::current_exe().unwrap_or_else(|e| panic!("test executable: {e}"));
        std::os::unix::fs::symlink(this, w.env().home.join("tool")).unwrap_or_else(|e| panic!("link tool: {e}"));
        let script = r#"#!/bin/sh
while IFS= read -r line; do
    case "$line" in
        *'"subtype":"initialize"'*)
            id=${line#*\"request_id\":\"}; id=${id%%\"*}
            printf '%s%s%s\n' '{"type":"control_response","response":{"subtype":"success","request_id":"' "$id" '","response":{}}}' ;;
        *'"type":"user"'*)
            GXM_IN_TOOL_FIXTURE=1 "$HOME/tool" closing_a_session_stops_its_separate_tool_groups > /dev/null &
            while [ ! -f running ]; do /bin/sleep 0.01; done
            echo '{"type":"system","subtype":"init","session_id":"separate","permissionMode":"default"}'
            THEN ;;
        *'"subtype":"interrupt"'*)
            # Exit before reporting the interruption. Our tools will have a new parent.
            exit 0 ;;
    esac
done
"#;
        w.install_tool("claude", &script.replace("THEN", then));
        let s = start(&w, Harness::ClaudeCode);
        assert!(matches!(s.next_event(Duration::from_secs(5)), Some(Event::Started { .. })));
        (w, s)
    };
    let (other, _active) = launch(":");
    let (first, dropped) = launch(":");
    drop(dropped);
    let (second, stopped) = launch(":");
    stopped.stop();
    assert_eq!(drain(&stopped).last(), Some(&Event::Ended(Ending::Stopped)));
    let (third, crashed) = launch("/bin/sleep 0.4; kill -9 $$");
    assert!(matches!(drain(&crashed).last(), Some(Event::Ended(Ending::Failed(_)))));
    std::thread::sleep(Duration::from_secs(2));
    assert!(other.code().join("site/finished").exists(), "another session was affected");
    assert!(!first.code().join("site/finished").exists(), "a tool outlived the window");
    assert!(!second.code().join("site/finished").exists(), "a tool outlived Stop");
    assert!(!third.code().join("site/finished").exists(), "a tool outlived the agent that started it");
}

#[test]
fn stop_during_an_unresponsive_handshake_is_bounded_even_when_the_pipe_fills() {
    let w = World::new();
    w.install_tool("claude", "#!/bin/sh\ntrap '' TERM\n/bin/sleep 30\n");
    let request = Start { dir: w.env().home.clone(), prompt: "x".repeat(256 * 1024), ..Start::default() };
    let session = harness::start(w.env(), Harness::ClaudeCode, &request, Box::new(|| {})).unwrap();
    session.stop();
    assert_eq!(session.next_event(Duration::from_secs(5)), Some(Event::Ended(Ending::Stopped)));
    assert_eq!(session.next_event(Duration::from_secs(1)), None);
}

#[test]
fn checking_claude_never_starts_a_session_or_runs_its_project_hooks() {
    let w = World::new();
    w.install_tool(
        "claude",
        r#"#!/bin/sh
case "$1 $2" in
    "--version ") echo '2.1.353 (Claude Code)' ;;
    "auth status") echo '{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}'; exit 1 ;;
    *) echo session > started; exit 42 ;;
esac
"#,
    );
    let statuses = harness::available(w.env());
    assert!(!w.env().home.join("started").exists(), "a status check launched a session");
    assert_eq!(statuses[0].auth, Auth::SignedOut);
    assert!(!statuses[0].usable());
    w.install_tool(
        "claude",
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo '2.1.353'; else echo '{}'; fi
"#,
    );
    let unknown = &harness::available(w.env())[0];
    assert_eq!(unknown.auth, Auth::Unknown);
    assert!(unknown.problem.is_some() && !unknown.usable());
}

#[test]
fn an_unreadable_preference_cannot_route_prompts_or_be_overwritten() {
    let w = World::new();
    agents::claude(&w, true, Agent::Works);
    let path = w.env().config_dir.join("agents.json");
    std::fs::create_dir_all(&w.env().config_dir).unwrap();
    let broken = r#"{"preferred":"codex","#;
    std::fs::write(&path, broken).unwrap();
    assert_eq!(harness::preferred(w.env()), None);
    assert!(harness::prefer(w.env(), Harness::ClaudeCode).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
}

#[test]
fn two_writers_preserve_profiles_and_the_selected_provider() {
    let w = World::new();
    let env = w.env();
    std::thread::scope(|scope| {
        for i in 0..8 {
            scope.spawn(move || {
                let h = if i % 2 == 0 { Harness::Codex } else { Harness::ClaudeCode };
                let mut profile = harness::Profile::default_for(h);
                profile.name = format!("Account {i}");
                profile.config_dir = Some(format!("~/profile-{i}").into());
                harness::configure(env, profile).unwrap();
            });
        }
        scope.spawn(|| harness::prefer(env, Harness::Codex).unwrap());
    });
    let saved = harness::settings(env).unwrap();
    assert_eq!(saved.preferred, Some(Harness::Codex));
    for h in Harness::ALL {
        assert_eq!(saved.profiles(h).len(), 5);
        assert!(saved.active(h).config_dir.unwrap().starts_with(&env.home));
    }
}

#[test]
fn a_copied_login_uses_the_same_account_as_the_configured_agent() {
    let w = World::new();
    let agent = w.install_tool(
        "company's agent",
        r#"#!/bin/sh
[ "$1 $2" = "auth login" ] || exit 1
[ "$CLAUDE_CONFIG_DIR" = "$HOME/Jo's work" ] || exit 2
[ -z "$ANTHROPIC_API_KEY$ANTHROPIC_BASE_URL$CLAUDE_CODE_OAUTH_TOKEN$CLAUDE_CODE_USE_BEDROCK" ] || exit 3
"#,
    );
    let mut p = harness::Profile::default_for(Harness::ClaudeCode);
    p.binary = Some(agent);
    p.config_dir = Some(w.env().home.join("Jo's work"));
    let status = std::process::Command::new("/bin/sh")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &w.env().home)
        .env("ANTHROPIC_API_KEY", "synthetic")
        .env("ANTHROPIC_BASE_URL", "https://example.invalid")
        .env("CLAUDE_CODE_OAUTH_TOKEN", "synthetic")
        .env("CLAUDE_CODE_USE_BEDROCK", "1")
        .args(["-c", &p.login_command(w.env())])
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

#[test]
fn a_custom_install_and_config_apply_to_status_login_and_sessions_together() {
    let w = World::new();
    let program = w.install_tool("my-agent", r#"#!/bin/sh
[ "$CLAUDE_CONFIG_DIR" = "$HOME/Work account" ] || exit 43
case "$1 $2" in
  "auth status") echo '{"loggedIn":true,"email":"work@example.com"}'; exit ;;
  "auth login") echo ok > "$HOME/login"; exit ;;
  "--version ") echo '2.1.353'; exit ;;
esac
printf '%s\n' "$@" > "$HOME/args"
while IFS= read -r line; do
    case "$line" in
        *'"subtype":"initialize"'*) echo '{"type":"control_response","response":{"subtype":"success","request_id":"gxm-initialize","response":{}}}' ;;
        *'"type":"user"'*) echo '{"type":"system","subtype":"init","session_id":"session"}'
            echo '{"type":"result","subtype":"success","is_error":false,"session_id":"session"}'; exit ;;
    esac
done
"#);
    let mut profile = harness::Profile::default_for(Harness::ClaudeCode);
    profile.name = "Work".into();
    profile.config_dir = Some("~/Work account".into());
    profile.binary = Some(program.clone());
    profile.model = Some("custom-1".into());
    profile.effort = Some("high".into());
    harness::configure(w.env(), profile).unwrap();
    let status = &harness::available(w.env())[0];
    assert_eq!(status.path, Some(program));
    assert_eq!(status.auth, Auth::SignedIn(Some("work@example.com".into())));
    let active = harness::settings(w.env()).unwrap().active(Harness::ClaudeCode);
    active.login(w.env()).unwrap();
    assert!(w.env().home.join("login").exists());
    let events = drain(&start(&w, Harness::ClaudeCode));
    assert_eq!(events.last(), Some(&Event::Ended(Ending::Completed)));
    let args = std::fs::read_to_string(w.env().home.join("args")).unwrap();
    assert!(args.contains("--model\ncustom-1\n") && args.contains("--effort\nhigh\n"), "{args}");
    let mut missing = active;
    missing.binary = Some(w.env().home.join("missing"));
    harness::configure(w.env(), missing).unwrap();
    agents::claude(&w, true, Agent::Works);
    assert!(!harness::available(w.env())[0].usable(), "never substitute a different installation");
    assert!(harness::settings(w.env()).unwrap().profiles(Harness::ClaudeCode).iter().any(|p| p.name == "Default"));
}

#[test]
fn every_driver_has_one_identity_in_profiles_and_the_terminal() {
    use gxm_core::harness::Capability;
    let mut names = std::collections::BTreeSet::new();
    for h in Harness::ALL {
        let driver = h.driver();
        assert_eq!(driver.harness(), h);
        assert!(names.insert(h.id()));
        assert_eq!(serde_json::to_value(h).unwrap(), h.id());
        assert_eq!(Harness::from_id(h.id()), Some(h));
        assert_eq!(Harness::from_id(driver.binary()), Some(h));
        assert!(driver.check_mode(Start::default().mode).is_ok());
        if driver.capabilities().supports(Capability::ForkAt) {
            assert!(driver.capabilities().supports(Capability::Fork));
        }
    }
}
