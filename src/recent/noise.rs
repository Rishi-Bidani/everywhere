//! Tells what people change from what software churns through.
//!
//! On a working PC over 95% of changes are caches, logs, build output and the like.

/// Noise at the top of a drive.
const TOP: &[&str] = &[
    "windows",
    "windows.old",
    "program files",
    "program files (x86)",
    "programdata",
    "perflogs",
    "recovery",
    "system volume information",
    "windowsapps",
    "wpsystem",
    "msocache",
    "postgresql",
];
/// Noise wherever it is.
const ANYWHERE: &[&str] = &[
    "$recycle.bin",
    "appdata",
    "node_modules",
    "site-packages",
    "__pycache__",
    "steamapps",
    ".git",
    ".cache",
    ".venv",
    ".vs",
    ".idea",
    ".gradle",
    ".next",
    ".godot",
    ".dart_tool",
    ".expo",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "cmakefiles",
    "build",
];
/// What cargo puts in a `target`, which is too common a name to be noise by itself.
const CARGO: &[&str] = &["debug", "release", "flycheck", ".rustc_info.json", "cachedir.tag"];
const FILES: &[&str] = &["desktop.ini", "thumbs.db", "pagefile.sys", "hiberfil.sys", "swapfile.sys"];
const PREFIXES: &[&str] = &["~$", "ntuser.", "dumpstack.log"];
const SUFFIXES: &[&str] = &[".tmp", ".crdownload", ".partial"];

/// `path` is absolute, like `C:\Users\me\notes.txt`.
pub fn is_noise(path: &str, is_dir: bool) -> bool {
    let mut parts = path.split('\\').skip(1).filter(|part| !part.is_empty()).peekable();
    let (mut at, mut in_users, mut in_target) = (0, false, false);
    while let Some(part) = parts.next() {
        let is = |names: &[&str]| names.iter().any(|name| part.eq_ignore_ascii_case(name));
        if in_target && CARGO.iter().any(|&name| starts_with(part, name)) {
            return true;
        }
        // Tools keep their state in dot files and folders in the profile.
        if in_users && at == 2 && part.starts_with('.') {
            return true;
        }
        if !is_dir && parts.peek().is_none() {
            return is(FILES)
                || PREFIXES.iter().any(|&prefix| starts_with(part, prefix))
                || SUFFIXES.iter().any(|&suffix| ends_with(part, suffix));
        }
        if is(ANYWHERE) || (at == 0 && (is(TOP) || part.starts_with('$'))) {
            return true;
        }
        in_users |= at == 0 && is(&["users"]);
        in_target |= is(&["target"]);
        at += 1;
    }
    false
}

fn starts_with(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

fn ends_with(text: &str, suffix: &str) -> bool {
    let start = text.len().checked_sub(suffix.len());
    start.and_then(|start| text.get(start..)).is_some_and(|end| end.eq_ignore_ascii_case(suffix))
}

#[cfg(test)]
mod tests {
    use super::is_noise;

    #[test]
    fn machine_churn_is_noise() {
        for path in [
            r"C:\Windows\Logs\a.log",
            r"C:\Users\me\AppData\Local\x.db",
            r"C:\Users\me\.vscode\settings.json",
            r"D:\code\app\node_modules\x\index.js",
            r"D:\code\app\.git\index",
            r"D:\code\app\target\release\app.exe",
            r"D:\code\app\target\x86_64-pc-windows-msvc\debug\app.exe",
            r"E:\$RECYCLE.BIN\S-1-5-21\$R1.mkv",
            r"C:\Users\me\Documents\~$report.docx",
            r"C:\Users\me\Downloads\film.mkv.crdownload",
            r"C:\Users\me\NTUSER.DAT",
            r"C:\Users\me\.claude.json",
            r"D:\code\app\target\flycheck0\stdout",
            r"D:\code\app\target\.rustc_info.json",
            r"D:\code\phone\demo\build\intermediates\lint\out.txt",
        ] {
            assert!(is_noise(path, false), "{path}");
        }
        assert!(is_noise(r"D:\code\app\.git", true));
        assert!(is_noise(r"C:\Windows", true));
    }

    #[test]
    fn your_files_are_not() {
        for path in [
            r"C:\Users\me\Documents\report.docx",
            r"D:\code\app\build.rs",
            r"C:\Users\me\Desktop\windows notes.txt",
            r"D:\code\app\src\main.rs",
            r"D:\code\app\.github\workflows\ci.yml",
            r"D:\archery\target\score.txt",
            r"D:\photos\windows\view.jpg",
            r"D:\café\naïve résumé.pdf",
            r"E:\é",
        ] {
            assert!(!is_noise(path, false), "{path}");
        }
        for path in [r"C:\", r"C:\Users", r"C:\Users\me", r"D:\code"] {
            assert!(!is_noise(path, true), "{path}");
        }
    }
}
