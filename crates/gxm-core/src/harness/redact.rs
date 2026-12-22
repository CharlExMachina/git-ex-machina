//! Agents relay what their tools saw: environment dumps, config files, request logs, a server's
//! error. What git-ex-machina shows of it masks anything shaped like a credential first: a
//! token, a password, an `Authorization` header, a private key, a URL's password.

const MASK: &str = "[redacted]";

/// Keys whose value is a credential, compared without case, `_`, `-` or `.`: `GITHUB_TOKEN`,
/// `"api_key"`, `--client-secret`. Plurals like `max_tokens` are counts, not credentials.
const SECRET_KEYS: [&str; 10] = [
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "accesskey",
    "privatekey",
    "credential",
    "credentials",
    "cookie",
];

/// How issued tokens begin: OpenAI and Anthropic keys, GitHub, GitLab, Slack, AWS, Google, npm,
/// PyPI and Hugging Face.
const TOKEN_PREFIXES: [&str; 22] = [
    "sk-",
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "xoxr-",
    "AKIA",
    "ASIA",
    "AIza",
    "npm_",
    "pypi-",
    "hf_",
];

/// `text` with every credential in it replaced by `[redacted]`.
pub fn redact(text: &str) -> String {
    let mut lines = Vec::new();
    let mut in_key = false;
    for line in text.split('\n') {
        if in_key {
            in_key = !line.contains("-----END");
        } else if line.contains("-----BEGIN") && line.contains("PRIVATE KEY") {
            lines.push(MASK.to_owned());
            in_key = !line.contains("-----END");
        } else {
            lines.push(redact_line(line));
        }
    }
    lines.join("\n")
}

/// What the words read so far say the next one is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Anything,
    /// A secret's name stood alone, as JSON quotes it: a `:` or `=` makes the word after its value.
    Separator,
    Value,
}

fn redact_line(line: &str) -> String {
    if let Some(at) = header(line) {
        return format!("{}{MASK}", &line[..at]);
    }
    let mut out = String::with_capacity(line.len());
    let mut last = 0;
    let mut next = Next::Anything;
    for (start, end) in words(line) {
        let word = &line[start..end];
        out.push_str(&line[last..start]);
        last = end;
        let expected = std::mem::replace(&mut next, Next::Anything);
        if expected == Next::Value {
            out.push_str(MASK);
            continue;
        }
        if expected == Next::Separator && matches!(word, ":" | "=") {
            next = Next::Value;
            out.push_str(word);
            continue;
        }
        let lower = word.to_ascii_lowercase();
        if lower == "bearer" || lower == "basic" {
            next = Next::Value;
            out.push_str(word);
        } else if let Some(sep) = assignment(word) {
            let (key, value) = (&word[..sep], &word[sep + 1..]);
            if !secret_key(key) {
                out.push_str(&userinfo(word));
            } else if value.is_empty() {
                next = Next::Value;
                out.push_str(word);
            } else {
                out.push_str(&word[..=sep]);
                out.push_str(MASK);
            }
        } else if token(word) {
            out.push_str(MASK);
        } else {
            if secret_key(word) {
                next = Next::Separator;
            }
            out.push_str(&userinfo(word));
        }
    }
    out.push_str(&line[last..]);
    out
}

/// Where an `Authorization` or `Proxy-Authorization` header's value starts.
fn header(line: &str) -> Option<usize> {
    let lower = line.to_ascii_lowercase();
    let at = lower.find("authorization")? + "authorization".len();
    let rest = &lower[at..];
    let gap = rest.len() - rest.trim_start_matches(['"', '\'', ' ']).len();
    let sep = rest[gap..].chars().next().filter(|c| matches!(c, ':' | '='))?;
    Some(at + gap + sep.len_utf8())
}

