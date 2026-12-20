//! How a Claude Code turn fails, as a person and a script tell it: a limit, a rejected sign-in
//! or anything else, named only by Claude Code's frames and statuses, never by its words.

use serde_json::{Value, json};

use super::Stream;
use crate::harness::session::{Protocol, Said};
use crate::harness::{Cause, Command, Ending, Event, Failure};

const SESSION: &str = "473fb58f-85a3-4f21-b9d3-b1fdf5ef41f9";
/// 2030-01-01 00:00 UTC.
const RESET: i64 = 1_893_456_000;
const LIMITED: &str = "You've hit your limit · resets 12am (UTC)";

fn init() -> Value {
    json!({"type":"system","subtype":"init","session_id":SESSION,"model":"claude-sonnet-4-6","tools":[]})
}

fn blocked(window: &str, overage: &str) -> Value {
    json!({"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":window,"resetsAt":RESET,"overageStatus":overage},"session_id":SESSION})
}

/// The reply Claude Code makes up for a request the API refused.
fn refused(error: &str, text: &str) -> Value {
    json!({"type":"assistant","message":{"id":"msg_x","model":"<synthetic>","role":"assistant","content":[{"type":"text","text":text}]},"parent_tool_use_id":null,"error":error,"session_id":SESSION})
}

fn result(status: Value, reason: Value, text: &str) -> Value {
    json!({"type":"result","subtype":"success","is_error":true,"api_error_status":status,"terminal_reason":reason,"result":text,"session_id":SESSION})
}

fn feed(s: &mut Stream, frames: &[Value]) -> Vec<Said> {
    frames.iter().flat_map(|f| s.line(&f.to_string())).collect()
}

fn ending(said: &[Said]) -> Failure {
    match said {
        [.., Said::TurnEnded(Ending::Failed(f))] => f.clone(),
        _ => panic!("the turn didn't fail: {said:?}"),
    }
}

fn reset() -> Option<jiff::Timestamp> {
    Some(jiff::Timestamp::from_second(RESET).unwrap())
}

