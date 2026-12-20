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
    Model(String),
    Compact,
    Checkpoints,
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
            "/mode" => Typed::Mode(rest.to_owned()),
            "/model" => Typed::Model(rest.to_owned()),
            "/checkpoints" => Typed::Checkpoints,
            "/compact" => Typed::Compact,
            "/cancel" => Typed::Cancel,
            _ => return None,
        })
    }
}
