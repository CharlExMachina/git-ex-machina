//! Bringing your own agent harness: App settings › Agents finds the coding agents installed on this
//! computer (Claude Code, Codex), says why one can't be used yet, and keeps the one the person
//! prefers; `gxm agents run` then streams a session in a folder to its end.

use std::time::Duration;

use gxm_app::keys::{self, setting, setting_field, setting_item};
use gxm_core::harness::{self, Event, Harness, RuntimeMode, Start};
use gxm_world::World;
use gxm_world::fixtures::agents::{self, Agent};

use crate::{Journey, Press};

/// The demo workspace, on a computer with no agent harness installed yet.
fn agents_world(w: &World) {
    gxm_world::fixtures::mockup(w);
}

fn agent(id: &str) -> String {
    setting_item("agent", id)
}

/// A profile's button in an agent's profile editor, by its name.
fn profile(name: &str) -> String {
    setting(&format!("profile-{name}"))
}

pub fn agents_settings() -> Journey {
    Journey::new(
        "agents_settings",
        "Someone who codes with an agent opens App settings › Agents: with nothing installed it says how to add one; it explains why Claude Code isn't usable until they sign in; with Claude Code and Codex both ready they pick Codex, which the app remembers; they give Claude Code a model, add a work account in its own config folder, sign in to it from a terminal, switch to it, rename it and forget it; they point a Codex profile at a newer build, pick from its twelve models and efforts, and go back to Codex's defaults; and a run from the terminal streams Codex's session to its end.",
        agents_world,
    )
    // App preferences live beside the account. They never inherit the selected repository.
    .tap(keys::APP_SETTINGS)
    .see_in(keys::SETTINGS_DIALOG, "App settings")
    .see_in(keys::SETTINGS_DIALOG, "Agents")
    .see_in(keys::SETTINGS_PAGE, "across all repositories")
    .gone(keys::settings_section("General"))
    .gone(keys::settings_section("Danger zone"))
    .gone(keys::SETTINGS_NOTICE)
    // Nothing installed: the page says what an agent is for here and how to add one.
    .wait_for(keys::AGENTS_EMPTY, "No coding agent found")
    .see_in(keys::AGENTS_EMPTY, "npm install -g @anthropic-ai/claude-code")
    .see_in(keys::AGENTS_EMPTY, "npm install -g @openai/codex")
    .gone(agent("claude-code"))
    .tap(setting("install-codex"))
    .copied("npm install -g @openai/codex")
    .mark("empty")
    // Claude Code arrives, signed out: it's listed, with why it can't be used yet.
    .outside("installs Claude Code in a terminal, without signing in", |w| agents::claude(w, false, Agent::Works))
    .tap(setting("check-agents"))
    .wait_for(agent("claude-code"), "Run `claude auth login`")
    .see_in(agent("claude-code"), agents::CLAUDE_VERSION)
    .see_in(agent("codex"), "(`codex`) was not found on PATH")
    .gone(keys::AGENTS_EMPTY)
    .gone(setting("prefer-claude-code"))
    .tap(setting("login-claude-code"))
    .copied("claude auth login")
    .mark("signed-out")
    // Signed in to Claude Code, and Codex installed and signed in: both are ready, and the
    // first is used until the person picks.
    .outside("signs in to Claude Code, and installs Codex signed in", |w| {
        agents::claude(w, true, Agent::Works);
        agents::codex(w, true);
    })
    .tap(setting("check-agents"))
    .wait_for(agent("codex"), agents::AGENT_EMAIL)
    .see_in(agent("claude-code"), agents::AGENT_EMAIL)
    .see_in(agent("codex"), agents::CODEX_VERSION)
    .see_in(agent("claude-code"), "Preferred")
    .see_in(setting("prefer-codex"), "Use Codex")
    .gone(setting("prefer-claude-code"))
    .mark("both-ready")
    // Picking Codex saves it, in the app's own settings.
    .tap(setting("prefer-codex"))
    .wait_for(keys::SETTINGS_STATUS, "Saved for every repository")
    .see_in(agent("codex"), "Preferred")
    .see_in(setting("prefer-claude-code"), "Use Claude Code")
    .world_check("the app's config keeps Codex as the preferred agent", |w| {
        let saved = std::fs::read_to_string(w.env().config_dir.join("agents.json")).map_err(|e| e.to_string())?;
        let preferred = harness::preferred(w.env());
        if preferred == Some(Harness::Codex) { Ok(()) } else { Err(format!("preferred {preferred:?} from {saved}")) }
    })
    // Closed and opened again, the choice holds.
    .tap(keys::SETTINGS_CLOSE)
    .gone(keys::SETTINGS_DIALOG)
    .tap(keys::VIEW_HISTORY)
    .tap(keys::APP_SETTINGS)
    .see_in(keys::SETTINGS_DIALOG, "App settings")
    .wait_for(agent("codex"), "Preferred")
    .mark("codex-preferred")
    .outside("signs out of the preferred account", |w| agents::codex(w, false))
    .tap(setting("check-agents"))
    .wait_for(agent("codex"), "Run `codex login`")
    .see_in(agent("codex"), "Preferred · unavailable")
    .see_in(setting("prefer-claude-code"), "Use Claude Code")
    .world_check("a prompt never silently switches to a different account", |w| {
        if harness::preferred(w.env()).is_none() { Ok(()) } else { Err("another agent took over".to_owned()) }
    })
    .mark("preferred-signed-out")
    .outside("signs back in to Codex", |w| agents::codex(w, true))
    .tap(setting("check-agents"))
    .wait_for(agent("codex"), agents::AGENT_EMAIL)
    .see_in(agent("codex"), "Preferred")
    // Claude Code's profile: the account it signs in to, the command that signs in to it again,
    // and the model and effort it runs with.
    .tap(setting("profiles-claude-code"))
    .see("Claude Code profiles")
    .see_in(profile("default"), "Default · active")
    .see_in(keys::AGENT_PROFILE_ACTIONS, "Applies to the next Claude Code session.")
    .wait_for(keys::AGENT_ACCOUNT, "Signed in as ana@example.com")
    .tap(setting("login-profile"))
    .copied("claude auth login")
    .tap(setting("load-models"))
    .wait_for(setting("model-sonnet"), "Sonnet")
    .see_in(setting("model-default"), "Default")
    .tap(setting("model-sonnet"))
    .tap(setting("effort-high"))
    .mark("model-and-effort")
    .tap(setting("save-profile"))
    .wait_for(keys::SETTINGS_STATUS, "Saved for every repository")
    .see("Claude Code profiles")
    // A second account in its own config folder: saving it doesn't switch to it, and it says how
    // to sign in to that account.
    .outside("has Claude Code keep each account in its config folder, as Claude Code does", claude_accounts)
    .tap(setting("add-profile"))
    .tap(setting_field("profile-name"))
    .type_text("Work")
    .tap(setting_field("agent-home"))
    .type_text("~/.claude-work")
    .see_in(keys::AGENT_ACCOUNT, "CLAUDE_CONFIG_DIR=")
    .see_in(keys::AGENT_ACCOUNT, ".claude-work' claude auth login")
    .mark("separate-account")
    .tap(setting("save-profile"))
    .wait_for(keys::AGENT_ACCOUNT, "Signed out")
    .see_in(keys::AGENT_ACCOUNT, ".claude-work' claude auth login")
    .see_in(keys::AGENT_ACCOUNT, "then check again")
    .see_in(profile("default"), "Default · active")
    .see_in(profile("work"), "Work")
    .see_in(setting("use-profile"), "Use profile")
    .see_in(keys::AGENT_PROFILE_ACTIONS, "Sign in before using this profile.")
    .mark("work-signed-out")
    .outside("signs in to the work account in a terminal, with the copied command", |w| {
        let dir = w.env().home.join(".claude-work");
        std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(".credentials.json"), "{}")).unwrap_or_else(|e| panic!("sign in to the test profile: {e}"));
    })
    .tap(setting("check-profile"))
    .wait_for(keys::AGENT_ACCOUNT, "Signed in as ana@studio.example")
    // Switching to it, then renaming it: the profile that runs follows its new name.
    .tap(setting("use-profile"))
    .wait_for(profile("work"), "Work · active")
    .see_in(keys::AGENT_PROFILE_ACTIONS, "Use another profile before forgetting this one")
    .tap(setting_field("profile-name"))
    .press(Press::cmd("a"))
    .type_text("Studio")
    .tap(setting("save-profile"))
    .wait_for(profile("studio"), "Studio · active")
    .gone(profile("work"))
    .world_check("the renamed work profile runs with its own account, Default keeps its model, and Codex stays preferred", |w| {
        let prefs = harness::settings(w.env())?;
        let active = prefs.active(Harness::ClaudeCode);
        let default = prefs.profile(Harness::ClaudeCode, "Default").ok_or("Default is gone")?;
        let work = Some(w.env().home.join(".claude-work"));
        if active.name == "Studio"
            && active.config_dir == work
            && active.model.is_none()
            && prefs.profile(Harness::ClaudeCode, "Work").is_none()
            && default.model.as_deref() == Some("sonnet")
            && default.effort.as_deref() == Some("high")
            && prefs.preferred == Some(Harness::Codex)
        {
            Ok(())
        } else {
            Err(format!("saved {prefs:?}"))
        }
    })
    .mark("active-profile")
    // Back on Default, the work profile is forgotten, after a confirmation that says its account
    // stays on this computer.
    .tap(profile("default"))
    .tap(setting("use-profile"))
    .wait_for(profile("default"), "Default · active")
    .tap(profile("studio"))
    .tap(setting("forget-profile"))
    .see_in(keys::AGENT_PROFILE_ACTIONS, "~/.claude-work and its sign-in stay")
    .mark("forget-profile")
    .tap(setting("confirm-forget"))
    .wait_for(keys::SETTINGS_STATUS, "Forgot Studio")
    .gone(profile("studio"))
    .see_in(profile("default"), "Default · active")
    .world_check("forgetting a profile keeps its config folder and sign-in, and the choices around it", |w| {
        let prefs = harness::settings(w.env())?;
        let signed_in = w.env().home.join(".claude-work/.credentials.json").is_file();
        let active = prefs.active(Harness::ClaudeCode);
        if signed_in
            && prefs.profiles(Harness::ClaudeCode).len() == 1
            && active.name == "Default"
            && active.model.as_deref() == Some("sonnet")
            && prefs.preferred == Some(Harness::Codex)
        {
            Ok(())
        } else {
            Err(format!("signed in {signed_in}, saved {prefs:?}"))
        }
    })
    .tap(setting("close-profiles"))
    .wait_for(agent("claude-code"), "Default · sonnet · high")
    .see_in(agent("codex"), "Preferred")
    // A newer Codex build in a folder of its own: its profile is saved before the build is
    // there, and it still says how to sign in to it.
    .tap(setting("profiles-codex"))
    .see("Codex profiles")
    .tap(setting("add-profile"))
    .tap(setting_field("profile-name"))
    .type_text("Next")
    .tap(setting_field("agent-binary"))
    .type_text("~/tools/codex-next/codex")
    .tap(setting("save-profile"))
    .wait_for(keys::AGENT_ACCOUNT, "is not an executable")
    .see_in(keys::AGENT_ACCOUNT, "codex-next/codex' login")
    .see_in(profile("default"), "Default · active")
    .tap(setting("load-models"))
    .wait_for(keys::AGENT_MODELS, "is not an executable")
    .tap(setting_field("agent-model"))
    .mark("unavailable-profile")
    .outside("unpacks the newer Codex build into ~/tools/codex-next", codex_next)
    .tap(setting("check-profile"))
    .wait_for(keys::AGENT_ACCOUNT, "Signed in as ana@example.com")
    .see_in(keys::AGENT_MODELS, "Load models")
    .tap(setting("load-models"))
    .wait_for(setting("model-gpt-5.2-codex"), "GPT-5.2 Codex")
    .see_in(setting("model-default"), "Codex default")
    .see_in(setting("model-codex-mini-latest"), "codex-mini")
    .gone(setting("model-gpt-5.2-codex-preview"))
    // A model Codex doesn't list is kept, with a warning.
    .tap(setting_field("agent-model"))
    .type_text("gpt-4.1")
    .see_in(keys::AGENT_MODELS, "Codex doesn’t list gpt-4.1")
    // Effort follows the model: an effort the next model can't take goes back to Codex's own.
    .tap(setting("model-gpt-5.1-codex-max"))
    .tap(setting("effort-xhigh"))
    .tap(setting("model-gpt-5.1-codex-mini"))
    .gone(setting("effort-xhigh"))
    .tap(setting("save-profile"))
    .wait_for(keys::SETTINGS_STATUS, "Saved for every repository")
    .world_check("an effort the model can't take isn't saved", |w| {
        codex_next_runs(w, Some("gpt-5.1-codex-mini"), None)
    })
    .tap(setting("model-codex-mini-latest"))
    .see_in(keys::AGENT_MODELS, "codex-mini has no effort levels")
    .tap(setting("model-gpt-5.2-codex"))
    .tap(setting("effort-xhigh"))
    .tap(setting("model-gpt-5.1-codex-max"))
    .mark("codex-models")
    .tap(setting("save-profile"))
    .wait_for(keys::SETTINGS_STATUS, "Saved for every repository")
    .world_check("an effort the next model takes stays, and Codex still runs its first install", |w| {
        codex_next_runs(w, Some("gpt-5.1-codex-max"), Some("xhigh"))
    })
    // Back to what Codex chooses itself.
    .tap(setting("model-default"))
    .tap(setting("effort-default"))
    .tap(setting("save-profile"))
    .wait_for(keys::SETTINGS_STATUS, "Saved for every repository")
    .world_check("model and effort go back to Codex's own", |w| codex_next_runs(w, None, None))
    // The first install's models were never loaded: the newer build's don't stand in for them.
    .tap(profile("default"))
    .gone(setting("model-gpt-5.2-codex"))
    .see_in(setting("load-models"), "Load models")
    .tap(setting("close-profiles"))
    .wait_for(agent("codex"), "Preferred")
    // From the terminal, the preferred agent runs a prompt in a folder, streaming to its end.
    .world_check("`gxm agents run` streams Codex's session in atlas-web to its end", |w| {
        let lines = run_lines(w)?;
        let want = [
            "● started session 01a0d5eb-f0c0-7481-a417-5e8871805cbc",
            "→ command: git status",
            "✎ edited README.md",
            "Resolved: README.md says so.",
            "✓ done",
        ];
        if lines != want {
            return Err(format!("it streamed {lines:#?}"));
        }
        let readme = std::fs::read_to_string(w.code().join("atlas-web/README.md")).map_err(|e| e.to_string())?;
        if readme.ends_with("Resolved by Codex.\n") { Ok(()) } else { Err(format!("README.md holds {readme:?}")) }
    })
}

