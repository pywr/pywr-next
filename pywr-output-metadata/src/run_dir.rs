//! Creating, finishing and finding run directories.
//!
//! A run directory is claimed with [`std::fs::create_dir`], which fails if the directory
//! exists, so two processes can never claim the same one. What happens when it does exist is
//! decided by an [`OnExists`] policy. The run's [`RunRecord`] is written as `run.json` when the
//! directory is claimed, with the status [`RunStatus::Running`], and rewritten when the run
//! finishes; each write replaces the file whole, so a reader never sees half a record.
use crate::run::{OnExists, RUN_RECORD_FILENAME, RunHost, RunRecord, RunStatus};
use jiff::{RoundMode, Timestamp, TimestampRound, Unit};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The contents of the `.gitignore` written into a new runs root, so that runs inside a git
/// working tree are neither committed nor make the tree dirty.
pub const GITIGNORE_CONTENTS: &str = "# Written by Pywr: run directories hold outputs, not sources.\n*\n";

/// The most directories [`OnExists::New`] tries before giving up.
const MAX_NEW_SUFFIX: u32 = 9999;

/// The current time, truncated to the second, so that a run is never recorded as starting
/// later than it did.
pub fn now() -> Timestamp {
    let now = Timestamp::now();
    now.round(TimestampRound::new().smallest(Unit::Second).mode(RoundMode::Trunc))
        .unwrap_or(now)
}

/// A batch id for a batch started at `at`: its UTC time as `YYYYMMDDTHHMMSSZ`, which sorts
/// in time order.
pub fn batch_id(at: Timestamp) -> String {
    at.strftime("%Y%m%dT%H%M%SZ").to_string()
}

/// A new run id for a run started at `at`: its UTC time, 4 random hexadecimal digits and, if
/// it has one, the run's name made safe for a directory name.
pub fn run_id(at: Timestamp, run_name: Option<&str>) -> String {
    let mut id = format!("{}-{:04x}", batch_id(at), random_u16());
    if let Some(name) = run_name {
        id.push('-');
        id.push_str(&crate::run::sanitise_segment(name));
    }
    id
}

/// The UTC date of `at`, as `YYYY-MM-DD`.
pub fn date(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d").to_string()
}

/// `at` as an RFC 3339 timestamp in UTC, as [`RunRecord`] stores times.
pub fn timestamp(at: Timestamp) -> String {
    at.to_string()
}

fn random_u16() -> u16 {
    let mut bytes = [0u8; 2];
    if getrandom::fill(&mut bytes).is_ok() {
        return u16::from_le_bytes(bytes);
    }
    // Without a random source, the clock and the process id still make a clash unlikely,
    // and a clash only means another attempt.
    let nanos = Timestamp::now().subsec_nanosecond() as u32;
    (nanos ^ std::process::id().rotate_left(16)) as u16
}

/// This process's user, host name and process id.
pub fn current_host() -> RunHost {
    RunHost {
        user: ["USER", "USERNAME", "LOGNAME"]
            .into_iter()
            .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty())),
        hostname: hostname(),
        pid: Some(std::process::id()),
    }
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: the pointer and length describe `buffer`, which outlives the call.
    let result = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if result != 0 {
        return None;
    }
    let end = buffer.iter().position(|&byte| byte == 0).unwrap_or(buffer.len());
    String::from_utf8(buffer[..end].to_vec())
        .ok()
        .filter(|name| !name.is_empty())
}

#[cfg(windows)]
fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME").ok().filter(|name| !name.is_empty())
}

#[cfg(not(any(unix, windows)))]
fn hostname() -> Option<String> {
    None
}

/// Whether process `pid` on this host exists. Where that cannot be told, it is taken to exist.
#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    if pid <= 0 {
        return true;
    }
    // SAFETY: signal 0 only checks whether the process exists; nothing is sent.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn process_exists(_pid: u32) -> bool {
    true
}

