use super::super::model::{AskedTeam, Decision, MergeState, Mergeable, ReviewStatus};
use super::*;

fn page(more: bool, cursor: Option<&str>, nodes: usize) -> Value {
    json!({ "nodes": vec![json!({}); nodes], "pageInfo": { "hasNextPage": more, "endCursor": cursor } })
}

#[test]
fn pages_end_on_the_last_and_refuse_to_go_round_in_circles() {
    let mut pages = Pages::default();
    assert_eq!(pages.after(&page(true, Some("a"), 1)), Ok(Some("a".to_owned())));
    assert_eq!(pages.after(&page(true, Some("b"), 1)), Ok(Some("b".to_owned())));
    assert!(matches!(pages.after(&page(true, Some("a"), 1)), Err(ForgeError::Parse(_))), "back to a page");
    assert_eq!(Pages::default().after(&page(false, None, 1)), Ok(None));
    assert!(Pages::default().after(&Value::Null).is_err(), "a missing page cannot end a list");
    for broken in [page(true, None, 1), page(true, Some(""), 1), page(true, Some("c"), 0)] {
        assert!(matches!(Pages::default().after(&broken), Err(ForgeError::Parse(_))), "{broken}");
    }
}

#[test]
fn every_page_of_a_list_asks_the_same_fields() {
    let fields = |q: &str, connection: &str| {
        let from = q.find(connection).unwrap_or_else(|| panic!("no {connection} in {q}"));
        let at = from + q[from..].find("nodes").unwrap_or_else(|| panic!("no nodes in {q}"));
        let end = q[at..].find("pageInfo").unwrap_or_else(|| panic!("no page info in {q}"));
        q[at..at + end].split_whitespace().collect::<Vec<_>>().join(" ")
    };
    assert_eq!(fields(FULL, "contexts("), fields(CHECK_PAGE, "contexts("));
    assert_eq!(fields(FULL, "reviewThreads("), fields(THREAD_PAGE, "reviewThreads("));
}

#[test]
fn a_teams_name_can_be_left_out_of_the_question() {
    assert_eq!(FULL.matches(TEAM).count(), 2, "in the requests and in when they were made");
    assert!(!FULL.replace(TEAM, "").contains("Team"));
}

#[test]
fn a_check_is_a_job_to_run_again_only_with_a_workflow_run_and_an_id() {
    let run =
        json!({ "workflowRun": { "databaseId": 30_000_020_200_u64, "event": "push", "workflow": { "name": "CI" } } });
    let job = |id: Value, suite: &Value| {
        let c = check(&json!({ "__typename": "CheckRun", "name": "build", "status": "COMPLETED",
            "conclusion": "FAILURE", "databaseId": id, "checkSuite": suite }));
        (c.job.map(|j| j.to_string()), c.run)
    };
    let ran = Some("30000020200".to_owned());
    assert_eq!(job(json!(400_002_020_125_u64), &run), (Some("400002020125".to_owned()), ran.clone()));
    for unnumbered in [Value::Null, json!(0), json!(-4), json!("400002020125"), json!(4.5)] {
        assert_eq!(job(unnumbered.clone(), &run), (None, ran.clone()), "{unnumbered}");
    }
    let app = json!({ "workflowRun": null });
    assert_eq!(job(json!(500_002_020_127_u64), &app), (None, None), "another app's check run");
}