/// What `gxm agents run --in ~/code/atlas-web "…"` prints: each event of the preferred agent's
/// session on its line, as the CLI prints them.
fn run_lines(w: &World) -> Result<Vec<String>, String> {
    let env = w.env();
    let h = harness::preferred(env).ok_or("no agent is usable")?;
    let start = Start {
        dir: w.code().join("atlas-web"),
        prompt: "Resolve the merge conflicts".to_owned(),
        mode: RuntimeMode::ApprovalRequired,
        ..Start::default()
    };
    let session = harness::start(env, h, &start, Box::new(|| {}))?;
    let mut lines = Vec::new();
    while let Some(e) = session.next_event(Duration::from_secs(10)) {
        lines.extend(e.transcript_line());
        if matches!(e, Event::Ended(_)) {
            return Ok(lines);
        }
    }
    Err(format!("the session never ended: {lines:?}"))
}

/// Claude Code keeping each account in its own config folder, as the real one does: run with
/// `CLAUDE_CONFIG_DIR`, it's signed in to the work account once that folder holds a sign-in.
/// Everything else is the world's Claude Code.
fn claude_accounts(w: &World) {
    let bin = w.env().home.join(".local/bin");
    let first = bin.join(".claude-first");
    std::fs::rename(bin.join("claude"), &first).unwrap_or_else(|e| panic!("move the first claude aside: {e}"));
    w.install_tool(
        "claude",
        &format!(
            r#"#!/bin/sh
if [ "$1" = auth ] && [ -n "$CLAUDE_CONFIG_DIR" ]; then
  if [ -f "$CLAUDE_CONFIG_DIR/.credentials.json" ]; then
    echo '{{"loggedIn":true,"authMethod":"claude.ai","email":"ana@studio.example"}}'; exit 0
  fi
  echo '{{"loggedIn":false,"authMethod":"none"}}'; exit 1
fi
exec '{}' "$@"
"#,
            first.display()
        ),
    );
}

