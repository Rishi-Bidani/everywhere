//! Browsing: where the window is, what a folder holds, and the history of where it has been.
//!
//! Folders are read from disk on their own thread, with sizes and dates in the same pass, and
//! watched while shown. Searching inside one goes to the index instead, which already knows the
//! whole tree beneath it.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use everywhere::query::Category;
use everywhere::scan::wide;
use everywhere::sort::{Order, Sort};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, HANDLE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::Win32::UI::Shell::*;
use windows::core::{GUID, PCWSTR, w};

use super::format;

/// How often the shown folder is checked for changes.
const WATCH_EVERY: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Place {
    /// Searching every drive, or recent changes with nothing typed.
    #[default]
    Everywhere,
    /// Drives and the user's own folders.
    Computer,
    /// A folder, as `normalize` leaves it.
    Folder(String),
}

impl Place {
    /// Where going up leads.
    pub fn up(&self) -> Option<Place> {
        match self {
            Place::Everywhere => None,
            Place::Computer => Some(Place::Everywhere),
            Place::Folder(path) => Some(parent(path).map_or(Place::Computer, Place::Folder)),
        }
    }

    pub fn folder(&self) -> Option<&str> {
        match self {
            Place::Folder(path) => Some(path),
            _ => None,
        }
    }

    /// What the window and the search box call it.
    pub fn title(&self) -> String {
        match self {
            Place::Everywhere => "Everywhere".to_owned(),
            Place::Computer => "This PC".to_owned(),
            Place::Folder(path) => crumbs(path).pop().map_or_else(|| path.clone(), |(name, _)| name),
        }
    }

    /// The breadcrumbs, each with where it leads.
    pub fn crumbs(&self) -> Vec<(String, Place)> {
        match self {
            Place::Everywhere => vec![("Everywhere".to_owned(), Place::Everywhere)],
            Place::Computer => vec![("This PC".to_owned(), Place::Computer)],
            Place::Folder(path) => std::iter::once(("This PC".to_owned(), Place::Computer))
                .chain(crumbs(path).into_iter().map(|(name, path)| (name, Place::Folder(path))))
                .collect(),
        }
    }
}

/// A place visited, with what was selected there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visit {
    pub place: Place,
    pub selected: Option<String>,
}

/// Back and forward, as in a web browser.
#[derive(Debug, Default)]
pub struct History {
    back: Vec<Visit>,
    forward: Vec<Visit>,
}

impl History {
    /// Leaving `from` for somewhere new.
    pub fn leave(&mut self, from: Visit) {
        self.back.push(from);
        self.forward.clear();
    }

    /// Where back leads, given where the window is.
    pub fn back(&mut self, from: Visit) -> Option<Visit> {
        let to = self.back.pop()?;
        self.forward.push(from);
        Some(to)
    }