/// A pull request as GitHub answers it once Lea asked for changes, commented since, and was asked
/// again, and a team the token can't see was asked too. `latestReviews` shows none of the first.
fn answered() -> Value {
    let who = |login: &str| json!({ "login": login, "name": null });
    let review = |login: &str, state: &str, at: &str| json!({ "author": who(login), "state": state, "submittedAt": at, "commit": { "oid": "c1" } });
    json!({
        "number": 1, "title": "Add sums", "state": "OPEN", "isDraft": false, "url": "u", "headRefName": "feat/sums",
        "headRefOid": "c2", "baseRefName": "main", "isCrossRepository": false,
        "headRepository": { "nameWithOwner": "studio/calc" }, "mergeCommit": null, "author": who("ana-ruiz"),
        "id": "PR_1", "body": "", "createdAt": "2026-11-01T09:00:00Z", "mergeable": "MERGEABLE",
        "mergeStateStatus": "BLOCKED", "reviewDecision": "CHANGES_REQUESTED", "commits": { "totalCount": 2 },
        "reviewRequests": { "nodes": [
            { "requestedReviewer": { "__typename": "User", "login": "lea-brandt", "name": null } },
            { "requestedReviewer": null },
            { "requestedReviewer": { "__typename": "Bot", "login": "copilot" } },
        ] },
        "timelineItems": { "nodes": [
            { "createdAt": "2026-11-02T09:00:00Z", "requestedReviewer": { "__typename": "User", "login": "lea-brandt" } },
            { "createdAt": "2026-11-05T09:00:00Z", "requestedReviewer": { "__typename": "User", "login": "lea-brandt" } },
            { "createdAt": "2026-11-05T09:00:00Z", "requestedReviewer": null },
            {},
        ] },
        "latestReviews": { "nodes": [review("kenji-mori", "COMMENTED", "2026-11-04T09:00:00Z")] },
        "latestOpinionatedReviews": { "nodes": [
            review("lea-brandt", "CHANGES_REQUESTED", "2026-11-03T09:00:00Z"),
            review("kenji-mori", "APPROVED", "2026-11-03T09:00:00Z"),
            review("jo", "DISMISSED", "2026-11-03T09:00:00Z"),
        ] },
        "viewerLatestReview": null, "reviews": { "nodes": [] }, "comments": { "nodes": [] },
        "reviewThreads": { "nodes": [], "pageInfo": { "hasNextPage": false, "endCursor": null } },
    })
}

#[test]
fn a_verdict_stands_through_later_comments_and_requests() {
    let p = pull(&answered(), Ok(Vec::new()), Ok(Vec::new())).unwrap();
    let who: Vec<_> = p.reviewers.iter().map(|r| (r.user.login.as_str(), r.status, r.verdict)).collect();
    assert_eq!(
        who,
        [
            ("kenji-mori", ReviewStatus::Approved, Some(Verdict::Approve)),
            ("lea-brandt", ReviewStatus::Requested, Some(Verdict::RequestChanges)),
            ("copilot", ReviewStatus::Requested, None),
        ]
    );
    assert_eq!(p.reviewers[1].requested_at, "2026-11-05T09:00:00Z".parse().ok(), "the last time Lea was asked");
    assert_eq!(p.teams, [AskedTeam { name: None, requested_at: None }]);
    assert_eq!((p.decision, p.merge_state), (Some(Decision::ChangesRequested), MergeState::Blocked));
}

/// What GitHub hasn't said, or says in a word we don't know, is never read as a yes.
#[test]
fn what_github_doesnt_say_isnt_read_as_ready_or_approved() {
    let with = |field: &str, value: Value| {
        let mut v = answered();
        v[field] = value;
        pull(&v, Ok(Vec::new()), Ok(Vec::new()))
    };
    for (said, read) in [
        (json!("CLEAN"), MergeState::Ready),
        (json!("HAS_HOOKS"), MergeState::Ready),
        (json!("UNSTABLE"), MergeState::Unstable),
        (json!("BEHIND"), MergeState::Behind),
        (json!("DIRTY"), MergeState::Blocked),
        (json!("DRAFT"), MergeState::Blocked),
        (json!("UNKNOWN"), MergeState::Unknown),
        (json!("SOMETHING_NEW"), MergeState::Unknown),
        (Value::Null, MergeState::Unknown),
    ] {
        assert_eq!(with("mergeStateStatus", said.clone()).unwrap().merge_state, read, "{said}");
    }
    assert_eq!(with("mergeable", json!("UNKNOWN")).unwrap().mergeable, Mergeable::Unknown);
    assert_eq!(with("reviewDecision", Value::Null).unwrap().decision, None);
    assert_eq!(with("reviewDecision", json!("SOMETHING_NEW")).unwrap().decision, Some(Decision::ReviewRequired));
    for (field, value) in [("state", Value::Null), ("state", json!(7)), ("latestOpinionatedReviews", Value::Null)] {
        assert!(matches!(with(field, value), Err(ForgeError::Parse(_))), "{field}");
    }
}
