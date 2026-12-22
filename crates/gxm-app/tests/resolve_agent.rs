//! The resolve window's agent when things don't go to plan: it's stopped, it can't be used, the
//! person's choice changes, or it asks while the window is closed. Real git and the real drivers,
//! with the world's agents.
#![allow(clippy::unwrap_used, reason = "a test that can't set up its world should fail there")]

use std::time::{Duration, Instant};

use gxm_app::keys;
use gxm_app::resolve_window::{self, AgentAt, Note, Opening, ResolveLink, ResolveWindow};
use gxm_app::state::App;
use gxm_core::harness::{self, Harness};
use gxm_core::resolve::flow::Agent;
use gxm_core::resolve::{Event, Phase, Target};
use gxm_world::World;
use gxm_world::fixtures::agents;
use rune::Runtime;

struct Opened {
    w: World,
    target: Target,
    link: ResolveLink,
    rt: Runtime<ResolveWindow>,
    notes: Vec<Note>,
}

impl Opened {
    /// #118's conflicts with main, in the window, once `with` has set up the agents.
    fn new(with: impl FnOnce(&World)) -> Opened {
        let w = World::new();
        let m = gxm_world::fixtures::mockup(&w);
        with(&w);
        let target = Target {
            repo: m.atlas_web,
            worktree: gxm_world::fixtures::worktrees_dir(&w).join("avatar-loading"),
            worktree_name: "avatar-loading".to_owned(),
            local: "perf/avatar-loading".to_owned(),
            branch: "perf/avatar-loading".to_owned(),
            base: "main".to_owned(),
            remote: "origin".to_owned(),
            number: 118,
            title: "Load avatars in parallel".to_owned(),
        };
        let link = ResolveLink::default();
        let mut rt = resolve_window::app(link.clone()).headless_runtime(resolve_window::SIZE, rune::Env::default());
        rt.state = ResolveWindow::new(w.env().clone(), link.clone());
        link.open.post(Box::new(Opening { env: w.env().clone(), target: target.clone(), origin: None }));
        let mut o = Opened { w, target, link, rt, notes: Vec::new() };
        o.until("the merge", |s| s.flow.phase == Phase::Resolving);
        o.until("the look for an agent", |s| s.solver.chat.as_ref().is_some_and(|c| !c.jobs.busy()));
        o
    }

