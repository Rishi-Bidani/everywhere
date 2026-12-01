//! `settings.txt` in the data folder: one `key=value` per line.

use std::io;
use std::path::Path;

const FILE: &str = "settings.txt";

pub fn get(dir: &Path, key: &str) -> Option<String> {
    let saved = std::fs::read_to_string(dir.join(FILE)).ok()?;
    saved.lines().find_map(|line| Some(line.strip_prefix(key)?.strip_prefix('=')?.trim().to_owned()))
}

/// Replaces `key`'s line, keeping the others.
pub fn set(dir: &Path, key: &str, value: &str) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let saved = std::fs::read_to_string(dir.join(FILE)).unwrap_or_default();
    let mut text: String = saved
        .lines()
        .filter(|line| line.split_once('=').is_none_or(|(name, _)| name != key))
        .map(|line| format!("{line}\n"))
        .collect();
    text.push_str(&format!("{key}={value}\n"));
    std::fs::write(dir.join(FILE), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_other_settings() {
        let dir = std::env::temp_dir().join(format!("everywhere-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(get(&dir, "theme"), None);
        set(&dir, "theme", "plain").unwrap();
        set(&dir, "updates", "off").unwrap();
        set(&dir, "theme", "wizard").unwrap();
        assert_eq!(get(&dir, "theme").as_deref(), Some("wizard"));
        assert_eq!(get(&dir, "updates").as_deref(), Some("off"));
        assert_eq!(get(&dir, "update"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
