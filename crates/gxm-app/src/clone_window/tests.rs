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
    assert_eq!(picker.state.plan().unwrap().0.url, "https://github.com/studio/other.git");
    assert!(picker.find(keys::CLONE_GITHUB).is_some());
}

#[test]
fn the_preview_wraps_at_minimum_size_and_both_actions_are_disabled_until_git_finishes() {
    let w = World::new();
    let main = App::new(w.env().clone());
    let mut rt = window(&w, &main.clone_link);
    rt.update(|s, tx| {
        s.command(Command::Open { into: w.code(), account: None, github_token: None }, tx);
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
        s.command(Command::Open { into: w.env().home.clone(), account: None, github_token: None }, tx);
    });
    assert!(rt.state.shown);
    assert_eq!(rt.state.plan(), original);
}

#[test]
fn a_clone_signs_in_as_the_app_is_signed_in_and_says_why_it_failed() {
    let w = World::new();
    let site = w.repo("github.com", "studio", "site");
    site.commit(gxm_world::fixtures::ANA, w.ago(gxm_world::days(1)), "Scaffold the site", &["index.html"]);
    site.push("main");
    std::fs::remove_dir_all(site.path()).unwrap();
    w.github_over_http();
    // What the app's binary answers git, and an SSH server that knows none of Ana's keys.
    let helper = w.install_tool("helper", "#!/bin/sh\necho username=x-access-token\necho password=$GXM_GITHUB_TOKEN\n");
    let ssh = w.install_tool("ssh", "#!/bin/sh\necho 'git@github.com: Permission denied (publickey).' >&2\nexit 255\n");
    let mut env = w.env().clone().with_git_credential_helper(vec![helper.into()]);
    env.git_vars.push(("GIT_SSH_COMMAND".into(), ssh.into()));
    let mut main = App::new(env.clone());
    let mut rt = window(&w, &main.clone_link);
    rt.state = CloneWindow::new(env, main.clone_link.clone());
    let clone = |rt: &mut Runtime<CloneWindow>, url: &str| {
        rt.update(|s, _| {
            s.url = TextEdit::new(url);
            s.submit();
        });
        let start = Instant::now();
        while rt.state.cloning() {
            assert!(start.elapsed() < Duration::from_secs(20));
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(5));
        }
        rt.state.error.clone()
    };

    main.open_clone();
    settle(&mut rt);
    let signed_out = clone(&mut rt, "studio/site");
    assert_eq!(signed_out.as_deref(), Some("Authentication failed. Sign in to GitHub or check your credentials."));
    let refused = clone(&mut rt, "git@github.com-work:studio/site.git");
    assert_eq!(refused.as_deref(), Some("SSH key was rejected by the remote. Check your SSH key or switch to HTTPS."));
    // Signing in from the main window is enough for the window that's already open.
    main.account_event(AccountEvent::Done(Ok(gxm_core::auth::stored(w.env()))), None);
    settle(&mut rt);
    assert_eq!(clone(&mut rt, "studio/site"), None);
    assert!(w.code().join("site/index.html").exists() && !rt.state.shown);
    assert!(matches!(main.clone_link.done.take().as_slice(), [Ok(_)]));

    // Signing out is too, while the window is closed.
    main.account_event(AccountEvent::Done(Ok(None)), None);
    settle(&mut rt);
    main.open_clone();
    settle(&mut rt);
    rt.update(|s, _| s.into = TextEdit::new("~/again"));
    assert_eq!(clone(&mut rt, "studio/site"), signed_out);

    // Opening the window when the app is already signed in carries the token directly.
    main.env.forge.github_token = gxm_core::auth::token(w.env()).unwrap();
    rt.update(|s, _| s.hide());
    main.open_clone();
    settle(&mut rt);
    rt.update(|s, _| s.into = TextEdit::new("~/fresh"));
    assert_eq!(clone(&mut rt, "studio/site"), None);
    assert!(w.env().home.join("fresh/site/index.html").exists());
}

#[test]
fn https_or_ssh_is_offered_where_there_is_a_choice_and_the_buttons_never_move() {
    let w = World::new();
    w.hub().repositories(&[("studio/site", true)]);
    let mut main = App::new(w.env().clone());
    main.account_event(AccountEvent::Done(Ok(gxm_core::auth::stored(w.env()))), None);
    let mut rt = window(&w, &main.clone_link);
    rt.set_viewport(MIN_SIZE, 1.0);
    main.open_clone();
    settle(&mut rt);
    let rect = |rt: &Runtime<CloneWindow>, key: &str| {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.rect)
    };
    let url = |rt: &Runtime<CloneWindow>| rt.state.plan().map(|(source, _)| source.url);

    rt.update(|s, _| s.selected = Some(0));
    assert_eq!(url(&rt).as_deref(), Some("https://github.com/studio/site.git"));
    rt.update(|s, _| s.set_transport(Transport::Ssh));
    settle(&mut rt);
    assert_eq!(url(&rt).as_deref(), Some("git@github.com:studio/site.git"));
    let (footer, cancel) = (rect(&rt, keys::CLONE_FOOTER).unwrap(), rect(&rt, keys::CLONE_CANCEL).unwrap());
    let (https, ssh) = (rect(&rt, keys::CLONE_HTTPS).unwrap(), rect(&rt, keys::CLONE_SSH).unwrap());
    assert!(https[0] < 24.0 && https[0] + https[2] <= ssh[0] && ssh[0] + ssh[2] < cancel[0], "{https:?} {ssh:?}");

    // Nothing typed yet, and an address with no other form: no choice, and nothing moves.
    rt.update(|s, tx| s.switch(true, tx));
    for (typed, choice) in [
        ("", None),
        ("git@github.com-work:studio/site.git", None),
        ("http://github.com/studio/site", None),
        ("studio/site", Some(Transport::Https)),
        ("git@github.com:studio/site.git", Some(Transport::Ssh)),
    ] {
        rt.update(|s, _| s.url = TextEdit::new(typed));
        settle(&mut rt);
        assert_eq!(rt.state.transport_choice(), choice, "{typed:?}");
        assert_eq!(rect(&rt, keys::CLONE_HTTPS).is_some(), choice.is_some(), "{typed:?}");
        assert_eq!((rect(&rt, keys::CLONE_FOOTER), rect(&rt, keys::CLONE_CANCEL)), (Some(footer), Some(cancel)));
    }
    rt.update(|s, _| s.set_transport(Transport::Https));
    assert_eq!(rt.state.transport_choice(), Some(Transport::Https));
    assert_eq!(url(&rt).as_deref(), Some("https://github.com/studio/site.git"));
    // Switching to GitHub and back keeps the manual address's transport choice.
    rt.update(|s, tx| s.switch(false, tx));
    assert_eq!(rt.state.transport_choice(), Some(Transport::Ssh));
    rt.update(|s, tx| s.switch(true, tx));
    assert_eq!(rt.state.transport_choice(), Some(Transport::Https));
    assert_eq!(url(&rt).as_deref(), Some("https://github.com/studio/site.git"));
    rt.update(|s, _| s.running = s.plan());
    settle(&mut rt);
    assert!(rect(&rt, keys::CLONE_HTTPS).is_none());
    assert_eq!(rect(&rt, keys::CLONE_FOOTER), Some(footer));

    // A window opened afresh starts from HTTPS again.
    rt.update(|s, _| {
        s.running = None;
        s.hide();
    });
    main.open_clone();
    settle(&mut rt);
    assert_eq!(rt.state.transport_choice(), Some(Transport::Https));
}
