//! Display untrusted agent text and approval details consistently on every surface.

/// Text as a person can read it: newlines and tabs kept, every other control character, and the
/// direction overrides that reorder what's shown, as `\u{1b}`.
pub fn clean(text: &str) -> String {
    escape(text, |c| (c.is_control() && c != '\n' && c != '\t') || reorders(c))
}

/// A command or request a person is asked to approve, shown exactly: tabs and invisible
/// characters too, so nothing in it can pass unseen.
pub fn exact(text: &str) -> String {
    escape(text, |c| (c.is_control() && c != '\n') || reorders(c) || invisible(c))
}

fn escape(text: &str, hide: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        if hide(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn reorders(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}' | '\u{180e}' | '\u{200b}'..='\u{200d}' | '\u{2060}'..='\u{2064}' | '\u{206a}'..='\u{206f}'
            | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}'
    )
}
