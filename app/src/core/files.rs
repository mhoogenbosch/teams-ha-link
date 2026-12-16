//! Atomic file writes and corrupt-file handling.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::backoff::random_u64;

/// Maximum size of a settings or stats file we are willing to read.
pub const MAX_FILE: u64 = 4 * 1024 * 1024;

/// Writes `data` to `path` atomically: new temp file in the same folder (random name,
/// created exclusively, so an existing file or link is never written through), flush to
/// disk, rename.
pub fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let (tmp, mut f) = create_tmp(path)?;
    let written = f.write_all(data).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    // On Windows std::fs::rename replaces an existing file (MoveFileEx with
    // MOVEFILE_REPLACE_EXISTING).
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// A temporary file must be at least this old before [`remove_stale_tmp`] deletes it, so a
/// write that is still running (another instance) is never disturbed.
pub const STALE_TMP_AGE: std::time::Duration = std::time::Duration::from_secs(600);

/// True for the temporary name [`atomic_write`] uses for `base`: `<base>.<8 hex>.tmp`.
fn is_tmp_of(name: &str, base: &str) -> bool {
    name.strip_prefix(base)
        .and_then(|r| r.strip_prefix('.'))
        .and_then(|r| r.strip_suffix(".tmp"))
        .is_some_and(|hex| hex.len() == 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Removes temporary files left behind by an [`atomic_write`] that was cut off (crash,
/// power loss). Only regular files named after one of `bases` and older than `min_age`.
/// Returns how many were removed.
pub fn remove_stale_tmp(dir: &Path, bases: &[&str], min_age: std::time::Duration) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !bases.iter().any(|b| is_tmp_of(name, b)) {
            continue;
        }
        // No symlink following: only plain files that are old enough.
        let Ok(meta) = fs::symlink_metadata(e.path()) else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age >= min_age);
        if meta.is_file() && old && fs::remove_file(e.path()).is_ok() {
            removed += 1;
        }
    }
    removed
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

fn tmp_path(path: &Path, rnd: u64) -> PathBuf {
    let mut name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(format!(".{:08x}.tmp", rnd & 0xffff_ffff));
    path.with_file_name(name)
}

fn create_tmp(path: &Path) -> std::io::Result<(PathBuf, fs::File)> {
    let mut last_err = None;
    for _ in 0..8 {
        let tmp = tmp_path(path, random_u64());
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last_err = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("no free temporary file name")))
}

/// Reads at most [`MAX_FILE`] bytes. `None` when the file is larger or unreadable.
fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let f = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut buf).ok()?;
    (buf.len() as u64 <= MAX_FILE).then_some(buf)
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
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded::Missing(default()),
        Err(_) => return Loaded::Corrupt(default(), None),
    }
    // One bounded read; no separate size check that could race with the read.
    let text = read_limited(path).and_then(|b| String::from_utf8(b).ok());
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
        let leftovers = fs::read_dir(&d)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            })
            .count();
        assert_eq!(leftovers, 0);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn stale_temp_files_are_removed() {
        let d = dir("stale");
        let tmp = d.join("settings.toml.0badc0de.tmp");
        let other = d.join("notes.txt.0badc0de.tmp");
        let odd = d.join("settings.toml.xyz.tmp");
        for f in [&tmp, &other, &odd] {
            fs::write(f, b"x").unwrap();
        }
        let bases = ["settings.toml", "stats.json"];
        // Too young: kept.
        assert_eq!(remove_stale_tmp(&d, &bases, STALE_TMP_AGE), 0);
        assert!(tmp.exists());
        assert_eq!(remove_stale_tmp(&d, &bases, std::time::Duration::ZERO), 1);
        assert!(!tmp.exists());
        assert!(other.exists() && odd.exists());
        assert!(is_tmp_of("stats.json.0123abcd.tmp", "stats.json"));
        assert!(!is_tmp_of("stats.json.tmp", "stats.json"));
        assert!(!is_tmp_of("stats.json.0123abcd.tmp.bak", "stats.json"));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn temp_names_are_random_and_exclusive() {
        let p = Path::new("/x/settings.toml");
        assert_ne!(tmp_path(p, 1), tmp_path(p, 2));
        let d = dir("tmpname");
        let f = d.join("s.toml");
        let (t1, _f1) = create_tmp(&f).unwrap();
        let (t2, _f2) = create_tmp(&f).unwrap();
        assert_ne!(t1, t2);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn oversized_file_is_not_read() {
        let d = dir("oversized");
        let f = d.join("s.json");
        let big = vec![b'1'; usize::try_from(MAX_FILE).unwrap() + 1];
        fs::write(&f, &big).unwrap();
        assert!(read_limited(&f).is_none());
        match load_or_default(&f, |s: &str| s.parse::<u8>(), || 7, "x") {
            Loaded::Corrupt(7, Some(_)) => {}
            other => panic!("unexpected {other:?}"),
        }
        fs::write(&f, "5").unwrap();
        assert_eq!(read_limited(&f).unwrap(), b"5");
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