    pub fn forward(&mut self, from: Visit) -> Option<Visit> {
        let to = self.forward.pop()?;
        self.back.push(from);
        Some(to)
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

/// Backslashes only, and no trailing one except on a drive's root: `C:\`, `C:\Users`.
pub fn normalize(path: &str) -> String {
    let mut path = path.trim().replace('/', "\\");
    while path.len() > 3 && path.ends_with('\\') {
        path.pop();
    }
    if path.len() == 2 && path.ends_with(':') {
        path.push('\\');
    }
    if let Some(drive) = path.get(..1)
        && path.get(1..3) == Some(":\\")
    {
        path.replace_range(..1, &drive.to_ascii_uppercase());
    }
    path
}

/// A drive path like `C:\x` or a share like `\\server\share\x`.
pub fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    drive || share_root(path).is_some()
}

/// `\\server\share`, the most of a network path that can be shown on its own.
fn share_root(path: &str) -> Option<usize> {
    let rest = path.strip_prefix(r"\\")?;
    let server = rest.find('\\')?;
    let share = rest[server + 1..].find('\\').map_or(rest.len(), |at| server + 1 + at);
    (share > server + 1).then_some(share + 2)
}

/// The folder holding `path`, or `None` at a drive's or a share's root.
pub fn parent(path: &str) -> Option<String> {
    let root = share_root(path).unwrap_or(3);
    if path.len() <= root {
        return None;
    }
    let (head, _) = path.rsplit_once('\\')?;
    Some(normalize(if head.len() < root { &path[..root] } else { head }))
}

/// Each folder on the way to `path`, named, with its own path.
pub fn crumbs(path: &str) -> Vec<(String, String)> {
    let root = share_root(path).unwrap_or(3).min(path.len());
    let mut out = vec![(path[..root].trim_end_matches('\\').to_owned(), normalize(&path[..root]))];
    let mut at = path[..root].to_owned();
    for part in path[root..].split('\\').filter(|part| !part.is_empty()) {
        if !at.ends_with('\\') {
            at.push('\\');
        }
        at.push_str(part);
        out.push((part.to_owned(), at.clone()));
    }
    out
}

/// `%USERPROFILE%\x` and the like, as typed into the search box.
pub fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        let Some(len) = rest[start + 1..].find('%') else { break };
        let name = &rest[start + 1..start + 1 + len];
        out.push_str(&rest[..start]);
        match std::env::var(name) {
            Ok(value) if !name.is_empty() => out.push_str(&value),
            _ => out.push_str(&rest[start..start + len + 2]),
        }
        rest = &rest[start + len + 2..];
    }
    out.push_str(rest);
    out
}

/// One thing in a folder, or a drive or known folder on This PC.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: u64,
    /// Hidden or a protected system file.
    pub hidden: bool,
    /// The folder it is in, when it isn't the one being shown.
    pub folder: Option<String>,
    /// Shown instead of the name.
    pub label: Option<String>,
    /// Shown instead of the size.
    pub note: Option<String>,
    /// Drawn instead of the usual icon for its kind.
    pub icon: Option<&'static str>,
}

impl Entry {
    pub fn category(&self) -> Category {
        if self.is_dir {
            return Category::Folders;
        }
        self.name.rsplit_once('.').map_or(Category::All, |(_, ext)| Category::of_extension(&ext.to_lowercase()))
    }
}

/// Folders first, then as `sort` says. Names compare as Explorer compares them, numbers by value.
pub fn arrange(entries: &mut Vec<Entry>, sort: Sort) {
    let keys: Vec<Box<[u16]>> = entries.iter().map(|entry| wide(&entry.name).into()).collect();
    let mut order: Vec<usize> = (0..entries.len()).collect();
    let by_name = |a: usize, b: usize| {
        // SAFETY: both are NUL-terminated.
        unsafe { StrCmpLogicalW(PCWSTR(keys[a].as_ptr()), PCWSTR(keys[b].as_ptr())) }.cmp(&0)
    };
    order.sort_by(|&a, &b| {
        let (x, y) = (&entries[a], &entries[b]);
        let within = match sort.by {
            Order::Best | Order::Name => by_name(a, b),
            Order::Size if x.is_dir => by_name(a, b),
            Order::Size => x.size.cmp(&y.size).then_with(|| by_name(a, b)),
            Order::Date => x.modified.cmp(&y.modified).then_with(|| by_name(a, b)),
        };
        let within = if sort.descending { within.reverse() } else { within };
        y.is_dir.cmp(&x.is_dir).then(within)
    });
    let mut taken: Vec<Option<Entry>> = std::mem::take(entries).into_iter().map(Some).collect();
    *entries = order.into_iter().filter_map(|at| taken[at].take()).collect();
}

/// What the filters and the hidden switch leave showing. Folders stay, so there's a way onward.
pub fn shows(entry: &Entry, category: Category, hidden: bool) -> bool {
    if entry.hidden && !hidden {
        return false;
    }
    match category {
        Category::All => true,
        Category::Folders => entry.is_dir,
        _ => entry.is_dir || entry.category() == category,
    }
}