/// Whether `record` is of a run whose process stopped without finishing it: its status is
/// still [`RunStatus::Running`], it ran on this host, and its process no longer exists.
///
/// A run on another host, or one whose host or process is not recorded, is never stale, since
/// whether it is still going cannot be told from here.
pub fn is_stale(record: &RunRecord) -> bool {
    if record.status != RunStatus::Running {
        return false;
    }
    let (Some(host), Some(pid)) = (&record.host.hostname, record.host.pid) else {
        return false;
    };
    hostname().as_ref() == Some(host) && pid != std::process::id() && !process_exists(pid)
}

/// `target` relative to the directory `base`, with `/` separators and through `..` where
/// needed, as [`RunRecord`] stores paths. Both are made canonical first; if either cannot be,
/// or there is no relative path, as between drives, `target` is given whole.
pub fn relative_path(base: &Path, target: &Path) -> String {
    let (Ok(base), Ok(target)) = (base.canonicalize(), target.canonicalize()) else {
        return target.to_string_lossy().into_owned();
    };
    let base: Vec<_> = base.components().collect();
    let target_components: Vec<_> = target.components().collect();
    let common = base
        .iter()
        .zip(&target_components)
        .take_while(|(left, right)| left == right)
        .count();
    if common == 0 {
        return target.to_string_lossy().into_owned();
    }
    let parts: Vec<_> = std::iter::repeat_n("..".into(), base.len() - common)
        .chain(
            target_components[common..]
                .iter()
                .map(|component| component.as_os_str().to_string_lossy()),
        )
        .collect();
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// Read the [`RunRecord`] of the run directory `dir`.
pub fn read_record(dir: &Path) -> io::Result<RunRecord> {
    let json = fs::read_to_string(dir.join(RUN_RECORD_FILENAME))?;
    serde_json::from_str(&json).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Write `record` as `dir`'s `run.json`, replacing it whole.
pub fn write_record(dir: &Path, record: &RunRecord) -> io::Result<()> {
    let json = serde_json::to_string_pretty(record).map_err(io::Error::other)?;
    let temporary = dir.join(format!("{RUN_RECORD_FILENAME}.tmp"));
    fs::write(&temporary, json + "\n")?;
    fs::rename(&temporary, dir.join(RUN_RECORD_FILENAME))
}

/// Why a run directory could not be created.
#[derive(Debug)]
pub enum RunDirectoryError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// The directory exists and the policy is [`OnExists::Error`]. Holds the existing run's
    /// record, if it has a readable one.
    Exists {
        path: PathBuf,
        existing: Option<Box<RunRecord>>,
    },
    /// The directory exists, the policy is [`OnExists::Replace`], and it holds no readable
    /// `run.json`, so it is not a run directory and is left alone.
    NotARun {
        path: PathBuf,
    },
    /// The directory exists, the policy is [`OnExists::Replace`], and the run in it may still
    /// be going.
    StillRunning {
        path: PathBuf,
        existing: Box<RunRecord>,
    },
    /// Another process claimed the directory while it was being replaced.
    Claimed {
        path: PathBuf,
    },
}

impl fmt::Display for RunDirectoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot create run directory {}: {source}", path.display()),
            Self::Exists { path, existing } => {
                write!(f, "run directory {} already exists", path.display())?;
                if let Some(existing) = existing {
                    write!(f, " (")?;
                    if let Some(run_id) = &existing.metadata.run_id {
                        write!(f, "run {run_id}, ")?;
                    }
                    write!(f, "{}, started {})", existing.status, existing.started_at)?;
                }
                write!(f, "; choose another batch or run name")
            }
            Self::NotARun { path } => write!(
                f,
                "{} already exists and is not a run directory (it has no readable {RUN_RECORD_FILENAME}), so it was not replaced",
                path.display()
            ),
            Self::StillRunning { path, existing } => {
                write!(f, "the run in {} may still be going", path.display())?;
                if let (Some(host), Some(pid)) = (&existing.host.hostname, existing.host.pid) {
                    write!(f, " (process {pid} on {host})")?;
                }
                write!(f, "; use force to replace it anyway")
            }
            Self::Claimed { path } => {
                write!(f, "another run claimed {} while it was being replaced", path.display())
            }
        }
    }
}