    /// Runs frames until `done`.
    fn until(&mut self, what: &str, done: impl Fn(&ResolveWindow) -> bool) {
        let started = Instant::now();
        loop {
            self.rt.frame(1.0 / 60.0);
            self.notes.extend(self.link.notes.take());
            if done(&self.rt.state) {
                return;
            }
            let s = &self.rt.state;
            assert!(started.elapsed() < Duration::from_secs(20), "{what}: {:?}, {:?}", s.flow.agent, s.flow.agent_said);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn ask(&mut self, name: &str) {
        self.rt.state.send(Event::Ask(name.to_owned()), None);
    }

    /// The agent's run is over, its files are read, and this is what the window says of it.
    fn said(&mut self) -> String {
        self.until("the agent's end", |s| s.flow.agent == Agent::Idle && s.flow.agent_said.is_some());
        self.until("the save after it", |s| !s.busy());
        assert_eq!(self.notes.last(), Some(&Note::Agent(None)), "the main window knows it's gone");
        self.rt.state.flow.agent_said.clone().unwrap()
    }

    fn status(&self) -> String {
        self.w.git(&self.target.worktree, &["status", "--porcelain"])
    }

    /// The Ask button, as assistive technology and its tooltip say it.
    fn button(&mut self) -> String {
        self.rt.frame(1.0 / 60.0);
        let all = self.rt.elements();
        all.into_iter().find(|e| e.key.as_deref() == Some(keys::ASK_AGENT)).and_then(|e| e.label).unwrap()
    }
}

#[test]
fn stopped_before_it_answers_or_as_it_works_it_leaves_the_files_and_can_be_asked_again() {
    // It starts, and never says a word.
    let mut o = Opened::new(|w| {
        let silent = "#!/bin/sh\ncase \"$1\" in\n  --version) echo '2.1.353 (Claude Code)' ;;\n  auth) echo '{\"loggedIn\":true,\"authMethod\":\"claude.ai\",\"email\":\"ana@example.com\"}' ;;\n  *) while read -r line; do :; done ;;\nesac\n";
        w.install_tool("claude", silent);
    });
    let before = o.status();
    o.ask("Claude Code");
    o.until("its start", |s| matches!(s.flow.agent, Agent::Starting { .. }) && !s.busy());
    o.rt.state.send(Event::Stop, None);
    assert_eq!(o.said(), "You stopped Claude Code. It had resolved 0 conflicts.");
    // Stopped before it was even started, while the window still checks it's there.
    o.rt.state.look_for_agent();
    o.ask("Claude Code");
    o.rt.state.send(Event::Stop, None);
    assert_eq!(o.said(), "You stopped Claude Code. It had resolved 0 conflicts.");
    // At work.
    agents::claude(&o.w, true, agents::Agent::Lingers);
    o.until("the next look", |s| !s.busy());
    o.ask("Claude Code");
    o.until("its first words", |s| matches!(&s.flow.agent, Agent::Working { last, .. } if last.contains("Looking")));
    assert!(!o.rt.state.flow.editable(), "nothing else touches the files meanwhile");
    o.rt.state.send(Event::Stop, None);
    assert_eq!(o.said(), "You stopped Claude Code. It had resolved 0 conflicts.");
    assert_eq!(o.status(), before, "it changed nothing");
    assert!(o.rt.state.flow.editable());
}

#[test]
fn an_agent_that_cant_be_used_says_why_and_none_is_put_in_its_place() {
    let mut o = Opened::new(|w| {
        agents::claude(w, false, agents::Agent::Works);
        agents::codex(w, true);
        harness::prefer(w.env(), Harness::ClaudeCode).unwrap();
    });
    assert!(o.button().contains("claude auth login"), "{}", o.button());
    o.ask("Claude Code");
    let said = o.said();
    assert!(said.starts_with("Claude Code couldn't start: ") && said.contains("claude auth login"), "{said}");
    // Settings has Codex now, but it was Claude Code they pressed.
    harness::prefer(o.w.env(), Harness::Codex).unwrap();
    o.rt.state.look_for_agent();
    o.ask("Claude Code");
    assert_eq!(o.said(), "Claude Code couldn't start: Settings › Agents has Codex now. Ask again to use it.");
    o.until("the look after it", |s| !s.busy());
    assert_eq!(o.button(), "Ask Codex to solve 4 conflicts");
}

#[test]
fn a_question_asked_with_the_window_closed_reaches_the_main_window() {
    let mut o = Opened::new(agents::claude_resolver);
    o.ask("Claude Code");
    o.rt.state.send(Event::Close, None);
    o.until("its question", |s| s.solver.asking().is_some());
    let asks = Note::Asks("The agent resolving #118's conflicts needs your answer".to_owned());
    assert!(o.notes.contains(&asks), "{:?}", o.notes);
    let waiting = o.notes.iter().any(|n| matches!(n, Note::Agent(Some(at)) if at.asking));
    assert!(waiting, "its worktree is marked: {:?}", o.notes);
}

#[test]
fn one_agent_at_a_time_works_in_a_worktree() {
    let w = World::new();
    let m = gxm_world::fixtures::mockup(&w);
    agents::claude(&w, true, agents::Agent::Lingers);
    let here = gxm_world::fixtures::worktrees_dir(&w).join("avatar-loading");
    let mut rt = gxm_app::main_app().headless_runtime(gxm_app::SIZE, rune::Env::default());
    rt.state = App::new(w.env().clone());
    let until = |rt: &mut Runtime<App>, what: &str, done: &dyn Fn(&App) -> bool| {
        let started = Instant::now();
        while !done(&rt.state) {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}");
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let ready = |s: &App| s.chats.active().is_some_and(gxm_app::chat::Chat::ready);
    // Agent chat waits while the resolve window's agent has the worktree, and only there.
    rt.state.chat_in(here.clone());
    until(&mut rt, "the chat", &ready);
    let note = |at| rt.state.resolve_link.notes.post(Note::Agent(at));
    note(Some(AgentAt { worktree: here.clone(), asking: false }));
    until(&mut rt, "the resolve window's agent", &|s| s.agent_at.is_some());
    let problem = rt.state.chats.active().and_then(|c| c.problem()).unwrap_or_default().to_owned();
    assert!(problem.contains("resolving conflicts here"), "{problem:?}");
    rt.state.chat_in(m.atlas_web);
    until(&mut rt, "the chat beside it", &ready);
    rt.state.chat_in(here.clone());
    assert!(!ready(&rt.state), "opened again, it still waits");
    rt.state.resolve_link.notes.post(Note::Agent(None));
    until(&mut rt, "its end", &ready);
    // And the resolve window isn't opened where Agent chat's agent is at work.
    let element = |rt: &Runtime<App>, key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key));
    let back = |rt: &mut Runtime<App>| {
        let [x, y, w, h] = element(rt, "agent-back").unwrap().rect;
        let at = (x + w / 2.0, y + h / 2.0);
        rt.pointer_move(at.0, at.1);
        rt.pointer_down(at.0, at.1);
        rt.pointer_up(at.0, at.1);
        rt.frame(1.0 / 60.0);
    };
    let button = |rt: &Runtime<App>| element(rt, &keys::work_action("atlas-web", 118)).and_then(|e| e.help);
    back(&mut rt);
    until(&mut rt, "the work", &|s| s.work_rows().iter().any(|r| r.work.push_target(118).is_ok()));
    let offer = "Merge main into perf/avatar-loading in its worktree, and resolve every conflict";
    assert_eq!(button(&rt).as_deref(), Some(offer));
    rt.state.chat_in(here);
    until(&mut rt, "the chat, to send", &ready);
    let chat = rt.state.chats.active_mut().unwrap();
    chat.flow.prompt = rune::TextEdit::new("Look around.");
    chat.input(gxm_app::chat::Input::Send);
    back(&mut rt);
    let why = "Agent chat is at work in avatar-loading. Let it finish, or stop it, first.";
    assert_eq!(button(&rt).as_deref(), Some(why));
}