/// Whether Explorer is set to show hidden files.
pub fn explorer_shows_hidden() -> bool {
    let mut value = 0u32;
    let mut size = size_of_val(&value) as u32;
    // SAFETY: `value` is a DWORD and `size` says so.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"),
            w!("Hidden"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
    };
    status.is_ok() && value == 1
}

fn filetime(time: windows::Win32::Foundation::FILETIME) -> u64 {
    (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64
}

/// Everything in `folder`, or why it couldn't be read.
pub fn read_folder(folder: &str) -> Result<Vec<Entry>, String> {
    let slash = if folder.ends_with('\\') { "" } else { "\\" };
    let long = match folder.strip_prefix(r"\\") {
        Some(share) => format!(r"\\?\UNC\{share}"),
        None => format!(r"\\?\{folder}"),
    };
    let pattern = wide(&format!("{long}{slash}*"));
    let mut data = WIN32_FIND_DATAW::default();
    let mut entries = Vec::new();
    // SAFETY: `pattern` is NUL-terminated, `data` is a valid out-pointer, the handle is closed below.
    unsafe {
        let handle = match FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            (&raw mut data).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        ) {
            Ok(handle) => handle,
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(entries),
            Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => {
                return Err("You don't have permission to open this folder".to_owned());
            }
            Err(e) => return Err(format!("Couldn't open this folder. {}", e.message())),
        };
        loop {
            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
            let name = &data.cFileName[..len];
            if name != [b'.' as u16] && name != [b'.' as u16; 2] {
                let attributes = data.dwFileAttributes;
                entries.push(Entry {
                    name: String::from_utf16_lossy(name),
                    is_dir: attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
                    size: (data.nFileSizeHigh as u64) << 32 | data.nFileSizeLow as u64,
                    modified: filetime(data.ftLastWriteTime),
                    hidden: attributes & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0,
                    ..Entry::default()
                });
            }
            if let Err(e) = FindNextFileW(handle, &mut data) {
                let _ = FindClose(handle);
                if e.code() != ERROR_NO_MORE_FILES.to_hresult() {
                    return Err(format!("Couldn't read all of this folder. {}", e.message()));
                }
                break;
            }
        }
    }
    Ok(entries)
}

fn known_folder(id: &GUID) -> Option<String> {
    // SAFETY: the returned string is freed after copying.
    unsafe {
        let path = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text
    }
}

/// The user's own folders, then every drive with how full it is.
pub fn read_computer() -> Vec<Entry> {
    let mut entries = Vec::new();
    let known = [
        (&FOLDERID_Desktop, "\u{e7f4}"),
        (&FOLDERID_Downloads, "\u{e896}"),
        (&FOLDERID_Documents, "\u{e8a5}"),
        (&FOLDERID_Pictures, "\u{e91b}"),
        (&FOLDERID_Music, "\u{ec4f}"),
        (&FOLDERID_Videos, "\u{e714}"),
        (&FOLDERID_Profile, "\u{e77b}"),
    ];
    for (id, icon) in known {
        let Some(path) = known_folder(id) else { continue };
        let Some(folder) = parent(&path) else { continue };
        let name = path.rsplit('\\').next().unwrap_or_default().to_owned();
        entries.push(Entry { name, is_dir: true, folder: Some(folder), icon: Some(icon), ..Entry::default() });
    }

    // SAFETY: plain queries with NUL-terminated arguments and valid out-pointers.
    let mask = unsafe { GetLogicalDrives() };
    for letter in (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i) as char) {
        let root = format!("{letter}:\\");
        let path = wide(&root);
        let kind = unsafe { GetDriveTypeW(PCWSTR(path.as_ptr())) };
        let mut label = [0u16; 261];
        let named =
            unsafe { GetVolumeInformationW(PCWSTR(path.as_ptr()), Some(&mut label), None, None, None, None).is_ok() };
        let label = String::from_utf16_lossy(&label[..label.iter().position(|&c| c == 0).unwrap_or(0)]);
        let (fallback, icon) = match kind {
            2 => ("USB Drive", "\u{e88e}"),
            4 => ("Network Drive", "\u{e8ce}"),
            5 => ("CD Drive", "\u{eda2}"),
            _ => ("Local Disk", "\u{eda2}"),
        };
        let label = if named && !label.is_empty() { label } else { fallback.to_owned() };
        let (mut free, mut total) = (0u64, 0u64);
        let sized = unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), None, Some(&mut total), Some(&mut free)) };
        let note = sized.is_ok().then(|| format!("{} free of {}", format::size(free), format::size(total)));
        entries.push(Entry {
            name: String::new(),
            is_dir: true,
            size: total - free.min(total),
            folder: Some(root),
            label: Some(format!("{label} ({letter}:)")),
            note,
            icon: Some(icon),
            ..Entry::default()
        });
    }
    entries
}

