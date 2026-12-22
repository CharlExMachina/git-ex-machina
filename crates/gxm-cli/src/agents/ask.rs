//! An agent's request, put to the person at the terminal one line at a time. Nothing is
//! allowed without a typed choice: an empty or unclear line asks again.

use std::collections::BTreeMap;

use gxm_core::harness::{Answer, ApprovalKind, Ask, AskId, Grants, Question, Request};

use super::screen::exact;

/// A request being answered, and how far through its questions the person is.
pub struct Asking {
    ask: Ask,
    /// A denial here can tell the agent why.
    reasons: bool,
    at: usize,
    answers: BTreeMap<String, Vec<String>>,
}

pub enum Taken {
    Answer(Answer),
    /// The next question, to show.
    Next(String),
    /// Why that line isn't an answer.
    Again(String),
}

impl Asking {
    /// `reasons`: the agent accepts [`Answer::DenyWithReason`].
    pub fn new(ask: Ask, reasons: bool) -> Asking {
        Asking { reasons: reasons && ask.takes_reason(), ask, at: 0, answers: BTreeMap::new() }
    }

    pub fn hidden(&self) -> bool {
        matches!(&self.ask.request, Request::Questions(qs) if qs.get(self.at).is_some_and(|q| q.secret))
    }

    pub fn said(&self, answer: &Answer) -> &'static str {
        if matches!(answer, Answer::Allow)
            && matches!(self.ask.request, Request::Approval { kind: ApprovalKind::Permissions, .. })
        {
            "  allowed for this turn"
        } else {
            said(answer)
        }
    }

    pub fn dismiss(&self) -> Answer {
        self.ask.dismissal()
    }

    /// Whether a line reads as an answer to this rather than as a message: one of an approval's
    /// few words, or a question's numbers. Whatever was typed for a private question counts.
    pub fn could_mean(&self, line: &str) -> bool {
        let line = line.trim().to_lowercase();
        let mut words = line.split([' ', ',']);
        match self.ask.request {
            Request::Questions(_) => self.hidden() || words.all(|w| w.is_empty() || w.parse::<usize>().is_ok()),
            Request::Approval { .. } => {
                matches!(line.as_str(), "a" | "allow" | "s" | "session" | "always")
                    || matches!(words.next(), Some("d" | "deny"))
            }
        }
    }

    pub fn id(&self) -> AskId {
        self.ask.id
    }

    /// The request in full, with the choices it offers.
    pub fn show(&self, agent: &str) -> String {
        match &self.ask.request {
            Request::Approval { kind, detail, grants } => {
                let mut text = approval(agent, *kind, detail);
                if grants.once() {
                    text.push_str(if *kind == ApprovalKind::Permissions {
                        "  a  allow for this turn\n"
                    } else {
                        "  a  allow once\n"
                    });
                }
                if grants.session() {
                    text.push_str("  s  allow for the rest of this session\n");
                }
                if grants.always() {
                    text.push_str("  always  allow in this and future sessions\n");
                }
                text.push_str(if self.reasons { "  d  deny, or d REASON to tell it why" } else { "  d  deny" });
                text
            }
            Request::Questions(qs) => self.question(qs),
        }
    }

    /// The request as a transcript records it, and the answer of a person who isn't there: no,
    /// without granting anything.
    pub fn unattended(&self, agent: &str) -> (String, Answer) {
        const NO_ONE: &str = "no one is at the terminal to answer";
        match &self.ask.request {
            Request::Approval { kind, detail, .. } => {
                (format!("{}  denied: {NO_ONE}", approval(agent, *kind, detail)), Answer::Deny)
            }
            Request::Questions(qs) => {
                let asked: String = qs.iter().map(|q| format!("? {}\n", q.prompt)).collect();
                (format!("{asked}  dismissed: {NO_ONE}"), Answer::Cancel)
            }
        }
    }

    /// What to type, after other output has pushed the request up the screen.
    pub fn hint(&self) -> &'static str {
        match &self.ask.request {
            Request::Approval { grants: Grants::OnceOrSession, .. } => "a, s or d › ",
            Request::Approval { grants: Grants::Once, .. } => "a or d › ",
            Request::Approval { grants: Grants::Session, .. } => "s or d › ",
            Request::Approval { grants: Grants::OnceOrAlways { session: false }, .. } => "a, always or d › ",
            Request::Approval { grants: Grants::OnceOrAlways { session: true }, .. } => "a, s, always or d › ",
            Request::Questions(_) => "› ",
        }
    }

    pub fn take(&mut self, line: &str) -> Taken {
        let line = if self.hidden() { line } else { line.trim() };
        match &self.ask.request {
            Request::Approval { .. }
                if let Some((word, why)) = line.split_once(char::is_whitespace)
                    && matches!(word.to_lowercase().as_str(), "d" | "deny") =>
            {
                if self.reasons {
                    Taken::Answer(Answer::DenyWithReason(why.trim().to_owned()))
                } else {
                    Taken::Again("This agent can't hear a reason: type d to deny".to_owned())
                }
            }
            Request::Approval { grants, .. } => match line.to_lowercase().as_str() {
                "a" | "allow" if grants.once() => Taken::Answer(Answer::Allow),
                "s" | "session" if grants.session() => Taken::Answer(Answer::AllowSession),
                "always" if grants.always() => Taken::Answer(Answer::AllowAlways),
                "d" | "deny" => Taken::Answer(Answer::Deny),
                _ if grants.always() => {
                    Taken::Again("Choose a listed option. Type always in full to include future sessions.".into())
                }
                "s" | "session" => Taken::Again("This can't be allowed for the whole session: a or d".to_owned()),
                _ if !grants.once() => Taken::Again("Type s for this session, or d to deny".into()),
                _ if grants.session() => {
                    Taken::Again("Type a to allow once, s for this session, or d to deny".to_owned())
                }
                _ => Taken::Again("Type a to allow once, or d to deny".to_owned()),
            },
            Request::Questions(qs) => {
                let Some(q) = qs.get(self.at) else { return Taken::Answer(Answer::Cancel) };
                let answer = if line.is_empty() && !q.required { Ok(Vec::new()) } else { pick(q, line) };
                match answer {
                    Err(why) => Taken::Again(why),
                    Ok(values) => {
                        if !values.is_empty() {
                            self.answers.insert(q.id.clone(), values);
                        }
                        self.at += 1;
                        if self.at < qs.len() {
                            return Taken::Next(self.question(qs));
                        }
                        let answer = Answer::Submit(std::mem::take(&mut self.answers));
                        // Never leave the agent waiting on an answer it would refuse.
                        Taken::Answer(if self.ask.accepts(&answer) { answer } else { Answer::Cancel })
                    }
                }
            }
        }
    }

    fn question(&self, qs: &[Question]) -> String {
        let Some(q) = qs.get(self.at) else { return String::new() };
        let mut text = if qs.len() > 1 {
            format!("? ({}/{}) {}\n", self.at + 1, qs.len(), q.prompt)
        } else {
            format!("? {}\n", q.prompt)
        };
        for (n, o) in q.options.iter().enumerate() {
            match o.description.trim() {
                "" => text.push_str(&format!("  {}  {}\n", n + 1, o.label)),
                d => text.push_str(&format!("  {}  {} · {d}\n", n + 1, o.label)),
            }
        }
        text.push_str(match (q.options.is_empty(), q.multiple, q.free_text) {
            (true, _, true) => "  Type your answer",
            (true, _, false) => "  It offers nothing to choose: /cancel dismisses it",
            (false, false, false) => "  Type a number",
            (false, true, false) => "  Type one or more numbers, like 1 3",
            (false, false, true) => "  Type a number, or your own answer",
            (false, true, true) => "  Type one or more numbers, or your own answer",
        });
        if !q.required {
            text.push_str(" or press Enter to skip");
        }
        if q.secret {
            text.push_str(" (input hidden)");
        }
        text
    }
}

