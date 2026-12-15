//! Atomic file writes and corrupt-file handling.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Maximum size of a settings or stats file we are willing to read.
pub const MAX_FILE: u64 = 4 * 1024 * 1024;

/// Writes `data` to `path` atomically: temp file in the same folder, flush to disk, rename.
pub fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = tmp_path(path);
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    // On Windows std::fs::rename replaces an existing file (MoveFileEx with
    // MOVEFILE_REPLACE_EXISTING).
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// A folder path with a trailing backslash. Handing a folder to the Windows shell this way
/// guarantees it is opened as a folder: without the backslash, `...\logs` could resolve to a
/// program such as `logs.exe` or `logs.cmd` placed next to it.
pub fn folder_target(dir: &std::ffi::OsStr) -> std::ffi::OsString {
    let mut s = dir.to_os_string();
    let ends_with_sep = dir
        .as_encoded_bytes()
        .last()
        .is_some_and(|b| *b == b'\\' || *b == b'/');
    if !ends_with_sep {
        s.push("\\");
    }
    s
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

/// Outcome of loading a file.
#[derive(Debug, PartialEq, Eq)]
pub enum Loaded<T> {
    /// File did not exist: defaults.
    Missing(T),
    /// File was read and parsed.
    Ok(T),
    /// File was unreadable or corrupt: it was renamed to the given backup and defaults are
    /// used.
    Corrupt(T, Option<PathBuf>),
}

impl<T> Loaded<T> {
    pub fn into_inner(self) -> T {
        match self {
            Loaded::Missing(t) | Loaded::Ok(t) | Loaded::Corrupt(t, _) => t,
        }
    }
}

/// Loads `path` with `parse`. A corrupt file is renamed to `<name>.corrupt-<stamp>` and
/// `default()` is returned instead of failing.
pub fn load_or_default<T, E>(
    path: &Path,
    parse: impl FnOnce(&str) -> Result<T, E>,
    default: impl FnOnce() -> T,
    stamp: &str,
) -> Loaded<T> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded::Missing(default()),
        Err(_) => return Loaded::Corrupt(default(), None),
    };
    let text = if meta.len() > MAX_FILE {
        None
    } else {
        fs::read(path).ok().and_then(|b| String::from_utf8(b).ok())
    };
    if let Some(t) = text.as_deref()
        && let Ok(v) = parse(t)
    {
        return Loaded::Ok(v);
    }
    let mut name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(format!(".corrupt-{stamp}"));
    let backup = path.with_file_name(name);
    let moved = fs::rename(path, &backup).is_ok();
    Loaded::Corrupt(default(), moved.then_some(backup))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("thl-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn folder_target_ends_with_backslash() {
        use std::ffi::OsStr;
        assert_eq!(
            folder_target(OsStr::new(r"C:\Users\a\AppData\Local\TeamsHaLink\logs")),
            OsStr::new(r"C:\Users\a\AppData\Local\TeamsHaLink\logs\")
        );
        assert_eq!(folder_target(OsStr::new(r"C:\x\")), OsStr::new(r"C:\x\"));
    }

    #[test]
    fn atomic_write_replaces() {
        let d = dir("atomic");
        let f = d.join("a.toml");
        atomic_write(&f, b"one").unwrap();
        atomic_write(&f, b"two").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert!(!d.join("a.toml.tmp").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn corrupt_is_backed_up() {
        let d = dir("corrupt");
        let f = d.join("s.json");
        let parse = |s: &str| s.parse::<u32>();
        assert_eq!(load_or_default(&f, parse, || 7, "x"), Loaded::Missing(7));
        fs::write(&f, "42").unwrap();
        assert_eq!(load_or_default(&f, parse, || 7, "x"), Loaded::Ok(42));
        fs::write(&f, "garbage").unwrap();
        match load_or_default(&f, parse, || 7, "20300101") {
            Loaded::Corrupt(7, Some(b)) => {
                assert!(b.exists());
                assert!(!f.exists());
            }
            other => panic!("unexpected {other:?}"),
        }
        fs::remove_dir_all(&d).unwrap();
    }
}
