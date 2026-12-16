//! Themes: the colors and shapes the window is drawn with, in light and dark.
//!
//! The layout and what's written stay the same in every theme. A theme picks the colors, a few sizes
//! and words, and draws the shapes behind things. To add one, implement [`Theme`] and list it in
//! [`THEMES`].

mod fluent;
mod melted;
mod plain;
mod wizard;

use std::path::Path;

use everywhere::query::Category;
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::System::Registry::*;
use windows::core::{BOOL, w};

use super::canvas::Canvas;
use super::layout::Rect;
use crate::ui::settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color(pub u32);

impl Color {
    pub fn gdi(self) -> COLORREF {
        COLORREF((self.0 & 0xff) << 16 | (self.0 & 0xff00) | self.0 >> 16)
    }
}

/// A color for each kind of result.
#[derive(Debug, Clone, Copy)]
pub struct Flavors {
    pub folders: Color,
    pub documents: Color,
    pub images: Color,
    pub video: Color,
    pub audio: Color,
    pub code: Color,
    pub apps: Color,
    pub other: Color,
    /// PDFs, red as their readers draw them, instead of the documents' color.
    pub pdf: Color,
}

/// One theme's colors, in light or dark.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub background: Color,
    pub hover: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    /// The big words, like the heading over recent changes.
    pub title: Color,
    /// The title bar and its text, or `None` to blend it into the window.
    pub caption: Option<(Color, Color)>,
    /// The search bar, and what's on it.
    pub field: Color,
    pub on_field: Color,
    /// Under the clear button while pointed at.
    pub clear_hover: Color,
    /// Under the selected row, and what's on it.
    pub selection: Color,
    pub on_selection: Color,
    pub on_selection_marked: Color,
    /// The selected row's icon, or `None` to keep its kind's color.
    pub selected_tile: Option<Color>,
    /// The icons and labels drawn on the flavors.
    pub on_flavor: Color,
    /// The All filter when chosen, and its label.
    pub all: Color,
    pub on_all: Color,
    pub scroll_hover: Color,
    pub footer_text: Color,
    pub busy: Color,
    pub live: Color,
    pub flavors: Flavors,
}

impl Palette {
    pub fn flavor(&self, category: Category) -> Color {
        let f = &self.flavors;
        match category {
            Category::Folders => f.folders,
            Category::Documents => f.documents,
            Category::Images => f.images,
            Category::Video => f.video,
            Category::Audio => f.audio,
            Category::Code => f.code,
            Category::Apps => f.apps,
            Category::All => f.other,
        }
    }
}

/// Font families, for regular, semibold and black text.
#[derive(Debug, Clone, Copy)]
pub struct Typeface {
    pub regular: &'static str,
    pub strong: &'static str,
    pub heavy: &'static str,
    /// What `heavy` is asked for at, so a family that is already bold isn't made bolder.
    pub heavy_weight: i32,
}

pub const SEGOE: Typeface =
    Typeface { regular: "Segoe UI", strong: "Segoe UI Semibold", heavy: "Segoe UI Black", heavy_weight: 900 };

/// The sizes and words that differ between themes, in DIPs.
#[derive(Debug, Clone, Copy)]
pub struct Shape {
    pub search_height: f32,
    /// The size of what's typed. Bold is heavy and black, otherwise it's regular.
    pub search_text: f32,
    pub search_bold: bool,
    pub chips_top: f32,
    /// Where the list starts.
    pub header: f32,
    /// Room for the heading over the settings.
    pub heading: f32,
    pub empty_title: &'static str,
    pub title_size: f32,
    /// Whether the titles drip.
    pub drips: bool,
    /// Whether the search bar moves as you type.
    pub wobbles: bool,
    /// How round highlights and buttons are, from 0 for square to 1.
    pub rounding: f32,
    pub fonts: Typeface,
}

pub trait Theme: Sync {
    /// What the choice is saved as, so never change one.
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn palette(&self, dark: bool) -> &'static Palette;
    fn shape(&self) -> &'static Shape;

    /// Drawn first, under everything. `field` is where the search bar goes, and `header` where the
    /// navigation row under it ends.
    fn backdrop(&self, _canvas: &mut Canvas, _palette: &Palette, _window: Rect, _field: Rect, _header: f32) {}
    /// `field` is the bar itself. Filters start under it and end at `chips_end`. `wobble` goes from 1
    /// just after typing down to 0.
    fn search_bar(&self, canvas: &mut Canvas, palette: &Palette, field: Rect, chips_end: f32, wobble: f32);
    /// The chosen filter.
    fn chip(&self, canvas: &mut Canvas, palette: &Palette, chip: Rect, color: Color);
    /// The button that clears the search, returning the color for its cross.
    fn clear_button(&self, canvas: &mut Canvas, palette: &Palette, button: Rect, hover: bool) -> Color {
        let back = if hover { palette.clear_hover } else { palette.on_field };
        canvas.fill(button, 16.0 * self.shape().rounding, back, 1.0);
        palette.field
    }
    /// The square behind a result's icon. `age` is how long ago it changed, in 100 ns units, for recent
    /// changes. `seed` is fixed for each name.
    fn tile(&self, canvas: &mut Canvas, tile: Rect, color: Color, age: Option<u64>, seed: u32);
    /// The icon for a kind of result, and its color when its tile is `tile`.
    fn icon(&self, palette: &Palette, category: Category, _tile: Color) -> (&'static str, Color) {
        (glyph(category), palette.on_flavor)
    }
    /// Drawn before the rows, so it can spill onto the next.
    fn selection(&self, canvas: &mut Canvas, palette: &Palette, row: Rect);
    fn thumb(&self, canvas: &mut Canvas, thumb: Rect, color: Color);
    fn footer(&self, canvas: &mut Canvas, palette: &Palette, footer: Rect);
}