fn approval(agent: &str, kind: ApprovalKind, detail: &str) -> String {
    let mut text = format!("✋ {agent} asks {}:\n", wants(kind));
    let detail = if detail.trim().is_empty() { "(it gave no details)" } else { detail };
    for line in exact(detail).lines() {
        text.push_str(&format!("    {line}\n"));
    }
    text
}

fn said(answer: &Answer) -> &'static str {
    match answer {
        Answer::Allow => "  allowed once",
        Answer::AllowSession => "  allowed for the rest of this session",
        Answer::AllowAlways => "  allowed in this and future sessions",
        Answer::Deny => "  denied",
        Answer::DenyWithReason(_) => "  denied, and told why",
        Answer::Cancel => "  dismissed",
        Answer::Submit(_) => "  answered",
    }
}

fn wants(kind: ApprovalKind) -> &'static str {
    match kind {
        ApprovalKind::Command => "to run a command",
        ApprovalKind::Edit => "to change files",
        ApprovalKind::Permissions => "for more permissions",
        ApprovalKind::Tool => "to use a tool",
        ApprovalKind::Elicitation => "for your approval",
    }
}

/// The options a line picks by number, or the line itself where the question takes any answer.
fn pick(q: &Question, line: &str) -> Result<Vec<String>, String> {
    if q.options.is_empty() && !q.free_text {
        return Err("This question offers nothing to choose: /cancel dismisses it".to_owned());
    }
    if line.is_empty() {
        return Err("Type an answer, or /cancel to dismiss the question".to_owned());
    }
    let numbers: Option<Vec<usize>> = line
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().ok().filter(|n| (1..=q.options.len()).contains(n)))
        .collect();
    match numbers {
        Some(ns) if !ns.is_empty() && (q.multiple || ns.len() == 1) => {
            let mut labels: Vec<String> = Vec::new();
            for label in ns.into_iter().map(|n| &q.options[n - 1].label) {
                if !labels.contains(label) {
                    labels.push(label.clone());
                }
            }
            Ok(labels)
        }
        _ if q.free_text => Ok(vec![line.to_owned()]),
        Some(ns) if ns.len() > 1 => Err("Choose one number".to_owned()),
        _ => Err(format!("Type a number from 1 to {}", q.options.len())),
    }
}

