//! git-ex-machina, the native app.
//!
//! `cargo run -p gxm-app` opens the window on your workspace. `cargo xtask snap` renders it
//! headless inside a fixture world; `cargo xtask journey <name>` records a journey to video
//! (journeys live in `gxm-journeys`, so this crate never links test scaffolding).

pub mod account;
pub mod clone_window;
pub mod icons;
pub mod keys;
pub mod load;
pub mod notes;
pub mod ops;
pub mod pull_disk;
pub mod pulls;
mod resolve_agent;
pub mod resolve_window;
pub mod review;
pub mod settings;
pub mod sheet;
pub mod state;
pub mod tag;
pub mod tag_window;
pub mod theme;
pub mod toast;
pub mod ui;
pub mod update;
pub mod view;
mod windows;
pub mod work;

use gxm_core::env::Env;
use rune::{AppSpec, Chrome, Key, KeyEvent, Tx};
use rune_kit::shell;

use crate::state::{App, Load};

pub const TITLE: &str = "Git Ex Machina";
/// The window's application id, which is also the name of its desktop entry and icon. Reverse
/// DNS with no dash: KDE shortens an icon name it can't find in the person's theme at each dash,
/// before it looks in hicolor, and `git-ex-machina` came up as the theme's `git` icon.
pub const APP_ID: &str = "com.charlexmachina.GitExMachina";
/// The window's size, and the size headless renders and journeys use.
pub const SIZE: (f32, f32) = (1552.0, 852.0);
/// The traffic lights sit 12 in from the left, centred in the 48-point bar.
/// CoreText without outline dilation (what browsers call `antialiased`): lighter, crisper text.
/// Journeys draw their screenshots with it too.
pub const FONT_SMOOTHING: rune::FontSmoothing = rune::FontSmoothing::Off;
pub const CHROME: Chrome = Chrome { full_size_content: true, traffic_lights: Some((12.0, 18.0)), drag_regions: true };

/// The process's environment, as every window runs git in it: asking the app itself for the
/// GitHub sign-in, and never for a password in the terminal the app was started from, where
/// nobody would see it wait.
pub(crate) fn process_env() -> Env {
    let mut env = gxm_cli::process_env(&["--cli"]);
    if !env.isolated {
        env.git_vars.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
    }
    env
}

fn init() -> App {
    App::new(process_env())
}

/// Nothing is read before the first frame; the workspace starts loading on the first poll, off
/// the UI thread, and every read lands here.
fn poll(s: &mut App, t: f64, tx: &mut Tx) -> bool {
    s.env.tell_clock(t);
    if s.load == Load::NotStarted {
        s.load_workspace();
        s.update_event(update::UpdateEvent::Boot, Some(tx));
        return true;
    }
    let landed = s.land_loads(tx);
    let pulled = s.land_pulls();
    if pulled {
        // A pull request's index can arrive after its commit was selected: read it now.
        s.prefetch_pull();
    }
    let sheet = s.land_sheet(tx) | s.land_tagged(tx) | s.land_cloned(tx);
    let account = s.land_account(tx);
    let update = s.land_update(tx);
    let settings = s.land_settings();
    let work = s.land_work(tx) | s.land_resolve(tx);
    let toasts = s.toasts.tick(t, tx);
    s.land() | landed | pulled | sheet | account | update | settings | work | toasts
}

fn on_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // A sheet, a menu or the settings have the keyboard: their fields take the keys, Escape
    // dismisses.
    if !matches!(s.sheet, sheet::Sheet::Closed) || s.add_menu || s.settings.open {
        return false;
    }
    if ev.is_command(',') {
        s.open_app_settings();
        return true;
    }
    if shell::is_sidebar_toggle(ev) {
        s.sidebar_open = !s.sidebar_open;
        return true;
    }
    if ev.is_command('i') && ev.mods.alt {
        s.inspector_open = !s.inspector_open;
        return true;
    }
    if ev.is_command('k') {
        tx.focus(keys::REPO_FILTER, true);
        return true;
    }
    if ev.is_command('f') {
        tx.focus(keys::COMMIT_SEARCH, true);
        return true;
    }
    let plain = !ev.mods.cmd && !ev.mods.alt && !ev.mods.ctrl && !ev.mods.shift;
    if s.cockpit().is_some() {
        // ⌘↩ sends the review; j and k move between the file's changes.
        if ev.key == Key::Enter && ev.mods.cmd {
            s.submit_review();
            return true;
        }
        let by = match &ev.key {
            Key::Text(t) if plain && t == "j" => 1,
            Key::Text(t) if plain && t == "k" => -1,
            _ => 0,
        };
        if by != 0 {
            if let Some(key) = s.step_change(by) {
                tx.scroll_into_view_in(keys::DIFF, key);
            }
            return true;
        }
    }
    // The arrows walk the history; the work list is picked with the pointer.
    if s.view == state::View::Work {
        return false;
    }
    let by = match ev.key {
        Key::Down if plain => 1,
        Key::Up if plain => -1,
        _ => return false,
    };
    if let Some(id) = s.step(by) {
        tx.scroll_into_view_in(keys::HISTORY, id);
    }
    true
}

