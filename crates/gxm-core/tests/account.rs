//! GitHub data for the account named in the app, against the world's GitHub.

use gxm_core::{auth, forge::account::GitHubAccount};
use gxm_world::World;

#[test]
fn profile_and_picker_belong_to_the_same_sign_in_and_old_requests_can_stop() {
    let w = World::new();
    let mut env = w.env().clone();
    env.forge.github_token = Some("unrelated GH_TOKEN".into());
    let (user, token) = auth::stored(&env).unwrap();
    let account = GitHubAccount::new(&env, user, token);
    assert!(account.avatar(&env).unwrap().starts_with(b"\x89PNG"));

    w.hub().repositories(&[("ana-ruiz/a", false), ("studio/a", true), ("studio/b", true)]);
    let mut names = Vec::new();
    account
        .repositories(&env, |page| {
            names.extend(page.into_iter().map(|r| (r.full_name, r.private)));
            false
        })
        .unwrap();
    assert_eq!(names, [("ana-ruiz/a".into(), false), ("studio/a".into(), true)]);

    let other = serde_json::json!({
        "data": { "viewer": { "login": "another", "avatarUrl": format!("{}/avatar.png", w.hub().url()) } }
    })
    .to_string();
    w.hub().script("ViewerAvatar", Some(&other));
    w.hub().script("CloneRepositories", Some(&other));
    assert!(account.avatar(&env).is_none());
    let err = account.repositories(&env, |_| panic!("wrong account")).unwrap_err();
    assert!(err.to_string().contains("account changed"));
}

#[test]
fn a_broken_cursor_cannot_keep_requesting_the_same_page() {
    let w = World::new();
    let (user, token) = auth::stored(w.env()).unwrap();
    let account = GitHubAccount::new(w.env(), user, token);
    w.hub().script(
        "CloneRepositories",
        Some(
            r#"{"data":{"viewer":{"login":"ana-ruiz","repositories":{
        "nodes":[{"nameWithOwner":"studio/site","isPrivate":true}],"pageInfo":{"hasNextPage":true,"endCursor":"again"}
    }}}}"#,
        ),
    );
    let mut received = 0;
    let err = account
        .repositories(w.env(), |page| {
            received += page.len();
            received < 2
        })
        .unwrap_err();
    assert!(err.to_string().contains("cursor"));
    assert_eq!(received, 1);
}
