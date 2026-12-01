//! Colors, following the Windows light and dark setting.

use everywhere::query::Category;
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Registry::*;
use windows::core::{BOOL, w};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub u32);

impl Color {
    pub fn gdi(self) -> COLORREF {
        COLORREF((self.0 & 0xff) << 16 | (self.0 & 0xff00) | self.0 >> 16)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub dark: bool,
    pub background: Color,
    pub field: Color,
    pub border: Color,
    pub hover: Color,
    pub selected: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub live: Color,
    pub busy: Color,
}

const DARK: Theme = Theme {
    dark: true,
    background: Color(0x101217),
    field: Color(0x1a1d25),
    border: Color(0x2a2e39),
    hover: Color(0x181b22),
    selected: Color(0x202636),
    text: Color(0xeceef3),
    muted: Color(0x8b92a3),
    accent: Color(0x6ea8ff),
    on_accent: Color(0x0b1220),
    live: Color(0x4ccf8f),
    busy: Color(0xf2b84b),
};

const LIGHT: Theme = Theme {
    dark: false,
    background: Color(0xf6f7f9),
    field: Color(0xffffff),
    border: Color(0xdde0e7),
    hover: Color(0xedeff3),
    selected: Color(0xe0e9fa),
    text: Color(0x191c23),
    muted: Color(0x616979),
    accent: Color(0x2563d9),
    on_accent: Color(0xffffff),
    live: Color(0x1f9d63),
    busy: Color(0xc78212),
};

impl Theme {
    pub fn system() -> Self {
        let mut light = 0u32;
        let mut size = size_of_val(&light) as u32;
        // SAFETY: `light` is a DWORD and `size` says so.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut light).cast()),
                Some(&mut size),
            )
        };
        if status.is_ok() && light == 1 { LIGHT } else { DARK }
    }

    /// Blends the title bar into the window.
    pub fn apply_to_frame(&self, window: HWND) {
        let dark = BOOL::from(self.dark);
        let (caption, text) = (self.background.gdi(), self.text.gdi());
        // SAFETY: each pointer matches the size passed. Older builds reject these, which is harmless.
        unsafe {
            let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
            let _ = DwmSetWindowAttribute(window, DWMWA_CAPTION_COLOR, (&raw const caption).cast(), 4);
            let _ = DwmSetWindowAttribute(window, DWMWA_TEXT_COLOR, (&raw const text).cast(), 4);
        }
    }

    /// Glyph and tint for a kind of result.
    pub fn kind(&self, category: Category) -> (&'static str, Color) {
        let (glyph, dark, light) = match category {
            Category::Folders => ("\u{e8b7}", 0xf5c451, 0xb57d0b),
            Category::Documents => ("\u{e8a5}", 0x6ea8ff, 0x2563d9),
            Category::Images => ("\u{eb9f}", 0x5fd3a2, 0x17875a),
            Category::Video => ("\u{e714}", 0xf27d9b, 0xc23a60),
            Category::Audio => ("\u{e8d6}", 0xc491f5, 0x7d42bd),
            Category::Code => ("\u{e943}", 0x56c8d8, 0x0d7f90),
            Category::Apps => ("\u{ecaa}", 0xf59b62, 0xbd5b1d),
            Category::All => ("\u{e7c3}", 0x9aa1b2, 0x5c6474),
        };
        (glyph, Color(if self.dark { dark } else { light }))
    }
}
