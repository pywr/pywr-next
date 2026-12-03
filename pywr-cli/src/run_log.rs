//! The CLI's log, written to stderr and into the `run.log` of the run in progress.
//!
//! The global logger is installed before any run directory exists, so records are written to
//! a [`RunLog`] sink as well as stderr. Until a file is attached the sink keeps them in memory,
//! up to [`MAX_BUFFERED_BYTES`]; when a run directory is claimed its `run.log` is attached, the
//! kept records are written into it, and every later record goes straight to the file until
//! it is detached.
use log::{Log, Metadata, Record};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The name of the log file written into a run directory.
pub const RUN_LOG_FILENAME: &str = "run.log";

/// The most log output kept in memory before a file is attached. Records after it are dropped,
/// and the file says so.
pub const MAX_BUFFERED_BYTES: usize = 1 << 20;

/// The sink the global logger writes into.
pub static RUN_LOG: RunLog = RunLog::new();

enum State {
    /// No file yet: records are kept, up to the limit.
    Buffering { buffer: Vec<u8>, dropped: bool },
    /// Records go to the file.
    Attached { file: File, path: PathBuf, failed: bool },
    /// A run's file was detached: records go nowhere until another is attached.
    Detached,
}

/// Where the global logger's records go besides stderr.
pub struct RunLog {
    state: Mutex<State>,
}

impl RunLog {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(State::Buffering {
                buffer: Vec::new(),
                dropped: false,
            }),
        }
    }

    /// Write every record from now on into `path`, replacing the file, after the records kept
    /// so far.
    pub fn attach(&self, path: &Path) -> io::Result<()> {
        let mut file = File::create(path)?;
        let mut state = self.lock();
        if let State::Buffering { buffer, dropped } = &*state {
            file.write_all(buffer)?;
            if *dropped {
                writeln!(
                    file,
                    "[Pywr dropped later records here: more than {MAX_BUFFERED_BYTES} bytes were logged before the run started]"
                )?;
            }
        }
        *state = State::Attached {
            file,
            path: path.to_path_buf(),
            failed: false,
        };
        Ok(())
    }

    /// Write `line` into the attached file only, as a record that is not also printed.
    pub fn note(&self, line: &str) {
        self.write(format!("{line}\n").as_bytes());
    }

    /// Stop writing records into the attached file.
    pub fn detach(&self) {
        *self.lock() = State::Detached;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        // A panic while writing a record leaves nothing half-done that matters.
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self, record: &[u8]) {
        let mut state = self.lock();
        match &mut *state {
            State::Buffering { buffer, dropped } => {
                if buffer.len() + record.len() <= MAX_BUFFERED_BYTES {
                    buffer.extend_from_slice(record);
                } else {
                    *dropped = true;
                }
            }
            State::Attached { file, path, failed } => {
                // A run never fails for want of its log; say so once, on stderr, as logging
                // here would come straight back.
                if let Err(error) = file.write_all(record)
                    && !*failed
                {
                    *failed = true;
                    eprintln!("Failed to write the run log {}: {error}", path.display());
                }
            }
            State::Detached => {}
        }
    }
}

impl Default for RunLog {
    fn default() -> Self {
        Self::new()
    }
}

/// A [`Write`] into a [`RunLog`], as `env_logger`'s pipe target.
pub struct RunLogWriter(pub &'static RunLog);

impl Write for RunLogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A logger that gives each record to both of its loggers.
pub struct TeeLogger<A, B> {
    pub first: A,
    pub second: B,
}

impl<A: Log, B: Log> Log for TeeLogger<A, B> {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.first.enabled(metadata) || self.second.enabled(metadata)
    }

    fn log(&self, record: &Record) {
        self.first.log(record);
        self.second.log(record);
    }

    fn flush(&self) {
        self.first.flush();
        self.second.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn leak() -> &'static RunLog {
        Box::leak(Box::new(RunLog::new()))
    }

    #[test]
    fn keeps_records_until_a_file_is_attached_then_writes_them_there() {
        let log = leak();
        let mut writer = RunLogWriter(log);
        writer.write_all(b"before\n").unwrap();

        let dir = tempdir().unwrap();
        let path = dir.path().join(RUN_LOG_FILENAME);
        log.attach(&path).unwrap();
        writer.write_all(b"during\n").unwrap();
        log.detach();
        writer.write_all(b"after\n").unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "before\nduring\n");
    }

    #[test]
    fn a_second_run_gets_only_its_own_records() {
        let log = leak();
        let mut writer = RunLogWriter(log);
        let dir = tempdir().unwrap();
        let first = dir.path().join("first.log");
        let second = dir.path().join("second.log");

        log.attach(&first).unwrap();
        writer.write_all(b"one\n").unwrap();
        log.detach();
        writer.write_all(b"between\n").unwrap();
        log.attach(&second).unwrap();
        writer.write_all(b"two\n").unwrap();

        assert_eq!(std::fs::read_to_string(&first).unwrap(), "one\n");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "two\n");
    }

    #[test]
    fn keeps_at_most_the_limit_and_says_what_it_dropped() {
        let log = leak();
        let mut writer = RunLogWriter(log);
        let line = vec![b'x'; 1023];
        for _ in 0..(MAX_BUFFERED_BYTES / 1024 + 10) {
            writer.write_all(&line).unwrap();
            writer.write_all(b"\n").unwrap();
        }
        let dir = tempdir().unwrap();
        let path = dir.path().join(RUN_LOG_FILENAME);
        log.attach(&path).unwrap();

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.len() <= MAX_BUFFERED_BYTES + 200, "{}", written.len());
        assert!(
            written.ends_with("before the run started]\n"),
            "{}",
            &written[written.len() - 100..]
        );
    }

    #[test]
    fn a_file_that_cannot_be_created_is_an_error_and_records_are_kept() {
        let log = leak();
        let mut writer = RunLogWriter(log);
        writer.write_all(b"kept\n").unwrap();
        let dir = tempdir().unwrap();
        assert!(log.attach(&dir.path().join("missing/run.log")).is_err());

        let path = dir.path().join(RUN_LOG_FILENAME);
        log.attach(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept\n");
    }
}
