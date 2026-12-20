//! How a tool call ended, the same for every harness: whether it ran, why not, and the end of
//! what it printed. Output is kept short and scrubbed at the boundary, so nothing downstream
//! has to bound or mask it again.

use super::event::Tool;
use super::redact::redact;

/// A tool call that finished, failed or never ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolEnd {
    /// The call this ends, as [`super::Event::Tool`] announced it.
    pub tool: Tool,
    pub status: ToolStatus,
    pub output: Tail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolStatus {
    Completed,
    /// It ran and failed: a command's exit code, the error a server or the harness gave.
    Failed {
        exit: Option<i32>,
        error: Option<String>,
    },
    /// It never ran. `why` is a reviewer's or a rule's reason, and absent when the person
    /// declined it themselves.
    Declined {
        why: Option<String>,
    },
    /// The person stopped the turn while it ran.
    Stopped,
}

/// The end of what a tool printed: its last lines without terminal escapes, each cut to a
/// readable width, with credentials masked. Long output keeps its end, where errors are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tail {
    text: String,
    cut: bool,
}

impl Tail {
    pub const LINES: usize = 20;
    pub const WIDTH: usize = 400;
    /// Raw output read before scrubbing; a key or token can't hide in what this skips.
    const READ: usize = 256 * 1024;

