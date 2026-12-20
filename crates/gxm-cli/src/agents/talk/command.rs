use gxm_core::harness::Inspection;

/// A line that's a command to this terminal rather than words for the agent. Anything else
/// starting with `/` goes to the agent, which has slash commands of its own.
pub(super) enum Typed {
    Help,
    Quit,
    Interrupt,
    Steer(String),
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
