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
    for (to, from) in data.szTip.iter_mut().zip("Everywhere".encode_utf16()) {
        *to = from;
    }
    // SAFETY: `data` is fully initialized.
    let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
}

pub fn remove(window: HWND) {
    // SAFETY: `data` is fully initialized.
    let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data(window)) };
}
