//! What else can be done with a file, read without loading anyone's shell extensions.
//!
//! Apps register most of their menu items as plain commands, such as "Open with Code" or "Add to
//! VLC media player's Playlist", and the apps a file opens with are in its associations. Both are
//! read here from the registry. Items that need an app's DLL, like 7-Zip's, are only in Windows'
//! own menu, which "Show more options" opens.

use everywhere::scan::wide;
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDataObject,
};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, PWSTR};

/// A command an app registered for a kind of file.
pub struct Verb {
    /// What the shell knows it as, to run it by.
    pub name: String,
    pub label: String,
}

/// The menu's own items, and Windows' that need a DLL or that Explorer leaves out.
const SKIPPED: &[&str] = &[
    "open",
    "opennew",
    "explore",
    "find",
    "properties",
    "openas",
    "pintohome",
    "pintostartscreen",
    "cmd",
    "powershell",
    "opennewwindow",
    "opennewprocess",
    "opennewtab",
    "openinwt",
];

/// The commands apps registered for `path`. With `extended`, also those shown only with Shift.
pub fn for_path(path: &str, is_dir: bool, extended: bool) -> Vec<Verb> {
    let mut keys = Vec::new();
    if is_dir {
        let drive = path.len() <= 3 && path.ends_with(":\\");
        keys.extend(if drive { ["Drive", "Folder"] } else { ["Directory", "Folder"] }.map(str::to_owned));
    } else {
        keys.push("*".to_owned());
        if let Some((_, ext)) = path.rsplit_once('.').filter(|(_, ext)| !ext.contains('\\')) {
            let ext = format!(".{}", ext.to_lowercase());
            if let Some(kind) = value(&ext, None) {
                keys.push(kind);
            }
            if let Some(perceived) = value(&ext, Some("PerceivedType")) {
                keys.push(format!(r"SystemFileAssociations\{perceived}"));
            }
            keys.push(format!(r"SystemFileAssociations\{ext}"));
            keys.push(ext);
        }
    }
    keys.push("AllFilesystemObjects".to_owned());

    let mut verbs: Vec<Verb> = Vec::new();
    for key in keys {
        let shell = format!(r"{key}\shell");
        for name in subkeys(&shell) {
            let lower = name.to_lowercase();
            if SKIPPED.contains(&lower.as_str()) || verbs.iter().any(|verb| verb.name.to_lowercase() == lower) {
                continue;
            }
            let verb = format!(r"{shell}\{name}");
            let hidden = ["LegacyDisable", "ProgrammaticAccessOnly"].iter().any(|value| has(&verb, value));
            if hidden || (!extended && has(&verb, "Extended")) {
                continue;
            }
            // Only plain commands: one that hands off to a COM object would load its DLL here.
            let command = format!(r"{verb}\command");
            if value(&command, None).is_none_or(|command| command.trim().is_empty()) || has(&command, "DelegateExecute")
            {
                continue;
            }
            let label = value(&verb, Some("MUIVerb")).or_else(|| value(&verb, None)).unwrap_or_else(|| name.clone());
            let label = indirect(&label).replace('&', "");
            if label.trim().is_empty() || verbs.iter().any(|verb| verb.label == label) {
                continue;
            }
            verbs.push(Verb { name, label });
        }
    }
    verbs
}

fn open(key: &str) -> Option<HKEY> {
    let key = wide(key);
    let mut opened = HKEY::default();
    // SAFETY: `key` is NUL-terminated; the handle is closed by the caller.
    let status = unsafe { RegOpenKeyExW(HKEY_CLASSES_ROOT, PCWSTR(key.as_ptr()), None, KEY_READ, &mut opened) };
    (status == ERROR_SUCCESS).then_some(opened)
}

fn subkeys(key: &str) -> Vec<String> {
    let Some(opened) = open(key) else { return Vec::new() };
    let mut names = Vec::new();
    let mut buffer = [0u16; 256];
    for index in 0.. {
        let mut length = buffer.len() as u32;
        // SAFETY: the buffer's length is passed with it.
        let status = unsafe {
            RegEnumKeyExW(opened, index, Some(PWSTR(buffer.as_mut_ptr())), &mut length, None, None, None, None)
        };
        if status != ERROR_SUCCESS {
            break;
        }
        names.push(String::from_utf16_lossy(&buffer[..length as usize]));
    }
    // SAFETY: opened above.
    let _ = unsafe { RegCloseKey(opened) };
    names
}

