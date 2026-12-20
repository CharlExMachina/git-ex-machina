use gxm_core::harness::{Capability, Command, Inspection};

use super::super::args;
use super::{Out, Phase, Queued, Talk};

/// A line that's a command to this terminal rather than words for the agent. Anything else
/// starting with `/` goes to the agent, which has slash commands of its own.
pub(super) enum Typed {
    Help,
    Quit,
    Interrupt,
    Steer(String),
    Tasks,
    StopTask(String),
    Attach(String),
    Detach,
    Mode(String),
    Plan(String),
    Model(String),
    Compact,
    Checkpoints,
    Inspect(Inspection),
    Cancel,
}

impl Typed {
    pub(super) fn read(line: &str) -> Option<Typed> {
        let line = line.trim();
        let (word, rest) = line.split_once(char::is_whitespace).map_or((line, ""), |(w, r)| (w, r.trim()));
        Some(match word {
            "/help" => Typed::Help,
            "/quit" | "/exit" => Typed::Quit,
            "/interrupt" => Typed::Interrupt,
            "/steer" => Typed::Steer(rest.to_owned()),
            "/tasks" => Typed::Tasks,
            "/stop-task" => Typed::StopTask(rest.to_owned()),
            "/attach" => Typed::Attach(rest.to_owned()),
            "/detach" => Typed::Detach,
            "/plan" => Typed::Plan(rest.to_owned()),
            "/mode" => Typed::Mode(rest.to_owned()),
            "/model" => Typed::Model(rest.to_owned()),
            "/checkpoints" => Typed::Checkpoints,
            "/usage" => Typed::Inspect(Inspection::Usage),
            "/skills" => Typed::Inspect(Inspection::Skills),
            "/mcp" => Typed::Inspect(Inspection::Servers),
            "/compact" => Typed::Compact,
            "/cancel" => Typed::Cancel,
            _ => return None,
        })
    }
}

pub(super) const HELP: &str = "\
  Type a message and press Enter. While the agent works, messages wait for its turn to end.
  /steer TEXT   Add TEXT to the running turn
  /tasks        List background tasks with their IDs
  /stop-task ID Stop the background task a progress line names
  /attach FILE  Attach an image to your next message (repeat for more)
  /detach       Remove pending images
  /interrupt    Stop the running turn (or Ctrl-C)
  /plan on|off  Use native Plan mode or return to the selected permissions
  /mode MODE    Change permissions between turns: supervised, auto-accept-edits, auto, full-access
  /model NAME   Switch to a listed model between turns, or use default
  /usage        Check the current account’s usage limits
  /skills       Refresh available skills in this folder
  /mcp          Check this session’s MCP server connections
  /checkpoints  Show the completed turns you can fork
  /compact      Summarise the conversation so far, to free up context
  /cancel       Dismiss the request being asked
  /quit         End the session (or Ctrl-D, or Ctrl-C twice)";

impl Talk {
    pub(super) fn command(&mut self, typed: Typed) {
        let (phase, idle) = (self.phase, self.phase == Phase::Idle);
        match typed {
            Typed::Cancel if self.asks.is_empty() => self.say("  Nothing is being asked."),
            Typed::Cancel => {
                if let Some(ask) = self.asks.front() {
                    self.answer(ask.dismiss());
                }
            }
            _ if !self.chat => self.say("  Commands are for gxm agents chat: here Ctrl-C stops the agent."),
            Typed::Help => self.say(HELP),
            Typed::Quit => self.quit(),
            Typed::Attach(path) if path.is_empty() => self.invalid_command("/attach takes an image path."),
            Typed::Attach(path) => {
                self.say(&format!("  Attached {path} to the next message."));
                self.images.push(path.into());
            }
            Typed::Detach => {
                self.images.clear();
                self.say("  Cleared pending images.");
            }
            _ if phase == Phase::Opening => self.invalid_command("Send a message first."),
            Typed::Interrupt if matches!(phase, Phase::Sent | Phase::Working) => self.interrupt(),
            Typed::Interrupt => self.say("  Nothing is running."),
            Typed::Steer(text) if text.is_empty() => self.say("  /steer takes a message, like /steer use the v2 API"),
            Typed::Inspect(topic) => {
                self.queue.push_back(Queued::Inspect(topic));
                if !idle && self.interactive {
                    self.say("  queued until the agent is ready");
                }
                self.next();
            }
            Typed::Checkpoints => self.show_checkpoints(),
            Typed::Steer(text) => self.acts.push(Out::Send(Command::Steer(text))),
            Typed::Tasks if self.tasks.is_empty() => self.say("  No background tasks are running."),
            Typed::Tasks => {
                let rows = self.tasks.iter().map(|(id, label)| format!("  {id}  {label}")).collect::<Vec<_>>();
                self.say(&rows.join("\n"));
            }
            Typed::StopTask(id) if id.is_empty() => {
                self.invalid_command("/stop-task takes the id that a task's progress line shows.");
            }
            Typed::StopTask(_) if !self.supports(Capability::StopTask) => {
                self.invalid_command(&format!("{} can't stop background tasks.", self.agent.name()));
            }
            Typed::StopTask(id) => {
                self.say(&format!("  stopping task {id}"));
                self.acts.push(Out::Send(Command::StopTask(id)));
            }
            Typed::Mode(_) | Typed::Model(_) | Typed::Plan(_) | Typed::Compact if !idle => {
                self.invalid_command("Wait for this turn to end first.");
            }
            Typed::Plan(value) => {
                let on = match value.as_str() {
                    "on" => true,
                    "off" => false,
                    _ => return self.invalid_command("Use /plan on or /plan off."),
                };
                self.phase = Phase::Waiting;
                self.acts.push(Out::Send(Command::SetPlanning(on)));
            }
            Typed::Mode(id) => match args::runtime_mode(&id) {
                Ok(mode) => {
                    self.phase = Phase::Waiting;
                    self.acts.push(Out::Send(Command::SetMode(mode)));
                }
                Err(why) => self.invalid_command(&why),
            },
            Typed::Model(name) if name.is_empty() => {
                self.invalid_command("/model takes a name. See gxm agents models.");
            }
            Typed::Model(name) => {
                self.phase = Phase::Waiting;
                self.acts.push(Out::Send(Command::SetModel(name)));
            }
            Typed::Compact => {
                self.presses = 0;
                self.acts.push(Out::Send(Command::Compact));
                self.phase = Phase::Sent;
            }
        }
    }
}

pub(super) fn quote(value: &str) -> String {
    format!("'{}'", value.replace(char::from(39), "'\\''"))
}

pub(super) fn argument(id: &str) -> String {
    if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
        id.to_owned()
    } else {
        quote(id)
    }
}
