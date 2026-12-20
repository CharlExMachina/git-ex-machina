//! How a Codex turn fails, as a person and a script tell it: a limit, a rejected sign-in or
//! anything else, named only by Codex's `codexErrorInfo` and HTTP status, never by its words.

use super::tests::{COMPLETED, Session, THREAD, TURN, elsewhere, events, live, sent};
use crate::harness::session::Said;
use crate::harness::{Cause, Ending, Event, Failure, RuntimeMode};

/// 2030-01-01 00:00 UTC.
const RESET: i64 = 1_893_456_000;

fn error(retry: bool, info: &str, message: &str) -> String {
    format!(
        r#"{{"method":"error","params":{{"threadId":"{THREAD}","turnId":"{TURN}","willRetry":{retry},"error":{{"message":"{message}","codexErrorInfo":{info},"additionalDetails":null}}}}}}"#
    )
}

/// The turn ends `failed` with this `TurnError`.
fn failed(turn_error: &str) -> String {
    COMPLETED.replace(r#""status":"completed","error":null"#, &format!(r#""status":"failed","error":{turn_error}"#))
}

/// What Codex says about the account's allowance; the five-hour window is used up.
fn snapshot(used: u64) -> String {
    format!(
        r#"{{"method":"account/rateLimits/updated","params":{{"rateLimits":{{"limitId":"codex","limitName":null,"primary":{{"usedPercent":{used},"windowDurationMins":300,"resetsAt":{RESET}}},"secondary":{{"usedPercent":40,"windowDurationMins":10080,"resetsAt":1893999999}},"credits":null,"planType":"plus","rateLimitReachedType":"rate_limit_reached"}}}}}}"#
    )
}

fn ending(said: &[Said]) -> Failure {
    match said {
        [.., Said::TurnEnded(Ending::Failed(f))] => f.clone(),
        _ => panic!("the turn didn't fail: {said:?}"),
    }
}

/// The next prompt, as a turn Codex names `turn`.
fn next_turn(s: &mut Session, turn: &str) {
    let start = sent(&s.prompt("Carry on"));
    let answer = format!(
        r#"{{"id":{},"result":{{"turn":{{"id":"{turn}","items":[],"status":"inProgress"}}}}}}"#,
        start[0]["id"]
    );
    assert_eq!(s.feed(&answer), [Said::TurnStarted]);
}

fn reset() -> Option<jiff::Timestamp> {
    Some(jiff::Timestamp::from_second(RESET).unwrap())
}

#[test]
fn a_usage_limit_ends_the_turn_as_a_limit_that_says_when_it_lifts_and_retries_fail_nothing() {
    let mut s = live(RuntimeMode::FullAccess);
    // Rate information and a retry on a rate limit are news, and the turn still completes.
    let told = s.feed_all(&[&snapshot(100), &error(true, r#""rateLimitExceeded""#, "Reconnecting... 1/5")]);
    assert!(
        matches!(&events(&told)[..], [Event::Warning(_), Event::Warning(w)] if w == "Reconnecting... 1/5"),
        "{told:?}"
    );
    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)]);

    // The follow-up runs out: Codex names the limit, and its allowance says when it lifts.
    let second = "01a0d5ed-2222-7032-9a87-707c736491a6";
    next_turn(&mut s, second);
    let limit = "You've hit your usage limit. Try again at 3:05 PM.";
    let at = |frame: &str| elsewhere(frame, THREAD, second);
    assert!(events(&s.feed(&at(&error(false, r#""usageLimitExceeded""#, limit)))).is_empty(), "said once, at the end");
    s.feed(&at(&snapshot(100)));
    // The completion repeats the message and names no cause of its own.
    let f = ending(&s.feed(&at(&failed(&format!(r#"{{"message":"{limit}","codexErrorInfo":"other"}}"#)))));
    assert_eq!(f.cause, Cause::Limit { reset: reset() });
    assert_eq!(f.to_string(), format!("{limit} · resets 2030-01-01 00:00 UTC"));
    assert_eq!(
        Event::TurnEnded(Ending::Failed(f)).line(),
        format!("✗ limit reached: {limit} · resets 2030-01-01 00:00 UTC")
    );
}

#[test]
fn codex_names_the_cause_and_its_words_never_do() {
    let limit = Cause::Limit { reset: None };
    let cases = [
        (r#""usageLimitExceeded""#, limit),
        (r#""rateLimitExceeded""#, limit),
        (r#""organizationSpendLimitExceeded""#, limit),
        (r#"{"responseTooManyFailedAttempts":{"httpStatusCode":429}}"#, limit),
        (r#""unauthorized""#, Cause::SignIn),
        (r#"{"responseStreamConnectionFailed":{"httpStatusCode":401}}"#, Cause::SignIn),
        (r#"{"responseStreamDisconnected":{"httpStatusCode":null}}"#, Cause::Other),
        (r#""serverOverloaded""#, Cause::Other),
        (r#""contextWindowExceeded""#, Cause::Other),
        (r#""other""#, Cause::Other),
        ("null", Cause::Other),
    ];
    for (info, cause) in cases {
        let mut s = live(RuntimeMode::FullAccess);
        let f = ending(
            &s.feed(&failed(&format!(r#"{{"message":"You have hit your usage limit.","codexErrorInfo":{info}}}"#))),
        );
        assert_eq!(f.cause, cause, "{info}");
        assert_eq!(f.why(), "You have hit your usage limit.");
    }
}

#[test]
fn a_completion_that_names_no_cause_takes_the_error_before_it_only_when_it_says_the_same() {
    let mut s = live(RuntimeMode::FullAccess);
    s.feed(&error(false, r#""usageLimitExceeded""#, "You've hit your usage limit."));
    let f = ending(&s.feed(&failed(r#"{"message":"stream disconnected","codexErrorInfo":"other"}"#)));
    assert_eq!((f.cause, f.why()), (Cause::Other, "stream disconnected"));

    let mut s = live(RuntimeMode::FullAccess);
    s.feed(&error(false, r#"{"responseTooManyFailedAttempts":{"httpStatusCode":429}}"#, "exceeded retry limit"));
    let f = ending(&s.feed(&failed("null")));
    assert_eq!((f.cause, f.why()), (Cause::Limit { reset: None }, "exceeded retry limit"));
}

#[test]
fn a_finished_turns_late_limit_and_allowance_never_reach_the_next_turn() {
    let mut s = live(RuntimeMode::FullAccess);
    s.feed(&snapshot(100));
    assert_eq!(s.feed(COMPLETED), [Said::TurnEnded(Ending::Completed)]);
    assert!(events(&s.feed(&error(false, r#""usageLimitExceeded""#, "late"))).is_empty());

    let second = "01a0d5ed-3333-7032-9a87-707c736491a6";
    next_turn(&mut s, second);
    let f = ending(&s.feed(&elsewhere(&failed(r#"{"message":"model gpt-0 is not supported"}"#), THREAD, second)));
    assert_eq!((f.cause, f.why()), (Cause::Other, "model gpt-0 is not supported"));

    let third = "01a0d5ed-4444-7032-9a87-707c736491a6";
    next_turn(&mut s, third);
    let f = ending(&s.feed(&elsewhere(
        &failed(r#"{"message":"limit","codexErrorInfo":"usageLimitExceeded"}"#),
        THREAD,
        third,
    )));
    assert_eq!(f.cause, Cause::Limit { reset: None }, "the first turn's allowance isn't this one's");
}

#[test]
fn what_codex_says_is_scrubbed_and_its_details_follow_once() {
    let mut s = live(RuntimeMode::FullAccess);
    let detailed = r#"{"message":"stream error","codexErrorInfo":"other","additionalDetails":"401 for token=abc123"}"#;
    let f = ending(&s.feed(&failed(detailed)));
    assert_eq!(f.why(), "stream error\n401 for token=[redacted]");
    let mut s = live(RuntimeMode::FullAccess);
    let repeated = r#"{"message":"stream error: boom","codexErrorInfo":"other","additionalDetails":"boom"}"#;
    assert_eq!(ending(&s.feed(&failed(repeated))).why(), "stream error: boom");
    let mut s = live(RuntimeMode::FullAccess);
    let retried = error(true, r#""other""#, "Reconnecting with api_key=sk-live-123");
    assert_eq!(events(&s.feed(&retried)), [Event::Warning("Reconnecting with api_key=[redacted]".to_owned())]);
}
