use std::io::Write as _;
use std::process::ExitCode;

fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--cli")) {
        return gxm_cli::run(&std::env::args().skip(2).collect::<Vec<_>>());
    }

    // What Wayland and X11 report the window as, so the desktop matches it to the AppImage's
    // desktop entry (`com.charlexmachina.GitExMachina.desktop`) and its icon.
    rune::set_app_id(gxm_app::APP_ID);
    match gxm_app::run(gxm_app::app()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            writeln!(std::io::stderr(), "git-ex-machina: cannot listen for shutdown signals: {error}").ok();
            ExitCode::FAILURE
        }
    }
}
