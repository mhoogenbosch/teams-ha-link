//! Follows the Teams log folder: initial back-scan on start-up, then tailing the newest file
//! and following rotation to a new file.
//!
//! Raw line contents never leave this module: each complete line is handed to
//! [`parse_line`](super::logparse::parse_line) and then dropped.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::loghealth::LineHealth;
use super::logparse::{LogEvent, LogState, line_timestamp, parse_line};

/// Prefix of the main Teams log files.
pub const LOG_PREFIX: &str = "MSTeams_";
/// Extension of the log files.
pub const LOG_EXT: &str = ".log";
/// How many older files are scanned on start-up to find the last presence.
pub const BACKSCAN_FILES: usize = 10;
/// Upper bound for one read, so a huge file never blocks the worker for long.
const MAX_READ_PER_POLL: u64 = 4 * 1024 * 1024;
/// A partial line longer than this is discarded.
const MAX_PARTIAL: usize = 64 * 1024;

/// Lists the Teams log files in `dir`, oldest first. File names carry a sortable timestamp.
pub fn list_log_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(LOG_PREFIX) && n.ends_with(LOG_EXT))
        })
        .collect();
    v.sort();
    Ok(v)
}

/// Tails the newest Teams log file.
#[derive(Debug)]
pub struct LogTailer {
    dir: PathBuf,
    current: Option<PathBuf>,
    offset: u64,
    partial: Vec<u8>,
    /// Set after an over-long partial line was discarded: the rest of that line (up to the
    /// next newline) must be skipped too, or its tail would be parsed as a line of its own.
    skip_to_newline: bool,
    /// Header and parser counters for the log health (#7). Never holds line content.
    health: LineHealth,
    /// The last poll could not list the folder (as opposed to a read error on a file).
    listing_failed: bool,
}

impl LogTailer {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            current: None,
            offset: 0,
            partial: Vec::new(),
            skip_to_newline: false,
            health: LineHealth::default(),
            listing_failed: false,
        }
    }

    /// Counters for the log health (#7).
    pub fn health(&self) -> &LineHealth {
        &self.health
    }

    /// Teams (re)started: the log health waits for a line the parser understands again.
    pub fn teams_started(&mut self) {
        self.health.teams_started();
    }

    /// Whether the last [`LogTailer::poll`] failed because the folder could not be listed.
    pub fn listing_failed(&self) -> bool {
        self.listing_failed
    }

    /// Whether a Teams log file is being followed.
    pub fn has_file(&self) -> bool {
        self.current.is_some()
    }

    fn reset_partial(&mut self) {
        self.partial.clear();
        self.skip_to_newline = false;
    }

    /// The folder being followed.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Start-up scan. Reads the newest file completely (so the call state and mute state are
    /// current) and, when it holds no presence yet, older files until a presence is found.
    /// Afterwards tailing continues at the end of the newest file.
    pub fn initial_scan(&mut self, state: &mut LogState) -> std::io::Result<()> {
        let files = list_log_files(&self.dir)?;
        let Some(newest) = files.last().cloned() else {
            self.current = None;
            self.offset = 0;
            return Ok(());
        };
        if state.availability.is_none() {
            // Older files: only the presence matters; call state from old files is stale.
            for f in files.iter().rev().skip(1).take(BACKSCAN_FILES) {
                let mut last = None;
                scan_whole_file(f, None, |ev| {
                    if let LogEvent::Availability(p) = ev {
                        last = Some(p);
                    }
                })?;
                if let Some(p) = last {
                    state.availability = Some(p);
                    break;
                }
            }
        }
        let mut newest_state = LogState {
            availability: None,
            ..LogState::default()
        };
        let len = scan_whole_file(&newest, Some(&mut self.health), |ev| newest_state.apply(ev))?;
        if newest_state.availability.is_some() {
            state.availability = newest_state.availability;
        }
        state.active_calls = newest_state.active_calls;
        state.call_muted = newest_state.call_muted;
        self.current = Some(newest);
        self.offset = len;
        self.reset_partial();
        Ok(())
    }

    /// Reads what was appended since the last poll and follows rotation. Returns the events in
    /// order.
    pub fn poll(&mut self) -> std::io::Result<Vec<LogEvent>> {
        let mut events = Vec::new();
        let listed = list_log_files(&self.dir);
        self.listing_failed = listed.is_err();
        let files = listed?;
        let newest = files.last().cloned();
        match (&self.current, newest) {
            (_, None) => {
                self.current = None;
                self.offset = 0;
                self.reset_partial();
            }
            (None, Some(n)) => {
                // A log file appeared after start-up: read it from the beginning.
                self.current = Some(n);
                self.offset = 0;
                self.reset_partial();
                self.read_new(&mut events)?;
            }
            (Some(cur), Some(n)) => {
                if *cur == n {
                    self.read_new(&mut events)?;
                } else {
                    // Rotation: finish the old file (if still there), then switch. A problem
                    // with the old file must never keep us from following the new one.
                    if cur.exists()
                        && let Err(e) = self.read_new(&mut events)
                    {
                        tracing::warn!(error = %e, "could not finish the previous Teams log file");
                    }
                    self.current = Some(n);
                    self.offset = 0;
                    self.reset_partial();
                    self.read_new(&mut events)?;
                }
            }
        }
        Ok(events)
    }

    fn read_new(&mut self, events: &mut Vec<LogEvent>) -> std::io::Result<()> {
        let Some(path) = self.current.clone() else {
            return Ok(());
        };
        let mut f = File::open(&path)?;
        let len = f.metadata()?.len();
        if len < self.offset {
            // Truncated or replaced: start again from the beginning.
            self.offset = 0;
            self.reset_partial();
        }
        if len == self.offset {
            return Ok(());
        }
        f.seek(SeekFrom::Start(self.offset))?;
        let to_read = (len - self.offset).min(MAX_READ_PER_POLL);
        let mut buf = Vec::with_capacity(usize::try_from(to_read).unwrap_or(0));
        let n = f.take(to_read).read_to_end(&mut buf)?;
        self.offset += n as u64;
        self.feed(&buf, events);
        buf.fill(0);
        Ok(())
    }

    fn feed(&mut self, chunk: &[u8], events: &mut Vec<LogEvent>) {
        let mut start = 0;
        if self.skip_to_newline {
            let Some(nl) = chunk.iter().position(|b| *b == b'\n') else {
                return;
            };
            self.skip_to_newline = false;
            start = nl + 1;
        }
        let first = start;
        for (i, b) in chunk.iter().enumerate().skip(first) {
            if *b == b'\n' {
                if self.partial.is_empty() {
                    push_line(&chunk[start..i], events, Some(&mut self.health));
                } else {
                    self.partial.extend_from_slice(&chunk[start..i]);
                    let line = std::mem::take(&mut self.partial);
                    push_line(&line, events, Some(&mut self.health));
                }
                start = i + 1;
            }
        }
        if start < chunk.len() {
            self.partial.extend_from_slice(&chunk[start..]);
            if self.partial.len() > MAX_PARTIAL {
                self.partial.clear();
                self.skip_to_newline = true;
            }
        }
    }
}

