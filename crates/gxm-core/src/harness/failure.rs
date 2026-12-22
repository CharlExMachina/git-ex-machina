//! Why a turn failed, in the terms a person and a script act on: a limit to wait out, a sign-in
//! to renew, or anything else. A driver names a cause only from its provider's structured
//! fields (an error code, an HTTP status, a rate-limit frame), never from its prose. The text is
//! scrubbed here, so nothing downstream masks it again.

use std::fmt;

use jiff::Timestamp;

use super::inspection::when;
use super::redact::redact;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub cause: Cause,
    why: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// A usage, quota, spend or rate limit refused the turn. It lifts at `reset`, when the
    /// provider said.
    Limit { reset: Option<Timestamp> },
    /// The provider rejected the sign-in: signing in again fixes it.
    SignIn,
    /// Anything else: an error the provider reported, an agent that crashed, a timeout.
    Other,
}

impl Failure {
    pub fn new(cause: Cause, why: &str) -> Failure {
        Failure { cause, why: redact(why.trim()) }
    }

    /// What went wrong, as the provider or the harness said it.
    pub fn why(&self) -> &str {
        &self.why
    }
}

/// The reason, then when a limit lifts: `You've hit your usage limit · resets 2026-12-20 18:00 UTC`.
impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.why)?;
        match self.cause {
            Cause::Limit { reset: Some(at) } => write!(f, " · resets {}", when(at)),
            _ => Ok(()),
        }
    }
}

/// A failure the harness saw itself, or one its provider gave no cause for.
impl From<String> for Failure {
    fn from(why: String) -> Failure {
        Failure::new(Cause::Other, &why)
    }
}

impl From<&str> for Failure {
    fn from(why: &str) -> Failure {
        Failure::new(Cause::Other, why)
    }
}
