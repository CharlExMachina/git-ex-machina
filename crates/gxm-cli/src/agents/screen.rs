//! What reaches the terminal. Agents print text they read from the web, files and tools, so
//! control characters are shown as escapes rather than obeyed: they can't clear the screen,
//! move the cursor, retitle the window or hide part of a command.

use std::collections::HashMap;

use gxm_core::harness::display::reorders;
pub use gxm_core::harness::display::{clean, exact};

/// Preserve JSON escapes on the way to the terminal. Rust's \u{…} spelling isn't JSON.
pub fn json_line(out: &mut impl std::io::Write, json: &str) -> Result<(), String> {
    let mut text = String::with_capacity(json.len());
    for c in json.chars() {
        if matches!(c, '\u{7f}'..='\u{9f}') || reorders(c) {
            text.push_str(&format!("\\u{:04x}", c as u32));
        } else {
            text.push(c);
        }
    }
    writeln!(out, "{text}").map_err(|e| e.to_string())
}

/// The transcript as it's printed: whole lines, and messages streamed as they're written.
#[derive(Default)]
pub struct Screen {
    text: String,
    /// The last line printed has no newline yet.
    open: bool,
    /// The message whose words are on the open line.
    live: Option<String>,
    /// Each streaming message's words so far, as the agent sent them.
    streamed: HashMap<String, String>,
}

impl Screen {
    /// A line, or several, on lines of their own.
    pub fn line(&mut self, text: &str) {
        self.close();
        self.put(text);
        self.put("\n");
    }

    /// Text that stays on the line, like a prompt waiting for input.
    pub fn partial(&mut self, text: &str) {
        self.close();
        self.put(text);
    }

    pub fn close(&mut self) {
        if self.open {
            self.put("\n");
        }
        self.live = None;
    }

    /// The person pressed Enter: the terminal has moved to a new line.
    pub fn typed(&mut self) {
        self.open = false;
        self.live = None;
    }

    /// The terminal echoed a key (`^C`) onto the current line.
    pub fn echoed(&mut self) {
        self.open = true;
        self.live = None;
    }

    pub fn delta(&mut self, item: &str, text: &str) {
        if self.live.as_deref() != Some(item) {
            self.close();
            self.live = Some(item.to_owned());
        }
        self.streamed.entry(item.to_owned()).or_default().push_str(text);
        self.put(text);
    }

    /// A message's final text, which says what the stream should have: only what the stream
    /// didn't show yet is printed. If the two disagree, the final text is printed whole.
    pub fn message(&mut self, item: &str, text: &str) {
        let full = text.trim_end();
        let shown = self.streamed.remove(item).unwrap_or_default();
        let rest = match shown.as_str() {
            "" => None,
            s => full.strip_prefix(s).or_else(|| full.strip_prefix(s.trim_end())),
        };
        match rest {
            Some(rest) => {
                if self.live.as_deref() != Some(item) && !rest.is_empty() {
                    self.close();
                }
                self.put(rest);
                self.close();
            }
            None if full.is_empty() => self.close(),
            None => self.line(full),
        }
    }

    pub fn take(&mut self) -> String {
        std::mem::take(&mut self.text)
    }

    fn put(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(&clean(text));
        self.open = !text.ends_with('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_are_shown_not_obeyed() {
        assert_eq!(clean("ok\x1b[2J\x07\r\nnext\tcol\rover"), "ok\\u{1b}[2J\\u{7}\nnext\tcol\\rover");
        assert_eq!(clean("rm -rf /\u{202e}gnp.txt"), "rm -rf /\\u{202e}gnp.txt");
        assert_eq!(clean("👩\u{200d}💻 café"), "👩\u{200d}💻 café");
        assert_eq!(exact("git\tpush\u{200b} --force\u{9b}"), "git\\tpush\\u{200b} --force\\u{9b}");
    }

    #[test]
    fn a_streamed_message_prints_once() {
        let mut s = Screen::default();
        s.delta("m1", "Resolved");
        s.delta("m1", ": README");
        s.message("m1", "Resolved: README.md says so.\n");
        s.line("✓ done");
        assert_eq!(s.take(), "Resolved: README.md says so.\n✓ done\n");
    }

    #[test]
    fn a_message_streams_around_other_lines_and_its_final_text_wins() {
        let mut s = Screen::default();
        s.delta("m1", "Looking");
        s.line("→ Read: README.md");
        s.delta("m1", " closer");
        s.delta("m2", "Other");
        s.message("m1", "Looking closer.");
        s.message("m2", "Something else entirely");
        s.message("m3", "Unstreamed\n\n");
        s.message("m4", "  ");
        s.delta("m5", "Hi\n\n");
        s.message("m5", "Hi\n\nThere");
        assert_eq!(
            s.take(),
            "Looking\n→ Read: README.md\n closer\nOther\n.\nSomething else entirely\nUnstreamed\nHi\n\nThere\n"
        );
    }
}