/// A string value of `key`, or its default with `None`.
fn value(key: &str, name: Option<&str>) -> Option<String> {
    let key = wide(key);
    let name = name.map(wide);
    let name = name.as_ref().map_or(PCWSTR::null(), |name| PCWSTR(name.as_ptr()));
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    // SAFETY: the buffer's size in bytes is passed with it.
    let status = unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            PCWSTR(key.as_ptr()),
            name,
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let length = (size as usize / 2).saturating_sub(1).min(buffer.len());
    Some(String::from_utf16_lossy(&buffer[..length])).filter(|text| !text.is_empty())
}

fn has(key: &str, name: &str) -> bool {
    let Some(opened) = open(key) else { return false };
    let name = wide(name);
    // SAFETY: only asks whether the value is there.
    let status = unsafe { RegQueryValueExW(opened, PCWSTR(name.as_ptr()), None, None, None, None) };
    // SAFETY: opened above.
    let _ = unsafe { RegCloseKey(opened) };
    status == ERROR_SUCCESS
}

/// Labels like `@shell32.dll,-8506` name a string in a DLL.
fn indirect(label: &str) -> String {
    if !label.starts_with('@') {
        return label.to_owned();
    }
    let source = wide(label);
    let mut buffer = [0u16; 256];
    // SAFETY: `source` is NUL-terminated and the buffer's length is passed with it.
    match unsafe { SHLoadIndirectString(PCWSTR(source.as_ptr()), &mut buffer, None) } {
        Ok(()) => {
            let length = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
            String::from_utf16_lossy(&buffer[..length])
        }
        Err(_) => String::new(),
    }
}

/// Runs `verb` on `path`, as the shell would from its menu.
pub fn run(owner: HWND, path: &str, verb: &str) {
    let (owner, path, verb) = (owner.0 as isize, wide(path), wide(verb));
    std::thread::spawn(move || {
        // SAFETY: COM is initialized and released on this thread; strings outlive the call.
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC,
                hwnd: HWND(owner as *mut _),
                lpVerb: PCWSTR(verb.as_ptr()),
                lpFile: PCWSTR(path.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            // Windows tells the user itself if it fails.
            let _ = ShellExecuteExW(&mut info);
            if com.is_ok() {
                CoUninitialize();
            }
        }
    });
}

/// An app a file can be opened with.
pub struct App {
    pub name: String,
    handler: IAssocHandler,
}

/// The apps Windows recommends for `path`, as in Explorer's Open with.
pub fn open_with(path: &str) -> Vec<App> {
    let Some((_, ext)) = path.rsplit_once('.').filter(|(_, ext)| !ext.contains('\\')) else { return Vec::new() };
    let ext = wide(&format!(".{ext}"));
    let mut apps = Vec::new();
    // SAFETY: `ext` is NUL-terminated; each name is freed once copied.
    unsafe {
        let Ok(handlers) = SHAssocEnumHandlers(PCWSTR(ext.as_ptr()), ASSOC_FILTER_RECOMMENDED) else { return apps };
        let mut next = [None];
        while handlers.Next(&mut next, None).is_ok() {
            let Some(handler) = next[0].take() else { break };
            if let Ok(name) = handler.GetUIName() {
                let text = name.to_string().unwrap_or_default();
                CoTaskMemFree(Some(name.0 as *const _));
                if !text.is_empty() && !apps.iter().any(|app: &App| app.name == text) {
                    apps.push(App { name: text, handler });
                }
            }
            if apps.len() >= 12 {
                break;
            }
        }
    }
    apps
}

/// Opens `path` with `app`.
pub fn open_in(app: &App, path: &str) {
    let path = wide(path);
    // SAFETY: plain shell calls; `path` is NUL-terminated.
    unsafe {
        let Ok(item): windows::core::Result<IShellItem> = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)
        else {
            return;
        };
        let Ok(data): windows::core::Result<IDataObject> = item.BindToHandler(None, &BHID_DataObject) else {
            return;
        };
        let _ = app.handler.Invoke(&data);
    }
}

/// Windows' own dialog for picking an app to open `path` with.
pub fn choose_app(owner: HWND, path: &str) {
    let path = wide(path);
    let info = OPENASINFO {
        pcszFile: PCWSTR(path.as_ptr()),
        oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_REGISTER_EXT | OAIF_EXEC,
        ..Default::default()
    };
    // SAFETY: `info` and the path it points to outlive the call.
    let _ = unsafe { SHOpenWithDialog(Some(owner), &info) };
}