fn push_line(bytes: &[u8], events: &mut Vec<LogEvent>, health: Option<&mut LineHealth>) {
    if bytes.len() > super::logparse::MAX_LINE_LEN {
        return;
    }
    let line = String::from_utf8_lossy(bytes);
    let line = line.trim_end_matches('\r');
    if line.is_empty() {
        return;
    }
    let ev = parse_line(line);
    if let Some(h) = health {
        h.record(line_timestamp(line), ev.is_some());
    }
    if let Some(ev) = ev {
        events.push(ev);
    }
}

/// Reads a whole file line by line and calls `f` for every recognised event. Returns the
/// number of bytes read.
fn scan_whole_file(
    path: &Path,
    mut health: Option<&mut LineHealth>,
    mut f: impl FnMut(LogEvent),
) -> std::io::Result<u64> {
    let mut file = File::open(path)?;
    let mut buf = Vec::new();
    let n = (&mut file).take(64 * 1024 * 1024).read_to_end(&mut buf)?;
    let mut events = Vec::new();
    for line in buf.split(|b| *b == b'\n') {
        push_line(line, &mut events, health.as_deref_mut());
    }
    buf.fill(0);
    for ev in events {
        f(ev);
    }
    Ok(n as u64)
}

#[cfg(test)]
mod tests {
    use super::super::logparse::fixtures::*;
    use super::super::presence::Presence;
    use super::*;
    use std::io::Write;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "thl-test-{name}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write(p: &Path, lines: &[&str]) {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    #[test]
    fn backscan_finds_presence_in_older_file() {
        let d = TempDir::new("backscan");
        write(
            &d.0.join("MSTeams_2030-01-01_08-00-00.00.log"),
            &[PRESENCE_AVAILABLE, PRESENCE_BUSY],
        );
        write(
            &d.0.join("MSTeams_2030-01-02_08-00-00.01.log"),
            &[UNRELATED],
        );
        write(&d.0.join("Launcher_2030-01-03.log"), &[PRESENCE_AVAILABLE]);
        let mut t = LogTailer::new(d.0.clone());
        let mut s = LogState::default();
        t.initial_scan(&mut s).unwrap();
        assert_eq!(s.availability, Some(Presence::Busy));
        assert!(!s.in_call());
    }

    #[test]
    fn overlong_partial_line_is_skipped_to_its_end() {
        let mut t = LogTailer::new(PathBuf::from("unused"));
        let mut ev = Vec::new();
        t.feed(&vec![b'x'; MAX_PARTIAL + 1], &mut ev);
        // The rest of the same over-long line happens to look like a call line: ignore it.
        let rest = format!("{CALL_ACTIVE}\n{CALL_ENDED}\n");
        t.feed(rest.as_bytes(), &mut ev);
        assert_eq!(ev, vec![LogEvent::CallEnded { remaining: 0 }]);
        // Without a newline in the next chunk, everything is still skipped.
        let mut t = LogTailer::new(PathBuf::from("unused"));
        let mut ev = Vec::new();
        t.feed(&vec![b'x'; MAX_PARTIAL + 1], &mut ev);
        t.feed(b"still the same line", &mut ev);
        t.feed(format!("tail\n{CALL_ENDED}\n").as_bytes(), &mut ev);
        assert_eq!(ev, vec![LogEvent::CallEnded { remaining: 0 }]);
    }