/// A place in the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Side {
    pub label: String,
    pub icon: &'static str,
    pub place: Place,
    /// Starts a group, with some room before it.
    pub group: bool,
}

/// Everywhere and This PC, then the user's own folders, then the drives, from what `read_computer`
/// found.
pub fn sidebar(computer: &[Entry]) -> Vec<Side> {
    let mut sides = vec![
        Side { label: "Everywhere".into(), icon: "\u{e721}", place: Place::Everywhere, group: true },
        Side { label: "This PC".into(), icon: "\u{e977}", place: Place::Computer, group: false },
    ];
    let mut last_was_drive = None;
    for entry in computer {
        let Some(folder) = &entry.folder else { continue };
        let drive = entry.label.is_some();
        let path = if drive { normalize(folder) } else { join(folder, &entry.name) };
        sides.push(Side {
            label: entry.label.clone().unwrap_or_else(|| entry.name.clone()),
            icon: entry.icon.unwrap_or("\u{e8b7}"),
            place: Place::Folder(path),
            group: last_was_drive != Some(drive),
        });
        last_was_drive = Some(drive);
    }
    sides
}

/// Which place in the sidebar the window is at: the one it's in that is deepest, so Downloads
/// rather than C: when inside Downloads.
pub fn side_for(sides: &[Side], place: &Place) -> Option<usize> {
    let Place::Folder(path) = place else { return sides.iter().position(|side| side.place == *place) };
    let path = path.to_lowercase();
    let inside = |folder: &str| {
        let folder = folder.to_lowercase();
        path == folder || path.starts_with(&format!("{}\\", folder.trim_end_matches('\\')))
    };
    sides
        .iter()
        .enumerate()
        .filter_map(|(at, side)| Some((at, side.place.folder()?)))
        .filter(|(_, folder)| inside(folder))
        .max_by_key(|(_, folder)| folder.len())
        .map(|(at, _)| at)
}

/// What the lister found.
pub enum Listed {
    Entries {
        generation: u64,
        place: Place,
        entries: Result<Vec<Entry>, String>,
    },
    /// How many entries each subfolder holds, from the index, which comes a moment later.
    Counts {
        generation: u64,
        counts: HashMap<String, usize>,
    },
    /// The folder being shown changed on disk.
    Changed {
        generation: u64,
    },
}

type Shared = (Mutex<Option<(u64, Place)>>, Condvar);

/// Reads folders on its own thread, as a network share or a sleeping disk can take seconds.
pub struct Lister {
    wanted: Arc<Shared>,
    found: Arc<Mutex<Vec<Listed>>>,
}

