#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod setup;
mod ui;

fn main() -> windows::core::Result<()> {
    let has = |flag: &str| std::env::args().any(|arg| arg == flag);
    if has("--quit") {
        return ui::quit_running();
    }
    for (flag, action, run) in [
        ("--install", "install", setup::install as fn() -> std::io::Result<()>),
        ("--uninstall", "uninstall", setup::uninstall),
    ] {
        if has(flag) {
            if let Err(error) = run() {
                setup::report_failure(action, &error);
                std::process::exit(1);
            }
            return Ok(());
        }
    }
    // `--background` starts in the tray, as at sign-in.
    let hidden = has("--background");
    ui::run(hidden)
}
