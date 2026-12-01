//! `--install` and `--uninstall`: a per-user copy that starts at sign-in. Neither needs admin.

use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use everywhere::scan::wide;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW};
use windows::core::{PCWSTR, w};

use crate::ui;

const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Where Task Manager records that a startup entry was switched off.
const APPROVED_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run");
const VALUE: PCWSTR = w!("Everywhere");
const DETACHED_PROCESS: u32 = 0x0000_0008;
const PATIENCE: Duration = Duration::from_secs(20);

pub(crate) fn install_dir() -> io::Result<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("LOCALAPPDATA is not set"))?;
    Ok(PathBuf::from(base).join("Programs").join("Everywhere"))
}

/// Keeps trying, as a process that just quit holds its exe for a moment.
fn patiently<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let started = Instant::now();
    loop {
        match attempt() {
            Err(_) if started.elapsed() < PATIENCE => std::thread::sleep(Duration::from_millis(250)),
            result => return result,
        }
    }
}

/// Asks a running copy to quit and waits until it has, so its exe can be replaced.
pub fn stop_running() -> io::Result<()> {
    // Nothing running is success, and so is an instance that is already on its way out.
    patiently(|| {
        if !ui::is_running() {
            return Ok(());
        }
        // Repeated, as one that is still starting has no window to tell yet.
        let _ = ui::quit_running();
        Err(io::Error::other("Everywhere is still running"))
    })
}

pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Copies this exe into place, registers it and starts it in the tray. Also how to update.
pub fn install() -> io::Result<()> {
    let dir = install_dir()?;
    let target = dir.join("everywhere.exe");
    let current = std::env::current_exe()?;

    stop_running()?;
    std::fs::create_dir_all(&dir)?;
    if !same_file(&current, &target) {
        let incoming = dir.join("everywhere.new");
        std::fs::copy(&current, &incoming)?;
        patiently(|| std::fs::rename(&incoming, &target))?;
    }

    let command = wide(&format!("\"{}\" --background", target.display()));
    // SAFETY: the data is NUL-terminated UTF-16 and its length is in bytes.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            VALUE,
            REG_SZ.0,
            Some(command.as_ptr().cast()),
            (command.len() * 2) as u32,
        )
        .ok()
        .map_err(|e| io::Error::other(e.to_string()))?;
        // Asking to install overrides having switched it off earlier. Usually there is no such value.
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, VALUE);
    }

    Command::new(&target)
        .arg("--background")
        .current_dir(&dir)
        .creation_flags(DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

/// Undoes `install`. The index is only a cache and is left alone, unless the setup program did the
/// installing, as its uninstaller removes everything.
pub fn uninstall() -> io::Result<()> {
    let dir = install_dir()?;
    let uninstaller = dir.join("unins000.exe");
    if uninstaller.exists() {
        // It also removes the shortcuts and the entry in Settings > Apps, and stops the running copy.
        Command::new(&uninstaller).args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]).spawn()?;
        return Ok(());
    }
    let target = dir.join("everywhere.exe");
    // SAFETY: static strings. Values that don't exist are fine.
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, VALUE);
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, APPROVED_KEY, VALUE);
    }
    stop_running()?;
    if target.exists() {
        if same_file(&std::env::current_exe()?, &target) {
            // A running exe can't be deleted, but it can be moved within its drive.
            let aside = std::env::temp_dir().join(format!("everywhere-removed-{}.exe", std::process::id()));
            std::fs::rename(&target, aside)?;
        } else {
            patiently(|| std::fs::remove_file(&target))?;
        }
    }
    // Fails harmlessly if something else was put in the folder.
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}

/// The release build has no console to print to.
pub fn report_failure(action: &str, error: &io::Error) {
    let text = wide(&format!("Couldn't {action} Everywhere.\n\n{error}"));
    // SAFETY: NUL-terminated strings.
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Everywhere"), MB_ICONERROR) };
}