/// A newer Codex build in `~/tools/codex-next`, signed in, with the twelve models Codex lists
/// over two `model/list` pages (and one it hides), each with the efforts it takes.
fn codex_next(w: &World) {
    let effort = |e: &[&str]| e.iter().map(|e| format!(r#"{{"reasoningEffort":"{e}"}}"#)).collect::<Vec<_>>().join(",");
    let model = |id: &str, name: &str, efforts: &[&str], default: bool, hidden: bool| {
        format!(
            r#"{{"id":"{id}","model":"{id}","displayName":"{name}","isDefault":{default},"hidden":{hidden},"supportedReasoningEfforts":[{}]}}"#,
            effort(efforts)
        )
    };
    let all = ["low", "medium", "high", "xhigh"];
    let three = ["low", "medium", "high"];
    let first = [
        model("gpt-5.2-codex", "GPT-5.2 Codex", &all, true, false),
        model("gpt-5.2", "GPT-5.2", &all, false, false),
        model("gpt-5.1-codex-max", "GPT-5.1 Codex Max", &all, false, false),
        model("gpt-5.1-codex", "GPT-5.1 Codex", &three, false, false),
        model("gpt-5.1-codex-mini", "GPT-5.1 Codex Mini", &["medium", "high"], false, false),
        model("gpt-5.1", "GPT-5.1", &three, false, false),
        model("gpt-5.2-codex-preview", "GPT-5.2 Codex Preview", &all, false, true),
    ];
    let second = [
        model("gpt-5-codex", "GPT-5 Codex", &three, false, false),
        model("gpt-5", "GPT-5", &["minimal", "low", "medium", "high"], false, false),
        model("gpt-5-mini", "GPT-5 Mini", &three, false, false),
        model("o3", "o3", &three, false, false),
        model("o4-mini", "o4-mini", &three, false, false),
        model("codex-mini-latest", "codex-mini", &[], false, false),
    ];
    let reply = |result: &str| format!("printf '%s%s%s\\n' '{{\"id\":' \"$id\" ',\"result\":{result}}}'");
    let script = format!(
        r#"#!/bin/sh
case "$1" in
  --version) echo "codex-cli 0.157.0"; exit 0 ;;
  app-server) ;;
  *) exit 2 ;;
esac
while IFS= read -r line; do
  id=${{line#*\"id\":}}; id=${{id%%,*}}
  case "$line" in
    *'"method":"initialize"'*) {} ;;
    *'"method":"account/read"'*) {} ;;
    *'"method":"configRequirements/read"'*) {} ;;
    *'"method":"model/list"'*'"cursor"'*) {} ;;
    *'"method":"model/list"'*) {} ;;
  esac