    pub fn of(raw: &str) -> Tail {
        let mut start = raw.len().saturating_sub(Self::READ);
        while !raw.is_char_boundary(start) {
            start += 1;
        }
        let text = redact(&plain(&raw[start..]));
        let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.trim().is_empty()).collect();
        let kept = &lines[lines.len().saturating_sub(Self::LINES)..];
        let wide = kept.iter().any(|l| l.chars().nth(Self::WIDTH).is_some());
        let cut = start > 0 || kept.len() < lines.len() || wide;
        Tail { text: kept.iter().map(|l| shorten(l, Self::WIDTH)).collect::<Vec<_>>().join("\n"), cut }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Earlier output, or the end of a long line, was left out.
    pub fn cut(&self) -> bool {
        self.cut
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

impl ToolEnd {
    /// Builds the end of `tool`, scrubbing what the harness said about it.
    pub fn new(tool: Tool, status: ToolStatus, output: &str) -> ToolEnd {
        let scrub = |s: Option<String>| s.map(|s| redact(s.trim())).filter(|s| !s.is_empty());
        let status = match status {
            ToolStatus::Failed { exit, error } => ToolStatus::Failed { exit, error: scrub(error) },
            ToolStatus::Declined { why } => ToolStatus::Declined { why: scrub(why) },
            other => other,
        };
        ToolEnd { tool, status, output: Tail::of(output) }
    }

    /// Nothing to tell a person reading along: it worked, they declined it or stopped it.
    pub fn quiet(&self) -> bool {
        matches!(self.status, ToolStatus::Completed | ToolStatus::Stopped | ToolStatus::Declined { why: None })
    }

    pub fn headline(&self) -> String {
        self.describe().0
    }

    fn describe(&self) -> (String, bool) {
        let (outcome, show_tail) = match &self.status {
            ToolStatus::Completed => ("done".to_owned(), false),
            ToolStatus::Stopped => ("stopped".to_owned(), false),
            ToolStatus::Declined { why: None } => ("declined".to_owned(), false),
            ToolStatus::Declined { why: Some(why) } => (format!("declined: {}", first_line(why)), false),
            ToolStatus::Failed { exit: Some(code), .. } => (format!("exit code {code}"), true),
            ToolStatus::Failed { exit: None, error: Some(e) } => (format!("failed: {}", first_line(e)), true),
            ToolStatus::Failed { exit: None, error: None } if self.output.text().lines().count() == 1 => {
                (format!("failed: {}", self.output.text()), false)
            }
            ToolStatus::Failed { exit: None, error: None } => ("failed".to_owned(), true),
        };
        let mark = if matches!(self.status, ToolStatus::Completed) { "✓" } else { "✗" };
        let call = self.tool.call();
        let line = match &self.tool.by {
            Some(by) => format!("  {by} {mark} {call} · {outcome}"),
            None => format!("{mark} {call} · {outcome}"),
        };
        (line, show_tail)
    }

    /// `✗ command: cargo test · exit code 101`, then the last lines it printed.
    pub fn line(&self) -> String {
        const SHOWN: usize = 3;
        let (mut line, show_tail) = self.describe();
        let indent = if self.tool.by.is_some() { "    " } else { "  " };
        let error = match &self.status {
            ToolStatus::Failed { error: Some(e), .. } => first_line(e),
            _ => "",
        };
        if show_tail {
            let lines: Vec<&str> = self.output.text().lines().filter(|l| l.trim() != error).collect();
            for l in &lines[lines.len().saturating_sub(SHOWN)..] {
                line.push('\n');
                line.push_str(indent);
                line.push_str(&shorten(l, 160));
            }
        }
        line
    }
}

/// Output lines as a person is shown them: plain text, scrubbed, each at most [`Tail::WIDTH`].
pub(super) fn shown(raw: &str) -> Vec<String> {
    redact(&plain(raw)).lines().map(|l| shorten(l.trim_end(), Tail::WIDTH)).collect()
}

fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default()
}

pub(super) fn shorten(text: &str, width: usize) -> String {
    match text.char_indices().nth(width) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// Terminal output as text: escape sequences dropped, and a line a carriage return rewrote
/// (a progress bar) as it was left.
fn plain(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => while chars.next().is_some_and(|c| !('\u{40}'..='\u{7e}').contains(&c)) {},
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out.replace("\r\n", "\n")
        .split('\n')
        .map(|l| l.rsplit('\r').next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(by: Option<&str>) -> Tool {
        Tool { id: "c1".into(), name: "command".into(), detail: "cargo test".into(), by: by.map(str::to_owned) }
    }

    #[test]
    fn a_tail_keeps_the_end_of_long_output_as_plain_scrubbed_text() {
        let mut raw: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        raw.push_str("\u{1b}[31merror\u{1b}[0m: token=abc123\nCompiling 1/3\rCompiling 3/3\n\u{1b}]0;title\u{7}done\n");
        let tail = Tail::of(&raw);
        let lines: Vec<&str> = tail.text().lines().collect();
        assert_eq!(lines.len(), Tail::LINES);
        assert_eq!(lines[0], "line 14");
        assert_eq!(&lines[17..], ["error: token=[redacted]", "Compiling 3/3", "done"]);
        assert!(tail.cut());
        let wide = Tail::of(&"x".repeat(Tail::WIDTH + 5));
        assert_eq!(wide.text().chars().count(), Tail::WIDTH + 1);
        assert!(!Tail::of("ok\nWaiting…\n").cut());
    }

    #[test]
    fn only_a_failure_or_a_reasoned_refusal_is_worth_a_line() {
        let failed = ToolEnd::new(
            tool(None),
            ToolStatus::Failed { exit: Some(101), error: None },
            "running 3 tests\ntest a ... ok\ntest b ... FAILED\nfailures: b\nerror: test failed\n",
        );
        assert!(!failed.quiet());
        assert_eq!(
            failed.line(),
            "✗ command: cargo test · exit code 101\n  test b ... FAILED\n  failures: b\n  error: test failed"
        );
        let refused = ToolEnd::new(
            tool(Some("Ada")),
            ToolStatus::Declined { why: Some("Auto-review: it deletes the build cache".into()) },
            "",
        );
        assert_eq!(refused.line(), "  Ada ✗ command: cargo test · declined: Auto-review: it deletes the build cache");
        let missing = ToolEnd::new(tool(None), ToolStatus::Failed { exit: None, error: None }, "File does not exist.");
        assert_eq!(missing.line(), "✗ command: cargo test · failed: File does not exist.");
        for quiet in [ToolStatus::Completed, ToolStatus::Stopped, ToolStatus::Declined { why: Some("  ".into()) }] {
            assert!(ToolEnd::new(tool(None), quiet, "output").quiet());
        }
    }
}