    #[test]
    fn unreadable_old_file_does_not_stall_rotation() {
        let d = TempDir::new("rotate-err");
        // The "current" file has become unreadable (here: a directory with a log name).
        let old = d.0.join("MSTeams_2030-01-01_08-00-00.00.log");
        fs::create_dir_all(&old).unwrap();
        let new = d.0.join("MSTeams_2030-01-02_08-00-00.00.log");
        write(&new, &[PRESENCE_BUSY]);
        let mut t = LogTailer::new(d.0.clone());
        t.current = Some(old);
        t.offset = 0;
        assert_eq!(
            t.poll().unwrap(),
            vec![LogEvent::Availability(Presence::Busy)]
        );
        assert_eq!(t.current.as_deref(), Some(new.as_path()));
    }

    #[test]
    fn tail_and_rotation() {
        let d = TempDir::new("rotate");
        let f1 = d.0.join("MSTeams_2030-01-01_08-00-00.00.log");
        write(&f1, &[PRESENCE_AVAILABLE, CALL_ACTIVE]);
        let mut t = LogTailer::new(d.0.clone());
        let mut s = LogState::default();
        t.initial_scan(&mut s).unwrap();
        assert!(s.in_call());
        assert_eq!(s.availability, Some(Presence::Available));

        assert_eq!(t.poll().unwrap(), vec![]);
        write(&f1, &[PRESENCE_BUSY]);
        assert_eq!(
            t.poll().unwrap(),
            vec![LogEvent::Availability(Presence::Busy)]
        );

        // Partial line is held back until complete.
        {
            let mut f = fs::OpenOptions::new().append(true).open(&f1).unwrap();
            f.write_all(&MUTE_TRUE_A.as_bytes()[..20]).unwrap();
        }
        assert_eq!(t.poll().unwrap(), vec![]);
        {
            let mut f = fs::OpenOptions::new().append(true).open(&f1).unwrap();
            f.write_all(&MUTE_TRUE_A.as_bytes()[20..]).unwrap();
            f.write_all(b"\r\n").unwrap();
        }
        assert_eq!(t.poll().unwrap(), vec![LogEvent::CallMuted(true)]);

        // Rotation: last lines of the old file are still read, then the new file.
        write(&f1, &[CALL_ENDED]);
        let f2 = d.0.join("MSTeams_2030-01-01_09-00-00.01.log");
        write(&f2, &[PRESENCE_AVAILABLE]);
        assert_eq!(
            t.poll().unwrap(),
            vec![
                LogEvent::CallEnded { remaining: 0 },
                LogEvent::Availability(Presence::Available)
            ]
        );
    }

    #[test]
    fn health_counts_headers_and_keeps_only_the_time() {
        let d = TempDir::new("health");
        let f1 = d.0.join("MSTeams_2030-01-01_08-00-00.00.log");
        write(&f1, &[UNRELATED, PRESENCE_AVAILABLE]);
        let mut t = LogTailer::new(d.0.clone());
        assert!(!t.has_file());
        let mut s = LogState::default();
        t.initial_scan(&mut s).unwrap();
        assert!(t.has_file());
        assert_eq!(t.health().valid_lines(), 2);
        assert_eq!(
            t.health().last_valid(),
            super::super::logparse::line_timestamp(PRESENCE_AVAILABLE)
        );
        // Lines without a header are counted as such, but do not move the time.
        write(&f1, &["no header here", "", CALL_ACTIVE]);
        t.poll().unwrap();
        assert_eq!(t.health().valid_lines(), 3);
        assert_eq!(
            t.health().last_valid(),
            super::super::logparse::line_timestamp(CALL_ACTIVE)
        );
        // The folder emptied: no file followed any more.
        fs::remove_file(&f1).unwrap();
        t.poll().unwrap();
        assert!(!t.has_file());
    }

    #[test]
    fn truncation_restarts() {
        let d = TempDir::new("trunc");
        let f1 = d.0.join("MSTeams_2030-01-01_08-00-00.00.log");
        write(&f1, &[UNRELATED, UNRELATED, UNRELATED]);
        let mut t = LogTailer::new(d.0.clone());
        let mut s = LogState::default();
        t.initial_scan(&mut s).unwrap();
        fs::write(&f1, format!("{PRESENCE_BUSY}\n")).unwrap();
        assert_eq!(
            t.poll().unwrap(),
            vec![LogEvent::Availability(Presence::Busy)]
        );
    }

    #[test]
    fn missing_dir_is_error_not_panic() {
        let mut t = LogTailer::new(PathBuf::from("/nonexistent/teams-ha-link-test"));
        let mut s = LogState::default();
        assert!(t.initial_scan(&mut s).is_err());
        assert!(t.poll().is_err());
        // A folder that cannot be listed is told apart from a read error on a file.
        assert!(t.listing_failed());
    }
}