pub static THEMES: &[&dyn Theme] = &[&fluent::Fluent, &melted::Melted, &plain::Plain, &wizard::Wizard];

pub fn default() -> &'static dyn Theme {
    THEMES[0]
}

/// Glyph for a kind of result.
pub fn glyph(category: Category) -> &'static str {
    match category {
        Category::Folders => "\u{e8b7}",
        Category::Documents => "\u{e8a5}",
        Category::Images => "\u{eb9f}",
        Category::Video => "\u{e714}",
        Category::Audio => "\u{e8d6}",
        Category::Code => "\u{e943}",
        Category::Apps => "\u{ecaa}",
        Category::All => "\u{e7c3}",
    }
}

/// A glyph for a kind of file more particular than its category, by its lowercase extension. Its
/// color still comes from the category.
pub fn file_glyph(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "pdf" => "\u{ea90}",
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "cab" => "\u{f012}",
        "txt" | "md" | "log" | "rtf" => "\u{f000}",
        "xls" | "xlsx" | "xlsm" | "csv" | "tsv" | "ods" | "numbers" => "\u{e80a}",
        "ppt" | "pptx" | "odp" | "key" => "\u{e786}",
        "ttf" | "otf" | "woff" | "woff2" | "fon" => "\u{e8d2}",
        "bat" | "cmd" | "ps1" | "psm1" | "sh" | "vbs" => "\u{e756}",
        "html" | "htm" | "mhtml" => "\u{e774}",
        "lnk" | "url" => "\u{e71b}",
        "eml" | "msg" => "\u{e715}",
        "vcf" => "\u{e77b}",
        "ics" => "\u{e787}",
        "pem" | "pfx" | "p12" | "pub" | "gpg" | "asc" => "\u{e8d7}",
        "crt" | "cer" => "\u{eb95}",
        "iso" | "img" | "vhd" | "vhdx" | "vmdk" | "dmg" => "\u{e958}",
        "epub" | "mobi" | "azw" | "azw3" => "\u{e82d}",
        "ini" | "cfg" | "conf" | "toml" | "yaml" | "yml" | "env" | "reg" => "\u{e713}",
        "db" | "sqlite" | "sqlite3" | "mdb" | "accdb" => "\u{ee94}",
        "obj" | "stl" | "fbx" | "3mf" | "blend" | "gltf" | "glb" => "\u{f158}",
        "srt" | "vtt" | "ass" => "\u{e7f0}",
        "m3u" | "m3u8" | "pls" => "\u{e90b}",
        "psd" | "ai" | "sketch" | "fig" | "xcf" | "kra" => "\u{e790}",
        "crdownload" | "part" | "partial" | "torrent" => "\u{e896}",
        _ => return None,
    })
}

/// The theme chosen last, from the settings in `dir`.
pub fn load(dir: &Path) -> &'static dyn Theme {
    let id = settings::get(dir, "theme");
    THEMES.iter().copied().find(|theme| Some(theme.id()) == id.as_deref()).unwrap_or_else(default)
}

pub fn save(dir: &Path, theme: &dyn Theme) -> std::io::Result<()> {
    settings::set(dir, "theme", theme.id())
}

/// Whether Windows wants apps dark.
pub fn system_is_dark() -> bool {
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
    !(status.is_ok() && light == 1)
}

/// Blends the title bar into the window.
pub fn apply_to_frame(palette: &Palette, window: HWND) {
    let dark = BOOL::from(palette.dark);
    let (caption, text) = palette.caption.unwrap_or((palette.background, palette.text));
    let (caption, text) = (caption.gdi(), text.gdi());
    // SAFETY: each pointer matches the size passed. Older builds reject these, which is harmless.
    unsafe {
        let _ = DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, (&raw const dark).cast(), 4);
        let _ = DwmSetWindowAttribute(window, DWMWA_CAPTION_COLOR, (&raw const caption).cast(), 4);
        let _ = DwmSetWindowAttribute(window, DWMWA_TEXT_COLOR, (&raw const text).cast(), 4);
    }
}

#[cfg(test)]
mod tests {
    use super::{THEMES, default, load, save};

    #[test]
    fn remembers_the_choice() {
        let dir = std::env::temp_dir().join(format!("everywhere-theme-{}", std::process::id()));
        assert_eq!(load(&dir).id(), default().id());
        for theme in THEMES {
            save(&dir, *theme).unwrap();
            assert_eq!(load(&dir).id(), theme.id());
        }
        // Gone in a later version, say.
        std::fs::write(dir.join("settings.txt"), "theme=retired\n").unwrap();
        assert_eq!(load(&dir).id(), default().id());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ids_are_unique() {
        for (at, theme) in THEMES.iter().enumerate() {
            assert!(THEMES[..at].iter().all(|other| other.id() != theme.id()), "{}", theme.id());
        }
    }
}