impl Lister {
    /// `counts` reads subfolder sizes from the index; `notify` says something was found.
    pub fn start(
        counts: impl Fn(&str) -> Vec<(String, usize)> + Send + 'static,
        notify: impl Fn() + Send + 'static,
    ) -> Self {
        let wanted: Arc<Shared> = Arc::default();
        let found: Arc<Mutex<Vec<Listed>>> = Arc::default();
        let (queue, out) = (wanted.clone(), found.clone());
        std::thread::spawn(move || {
            let mut watching: Option<(u64, HANDLE)> = None;
            let tell = |listed: Listed| {
                out.lock().unwrap().push(listed);
                notify();
            };
            loop {
                let asked = {
                    let guard = queue.0.lock().unwrap();
                    let (mut guard, _) = queue.1.wait_timeout_while(guard, WATCH_EVERY, |ask| ask.is_none()).unwrap();
                    guard.take()
                };
                let Some((generation, place)) = asked else {
                    if let Some((generation, handle)) = watching
                        // SAFETY: the handle is open until replaced below.
                        && unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0
                    {
                        tell(Listed::Changed { generation });
                        // SAFETY: as above.
                        let _ = unsafe { FindNextChangeNotification(handle) };
                    }
                    continue;
                };
                if let Some((_, handle)) = watching.take() {
                    // SAFETY: opened below and closed only here.
                    let _ = unsafe { FindCloseChangeNotification(handle) };
                }
                let entries = match &place {
                    Place::Everywhere => continue,
                    Place::Computer => Ok(read_computer()),
                    Place::Folder(path) => read_folder(path),
                };
                let read = entries.is_ok();
                tell(Listed::Entries { generation, place: place.clone(), entries });
                let Place::Folder(path) = place else { continue };
                if read {
                    let filter = FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_DIR_NAME
                        | FILE_NOTIFY_CHANGE_SIZE
                        | FILE_NOTIFY_CHANGE_LAST_WRITE
                        | FILE_NOTIFY_CHANGE_ATTRIBUTES;
                    let path = wide(&path);
                    // SAFETY: `path` is NUL-terminated; the handle is closed when replaced.
                    if let Ok(handle) = unsafe { FindFirstChangeNotificationW(PCWSTR(path.as_ptr()), false, filter) } {
                        watching = Some((generation, handle));
                    }
                }
                let counts = counts(&path).into_iter().collect();
                tell(Listed::Counts { generation, counts });
            }
        });
        Self { wanted, found }
    }

    /// Replaces whatever was still waiting.
    pub fn request(&self, generation: u64, place: Place) {
        *self.wanted.0.lock().unwrap() = Some((generation, place));
        self.wanted.1.notify_one();
    }

    pub fn take(&self) -> Vec<Listed> {
        std::mem::take(&mut *self.found.lock().unwrap())
    }
}

/// `name` inside `folder`.
pub fn join(folder: &str, name: &str) -> String {
    if folder.ends_with('\\') { format!("{folder}{name}") } else { format!("{folder}\\{name}") }
}

/// Whether `path` is a folder, or a link to one, that can be browsed.
pub fn is_folder(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// A name for a new folder in `folder` that isn't taken.
pub fn new_folder_name(folder: &str) -> String {
    let taken = |name: &str| std::fs::symlink_metadata(format!(r"{folder}\{name}")).is_ok();
    (1..)
        .map(|n| if n == 1 { "New folder".to_owned() } else { format!("New folder ({n})") })
        .find(|name| !taken(name))
        .unwrap_or_default()
}

/// A name for a copy of `name` in `folder`, where it already is: `report (2).pdf`, then `(3)` and on,
/// as new folders are numbered. A copy of `report (2).pdf` takes the next free number too, and the
/// names in `chosen` count as taken.
pub fn copy_name(folder: &str, name: &str, is_dir: bool, chosen: &[String]) -> String {
    // A leading dot starts a name, not an extension.
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 && !is_dir => name.split_at(dot),
        _ => (name, ""),
    };
    let stem = stem
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" ("))
        .filter(|(_, number)| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
        .map_or(stem, |(base, _)| base);
    let taken = |name: &str| {
        chosen.iter().any(|other| other.eq_ignore_ascii_case(name))
            || std::fs::symlink_metadata(format!(r"\\?\{}", join(folder, name))).is_ok()
    };
    (2..).map(|n| format!("{stem} ({n}){extension}")).find(|name| !taken(name)).unwrap_or_default()
}

