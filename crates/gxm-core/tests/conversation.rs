//! Every driver has to deliver a stopped turn, then take another prompt on the same thread.

use gxm_core::harness::{self, Command, Ending, Event, Harness, Session, Start};
use gxm_world::World;
use std::time::{Duration, Instant};

const CLAUDE: &str = r#"#!/bin/sh
while IFS= read -r line; do
    case "$line" in
        *'"subtype":"initialize"'*)
            echo '{"type":"control_response","response":{"request_id":"gxm-initialize","subtype":"success","response":{"current_permission_mode":"default"}}}' ;;
        *'"subtype":"interrupt"'*)
            echo '{"type":"control_response","response":{"request_id":"gxm-interrupt","subtype":"success","response":{}}}'
            /bin/sleep 3
            echo '{"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_streaming","session_id":"thread"}' ;;
        *'"type":"user"'*)
            echo '{"type":"system","subtype":"init","session_id":"thread"}'
            case "$line" in
                *follow-up*) echo '{"type":"result","subtype":"success","session_id":"thread","result":"ready"}' ;;
                *) echo '{"type":"assistant","message":{"content":[{"type":"text","text":"working"}]}}' ;;
            esac ;;
    esac
done
"#;

const CODEX: &str = r#"#!/bin/sh
while IFS= read -r line; do
    id=${line#*\"id\":}; id=${id%%,*}
    case "$line" in
        *'"method":"initialize"'*) echo '{"id":1,"result":{}}' ;;
        *'"method":"configRequirements/read"'*) echo '{"id":2,"result":{}}' ;;
        *'"method":"model/list"'*) echo '{"id":3,"result":{"data":[]}}' ;;
        *'"method":"thread/start"'*) echo '{"id":2,"result":{"thread":{"id":"thread","cwd":"'"$PWD"'"}}}' ;;
        *'"method":"config/read"'*) echo '{"id":'"$id"',"result":{"config":{}}}' ;;
        *'"method":"turn/start"'*)
            case "$line" in
                *follow-up*) turn=second; word=ready ;;
                *) turn=first; word=working ;;
            esac
            echo '{"id":'"$id"',"result":{"turn":{"id":"'"$turn"'"}}}'
            echo '{"method":"item/completed","params":{"threadId":"thread","turnId":"'"$turn"'","item":{"type":"agentMessage","id":"m","text":"'"$word"'"}}}'
            if [ "$turn" = second ]; then
                echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"second","status":"completed"}}}'
            fi ;;
        *'"method":"turn/interrupt"'*)
            echo '{"id":'"$id"',"result":{}}'
            /bin/sleep 3
            echo '{"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"first","status":"interrupted"}}}' ;;
    esac
done
"#;

fn until(session: &Session, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Some(e) = session.next_event(left) else { break };
        assert!(!matches!(e, Event::Ended(_)), "{:?} closed before {expected}: {e:?}", session.harness);
        if e.line() == expected {
            return;
        }
    }
    panic!("{:?} never reported {expected}", session.harness);
}

#[test]
fn interrupt_waits_for_tools_to_stop_and_keeps_the_conversation_open() {
    let w = World::new();
    let mut chats = Vec::new();
    for agent in Harness::ALL {
        let script = match agent {
            Harness::Codex => CODEX,
            Harness::ClaudeCode => CLAUDE,
        };
        w.install_tool(agent.driver().binary(), script);
        let request = Start { dir: w.code(), prompt: "start".into(), ..Start::default() };
        let chat = harness::connect(w.env(), agent, &request, Box::new(|| {})).unwrap();
        until(&chat, "working");
        chat.interrupt();
        chats.push(chat);
    }
    for chat in chats {
        until(&chat, "■ stopped");
        chat.send(Command::Prompt("follow-up".into())).unwrap();
        until(&chat, "ready");
        until(&chat, "✓ done");
        chat.stop();
        assert_eq!(chat.next_event(Duration::from_secs(3)), Some(Event::Ended(Ending::Completed)));
    }
}
