#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod setup;
mod ui;

/// The release build has no console, and Windows doesn't always record an abort.
fn log_crashes() {
    let file = ui::data_dir().join("crash.log");
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        let when = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
            let _ = writeln!(log, "unix time {when}: {info}");
        }
        eprintln!("{info}");
    }));
}

fn main() -> windows::core::Result<()> {
    log_crashes();
    let has = |flag: &str| std::env::args().any(|arg| arg == flag);
    for (flag, action, run) in [
        ("--quit", "quit", setup::stop_running as fn() -> std::io::Result<()>),
        ("--install", "install", setup::install),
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
    // A folder to show, or a file to show in its folder.
    let open = std::env::args().skip(1).find(|arg| !arg.starts_with("--"));
    ui::run(hidden, open)
}
