//! Size-rotating log file (5 x 1 MB) and the `tracing` subscriber.
//!
//! What is logged: state changes, connection events and errors. Never the MQTT password,
//! never message content and never Teams log lines (only the derived state).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;

/// Size of one log file.
pub const MAX_LOG_BYTES: u64 = 1024 * 1024;
/// Number of files kept in total (current + rotated).
pub const LOG_FILES: usize = 5;
/// Base file name.
pub const LOG_NAME: &str = "teams-ha-link.log";

#[derive(Debug)]
struct Inner {
    dir: PathBuf,
    file: Option<File>,
    size: u64,
}

/// A writer that rotates `teams-ha-link.log` → `.1.log` … `.4.log`.
#[derive(Clone, Debug)]
pub struct RotatingWriter {
    inner: Arc<Mutex<Inner>>,
}

fn rotated(dir: &Path, n: usize) -> PathBuf {
    if n == 0 {
        dir.join(LOG_NAME)
    } else {
        dir.join(format!("teams-ha-link.{n}.log"))
    }
}

impl RotatingWriter {
    pub fn new(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = rotated(dir, 0);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata().map_or(0, |m| m.len());
        Ok(Self {
            inner: Arc::new(Mutex::new(Inner {
                dir: dir.to_owned(),
                file: Some(file),
                size,
            })),
        })
    }

    fn rotate(inner: &mut Inner) {
        inner.file = None;
        let _ = fs::remove_file(rotated(&inner.dir, LOG_FILES - 1));
        for n in (0..LOG_FILES - 1).rev() {
            let from = rotated(&inner.dir, n);
            if from.exists() {
                let _ = fs::rename(&from, rotated(&inner.dir, n + 1));
            }
        }
        inner.file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(rotated(&inner.dir, 0))
            .ok();
        inner.size = 0;
    }
}

impl Write for RotatingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("log lock poisoned"))?;
        if inner.size + buf.len() as u64 > MAX_LOG_BYTES {
            Self::rotate(&mut inner);
        }
        let n = match inner.file.as_mut() {
            Some(f) => f.write(buf)?,
            None => buf.len(),
        };
        inner.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("log lock poisoned"))?;
        match inner.file.as_mut() {
            Some(f) => f.flush(),
            None => Ok(()),
        }
    }
}

impl<'a> MakeWriter<'a> for RotatingWriter {
    type Writer = RotatingWriter;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Installs the global subscriber writing to `dir`.
pub fn init(dir: &Path) -> io::Result<RotatingWriter> {
    let writer = RotatingWriter::new(dir)?;
    let subscriber = tracing_subscriber::fmt()
        .with_writer(writer.clone())
        .with_ansi(false)
        .with_target(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
    Ok(writer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_and_keeps_five() {
        let d = std::env::temp_dir().join(format!("thl-log-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let mut w = RotatingWriter::new(&d).unwrap();
        let line = vec![b'x'; 100 * 1024];
        for _ in 0..80 {
            w.write_all(&line).unwrap();
        }
        w.flush().unwrap();
        let count = fs::read_dir(&d).unwrap().count();
        assert_eq!(count, LOG_FILES);
        for n in 0..LOG_FILES {
            let len = fs::metadata(rotated(&d, n)).unwrap().len();
            assert!(len <= MAX_LOG_BYTES);
        }
        fs::remove_dir_all(&d).unwrap();
    }
}
