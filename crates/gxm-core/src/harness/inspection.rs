//! A provider owns its tools and skills. Reports expose names and availability only.
//! Server configuration, headers and account identifiers never reach the transcript.

use jiff::Timestamp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inspection {
    Usage,
    Skills,
    Servers,
}

impl Inspection {
    pub fn label(self) -> &'static str {
        match self {
            Self::Usage => "Usage limits",
            Self::Skills => "Skills",
            Self::Servers => "MCP servers",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Report {
    Usage(Vec<Limit>),
    Skills(Vec<String>),
    Servers(Vec<Server>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    pub name: String,
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limit {
    pub label: String,
    pub percent: Option<u64>,
    pub reset: Option<Timestamp>,
}

impl Limit {
    pub fn describe(&self) -> String {
        let mut line = self.label.clone();
        if let Some(percent) = self.percent {
            line.push_str(&format!(" · {percent}% used"));
        }
        if let Some(at) = self.reset {
            line.push_str(&format!(" · resets {}", when(at)));
        }
        line
    }
}

impl Report {
    pub fn topic(&self) -> Inspection {
        match self {
            Self::Usage(_) => Inspection::Usage,
            Self::Skills(_) => Inspection::Skills,
            Self::Servers(_) => Inspection::Servers,
        }
    }

    pub fn describe(&self) -> String {
        let title = self.topic().label();
        let items = match self {
            Self::Usage(rows) => rows.iter().map(Limit::describe).collect(),
            Self::Skills(names) => names.clone(),
            Self::Servers(servers) => servers.iter().map(|s| format!("{} · {}", s.name, s.status)).collect(),
        };
        if items.is_empty() {
            format!("{title} · none reported")
        } else {
            format!("{title}\n  {}", items.join("\n  "))
        }
    }
}

/// A reset as every report and failure prints it: `2026-12-20 18:00 UTC`.
pub(super) fn when(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

pub(super) fn reset(seconds: Option<i64>) -> Option<Timestamp> {
    seconds.and_then(|s| Timestamp::from_second(s).ok())
}
