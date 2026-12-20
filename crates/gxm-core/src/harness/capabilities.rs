//! The operations the driver implements. A provider can further restrict its models,
//! effort levels and permissions in the catalog for the selected profile.

use serde::Serialize;

use super::{Answer, Command, History, Inspection, Start};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    Resume,
    Fork,
    ForkAt,
    Images,
    Plan,
    FollowUp,
    Steer,
    Compact,
    ChangeModel,
    ChangeMode,
    Usage,
    Skills,
    McpStatus,
    DenyReason,
    StopTask,
}

use Capability::*;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(transparent)]
pub struct Capabilities(pub &'static [Capability]);

impl Capabilities {
    pub(super) const NATIVE: Self = Self(&[
        Resume,
        Fork,
        ForkAt,
        Images,
        Plan,
        FollowUp,
        Steer,
        Compact,
        ChangeModel,
        ChangeMode,
        Usage,
        Skills,
        McpStatus,
    ]);

    /// Claude Code's stream-json also takes a denial's message and a `stop_task` request.
    pub(super) const CLAUDE: Self = Self(&[
        Resume,
        Fork,
        ForkAt,
        Images,
        Plan,
        FollowUp,
        Steer,
        Compact,
        ChangeModel,
        ChangeMode,
        Usage,
        Skills,
        McpStatus,
        DenyReason,
        StopTask,
    ]);

    pub fn supports(self, feature: Capability) -> bool {
        self.0.contains(&feature)
    }

    fn require(self, feature: Capability) -> Result<(), String> {
        if self.supports(feature) {
            return Ok(());
        }
        let what = match feature {
            Resume => "resuming a conversation",
            Fork => "forking a conversation",
            ForkAt => "forking at an earlier turn",
            Images => "image attachments",
            Plan => "Plan mode",
            FollowUp => "follow-up messages",
            Steer => "steering a turn",
            Compact => "compacting a conversation",
            ChangeModel => "changing models during a session",
            ChangeMode => "changing permissions during a session",
            Usage => "usage reports",
            Skills => "listing skills",
            McpStatus => "listing MCP servers",
            DenyReason => "a reason with a denial",
            StopTask => "stopping background tasks",
        };
        Err(format!("This agent does not support {what}."))
    }

    pub(super) fn check_start(self, start: &Start, ongoing: bool) -> Result<(), String> {
        if ongoing {
            self.require(FollowUp)?;
        }
        if !start.images.is_empty() {
            self.require(Images)?;
        }
        if start.planning {
            self.require(Plan)?;
        }
        match &start.history {
            History::New => Ok(()),
            History::Resume(_) => self.require(Resume),
            History::Fork { through: None, .. } => self.require(Fork),
            History::Fork { through: Some(_), .. } => self.require(ForkAt),
        }
    }

    pub(super) fn check_command(self, command: &Command) -> Result<(), String> {
        let feature = match command {
            Command::Prompt(prompt) => {
                if !prompt.images.is_empty() {
                    self.require(Images)?;
                }
                FollowUp
            }
            Command::Steer(_) => Steer,
            Command::SetMode(_) => ChangeMode,
            Command::SetPlanning(_) => Plan,
            Command::SetModel(_) => ChangeModel,
            Command::Compact => Compact,
            Command::Inspect(Inspection::Usage) => Usage,
            Command::Inspect(Inspection::Skills) => Skills,
            Command::Inspect(Inspection::Servers) => McpStatus,
            Command::StopTask(_) => StopTask,
            Command::Answer(_, Answer::DenyWithReason(_)) => DenyReason,
            Command::Answer(..) => return Ok(()),
        };
        self.require(feature)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{AskId, Harness, Prompt};

    #[test]
    fn a_driver_can_offer_follow_ups_without_claiming_other_features() {
        let limited = Capabilities(&[FollowUp, Resume]);
        let mut start = Start { history: History::Resume("original".into()), ..Start::default() };
        assert!(limited.check_start(&start, true).is_ok());
        start.history = History::Fork { session: "original".into(), through: Some("point".into()) };
        assert!(limited.check_start(&start, true).is_err());
        assert!(limited.check_command(&Command::Steer("interrupt".into())).is_err());
        assert!(limited.check_command(&Command::Prompt("second".into())).is_ok());
        let image = Prompt { text: "identify".into(), images: vec!["test.png".into()] };
        assert!(limited.check_command(&Command::Prompt(image)).is_err());
        assert!(limited.check_command(&Command::Answer(AskId::fresh(), Answer::Deny)).is_ok());
    }

    #[test]
    fn only_claude_code_hears_why_a_call_was_denied_or_stops_a_task() {
        let reason = Command::Answer(AskId::fresh(), Answer::DenyWithReason("Use the staging database".into()));
        let stop = Command::StopTask("b1x9".into());
        let claude = Harness::ClaudeCode.driver().capabilities();
        assert!(claude.check_command(&reason).is_ok() && claude.check_command(&stop).is_ok());
        let codex = Harness::Codex.driver().capabilities();
        assert_eq!(codex.check_command(&reason), Err("This agent does not support a reason with a denial.".into()));
        assert_eq!(codex.check_command(&stop), Err("This agent does not support stopping background tasks.".into()));
        assert!(codex.check_command(&Command::Answer(AskId::fresh(), Answer::Deny)).is_ok());
    }
}
