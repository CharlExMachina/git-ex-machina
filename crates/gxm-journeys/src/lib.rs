//! Journeys: long, user-shaped workflows that are the app's tests, its demo videos and the proof
//! attached to every pull request, all from one definition.
//!
//! A [`Journey`] is what a person does, step by step, with what they should see after each step.
//! [`run`] drives the real app (the same `rune::App` the window runs) headless, on a fixed clock,
//! inside a hermetic [`World`], and fails on the first expectation that doesn't hold, naming the
//! step and listing what was on screen. At every mark it draws the screen on Rune's renderer.
//! It returns a [`Recording`]: those screenshots and element trees, and the same steps as a Rune
//! input script, so `cargo xtask journey NAME --video` replays exactly what the test did into a
//! keycapped video.
//!
//! Write fewer, longer journeys (see CLAUDE.md): one per workflow, with expectations at every
//! step, never one per assertion.

mod agents;
pub mod catalog;
mod clone;
mod driver;
mod merge;
mod paint;
mod proof;
mod release;
mod resolve;
mod review;
mod runner;
mod settings;
mod sign_in;
mod tree;
mod update;
mod window;
mod work;

pub use paint::{Pixels, SCALE};
pub use proof::{proof_dir, write_proof};
pub use runner::{Failure, Mark, Recording, run};

use gxm_world::World;

/// How long a [`Step::WaitFor`] waits, in real time, before failing the journey.
pub const WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

/// A workflow a person goes through, with what they should see along the way.
pub struct Journey {
    /// `snake_case`; also the folder its proof renders into.
    pub name: &'static str,
    /// One sentence: who does what, and why.
    pub story: &'static str,
    /// Builds the world the journey starts in.
    pub world: fn(&World),
    pub dark: bool,
    pub steps: Vec<Step>,
}

