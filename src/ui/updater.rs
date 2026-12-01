//! Finds newer releases on GitHub and installs them with their setup program.
//!
//! Only the installed copy updates itself. A build or a copy run from elsewhere is left alone.

use std::ffi::c_void;
use std::io;
use std::process::Command;

use everywhere::scan::wide;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::core::{PCWSTR, w};

use crate::setup;

const HOST: PCWSTR = w!("github.com");
const RELEASES: &str = "/Rishi-Bidani/everywhere/releases";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const SETUP_PREFIX: &str = "EverywhereSetup-";

/// Whether this is the copy in the install folder.
pub fn installed() -> bool {
    let (Ok(current), Ok(dir)) = (std::env::current_exe(), setup::install_dir()) else { return false };
    setup::same_file(&current, &dir.join("everywhere.exe"))
}

/// The newest release's version, if it is newer than this one.
pub fn check() -> io::Result<Option<String>> {
    let response = get(&format!("{RELEASES}/latest"), false)?;
    // Redirects to …/releases/tag/v1.2.3, or just to …/releases before the first release.
    match (response.status, response.location.as_deref()) {
        (300..400, Some(to)) => Ok(to
            .rsplit_once("/tag/v")
            .map(|(_, latest)| latest)
            .filter(|latest| newer(latest, CURRENT))
            .map(str::to_owned)),
        (status, _) => Err(io::Error::other(format!("GitHub answered {status}"))),
    }
}

fn newer(candidate: &str, current: &str) -> bool {
    let parts = |version: &str| version.split('.').map(|part| part.parse().unwrap_or(0)).collect::<Vec<u64>>();
    parts(candidate) > parts(current)
}

/// Downloads `version`'s setup program, checks it against the release's checksums and starts it.
/// It quits this copy, replaces it and starts the new one in the tray.
pub fn install(version: &str) -> io::Result<()> {
    let name = format!("{SETUP_PREFIX}{version}.exe");
    let download = |file: &str| {
        let response = get(&format!("{RELEASES}/download/v{version}/{file}"), true)?;
        match response.status {
            200 => Ok(response.body),
            status => Err(io::Error::other(format!("Downloading {file}, GitHub answered {status}"))),
        }
    };
    let sums = String::from_utf8_lossy(&download("SHA256SUMS.txt")?).into_owned();
    let expected = sums
        .lines()
        .find_map(|line| line.split_once("  ").filter(|(_, file)| file.trim() == name).map(|(hash, _)| hash))
        .ok_or_else(|| io::Error::other(format!("{name} isn't in the release's checksums")))?;
    let program = download(&name)?;
    if !sha256(&program)?.eq_ignore_ascii_case(expected) {
        return Err(io::Error::other(format!("{name} doesn't match its checksum")));
    }
    let path = std::env::temp_dir().join(&name);
    std::fs::write(&path, &program)?;
    Command::new(&path).args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"]).spawn()?;
    Ok(())
}

/// Deletes setup programs left in the temp folder by earlier updates.
pub fn tidy() {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(SETUP_PREFIX) && name.ends_with(".exe") {
            // One still running is locked, and goes next time.
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn sha256(data: &[u8]) -> io::Result<String> {
    let mut hash = [0u8; 32];
    // SAFETY: the output is exactly a SHA-256's size.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) }.ok()?;
    Ok(hash.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// A WinHTTP handle, closed when dropped.
struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        if raw.is_null() { Err(io::Error::last_os_error()) } else { Ok(Self(raw)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: opened by WinHTTP and closed only here.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

struct Response {
    status: u32,
    location: Option<String>,
    body: Vec<u8>,
}

/// A GET from GitHub over HTTPS, through the system's proxy settings.
fn get(path: &str, follow_redirects: bool) -> io::Result<Response> {
    let path = wide(path);
    // SAFETY: every handle outlives its children, and buffers are sized as WinHTTP is told.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("Everywhere"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 30_000)?;
        let connection = Handle::new(WinHttpConnect(session.0, HOST, INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if !follow_redirects {
            let disable = WINHTTP_DISABLE_REDIRECTS.to_ne_bytes();
            WinHttpSetOption(Some(request.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&disable))?;
        }
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

        let (mut status, mut size) = (0u32, 4u32);
        let level = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        let status_at = Some((&raw mut status).cast());
        WinHttpQueryHeaders(request.0, level, PCWSTR::null(), status_at, &mut size, std::ptr::null_mut())?;
        let mut location = [0u16; 2048];
        let mut size = size_of_val(&location) as u32;
        let location_at = Some(location.as_mut_ptr().cast());
        let location = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            location_at,
            &mut size,
            std::ptr::null_mut(),
        )
        .ok()
        .map(|()| String::from_utf16_lossy(&location[..size as usize / 2]));

        let mut body = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            let mut read = 0;
            WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read)?;
            if read == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
        Ok(Response { status, location, body })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_by_number() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("0.10.0", "0.9.3"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0", "0.2.0"));
    }

    // These reach GitHub, so they only run when asked: cargo test -- --ignored

    #[test]
    #[ignore]
    fn asks_github_for_the_latest_release() {
        let latest = check().unwrap();
        assert!(latest.is_none_or(|version| newer(&version, CURRENT)));
    }

    #[test]
    #[ignore]
    fn follows_the_download_redirect() {
        let file = "/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-pc-windows-msvc.zip.sha256";
        let response = get(file, true).unwrap();
        assert_eq!(response.status, 200);
        assert!(String::from_utf8_lossy(&response.body).contains("ripgrep-14.1.1-x86_64-pc-windows-msvc.zip"));
    }

    #[test]
    fn hashes_like_sha256() {
        let empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(sha256(b"").unwrap(), empty);
    }
}