impl std::error::Error for RunDirectoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> RunDirectoryError + '_ {
    move |source| RunDirectoryError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// How to claim a run directory.
#[derive(Clone, Copy, Debug, Default)]
pub struct CreateOptions {
    pub on_exists: OnExists,
    /// Replace a run that may still be going, under [`OnExists::Replace`].
    pub force: bool,
}

/// A run directory that this process has claimed, with the run's record.
#[derive(Debug)]
pub struct RunDirectory {
    path: PathBuf,
    record: RunRecord,
}

impl RunDirectory {
    /// Claim the run directory `relative` below the runs root `root`, and write `record` into
    /// it.
    ///
    /// The runs root is created if needed, and a new one gets a `.gitignore` that ignores
    /// everything in it. If the directory exists, `options.on_exists` decides what happens:
    ///
    /// - With [`OnExists::Error`], fail.
    /// - With [`OnExists::Replace`], if the directory is a run directory whose run has finished, or
    ///   [is stale](is_stale), or `options.force` is set, move it aside, claim the directory
    ///   afresh and delete the old run. Anything else is left alone.
    /// - With [`OnExists::New`], claim the first of `<name>-2`, `<name>-3`, … that does not exist.
    pub fn create(
        root: &Path,
        relative: &Path,
        options: CreateOptions,
        record: RunRecord,
    ) -> Result<Self, RunDirectoryError> {
        create_root(root)?;
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        let path = match fs::create_dir(&path) {
            Ok(()) => path,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => claim_existing(path, options)?,
            Err(error) => return Err(io_error(&path)(error)),
        };
        let directory = Self { path, record };
        directory.write_record().map_err(io_error(&directory.path))?;
        Ok(directory)
    }

    /// Use the directory `path` as given for a run, creating it if needed and replacing any
    /// `run.json` already there. This is for a directory named directly rather than laid out
    /// by a profile, which may be written into again.
    pub fn at(path: &Path, record: RunRecord) -> Result<Self, RunDirectoryError> {
        fs::create_dir_all(path).map_err(io_error(path))?;
        let directory = Self {
            path: path.to_path_buf(),
            record,
        };
        directory.write_record().map_err(io_error(path))?;
        Ok(directory)
    }

    /// The run directory.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record(&self) -> &RunRecord {
        &self.record
    }

    /// The run's record, to change before the next [`write_record`](Self::write_record) or
    /// [`finish`](Self::finish).
    pub fn record_mut(&mut self) -> &mut RunRecord {
        &mut self.record
    }

    /// Write the run's record into the directory.
    pub fn write_record(&self) -> io::Result<()> {
        write_record(&self.path, &self.record)
    }

    /// Record that the run finished at `at` with `status`, and why if it failed.
    pub fn finish(&mut self, at: Timestamp, status: RunStatus, error: Option<String>) -> io::Result<()> {
        self.record.status = status;
        self.record.finished_at = Some(timestamp(at));
        self.record.error = error;
        self.write_record()
    }
}

fn create_root(root: &Path) -> Result<(), RunDirectoryError> {
    if root.is_dir() {
        return Ok(());
    }
    if let Some(parent) = root.parent() {
        fs::create_dir_all(parent).map_err(io_error(parent))?;
    }
    match fs::create_dir(root) {
        Ok(()) => {
            let gitignore = root.join(".gitignore");
            fs::write(&gitignore, GITIGNORE_CONTENTS).map_err(io_error(&gitignore))
        }
        // Another process created it first, and wrote the `.gitignore`.
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(io_error(root)(error)),
    }
}

fn claim_existing(path: PathBuf, options: CreateOptions) -> Result<PathBuf, RunDirectoryError> {
    match options.on_exists {
        OnExists::Error => Err(RunDirectoryError::Exists {
            existing: read_record(&path).ok().map(Box::new),
            path,
        }),
        OnExists::Replace => replace(path, options.force),
        OnExists::New => {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            for suffix in 2..=MAX_NEW_SUFFIX {
                let candidate = path.with_file_name(format!("{name}-{suffix}"));
                match fs::create_dir(&candidate) {
                    Ok(()) => return Ok(candidate),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(io_error(&candidate)(error)),
                }
            }
            Err(RunDirectoryError::Exists { path, existing: None })
        }
    }
}