#[cfg(test)]
mod tests {
    use gxm_core::harness::Choice;

    use super::*;

    fn approval(allow_session: bool) -> Asking {
        Asking::new(push(ApprovalKind::Command, allow_session), false)
    }

    fn push(kind: ApprovalKind, allow_session: bool) -> Ask {
        let detail = "git push --force \\\n  origin main".to_owned();
        Ask {
            id: AskId::fresh(),
            request: Request::Approval { kind, detail, grants: Grants::with_session(allow_session) },
        }
    }

    fn answer(a: &mut Asking, line: &str) -> Result<Answer, String> {
        match a.take(line) {
            Taken::Answer(answer) => Ok(answer),
            Taken::Next(text) | Taken::Again(text) => Err(text),
        }
    }

    #[test]
    fn allowing_future_sessions_needs_the_full_word_and_an_explicit_offer() {
        assert!(answer(&mut approval(true), "always").is_err());
        for session in [false, true] {
            let mut a = Asking::new(
                Ask {
                    id: AskId::fresh(),
                    request: Request::Approval {
                        kind: ApprovalKind::Tool,
                        detail: "List designs".into(),
                        grants: Grants::OnceOrAlways { session },
                    },
                },
                false,
            );
            assert!(a.show("Codex").contains("future sessions"));
            assert_eq!(a.hint().contains("s, always"), session);
            assert_eq!(answer(&mut a, "s").is_ok(), session);
            assert!(answer(&mut a, "alw").is_err());
            assert_eq!(answer(&mut a, "a"), Ok(Answer::Allow));
            assert_eq!(answer(&mut a, "deny"), Ok(Answer::Deny));
            assert_eq!(answer(&mut a, "always"), Ok(Answer::AllowAlways));
        }
    }