done
"#,
        reply(
            r#"{"userAgent":"codex_cli_rs/0.157.0 (Ubuntu 24.4.0; x86_64)","platformFamily":"unix","platformOs":"linux"}"#
        ),
        reply(&format!(
            r#"{{"account":{{"type":"chatgpt","email":"{}","planType":"plus"}},"requiresOpenaiAuth":true}}"#,
            agents::AGENT_EMAIL
        )),
        reply(r#"{"requirements":null}"#),
        reply(&format!(r#"{{"data":[{}],"nextCursor":null}}"#, second.join(","))),
        reply(&format!(r#"{{"data":[{}],"nextCursor":"page-2"}}"#, first.join(","))),
    );
    let dir = w.env().home.join("tools/codex-next");
    let installed = w.install_tool("codex-next", &script);
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::rename(installed, dir.join("codex")))
        .unwrap_or_else(|e| panic!("install the second codex: {e}"));
}

/// The Next profile runs the newer build with `model` and `effort`, while Codex's Default
/// profile is still the one that runs and Codex is still preferred.
fn codex_next_runs(w: &World, model: Option<&str>, effort: Option<&str>) -> Result<(), String> {
    let prefs = harness::settings(w.env())?;
    let next = prefs.profile(Harness::Codex, "Next").ok_or("Next is gone")?;
    if next.binary == Some(w.env().home.join("tools/codex-next/codex"))
        && next.model.as_deref() == model
        && next.effort.as_deref() == effort
        && prefs.active(Harness::Codex).name == "Default"
        && prefs.preferred == Some(Harness::Codex)
    {
        Ok(())
    } else {
        Err(format!("saved {prefs:?}"))
    }
}
