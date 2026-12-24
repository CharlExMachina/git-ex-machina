//! Cases involving more than one active window or viewport size.

use std::time::{Duration, Instant};

use gxm_world::World;
use rune::Runtime;

use super::*;
use crate::account::AccountEvent;

fn window(w: &World, link: &CloneLink) -> Runtime<CloneWindow> {
    let mut rt = app(link.clone()).headless_runtime(SIZE, rune::Env::default());
    rt.state = CloneWindow::new(w.env().clone(), link.clone());
    rt
}

fn settle(rt: &mut Runtime<CloneWindow>) {
    let start = Instant::now();
    while rt.state.busy() {
        assert!(start.elapsed() < Duration::from_secs(5));
        rt.frame(1.0 / 60.0);
        std::thread::sleep(Duration::from_millis(1));
    }
    rt.frame(1.0 / 60.0);
}

#[test]
fn an_open_picker_follows_the_app_account_and_forgets_private_results_on_sign_out() {
    let w = World::new();
    let mut env = w.env().clone();
    env.forge.github_token = Some("a different account's environment token".into());
    w.hub().repositories(&[("studio/private", true)]);
    let mut main = App::new(env);
    let signed_in = || AccountEvent::Done(Ok(gxm_core::auth::stored(w.env())));
    main.account_event(signed_in(), None);
    let mut picker = window(&w, &main.clone_link);
    main.open_clone();
    settle(&mut picker);
    assert_eq!(picker.state.repos[0].full_name, "studio/private");
    picker.update(|s, _| s.selected = Some(0));
    assert!(picker.state.plan().is_some());
    main.account_event(AccountEvent::Done(Ok(None)), None);
    settle(&mut picker);
    assert!(picker.state.repos.is_empty());
    assert!(picker.state.plan().is_none());
    assert!(picker.find(keys::CLONE_REPOS).is_none());
    assert!(picker.find(keys::CLONE_URL).is_some());

    // A late sign-in should not throw away an address someone already typed.
    picker.update(|s, _| s.url = TextEdit::new("studio/other"));
    main.account_event(signed_in(), None);
    settle(&mut picker);
    assert_eq!(picker.state.plan().unwrap().0.url, "git@github.com:studio/other.git");
    assert!(picker.find(keys::CLONE_GITHUB).is_some());
}

#[test]
fn the_preview_wraps_at_minimum_size_and_both_actions_are_disabled_until_git_finishes() {
    let w = World::new();
    let main = App::new(w.env().clone());
    let mut rt = window(&w, &main.clone_link);
    rt.update(|s, tx| {
        s.command(Command::Open { into: w.code(), account: None }, tx);
        s.url = TextEdit::new("studio/field-notes-from-the-expedition-to-the-south-atlantic-and-the-pacific");
        s.into = TextEdit::new("~/code/studio/season-2026/field-notes");
    });
    let name = "field-notes-from-the-expedition";
    let measure = |rt: &Runtime<CloneWindow>| {
        rt.elements()
            .into_iter()
            .filter(|e| e.path.contains(keys::CLONE_PLAN) && e.text.as_ref().is_some_and(|v| v.contains(name)))
            .map(|e| e.rect)
            .collect::<Vec<_>>()
    };
    rt.set_viewport(MIN_SIZE, 1.0);
    settle(&mut rt);
    let narrow = measure(&rt);
    assert_eq!(narrow.len(), 2);
    assert!(narrow.iter().all(|r| r[0] + r[2] <= MIN_SIZE.0 && r[3] > 18.0), "{narrow:?}");
    rt.set_viewport((1100.0, 500.0), 1.0);
    settle(&mut rt);
    let wide = measure(&rt);
    assert_eq!(wide.len(), 2);
    assert!(wide.iter().zip(narrow).all(|(w, n)| w[3] < n[3]), "{wide:?}");

    rt.update(|s, _| s.running = s.plan());
    settle(&mut rt);
    let tree = rt.accessibility_tree();
    for key in [keys::CLONE_CONFIRM, keys::CLONE_CANCEL] {
        let action = tree.nodes.iter().find(|(_, node)| node.author_id() == Some(key)).unwrap();
        assert!(action.1.is_disabled(), "{key}");
    }
    assert!(rt.elements().iter().any(|e| e.role == "progressbar" && e.path.contains(keys::CLONE_CONFIRM)));
    assert!(rt.elements().iter().filter(|e| e.key.as_deref() == Some(keys::CLONE_INTO)).all(|e| e.inert));
    let original = rt.state.plan();
    rt.update(|s, tx| {
        s.cancel(tx);
        assert!(s.shown);
        s.hide();
        s.command(Command::Open { into: w.env().home.clone(), account: None }, tx);
    });
    assert!(rt.state.shown);
    assert_eq!(rt.state.plan(), original);
}