/// Names Windows refuses, apart from ones it quietly changes, which are refused here too.
pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
        && !name.ends_with(['.', ' '])
        && name.chars().all(|c| !c.is_control())
}

/// Compares paths as Windows does.
pub fn same_path(a: &str, b: &str) -> bool {
    normalize(a).to_lowercase() == normalize(b).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_tidied_and_climbed() {
        assert_eq!(normalize("c:"), r"C:\");
        assert_eq!(normalize(r"c:\Users\\"), r"C:\Users");
        assert_eq!(normalize("D:/a/b/"), r"D:\a\b");
        assert_eq!(parent(r"C:\Users\me"), Some(r"C:\Users".to_owned()));
        assert_eq!(parent(r"C:\Users"), Some(r"C:\".to_owned()));
        assert_eq!(parent(r"C:\"), None);
        assert_eq!(parent(r"\\nas\photos\2024"), Some(r"\\nas\photos".to_owned()));
        assert_eq!(parent(r"\\nas\photos"), None);
        assert!(
            is_absolute(r"C:\x") && is_absolute(r"\\nas\photos") && !is_absolute(r"src\main") && !is_absolute(r"\\nas")
        );
        assert!(same_path(r"c:\users\", r"C:\Users"));
    }

    #[test]
    fn crumbs_lead_back_up() {
        let names = |path: &str| crumbs(path).into_iter().map(|(name, at)| format!("{name}={at}")).collect::<Vec<_>>();
        assert_eq!(names(r"C:\"), [r"C:=C:\"]);
        assert_eq!(names(r"C:\Users\me"), [r"C:=C:\", r"Users=C:\Users", r"me=C:\Users\me"]);
        assert_eq!(names(r"\\nas\photos\2024"), [r"\\nas\photos=\\nas\photos", r"2024=\\nas\photos\2024"]);
        let place = Place::Folder(r"C:\Users".to_owned());
        assert_eq!(place.crumbs().len(), 3);
        assert_eq!(place.up(), Some(Place::Folder(r"C:\".to_owned())));
        assert_eq!(Place::Folder(r"C:\".to_owned()).up(), Some(Place::Computer));
        assert_eq!(Place::Computer.up(), Some(Place::Everywhere));
        assert_eq!(place.title(), "Users");
    }

    #[test]
    fn history_goes_both_ways() {
        let visit = |name: &str| Visit { place: Place::Folder(name.to_owned()), selected: None };
        let mut history = History::default();
        history.leave(visit("a"));
        history.leave(visit("b"));
        assert_eq!(history.back(visit("c")), Some(visit("b")));
        assert_eq!(history.back(visit("b")), Some(visit("a")));
        assert!(!history.can_go_back());
        assert_eq!(history.forward(visit("a")), Some(visit("b")));
        history.leave(visit("b"));
        assert!(!history.can_go_forward());
    }

    #[test]
    fn folders_come_first_and_numbers_by_value() {
        let entry = |name: &str, is_dir, size| Entry { name: name.to_owned(), is_dir, size, ..Entry::default() };
        let mut entries =
            vec![entry("b10.txt", false, 5), entry("B2.txt", false, 50), entry("zed", true, 0), entry("a", true, 0)];
        arrange(&mut entries, Sort::default());
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a", "zed", "B2.txt", "b10.txt"]);
        arrange(&mut entries, Sort::first(Order::Size));
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["zed", "a", "B2.txt", "b10.txt"]);
    }

    #[test]
    fn filters_keep_folders_and_hide_hidden() {
        let photo = Entry { name: "cat.JPG".into(), ..Entry::default() };
        let folder = Entry { name: "x".into(), is_dir: true, ..Entry::default() };
        let secret = Entry { name: "desktop.ini".into(), hidden: true, ..Entry::default() };
        assert!(shows(&photo, Category::Images, false) && shows(&folder, Category::Images, false));
        assert!(!shows(&photo, Category::Video, false) && !shows(&photo, Category::Folders, false));
        assert!(!shows(&secret, Category::All, false) && shows(&secret, Category::All, true));
    }

    #[test]
    fn the_sidebar_follows_where_it_is() {
        let known =
            Entry { name: "Downloads".into(), is_dir: true, folder: Some(r"C:\Users\me".into()), ..Entry::default() };
        let drive = Entry {
            is_dir: true,
            folder: Some(r"C:\".into()),
            label: Some("Local Disk (C:)".into()),
            ..Entry::default()
        };
        let sides = sidebar(&[known, drive]);
        let labels: Vec<(&str, bool)> = sides.iter().map(|side| (side.label.as_str(), side.group)).collect();
        assert_eq!(labels, [("Everywhere", true), ("This PC", false), ("Downloads", true), ("Local Disk (C:)", true)]);
        let at = |path: &str| side_for(&sides, &Place::Folder(path.to_owned()));
        assert_eq!(at(r"C:\Users\me\Downloads\x"), Some(2));
        assert_eq!(at(r"C:\Users\me\Downloads"), Some(2));
        assert_eq!(at(r"C:\Users\me\Downloadsx"), Some(3));
        assert_eq!(at(r"D:\x"), None);
        assert_eq!(side_for(&sides, &Place::Computer), Some(1));
    }

    #[test]
    fn names_and_variables() {
        assert!(valid_name("report.pdf") && !valid_name("a:b") && !valid_name("dots.") && !valid_name("  "));
        // SAFETY: tests in this module don't read this variable elsewhere.
        unsafe { std::env::set_var("EVERYWHERE_TEST_HOME", r"C:\Home") };
        assert_eq!(expand(r"%EVERYWHERE_TEST_HOME%\docs"), r"C:\Home\docs");
        assert_eq!(expand("100% sure"), "100% sure");
        assert_eq!(expand("%NOT_A_VARIABLE_HOPEFULLY%"), "%NOT_A_VARIABLE_HOPEFULLY%");
    }

    #[test]
    fn reads_a_real_folder() {
        let dir = std::env::temp_dir().join(format!("everywhere-browse-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        std::fs::write(dir.join("file.txt"), b"hello").unwrap();
        let path = normalize(dir.to_str().unwrap());
        let mut entries = read_folder(&path).unwrap();
        arrange(&mut entries, Sort::default());
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_dir && entries[0].name == "inner");
        assert_eq!((entries[1].name.as_str(), entries[1].size), ("file.txt", 5));
        assert_eq!(new_folder_name(&path), "New folder");
        assert_eq!(copy_name(&path, "file.txt", false, &[]), "file (2).txt");
        std::fs::write(dir.join("file (2).txt"), b"").unwrap();
        assert_eq!(copy_name(&path, "file.txt", false, &[]), "file (3).txt");
        assert_eq!(copy_name(&path, "file (2).txt", false, &[]), "file (3).txt");
        assert_eq!(copy_name(&path, "file.txt", false, &["file (3).txt".into()]), "file (4).txt");
        assert_eq!(copy_name(&path, "inner", true, &[]), "inner (2)");
        assert_eq!(copy_name(&path, "my.folder", true, &[]), "my.folder (2)");
        assert_eq!(copy_name(&path, ".gitignore", false, &[]), ".gitignore (2)");
        assert_eq!(copy_name(&path, "notes (draft).md", false, &[]), "notes (draft) (2).md");
        assert!(read_folder(&format!(r"{path}\missing")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