/// One thing the person does or expects.
#[derive(Clone, Debug)]
pub enum Step {
    /// Click the element with this key.
    Tap(String),
    /// Click the element showing this text.
    TapText(String),
    /// Press the mouse button on the element with this key and keep it held, until [`Step::Up`].
    Down(String),
    /// Let go of the mouse button [`Step::Down`] pressed, where it was: that completes the click.
    Up,
    /// Type into whatever has focus.
    Type(String),
    /// Drop a file from another app (Finder, a file manager) on the element with this key: the
    /// file at `path`, from the world's `~/code`.
    Drop { key: String, path: &'static str },
    /// The system's folder chooser is up, titled `title`, starting in `starts_in` (from the home
    /// folder; `""` is the home folder itself).
    Chooser { title: &'static str, starts_in: &'static str },
    /// Pick `Some(folder)` (from the home folder) in the folder chooser that's up, or cancel it
    /// with `None`.
    Choose(Option<&'static str>),
    /// Press a key.
    Press(Press),
    /// Hold modifiers (`"cmd"`, `"shift"`, `"cmd+shift"`) until the next hold; `""` lets go.
    Hold(&'static str),
    /// Let time pass (animations settle, the person reads).
    Wait(f64),
    /// Scroll with the wheel until the element with this key is wholly in view.
    ScrollTo(String),
    /// A press on the widest empty stretch of the bar with this key (clear of its keyed
    /// controls) moves the window, and a second press there zooms it, as a title bar does.
    MovesWindow(String),
    /// Keep the app running until this text shows inside the element with this key: for work
    /// that runs in real time off the UI thread, such as a push.
    WaitFor { key: String, text: String },
    /// A moment worth a screenshot in the proof.
    Mark(&'static str),
    /// This text is on screen somewhere.
    See(String),
    /// This text is on screen inside the element with this key.
    SeeIn { key: String, text: String },
    /// This text is nowhere on screen.
    NotSee(String),
    /// No element has this key.
    Gone(String),
    /// The app asked the system to open this URL (in a browser) since the last step.
    Opened(String),
    /// The app asked to quit (as restarting into an update does) since the journey began.
    Quits,
    /// The clipboard holds this text, put there since the last `Copied` looked.
    Copied(String),
    /// Something about the world itself, such as what a remote now holds.
    World { what: &'static str, check: fn(&World) -> Result<(), String> },
    /// The person changes the world outside the app (installs a tool, signs in from a
    /// terminal). The video's replay does it at the same moment: the script marks it as
    /// [`outside_mark`]`(n)`, `n` counting these steps from 0.
    Outside { what: &'static str, act: fn(&World) },
}

/// The script mark that stands for a journey's `n`th [`Step::Outside`], which the video's replay
/// acts on when the app announces it.
pub fn outside_mark(n: usize) -> String {
    format!("outside-{n}")
}

/// A key press, as Rune's scripts name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub name: &'static str,
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Press {
    pub const DOWN: Press = Press::key("Down");
    pub const UP: Press = Press::key("Up");
    pub const ENTER: Press = Press::key("Enter");
    pub const ESCAPE: Press = Press::key("Escape");
    pub const TAB: Press = Press::key("Tab");

    pub const fn key(name: &'static str) -> Press {
        Press { name, cmd: false, shift: false, alt: false }
    }

    /// ⌘ on macOS, Ctrl elsewhere, with a letter.
    pub const fn cmd(name: &'static str) -> Press {
        Press { name, cmd: true, shift: false, alt: false }
    }

    /// ⌥ (Alt) with a key.
    pub const fn alt(name: &'static str) -> Press {
        Press { name, cmd: false, shift: false, alt: true }
    }

    /// The key Rune presses for it, if journeys know how.
    fn rune_key(&self) -> Option<rune::Key> {
        use rune::Key;
        Some(match self.name {
            "Down" => Key::Down,
            "Up" => Key::Up,
            "Left" => Key::Left,
            "Right" => Key::Right,
            "Enter" => Key::Enter,
            "Escape" => Key::Escape,
            "Tab" => Key::Tab,
            "Home" => Key::Home,
            "End" => Key::End,
            name if self.cmd && name.chars().count() == 1 => Key::Command(name.chars().next()?.to_ascii_lowercase()),
            name if name.chars().count() == 1 => Key::Text(name.to_owned()),
            _ => return None,
        })
    }
}

impl Journey {
    pub fn new(name: &'static str, story: &'static str, world: fn(&World)) -> Journey {
        Journey { name, story, world, dark: true, steps: Vec::new() }
    }

    fn step(mut self, s: Step) -> Journey {
        self.steps.push(s);
        self
    }

    pub fn light(mut self) -> Journey {
        self.dark = false;
        self
    }

    pub fn tap(self, key: impl Into<String>) -> Journey {
        self.step(Step::Tap(key.into()))
    }

    pub fn tap_text(self, text: impl Into<String>) -> Journey {
        self.step(Step::TapText(text.into()))
    }

    /// Presses the mouse button on the element keyed `key` and holds it, so a mark can show the
    /// press; [`Journey::mouse_up`] lets go and completes the click.
    pub fn mouse_down(self, key: impl Into<String>) -> Journey {
        self.step(Step::Down(key.into()))
    }

    pub fn mouse_up(self) -> Journey {
        self.step(Step::Up)
    }

    pub fn type_text(self, text: impl Into<String>) -> Journey {
        self.step(Step::Type(text.into()))
    }

    /// Drops the file at `path` (from the world's `~/code`) on the element keyed `key`.
    pub fn drop_file(self, key: impl Into<String>, path: &'static str) -> Journey {
        self.step(Step::Drop { key: key.into(), path })
    }

    /// The folder chooser is up, titled `title` and starting in `starts_in`, from the home folder.
    pub fn chooser_shows(self, title: &'static str, starts_in: &'static str) -> Journey {
        self.step(Step::Chooser { title, starts_in })
    }

    /// Picks `folder` (from the home folder; `""` is the home folder) in the folder chooser.
    pub fn choose_folder(self, folder: &'static str) -> Journey {
        self.step(Step::Choose(Some(folder)))
    }

    /// Cancels the folder chooser.
    pub fn cancel_chooser(self) -> Journey {
        self.step(Step::Choose(None))
    }

    pub fn press(self, p: Press) -> Journey {
        self.step(Step::Press(p))
    }

    /// Holds modifier keys down for the steps that follow, as for a ⌘-click; `""` lets go.
    pub fn hold(self, mods: &'static str) -> Journey {
        self.step(Step::Hold(mods))
    }

    /// Scrolls (with the wheel, as a person would) until the element keyed `key` is in view.
    pub fn scroll_to(self, key: impl Into<String>) -> Journey {
        self.step(Step::ScrollTo(key.into()))
    }

    /// A press on the empty part of the bar keyed `key` moves the window; a double press zooms it.
    pub fn moves_window(self, key: impl Into<String>) -> Journey {
        self.step(Step::MovesWindow(key.into()))
    }

    pub fn wait(self, secs: f64) -> Journey {
        self.step(Step::Wait(secs))
    }

    /// Waits (up to [`WAIT_LIMIT`]) until `text` shows inside the element keyed `key`.
    pub fn wait_for(self, key: impl Into<String>, text: impl Into<String>) -> Journey {
        self.step(Step::WaitFor { key: key.into(), text: text.into() })
    }

    pub fn mark(self, name: &'static str) -> Journey {
        self.step(Step::Mark(name))
    }

    pub fn see(self, text: impl Into<String>) -> Journey {
        self.step(Step::See(text.into()))
    }

    pub fn see_in(self, key: impl Into<String>, text: impl Into<String>) -> Journey {
        self.step(Step::SeeIn { key: key.into(), text: text.into() })
    }

    pub fn not_see(self, text: impl Into<String>) -> Journey {
        self.step(Step::NotSee(text.into()))
    }

    pub fn gone(self, key: impl Into<String>) -> Journey {
        self.step(Step::Gone(key.into()))
    }

    pub fn world_check(self, what: &'static str, check: fn(&World) -> Result<(), String>) -> Journey {
        self.step(Step::World { what, check })
    }

    /// The person does `what` outside the app, as `act` does it to the world.
    pub fn outside(self, what: &'static str, act: fn(&World)) -> Journey {
        self.step(Step::Outside { what, act })
    }

    /// The journey's [`Step::Outside`] acts, in order.
    pub fn outside_acts(&self) -> Vec<fn(&World)> {
        self.steps.iter().filter_map(|s| if let Step::Outside { act, .. } = s { Some(*act) } else { None }).collect()
    }

    /// The app has asked to quit.
    pub fn quits(self) -> Journey {
        self.step(Step::Quits)
    }

    pub fn opened(self, url: impl Into<String>) -> Journey {
        self.step(Step::Opened(url.into()))
    }

    /// The app copied `text` to the clipboard since the last `copied` looked.
    pub fn copied(self, text: impl Into<String>) -> Journey {
        self.step(Step::Copied(text.into()))
    }
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Step::Tap(k) => write!(f, "tap [{k}]"),
            Step::TapText(t) => write!(f, "tap {t:?}"),
            Step::Down(k) => write!(f, "press the mouse down on [{k}]"),
            Step::Up => write!(f, "let go of the mouse"),
            Step::Type(t) => write!(f, "type {t:?}"),
            Step::Drop { key, path } => write!(f, "drop ~/code/{path} on [{key}]"),
            Step::Chooser { title, starts_in } => write!(f, "the folder chooser {title:?} is up, in ~/{starts_in}"),
            Step::Choose(Some(folder)) => write!(f, "choose ~/{folder} in the folder chooser"),
            Step::Choose(None) => write!(f, "cancel the folder chooser"),
            Step::Press(p) => {
                let (cmd, shift, alt) =
                    (if p.cmd { "⌘" } else { "" }, if p.shift { "⇧" } else { "" }, if p.alt { "⌥" } else { "" });
                write!(f, "press {cmd}{shift}{alt}{}", p.name)
            }
            Step::Hold("") => write!(f, "let go of the modifiers"),
            Step::Hold(m) => write!(f, "hold {m}"),
            Step::Wait(s) => write!(f, "wait {s}s"),
            Step::ScrollTo(k) => write!(f, "scroll to [{k}]"),
            Step::MovesWindow(k) => write!(f, "pressing [{k}] where it's empty moves the window, twice zooms it"),
            Step::WaitFor { key, text } => write!(f, "wait for {text:?} in [{key}]"),
            Step::Mark(m) => write!(f, "mark {m:?}"),
            Step::See(t) => write!(f, "see {t:?}"),
            Step::SeeIn { key, text } => write!(f, "see {text:?} in [{key}]"),
            Step::NotSee(t) => write!(f, "don't see {t:?}"),
            Step::Gone(k) => write!(f, "[{k}] is gone"),
            Step::Opened(u) => write!(f, "opened {u}"),
            Step::Quits => write!(f, "the app quits"),
            Step::Copied(t) => write!(f, "copied {t:?}"),
            Step::World { what, .. } => write!(f, "world: {what}"),
            Step::Outside { what, .. } => write!(f, "outside the app: {what}"),
        }
    }
}
