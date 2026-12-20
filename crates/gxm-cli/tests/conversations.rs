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

fn ask(w: &World, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_gxm"))
        .envs(w.env().child_vars())
        .current_dir(w.code())
        .arg("agents")
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("start gxm: {e}"))
}

fn get(w: &World, args: &[&str]) -> String {
    let out = ask(w, args);
    assert!(out.status.success(), "gxm agents {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap_or_else(|e| panic!("non-UTF8 response: {e}"))
}

#[test]
fn codex_history_is_read_only_and_pages_through_the_current_accounts_threads_in_this_folder() {
    let w = World::new();
    let folder = w.code().canonicalize().unwrap();
    let codex = r#"#!/bin/sh
[ "$1" = app-server ] || exit 1
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*) echo '{"id":1,"result":{}}'; continue ;;
    *'"method":"initialized"'*) continue ;;
    *'"method":"thread/list"'*)
      case "$line" in *'"currentAccountOnly":true'*'"cwd":"FOLDER"'*) ;; *) exit 2;; esac
      case "$line" in
        *'"includedThreadIds":["wrong"]'*) r='{"data":[]}' ;;
        *'"cursor":"page2"'*) r='{"data":[{"id":"previous","cwd":"FOLDER","updatedAt":9,"preview":"Earlier work"}]}' ;;
        *) r='{"data":[{"id":"now","cwd":"FOLDER","updatedAt":10,"preview":"Look at this"},{"id":"foreign","cwd":"/elsewhere","preview":"hidden"}],"nextCursor":"page2"}' ;;
      esac ;;
    *'"method":"thread/turns/list"'*)
      case "$line" in *'"threadId":"now"'*) ;; *) exit 3;; esac
      case "$line" in
        *'"cursor":"older"'*) r='{"data":[{"id":"one","status":"completed","items":[{"type":"userMessage","content":[{"type":"text","text":"First"}]},{"type":"reasoning","text":"hidden"},{"type":"agentMessage","text":"Earlier reply"}]}]}' ;;
        *) r='{"data":[{"id":"two","status":"completed","items":[{"type":"userMessage","content":[{"type":"text","text":"Next"}]},{"type":"commandExecution","aggregatedOutput":"hidden"},{"type":"agentMessage","text":"Latest\u001b reply"}]}],"nextCursor":"older"}' ;;
      esac ;;
    *) exit 4 ;;
  esac
  id=${line#*\"id\":}; id=${id%%,*}
  printf '{"id":%s,"result":%s}\n' "$id" "$r"
done
"#;
    w.install_tool("codex", &codex.replace("FOLDER", folder.to_str().unwrap()));
    let list = get(&w, &["sessions", "--agent", "codex", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&list).unwrap();
    assert_eq!(json[0]["id"], "now");
    assert_eq!(json[1]["id"], "previous");
    assert_eq!(json.as_array().unwrap().len(), 2);
    let read = get(&w, &["history", "now", "--agent", "codex"]);
    assert!(read.contains("First") && read.contains("Earlier reply") && read.contains("two"), "{read}");
    assert!(read.find("First") < read.find("Next"));
    assert!(!read.contains("hidden") && !read.contains('\u{1b}'));
    let wrong = ask(&w, &["history", "wrong", "--agent", "codex"]);
    assert!(!wrong.status.success() && wrong.stdout.is_empty());
}

#[test]
fn claude_reads_only_foreground_conversation_text_from_the_selected_folder_and_profile() {
    use gxm_core::harness::{Harness, Profile};
    use serde_json::json;
    use std::fs;
    let w = World::new();
    w.install_tool("claude", "#!/bin/sh\ntouch \"$HOME/ran-claude\"\nexit 1\n");
    let cwd = w.code().join("This repo_π");
    fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.canonicalize().unwrap();
    let key: String =
        cwd.to_str().unwrap().chars().map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' }).collect();
    let profile = w.env().home.join("Work Claude");
    let project = profile.join("projects").join(key);
    fs::create_dir_all(&project).unwrap();
    let p = Profile { name: "Work".into(), config_dir: Some(profile), ..Profile::default_for(Harness::ClaudeCode) };
    p.save(w.env(), None, false).unwrap();
    let id = "d535b23a-f7e0-4638-9817-c922d15a335f";
    let mut rows = vec![
        json!({"type":"last-prompt","lastPrompt":"hidden"}),
        json!({"type":"user","message":{"content":"Please review"}}),
        json!({"type":"assistant","uuid":"a","message":{"content":[{"type":"thinking","thinking":"hidden"},{"type":"text","text":"First reply"}]}}),
        json!({"type":"user","isMeta":true,"message":{"content":"hidden"}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","content":"hidden"}]}}),
        json!({"type":"assistant","isSidechain":true,"message":{"content":"hidden"}}),
        json!({"type":"user","message":{"content":[{"type":"text","text":"One more question"}]}}),
        json!({"type":"assistant","uuid":"b","message":{"content":[{"type":"text","text":"Second reply"}]}}),
    ];
    for row in &mut rows {
        row["sessionId"] = json!(id);
        row["cwd"] = json!(cwd);
    }
    let lines = rows.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n");
    let file = project.join(format!("{id}.jsonl"));
    fs::write(&file, format!("{lines}\n{{")).unwrap();
    let alt = "4952c08a-6504-4d46-8990-17d89ef4ada1";
    fs::write(project.join(format!("{alt}.jsonl")), lines.replace(id, alt).replace("This repo_π", "This-repo-π"))
        .unwrap();
    let link = "4c94f28c-516b-46ee-8119-b8d5daf5a113";
    std::os::unix::fs::symlink(&file, project.join(format!("{link}.jsonl"))).unwrap();
    let flags = ["--agent", "claude-code", "--in", "This repo_π", "--profile", "Work", "--json"];
    let list = get(&w, &[&["sessions"][..], &flags].concat());
    let json: serde_json::Value = serde_json::from_str(&list).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 1, "{list}");
    assert_eq!(json[0]["id"], id);
    assert_eq!(json[0]["title"], "Please review");
    let history = get(&w, &[&["history", id][..], &flags].concat());
    let response: serde_json::Value = serde_json::from_str(&history).unwrap();
    assert_eq!(response["turns"][0]["checkpoint"], "a");
    assert_eq!(response["turns"][1]["checkpoint"], "b");
    assert!(history.contains("First reply") && history.contains("Second reply") && !history.contains("hidden"));
    for other in [alt, link, "../elsewhere", ".."] {
        assert!(!ask(&w, &[&["history", other][..], &flags].concat()).status.success());
    }
    assert!(!ask(&w, &["history", id, "--agent", "claude-code", "--in", "This repo_π"]).status.success());
    assert!(!w.env().home.join("ran-claude").exists());
}
