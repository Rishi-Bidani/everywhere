//! Text formatting for display.

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::Storage::FileSystem::FileTimeToLocalFileTime;
use windows::Win32::System::Time::FileTimeToSystemTime;

pub fn count(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    if unit == "B" || value >= 10.0 { format!("{value:.0} {unit}") } else { format!("{value:.1} {unit}") }
}

pub fn date(filetime: u64) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let utc = FILETIME { dwLowDateTime: filetime as u32, dwHighDateTime: (filetime >> 32) as u32 };
    let mut local = FILETIME::default();
    let mut time = SYSTEMTIME::default();
    // SAFETY: all arguments are valid references.
    let converted =
        unsafe { FileTimeToLocalFileTime(&utc, &mut local).is_ok() && FileTimeToSystemTime(&local, &mut time).is_ok() };
    match MONTHS.get((time.wMonth as usize).wrapping_sub(1)) {
        Some(month) if converted => format!("{} {month} {}", time.wDay, time.wYear),
        _ => String::new(),
    }
}

const MINUTE: u64 = 60 * 10_000_000;
pub const HOUR: u64 = 60 * MINUTE;
pub const DAY: u64 = 24 * HOUR;

/// How long ago `then` was. Both are FILETIMEs.
pub fn age(then: u64, now: u64) -> String {
    match now.saturating_sub(then) {
        past if past < MINUTE => "just now".to_owned(),
        past if past < HOUR => format!("{} min ago", past / MINUTE),
        past if past < DAY => format!("{} hr ago", past / HOUR),
        past if past < 2 * DAY => "yesterday".to_owned(),
        past if past < 7 * DAY => format!("{} days ago", past / DAY),
        _ => date(then),
    }
}

/// Bidi controls can make `photo<RLO>gpj.exe` read as `photoexe.jpg`, so they are never rendered.
pub fn safe(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '\u{fffd}',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}