/// The app as both the window and headless runs build it: the main window, and beside it the
/// clone, tag and resolve windows, each created on demand.
pub fn app() -> rune::App<App> {
    let mut app = main_app();
    let clone = clone_window::add_to(&mut app);
    let link = tag_window::add_to(&mut app);
    let resolve = resolve_window::add_to(&mut app);
    app.init(move || {
        let mut s = init();
        s.clone_link = clone;
        s.tag_link = link;
        s.resolve_link = resolve;
        s
    })
}

/// Ask every window to stop its agents when the launching terminal closes or the OS
/// requests shutdown. The CLI installs its own handlers before entering a session.
pub fn run(app: rune::App<App>) -> std::io::Result<()> {
    let handle = app.handle();
    quit_on_signal(move || handle.quit())?;
    app.run();
    Ok(())
}

fn quit_on_signal(quit: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    use async_signal::{Signal, Signals};
    use futures_lite::{StreamExt as _, future};

    let mut signals = Signals::new([Signal::Int, Signal::Term, Signal::Hup])?;
    let stop_agents = gxm_core::harness::emergency_shutdown();
    std::thread::Builder::new().name("desktop shutdown".into()).spawn(move || {
        if future::block_on(signals.next()).is_none() {
            return;
        }
        quit();
        if let Some(Ok(signal)) = future::block_on(signals.next()) {
            stop_agents();
            std::process::exit(128 + signal as i32);
        }
    })?;
    Ok(())
}

/// The main window alone, as journeys drive it alongside their secondary windows.
pub fn main_app() -> rune::App<App> {
    rune::App::new(AppSpec {
        poll: Some(poll),
        setup: Some(|s: &mut App, waker| {
            s.ops.set_waker(waker.clone());
            s.pulls.set_waker(&waker);
            s.sheet_jobs.set_waker(waker.clone());
            s.clone_link.done.set_waker(waker.clone());
            s.tag_link.done.set_waker(waker.clone());
            s.resolve_link.notes.set_waker(waker.clone());
            s.account_jobs.set_waker(waker.clone());
            s.update_jobs.set_waker(waker.clone());
            s.settings_jobs.set_waker(&waker);
            s.work.set_waker(&waker);
            s.loads.set_waker(waker);
        }),
        on_key: Some(on_key),
        min_size: Some((900.0, 520.0)),
        fonts: theme::FONTS,
        families: (theme::SANS, theme::MONO),
        ..AppSpec::new(TITLE, SIZE, init, view::view)
    })
    .chrome(CHROME)
    .font_smoothing(FONT_SMOOTHING)
    .on_close(|s, _| s.settings_jobs.probes.cancel())
    .on_quit(|s, _| s.settings_jobs.probes.cancel())
}

#[test]
fn git_asks_the_app_for_the_sign_in_and_never_a_terminal() {
    let env = process_env();
    // The binary answers behind `--cli` (tests/terminal.rs); without it, another window opens.
    let helper = env.git_credential_helper.unwrap_or_default();
    assert_eq!(helper.get(1..), Some(["--cli", "auth", "git-credential"].map(Into::into).as_slice()));
    assert!(env.git_vars.contains(&("GIT_TERMINAL_PROMPT".into(), "0".into())));
}

#[test]
fn terminal_signals_request_a_normal_quit() -> std::io::Result<()> {
    use std::process::Command;
    use std::time::Duration;

    // Signal registration is process-wide. Each case runs in its own test process.
    const CASE: &str = "GXM_TEST_QUIT_SIGNAL";
    if let Some(signal) = std::env::var_os(CASE) {
        let (tx, rx) = std::sync::mpsc::channel();
        quit_on_signal(move || {
            tx.send(()).ok();
        })?;
        let status = Command::new("kill").arg(&signal).arg(std::process::id().to_string()).status()?;
        assert!(status.success());
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok(), "{signal:?} didn't request a quit");
        if std::env::var_os("GXM_TEST_STALLED_QUIT").is_some() {
            let status = Command::new("kill").arg("-TERM").arg(std::process::id().to_string()).status()?;
            assert!(status.success());
            std::thread::sleep(Duration::from_secs(3));
            panic!("a second signal was swallowed");
        }
        return Ok(());
    }
    for signal in ["-INT", "-TERM", "-HUP"] {
        let child = Command::new(std::env::current_exe()?)
            .args(["--exact", "terminal_signals_request_a_normal_quit"])
            .env(CASE, signal)
            .output()?;
        assert!(child.status.success(), "{signal}: {child:?}");
        assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    }
    let stalled = Command::new(std::env::current_exe()?)
        .args(["--exact", "terminal_signals_request_a_normal_quit"])
        .env(CASE, "-INT")
        .env("GXM_TEST_STALLED_QUIT", "1")
        .output()?;
    assert_eq!(stalled.status.code(), Some(143), "{stalled:?}");
    Ok(())
}
