//! Where vitals keeps its few settings (the time limits), and reading and
//! writing them safely.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};

/// The folder for vitals' own files. `VITALS_HOME` puts it elsewhere.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("VITALS_HOME") {
        return PathBuf::from(dir);
    }
    if cfg!(windows)
        && let Some(local) = std::env::var_os("LOCALAPPDATA")
    {
        return PathBuf::from(local).join("vitals");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        return home
            .join("Library")
            .join("Application Support")
            .join("vitals");
    }
    match std::env::var_os("XDG_DATA_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("vitals"),
        _ => home.join(".local").join("share").join("vitals"),
    }
}

pub fn read_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Writes through a temporary file, so a crash never leaves half a file. The
/// file has the program's number in its name: several vitals may write at
/// once.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let written = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_write_leaves_nothing_behind() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("seen.json");
        write_json(&file, &[1, 2]).expect("written");
        assert_eq!(read_json::<Vec<u8>>(&file), [1, 2]);
        // A folder with something in it stands where the file should go.
        let taken = dir.path().join("taken.json");
        std::fs::create_dir_all(taken.join("full")).expect("a folder");
        assert!(write_json(&taken, &[3]).is_err());
        let left = std::fs::read_dir(dir.path()).expect("the folder").count();
        assert_eq!(left, 2);
    }
}
