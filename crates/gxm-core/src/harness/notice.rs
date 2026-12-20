//! What a harness changed or found by itself that changes a session's results: another model
//! answered, an MCP server's tools are missing, a hook warned or stopped the agent. Each says
//! what happened and, when there's one, what to do.

use super::outcome::shorten;
use super::redact::redact;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The provider answered with a model other than the one the session runs.
    ModelRerouted { from: String, to: String, why: String, by: Option<String> },
    /// An MCP server didn't start, so its tools are missing. `fix` says how to bring it back.
    McpUnavailable { server: String, why: String, fix: String },
    /// A hook reported a problem, or stopped the agent.
    Hook { hook: String, said: String, stopped: bool },
}

impl Notice {
    pub fn rerouted(from: &str, to: &str, why: &str, by: Option<&str>) -> Notice {
        Notice::ModelRerouted { from: from.into(), to: to.into(), why: why.into(), by: by.map(str::to_owned) }
    }

    /// A server's own error can carry the URL or token it failed with.
    pub fn mcp(server: &str, why: &str, fix: impl Into<String>) -> Notice {
        Notice::McpUnavailable { server: server.into(), why: redact(why.trim()), fix: fix.into() }
    }

    pub fn hook(hook: &str, said: &str, stopped: bool) -> Notice {
        Notice::Hook { hook: hook.into(), said: redact(said.trim()), stopped }
    }

    pub fn line(&self) -> String {
        match self {
            Notice::ModelRerouted { from, to, why, by } => {
                let whose = by.as_ref().map_or_else(|| "The".to_owned(), |by| format!("{by}'s"));
                format!("! {whose} model changed from {from} to {to}: {why}")
            }
            Notice::McpUnavailable { server, why, fix } if why.is_empty() => {
                format!("! MCP server {server} didn't start. {fix}")
            }
            Notice::McpUnavailable { server, why, fix } => {
                format!("! MCP server {server} didn't start: {}. {fix}", shorten(why.trim_end_matches('.'), 200))
            }
            Notice::Hook { hook, said, stopped: true } => {
                format!("! The {hook} hook stopped the agent: {}", shorten(said, 300))
            }
            Notice::Hook { hook, said, stopped: false } => format!("! The {hook} hook: {}", shorten(said, 300)),
        }
    }
}