    #[test]
    fn an_approval_shows_the_whole_command_and_only_the_choices_offered() {
        let mut once = approval(false);
        assert_eq!(
            once.show("Codex"),
            "✋ Codex asks to run a command:\n    git push --force \\\n      origin main\n  a  allow once\n  d  deny"
        );
        assert_eq!(answer(&mut once, ""), Err("Type a to allow once, or d to deny".to_owned()));
        assert_eq!(answer(&mut once, "s"), Err("This can't be allowed for the whole session: a or d".to_owned()));
        assert_eq!(answer(&mut once, "yes"), Err("Type a to allow once, or d to deny".to_owned()));
        assert_eq!(answer(&mut once, " A "), Ok(Answer::Allow));
        let mut session = approval(true);
        assert!(session.show("Codex").contains("  s  allow for the rest of this session\n"));
        assert_eq!(answer(&mut session, "s"), Ok(Answer::AllowSession));
        assert_eq!(answer(&mut session, "deny"), Ok(Answer::Deny));
        assert_eq!(
            answer(&mut session, "d use a branch"),
            Err("This agent can't hear a reason: type d to deny".into())
        );
    }

    #[test]
    fn a_denial_can_say_why_where_the_agent_hears_it() {
        let mut command = Asking::new(push(ApprovalKind::Command, false), true);
        assert!(command.show("Claude Code").ends_with("  a  allow once\n  d  deny, or d REASON to tell it why"));
        assert_eq!(
            answer(&mut command, "  Deny   Push to a branch: main is protected  "),
            Ok(Answer::DenyWithReason("Push to a branch: main is protected".into()))
        );
        assert_eq!(answer(&mut command, "D"), Ok(Answer::Deny));
        assert_eq!(command.said(&Answer::DenyWithReason("why".into())), "  denied, and told why");
        let mut link = Asking::new(push(ApprovalKind::Elicitation, false), true);
        assert!(link.show("Claude Code").ends_with("  d  deny"), "an MCP decline carries no message");
        assert!(matches!(link.take("d not now"), Taken::Again(_)));
    }

    #[test]
    fn enter_skips_an_optional_question_without_sending_an_empty_string() {
        let q = Question {
            id: "a".into(),
            prompt: "Any notes?".into(),
            multiple: false,
            free_text: true,
            required: false,
            secret: false,
            options: Vec::new(),
        };
        let mut form = Asking::new(Ask { id: AskId::fresh(), request: Request::Questions(vec![q]) }, true);
        assert!(form.show("Codex").contains("skip"));
        assert!(matches!(form.take(""), Taken::Answer(Answer::Submit(values)) if values.is_empty()));
    }

    #[test]
    fn questions_are_asked_in_turn_and_answered_together() {
        let choice = |label: &str, description: &str| Choice { label: label.into(), description: description.into() };
        let q = |id: &str, options: Vec<Choice>, multiple, free_text| Question {
            id: id.into(),
            prompt: format!("Pick {id}?"),
            options,
            multiple,
            free_text,
            required: true,
            secret: false,
        };
        let qs = vec![
            q("db", vec![choice("Postgres", "battle-tested"), choice("SQLite", "")], false, false),
            q("checks", vec![choice("lint", ""), choice("test", ""), choice("bench", "")], true, false),
            q("name", vec![choice("gxm", "")], false, true),
        ];
        let mut a = Asking::new(Ask { id: AskId::fresh(), request: Request::Questions(qs) }, true);
        assert_eq!(
            a.show("Claude Code"),
            "? (1/3) Pick db?\n  1  Postgres · battle-tested\n  2  SQLite\n  Type a number"
        );
        assert_eq!(answer(&mut a, "3"), Err("Type a number from 1 to 2".to_owned()));
        assert_eq!(answer(&mut a, "1 2"), Err("Choose one number".to_owned()));
        assert_eq!(answer(&mut a, ", ,"), Err("Type a number from 1 to 2".to_owned()));
        assert_eq!(
            answer(&mut a, "2"),
            Err("? (2/3) Pick checks?\n  1  lint\n  2  test\n  3  bench\n  Type one or more numbers, like 1 3"
                .to_owned())
        );
        assert_eq!(
            answer(&mut a, "1,3 1"),
            Err("? (3/3) Pick name?\n  1  gxm\n  Type a number, or your own answer".to_owned())
        );
        let submitted = answer(&mut a, "git ex machina").unwrap();
        let expected: BTreeMap<String, Vec<String>> = [
            ("db".into(), vec!["SQLite".into()]),
            ("checks".into(), vec!["lint".into(), "bench".into()]),
            ("name".into(), vec!["git ex machina".into()]),
        ]
        .into();
        assert_eq!(submitted, Answer::Submit(expected));
    }
}