fn replace(path: PathBuf, force: bool) -> Result<PathBuf, RunDirectoryError> {
    let Ok(existing) = read_record(&path) else {
        return Err(RunDirectoryError::NotARun { path });
    };
    if existing.status == RunStatus::Running && !force && !is_stale(&existing) {
        return Err(RunDirectoryError::StillRunning {
            path,
            existing: Box::new(existing),
        });
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let aside = path.with_file_name(format!(".{name}.replaced-{:04x}", random_u16()));
    fs::rename(&path, &aside).map_err(io_error(&path))?;
    match fs::create_dir(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(RunDirectoryError::Claimed { path }),
        Err(error) => return Err(io_error(&path)(error)),
    }
    // Leaving the old run behind is harmless: hidden directories are not listed as runs.
    let _ = fs::remove_dir_all(&aside);
    Ok(path)
}

/// A run directory found by [`scan`].
#[derive(Debug)]
pub struct ScannedRun {
    pub dir: PathBuf,
    /// The run's record, or why it could not be read.
    pub record: io::Result<RunRecord>,
}

/// Every run directory below `root`: each directory holding a `run.json`, in path order.
///
/// Directories inside a run directory are not searched, nor are hidden directories, such as
/// those left behind by an interrupted replacement.
pub fn scan(root: &Path) -> io::Result<Vec<ScannedRun>> {
    let mut runs = Vec::new();
    scan_into(root, &mut runs)?;
    Ok(runs)
}

fn scan_into(dir: &Path, runs: &mut Vec<ScannedRun>) -> io::Result<()> {
    if dir.join(RUN_RECORD_FILENAME).is_file() {
        runs.push(ScannedRun {
            dir: dir.to_path_buf(),
            record: read_record(dir),
        });
        return Ok(());
    }
    let mut children = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') || !entry.file_type()?.is_dir() {
            continue;
        }
        children.push(entry.path());
    }
    children.sort();
    for child in children {
        match scan_into(&child, runs) {
            // Removed since it was listed, as by a replacement.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RunMetadata;
    use tempfile::tempdir;

    fn record(run_id: &str, status: RunStatus) -> RunRecord {
        RunRecord {
            metadata: RunMetadata {
                run_id: Some(run_id.to_string()),
                ..Default::default()
            },
            status,
            started_at: timestamp(now()),
            host: current_host(),
            ..Default::default()
        }
    }

    fn options(on_exists: OnExists) -> CreateOptions {
        CreateOptions {
            on_exists,
            force: false,
        }
    }

    fn create(root: &Path, on_exists: OnExists, run_id: &str) -> Result<RunDirectory, RunDirectoryError> {
        RunDirectory::create(
            root,
            Path::new("dev/baseline/latest"),
            options(on_exists),
            record(run_id, RunStatus::Running),
        )
    }

    fn finish(directory: &mut RunDirectory) {
        directory.finish(now(), RunStatus::Completed, None).unwrap();
    }

    #[test]
    fn relative_paths_use_dot_dot_and_slashes() {
        let root = tempdir().unwrap();
        let run = root.path().join("runs/dev/baseline/latest");
        let data = root.path().join("data");
        fs::create_dir_all(&run).unwrap();
        fs::create_dir_all(data.join("inflows")).unwrap();
        assert_eq!(relative_path(&run, root.path()), "../../../..");
        assert_eq!(relative_path(&run, &data.join("inflows")), "../../../../data/inflows");
        assert_eq!(relative_path(&run, &run), ".");
        let missing = root.path().join("missing");
        assert_eq!(relative_path(&run, &missing), missing.to_string_lossy());
    }

    #[test]
    fn ids_sort_by_time_and_carry_the_run_name() {
        let at: Timestamp = "2026-11-27T10:31:05Z".parse().unwrap();
        assert_eq!(batch_id(at), "20261127T103105Z");
        assert_eq!(date(at), "2026-11-27");
        assert_eq!(timestamp(at), "2026-11-27T10:31:05Z");
        let id = run_id(at, Some("try/2"));
        assert!(id.starts_with("20261127T103105Z-"), "{id}");
        assert!(id.ends_with("-try-2"), "{id}");
        assert_eq!(run_id(at, None).len(), "20261127T103105Z-7f3a".len());
    }

    #[test]
    fn creates_the_directory_root_and_gitignore() {
        let workspace = tempdir().unwrap();
        let root = workspace.path().join("runs");
        let directory = create(&root, OnExists::Error, "one").unwrap();
        assert_eq!(directory.path(), root.join("dev/baseline/latest"));
        assert_eq!(fs::read_to_string(root.join(".gitignore")).unwrap(), GITIGNORE_CONTENTS);
        let written = read_record(directory.path()).unwrap();
        assert_eq!(written.status, RunStatus::Running);
        assert_eq!(written.metadata.run_id.as_deref(), Some("one"));
        assert!(!directory.path().join("run.json.tmp").exists());
    }

    #[test]
    fn an_existing_root_gets_no_gitignore() {
        let root = tempdir().unwrap();
        create(root.path(), OnExists::Error, "one").unwrap();
        assert!(!root.path().join(".gitignore").exists());
    }

    #[test]
    fn finish_records_the_outcome() {
        let root = tempdir().unwrap();
        let mut directory = create(root.path(), OnExists::Error, "one").unwrap();
        directory.record_mut().outputs.push("outputs.csv".to_string());
        directory
            .finish(now(), RunStatus::Failed, Some("no solution".to_string()))
            .unwrap();
        let written = read_record(directory.path()).unwrap();
        assert_eq!(written.status, RunStatus::Failed);
        assert_eq!(written.error.as_deref(), Some("no solution"));
        assert_eq!(written.outputs, ["outputs.csv"]);
        assert!(written.finished_at.is_some());
    }

    #[test]
    fn error_policy_names_the_existing_run() {
        let root = tempdir().unwrap();
        create(root.path(), OnExists::Error, "first").unwrap();
        let error = create(root.path(), OnExists::Error, "second").unwrap_err();
        assert!(
            matches!(&error, RunDirectoryError::Exists { existing: Some(existing), .. }
                if existing.metadata.run_id.as_deref() == Some("first")),
            "{error:?}"
        );
        assert!(error.to_string().contains("run first"), "{error}");
    }

    #[test]
    fn new_policy_numbers_further_directories() {
        let root = tempdir().unwrap();
        let first = create(root.path(), OnExists::New, "first").unwrap();
        let second = create(root.path(), OnExists::New, "second").unwrap();
        let third = create(root.path(), OnExists::New, "third").unwrap();
        assert_eq!(first.path(), root.path().join("dev/baseline/latest"));
        assert_eq!(second.path(), root.path().join("dev/baseline/latest-2"));
        assert_eq!(third.path(), root.path().join("dev/baseline/latest-3"));
        assert_eq!(
            read_record(first.path()).unwrap().metadata.run_id.as_deref(),
            Some("first")
        );
    }

    #[test]
    fn replace_policy_replaces_a_finished_run() {
        let root = tempdir().unwrap();
        let mut first = create(root.path(), OnExists::Replace, "first").unwrap();
        fs::write(first.path().join("outputs.csv"), "old").unwrap();
        finish(&mut first);

        let second = create(root.path(), OnExists::Replace, "second").unwrap();
        assert_eq!(second.path(), first.path());
        assert!(!second.path().join("outputs.csv").exists());
        assert_eq!(
            read_record(second.path()).unwrap().metadata.run_id.as_deref(),
            Some("second")
        );
        let leftovers: Vec<_> = fs::read_dir(root.path().join("dev/baseline"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, ["latest"]);
    }

    #[test]
    fn replace_policy_leaves_a_directory_that_is_not_a_run() {
        let root = tempdir().unwrap();
        let path = root.path().join("dev/baseline/latest");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("notes.txt"), "mine").unwrap();
        let error = create(root.path(), OnExists::Replace, "second").unwrap_err();
        assert!(matches!(error, RunDirectoryError::NotARun { .. }), "{error:?}");
        assert!(path.join("notes.txt").exists());
    }

    #[test]
    fn replace_policy_leaves_a_run_that_is_still_going() {
        // The first run's record names this process, which is still going.
        let root = tempdir().unwrap();
        create(root.path(), OnExists::Replace, "first").unwrap();
        let error = create(root.path(), OnExists::Replace, "second").unwrap_err();
        assert!(matches!(error, RunDirectoryError::StillRunning { .. }), "{error:?}");

        let forced = RunDirectory::create(
            root.path(),
            Path::new("dev/baseline/latest"),
            CreateOptions {
                on_exists: OnExists::Replace,
                force: true,
            },
            record("third", RunStatus::Running),
        )
        .unwrap();
        assert_eq!(
            read_record(forced.path()).unwrap().metadata.run_id.as_deref(),
            Some("third")
        );
    }

    #[cfg(unix)]
    #[test]
    fn replace_policy_replaces_a_stale_run() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();

        let root = tempdir().unwrap();
        let mut first = create(root.path(), OnExists::Replace, "first").unwrap();
        first.record_mut().host.pid = Some(pid);
        first.write_record().unwrap();
        assert!(is_stale(first.record()));

        let second = create(root.path(), OnExists::Replace, "second").unwrap();
        assert_eq!(
            read_record(second.path()).unwrap().metadata.run_id.as_deref(),
            Some("second")
        );
    }

    #[test]
    fn a_run_on_another_host_is_never_stale() {
        let mut record = record("one", RunStatus::Running);
        record.host.hostname = Some("another-host.invalid".to_string());
        record.host.pid = Some(u32::MAX);
        assert!(!is_stale(&record));
        record.host.hostname = hostname();
        record.status = RunStatus::Completed;
        assert!(!is_stale(&record));
    }

    #[test]
    fn at_reuses_a_named_directory() {
        let root = tempdir().unwrap();
        let path = root.path().join("out");
        RunDirectory::at(&path, record("first", RunStatus::Running)).unwrap();
        RunDirectory::at(&path, record("second", RunStatus::Running)).unwrap();
        assert_eq!(read_record(&path).unwrap().metadata.run_id.as_deref(), Some("second"));
    }

    #[test]
    fn scan_finds_runs_and_skips_hidden_and_nested_directories() {
        let root = tempdir().unwrap();
        let mut dev = create(root.path(), OnExists::Replace, "dev").unwrap();
        finish(&mut dev);
        // A network's output directory inside a run is not searched.
        fs::create_dir(dev.path().join("upstream")).unwrap();
        write_record(&dev.path().join("upstream"), &record("nested", RunStatus::Completed)).unwrap();
        RunDirectory::create(
            root.path(),
            Path::new("v1.4.0/20261127T103105Z/baseline"),
            options(OnExists::Error),
            record("release", RunStatus::Running),
        )
        .unwrap();
        let hidden = root.path().join("dev/baseline/.latest.replaced-0000");
        fs::create_dir(&hidden).unwrap();
        write_record(&hidden, &record("hidden", RunStatus::Completed)).unwrap();
        let broken = root.path().join("broken");
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join(RUN_RECORD_FILENAME), "{").unwrap();

        let runs = scan(root.path()).unwrap();
        let found: Vec<_> = runs
            .iter()
            .map(|run| {
                (
                    run.dir.strip_prefix(root.path()).unwrap().to_path_buf(),
                    run.record
                        .as_ref()
                        .ok()
                        .and_then(|record| record.metadata.run_id.clone()),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (PathBuf::from("broken"), None),
                (PathBuf::from("dev/baseline/latest"), Some("dev".to_string())),
                (
                    PathBuf::from("v1.4.0/20261127T103105Z/baseline"),
                    Some("release".to_string())
                ),
            ]
        );
    }
}
