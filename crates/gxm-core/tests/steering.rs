//! A steer reaches Claude Code while a long shell command runs: after three seconds the command
//! moves to the background, Claude reads the steer, and the person can stop the task by its id.

use gxm_core::harness::{self, Command, Ending, Event, Harness, Session, Start};
use gxm_world::World;
use std::time::{Duration, Instant};

/// Claude Code as the SDK drives it: a queued steer waits until the Bash call it is running
/// moves to the background, and a background task stops on `stop_task`.
const CLAUDE: &str = r#"#!/bin/sh
field() { value=${1#*\"$2\":\"}; echo "${value%%\"*}"; }
while IFS= read -r line; do
    case "$line" in
        *'"subtype":"initialize"'*)
            echo '{"type":"control_response","response":{"request_id":"gxm-initialize","subtype":"success","response":{"current_permission_mode":"default"}}}' ;;
        *'"subtype":"background_tasks"'*)
            echo '{"type":"control_response","response":{"request_id":"'"$(field "$line" request_id)"'","subtype":"success","response":{"backgrounded":true}}}'
            echo '{"type":"system","subtype":"task_started","task_id":"b1","tool_use_id":"toolu_bash","description":"cargo test","session_id":"thread"}'
            echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_bash","content":"Running in the background with ID: b1"}]}}'
            echo '{"type":"command_lifecycle","command_uuid":"'"$steer"'","state":"started"}'
            echo '{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Running only the parser tests."}]}}'
            echo '{"type":"result","subtype":"success","session_id":"thread","user_message_uuid":"'"$steer"'"}' ;;
        *'"subtype":"stop_task"'*)
            echo '{"type":"control_response","response":{"request_id":"'"$(field "$line" request_id)"'","subtype":"success","response":{}}}'
            echo '{"type":"system","subtype":"task_notification","task_id":"b1","status":"stopped","output_file":"/tmp/b1","summary":"cargo test","session_id":"thread"}' ;;
        *'"priority":"next"'*)
            steer=$(field "$line" uuid)
            echo '{"type":"command_lifecycle","command_uuid":"'"$steer"'","state":"queued"}' ;;
        *'"type":"user"'*)
            echo '{"type":"system","subtype":"init","session_id":"thread"}'
            echo '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_bash","name":"Bash","input":{"command":"cargo test"}}]}}' ;;
    esac
done
"#;

fn until(session: &Session, expected: &str) -> Instant {
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Some(e) = session.next_event(left) else { break };
        assert!(!matches!(e, Event::Ended(_)), "closed before {expected}: {e:?}");
        if e.line().starts_with(expected) {
            return Instant::now();
        }
    }
    panic!("never reported {expected}");
}

#[test]
fn a_steer_moves_a_long_command_aside_and_the_task_stops_by_its_id() {
    let w = World::new();
    w.install_tool("claude", CLAUDE);
    let request = Start { dir: w.code(), prompt: "Run the tests".into(), ..Start::default() };
    let chat = harness::connect(w.env(), Harness::ClaudeCode, &request, Box::new(|| {})).unwrap();
    let started = until(&chat, "→ Bash");
    chat.send(Command::Steer("Only the parser tests".into())).unwrap();
    let moved = until(&chat, "· Moved Bash to the background so Claude Code can read your message");
    assert!(moved - started >= Duration::from_millis(2900), "moved after {:?}", moved - started);
    until(&chat, "· Task b1 started: cargo test");
    until(&chat, "Running only the parser tests.");
    until(&chat, "✓ done");
    chat.send(Command::StopTask("b1".into())).unwrap();
    until(&chat, "· Task b1 stopped: cargo test");
    chat.stop();
    assert_eq!(chat.next_event(Duration::from_secs(3)), Some(Event::Ended(Ending::Completed)));
}
