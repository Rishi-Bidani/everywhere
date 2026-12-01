//! Notification area icon.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::HICON;

const ID: u32 = 1;

fn data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: window, uID: ID, ..Default::default() }
}

pub fn add(window: HWND, icon: HICON, message: u32) {
    let mut data = data(window);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = message;
    data.hIcon = icon;
    copy(&mut data.szTip, "Everywhere");
    // SAFETY: `data` is fully initialized.
    let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
}

/// A notification from the icon, which Windows shows as a toast. Clicking it sends
/// `NIN_BALLOONUSERCLICK`.
pub fn notify(window: HWND, title: &str, text: &str, error: bool) {
    let mut data = data(window);
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = if error { NIIF_ERROR } else { NIIF_INFO };
    copy(&mut data.szInfoTitle, title);
    copy(&mut data.szInfo, text);
    // SAFETY: `data` is fully initialized.
    let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
}

/// Fills a fixed-size field, cutting `text` short to leave room for the terminator.
fn copy(to: &mut [u16], text: &str) {
    let room = to.len() - 1;
    for (to, from) in to[..room].iter_mut().zip(text.encode_utf16()) {
        *to = from;
    }
}

pub fn remove(window: HWND) {
    // SAFETY: `data` is fully initialized.
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data(window)) };
}