fn texts(said: &[Said]) -> Vec<String> {
    said.iter()
        .filter_map(|s| match s {
            Said::Event(Event::Text(t) | Event::Message { text: t, .. }) => Some(t.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_blocked_account_ends_the_turn_as_a_limit_once_with_when_it_lifts() {
    let mut s = Stream::new("Resolve the conflicts");
    let said = feed(
        &mut s,
        &[
            init(),
            blocked("five_hour", "rejected"),
            refused("rate_limit", LIMITED),
            result(json!(429), json!("api_error"), LIMITED),
        ],
    );
    assert!(texts(&said).is_empty(), "the refusal is the failure, not the agent's words: {said:?}");
    let warned = said.iter().filter(|s| matches!(s, Said::Event(Event::Warning(_)))).count();
    assert_eq!(warned, 1, "{said:?}");
    let f = ending(&said);
    assert_eq!(f.cause, Cause::Limit { reset: reset() });
    assert_eq!(
        Event::TurnEnded(Ending::Failed(f)).line(),
        format!("✗ limit reached: {LIMITED} · resets 2030-01-01 00:00 UTC")
    );
}

#[test]
fn a_retry_that_waits_for_a_limit_says_when_and_the_turn_still_completes() {
    let mut s = Stream::new("Resolve the conflicts");
    let wait = json!({"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":60000,"error_status":429,"error":"rate_limit","usage_limit":{"rate_limit_type":"five_hour","resets_at":RESET},"session_id":SESSION});
    let plain = json!({"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,"retry_delay_ms":500,"error_status":529,"error":"overloaded","session_id":SESSION});
    let done = json!({"type":"result","subtype":"success","is_error":false,"api_error_status":null,"result":"Resolved.","session_id":SESSION});
    let said = feed(&mut s, &[init(), wait, plain, done]);
    assert_eq!(
        said[2..],
        [
            Said::Event(Event::Warning(
                "Claude usage limit reached · 5 hours · resets 2030-01-01 00:00 UTC. Claude Code tries again then."
                    .into()
            )),
            Said::Event(Event::Warning("Claude Code is retrying a request.".into())),
            Said::Event(Event::Text("Resolved.".into())),
            Said::TurnEnded(Ending::Completed),
        ]
    );
}

#[test]
fn claude_code_names_the_cause_and_its_words_never_do() {
    let limit = Cause::Limit { reset: None };
    let unrated = || refused("rate_limit", LIMITED);
    let signed_out = || refused("authentication_failed", "Please run /login");
    let null = || json!(null);
    let api = || json!("api_error");
    let cases: [(&str, Vec<Value>, Cause); 10] = [
        ("429", vec![result(json!(429), api(), "API Error: 429")], limit),
        ("a refused request", vec![unrated(), result(null(), api(), LIMITED)], limit),
        (
            "a blocked window",
            vec![blocked("seven_day", "rejected"), result(null(), json!("blocking_limit"), "x")],
            Cause::Limit { reset: reset() },
        ),
        ("401", vec![result(json!(401), api(), "Failed to authenticate. API Error: 401")], Cause::SignIn),
        ("a refused sign-in", vec![signed_out(), result(null(), api(), "Please run /login")], Cause::SignIn),
        ("403 is no sign-in", vec![signed_out(), result(json!(403), api(), "Forbidden")], Cause::Other),
        ("prose", vec![result(null(), api(), "Claude AI usage limit reached|1893456000")], Cause::Other),
        ("another stop", vec![unrated(), result(null(), json!("max_turns"), "Reached max turns")], Cause::Other),
        (
            "extra usage",
            vec![blocked("five_hour", "allowed"), result(null(), api(), "API Error: Connection error.")],
            Cause::Other,
        ),
        ("overloaded", vec![result(json!(529), api(), "API Error: 529 Overloaded")], Cause::Other),
    ];
    for (case, frames, cause) in cases {
        let mut s = Stream::new("Resolve the conflicts");
        let frames: Vec<Value> = std::iter::once(init()).chain(frames).collect();
        assert_eq!(ending(&feed(&mut s, &frames)).cause, cause, "{case}");
    }
    // A refusal Claude Code reports as a success is no success, and its words are said once.
    let mut s = Stream::new("Resolve the conflicts");
    let quiet = json!({"type":"result","subtype":"success","is_error":false,"api_error_status":429,"result":LIMITED,"session_id":SESSION});
    let said = feed(&mut s, &[init(), quiet]);
    assert!(texts(&said).is_empty(), "{said:?}");
    assert_eq!(ending(&said).cause, limit);
}

#[test]
fn a_finished_turns_limit_never_reaches_the_follow_up() {
    let mut s = Stream::new("Resolve the conflicts");
    let first = feed(&mut s, &[init(), blocked("five_hour", "rejected"), result(json!(429), api_error(), LIMITED)]);
    assert!(matches!(ending(&first).cause, Cause::Limit { .. }));
    // Late news about the allowance, between turns, is the finished turn's.
    feed(&mut s, &[blocked("five_hour", "rejected")]);

    assert!(matches!(&s.command(Command::Prompt("Try again".into()))[..], [Said::Reply(_), ..]));
    let next = feed(&mut s, &[init(), result(json!(null), api_error(), "API Error: Connection error. token=abc123")]);
    let f = ending(&next);
    assert_eq!((f.cause, f.why()), (Cause::Other, "API Error: Connection error. token=[redacted]"));

    // A refused request the next reply recovers from doesn't decide either.
    s.command(Command::Prompt("Once more".into()));
    let recovered = feed(
        &mut s,
        &[
            init(),
            refused("rate_limit", LIMITED),
            json!({"type":"assistant","message":{"id":"msg_y","content":[{"type":"text","text":"Back."}]},"session_id":SESSION}),
            result(json!(null), api_error(), "API Error: 500"),
        ],
    );
    assert_eq!(ending(&recovered).cause, Cause::Other);
}

fn api_error() -> Value {
    json!("api_error")
}
