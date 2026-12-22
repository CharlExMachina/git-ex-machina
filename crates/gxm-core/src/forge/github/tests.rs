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
fn every_page_of_checks_asks_the_same_fields() {
    let fields = |q: &str| {
        let at = q.find("__typename").unwrap_or_else(|| panic!("no checks in {q}"));
        let end = q[at..].find("pageInfo").unwrap_or_else(|| panic!("no page info in {q}"));
        q[at..at + end].split_whitespace().collect::<Vec<_>>().join(" ")
    };
    assert_eq!(fields(FULL), fields(CHECK_PAGE));
}

#[test]
fn a_check_is_a_job_to_run_again_only_with_a_workflow_run_and_an_id() {
    let run =
        json!({ "workflowRun": { "databaseId": 30_000_020_200_u64, "event": "push", "workflow": { "name": "CI" } } });
    let job = |id: Value, suite: &Value| {
        let c = check(&json!({ "__typename": "CheckRun", "name": "build", "status": "COMPLETED",
            "conclusion": "FAILURE", "databaseId": id, "checkSuite": suite }));
        (c.job, c.run)
    };
    let ran = Some("30000020200".to_owned());
    assert_eq!(job(json!(400_002_020_125_u64), &run), (Some("400002020125".to_owned()), ran.clone()));
    for unnumbered in [Value::Null, json!(0), json!(-4), json!("400002020125"), json!(4.5)] {
        assert_eq!(job(unnumbered.clone(), &run), (None, ran.clone()), "{unnumbered}");
    }
    let app = json!({ "workflowRun": null });
    assert_eq!(job(json!(500_002_020_127_u64), &app), (None, None), "another app's check run");
}