/// Spans of `line` between spaces, quotes and brackets.
fn words(line: &str) -> Vec<(usize, usize)> {
    let boundary = |c: char| c.is_whitespace() || "\"'`,;()[]{}<>".contains(c);
    let mut spans = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        match (boundary(c), start) {
            (true, Some(s)) => {
                spans.push((s, i));
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        spans.push((s, line.len()));
    }
    spans
}

/// Where `key=value` or `key: value` splits. Nothing up to a URL's path does (its `://`, a
/// `user:password@`), but its query's `token=` does.
fn assignment(word: &str) -> Option<usize> {
    let path = word.find("://").map_or(0, |i| word[i + 3..].find(['/', '?', '#']).map_or(word.len(), |j| i + 3 + j));
    word.match_indices(['=', ':']).map(|(at, _)| at).find(|&at| at >= path)
}

fn secret_key(key: &str) -> bool {
    let plain: String =
        key.chars().filter(|c| !matches!(c, '_' | '-' | '.' | '$')).map(|c| c.to_ascii_lowercase()).collect();
    SECRET_KEYS.iter().any(|k| plain.ends_with(k))
}

fn token(word: &str) -> bool {
    let issued = TOKEN_PREFIXES.iter().any(|p| {
        word.strip_prefix(p).is_some_and(|rest| {
            rest.len() >= 16 && rest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        })
    });
    let jwt = word.starts_with("eyJ") && word.len() >= 32 && word.matches('.').count() == 2;
    issued || jwt
}

/// A URL with its password masked: `https://user:[redacted]@host/`.
fn userinfo(word: &str) -> String {
    let Some(scheme) = word.find("://").map(|i| i + 3) else { return word.to_owned() };
    let authority = word[scheme..].find(['/', '?', '#']).map_or(word.len(), |i| scheme + i);
    let Some(at) = word[scheme..authority].rfind('@').map(|i| scheme + i) else { return word.to_owned() };
    match word[scheme..at].find(':').map(|i| scheme + i) {
        Some(colon) => format!("{}{MASK}{}", &word[..=colon], &word[at..]),
        None => word.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn credentials_are_masked_and_the_rest_is_left_as_it_was() {
        let cases = [
            ("GITHUB_TOKEN=ghp_0123456789abcdefABCDEF0123", "GITHUB_TOKEN=[redacted]"),
            (r#"{"api_key": "abc123", "model": "gpt"}"#, r#"{"api_key": "[redacted]", "model": "gpt"}"#),
            ("curl -H 'Authorization: Bearer abc.def' https://x", "curl -H 'Authorization:[redacted]"),
            ("using bearer eyJhbGciOi.payload", "using bearer [redacted]"),
            ("password: hunter2", "password: [redacted]"),
            (
                "clone https://x-access-token:s3cr3t@github.com/a/b",
                "clone https://x-access-token:[redacted]@github.com/a/b",
            ),
            ("DATABASE_URL=postgres://ana:pw@db/app", "DATABASE_URL=postgres://ana:[redacted]@db/app"),
            ("key sk-ant-api03-0123456789abcdefghij in env", "key [redacted] in env"),
            ("jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl", "jwt [redacted]"),
            ("max_tokens=4096 input_tokens: 12", "max_tokens=4096 input_tokens: 12"),
            ("PWD=/home/ana/atlas git status", "PWD=/home/ana/atlas git status"),
            ("https://github.com/ana/atlas.git", "https://github.com/ana/atlas.git"),
            ("fetch https://x.test/cb?access_token=abc&x=1", "fetch https://x.test/cb?access_token=[redacted]"),
            ("sk-learn and ghp_short", "sk-learn and ghp_short"),
        ];
        for (raw, shown) in cases {
            assert_eq!(redact(raw), shown, "{raw}");
        }
    }

    #[test]
    fn a_private_key_is_masked_whole() {
        let key = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk\nAAAA\n-----END OPENSSH PRIVATE KEY-----\nafter";
        assert_eq!(redact(key), "before\n[redacted]\nafter");
    }
}
