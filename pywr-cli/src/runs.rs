//! Run directories for the `run`, `run-multi` and `run-project` commands.
//!
//! A run is either *managed*, laid out by a profile below a runs root, or written into a
//! directory named with `--output-path`. Either way the directory gets a `run.json` record
//! and the model that ran as `model.json`, unless `--no-run-record` is given with
//! `--output-path`.
use crate::run_log::{RUN_LOG, RUN_LOG_FILENAME};
use anyhow::{Context, Result, bail};
use log::{info, warn};
use pywr_core::models::RunMetadata;
use pywr_output_metadata::run::{
    DEFAULT_LABEL, DEFAULT_RUN_NAME, DEV_PROFILE, LayoutValues, RUN_RECORD_FILENAME, RunCommand, RunLayout, RunProfile,
    RunRecord, RunStatus, label_from_vcs,
};
use pywr_output_metadata::run_dir::{self, CreateOptions, RunDirectory};
use pywr_output_metadata::{ProjectRunMetadata, VcsMetadata, vcs};
use pywr_schema::outputs::OutputFile;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The name of the model file written into a run directory.
pub const MODEL_FILENAME: &str = "model.json";

/// The runs root of a project, relative to its manifest's directory.
pub const PROJECT_RUNS_DIR: &str = "runs";

/// The environment variable giving the runs root for model files run outside a project.
pub const RUNS_DIR_ENV: &str = "PYWR_RUNS_DIR";

/// Options choosing where a run's outputs and record go.
#[derive(clap::Args, Clone, Debug, Default)]
pub struct RunDirArgs {
    /// Lay the run out in its own directory below this runs root. A project's runs go below
    /// `runs/` beside its manifest by default; a model file's go below `$PYWR_RUNS_DIR` if it
    /// is set, and otherwise are not laid out.
    #[arg(long, conflicts_with = "output_path")]
    pub runs_dir: Option<PathBuf>,
    /// The profile that lays out the run's directory: `dev` (the default; one directory per
    /// definition and run name, replaced on each run) or `release` (`<label>/<batch>/<definition>`,
    /// never replaced, from a clean git working tree only).
    #[arg(long, conflicts_with = "output_path")]
    pub profile: Option<String>,
    /// The batch the run belongs to. Defaults to the time the command started.
    #[arg(long, conflicts_with = "output_path")]
    pub batch: Option<String>,
    /// The label the run is grouped under. Defaults to the git description of the project or
    /// model, or `unversioned`.
    #[arg(long)]
    pub label: Option<String>,
    /// Refuse to run unless the git working tree is clean.
    #[arg(long)]
    pub require_clean: bool,
    /// Replace an earlier run that may still be going.
    #[arg(long, conflicts_with = "output_path")]
    pub force: bool,
    /// Let outputs write files outside the run directory, at absolute paths or through `..`;
    /// otherwise such outputs are refused, as the run directory would not hold all of the
    /// run's outputs.
    #[arg(long, conflicts_with = "output_path")]
    pub allow_external_outputs: bool,
    /// Write no `run.json` or `model.json` into the output directory.
    #[arg(long, requires = "output_path")]
    pub no_run_record: bool,
}

/// What a command knows about a run before it starts it.
pub struct RunRequest<'a> {
    pub args: &'a RunDirArgs,
    /// The directory named with `--output-path`, if any.
    pub output_path: Option<&'a Path>,
    /// The runs root to use when `--runs-dir` is not given.
    pub default_runs_dir: Option<PathBuf>,
    /// A directory in the project or beside the model, whose git state the run records.
    pub source_dir: &'a Path,
    /// The definition run, or the model file's stem.
    pub definition: &'a str,
    pub run_name: Option<String>,
    pub project: Option<ProjectRunMetadata>,
    /// The directory the model's relative data paths are resolved against.
    pub data_path: Option<&'a Path>,
    pub solver: String,
    pub threads: usize,
    /// The files the model's outputs write, checked to stay inside a laid-out run directory.
    pub output_files: Vec<OutputFile>,
}

/// A run that has started: where its outputs go and, unless it keeps no record, its run
/// directory.
pub struct Run {
    directory: Option<RunDirectory>,
    output_path: Option<PathBuf>,
    metadata: RunMetadata,
    /// Files changed before this were not written by the run.
    started: SystemTime,
    /// Whether `model.json` may be written into the directory.
    may_write_model: bool,
}

impl Run {
    /// Start a run: read the git state, choose its directory and claim it.
    pub fn start(request: RunRequest) -> Result<Self> {
        let args = request.args;
        let started = SystemTime::now();
        let vcs = vcs::describe(request.source_dir);
        if args.require_clean {
            require_clean(vcs.as_ref(), request.source_dir, "--require-clean")?;
        }

        let at = run_dir::now();
        let label = args
            .label
            .clone()
            .unwrap_or_else(|| label_from_vcs(vcs.as_ref(), DEFAULT_LABEL).to_string());
        let mut metadata = RunMetadata {
            run_name: request.run_name.clone(),
            run_id: Some(run_dir::run_id(at, request.run_name.as_deref())),
            label: Some(label),
            vcs,
            project: request.project,
            ..Default::default()
        };
        let runs_dir = args.runs_dir.clone().or(request.default_runs_dir);

        let record = |metadata: &RunMetadata, profile: Option<String>| RunRecord {
            metadata: metadata.clone(),
            profile,
            status: RunStatus::Running,
            started_at: run_dir::timestamp(at),
            pywr_version: Some(env!("CARGO_PKG_VERSION").to_string()),
            host: run_dir::current_host(),
            command: Some(RunCommand {
                args: std::env::args().skip(1).collect(),
                solver: Some(request.solver.clone()),
                threads: Some(request.threads),
            }),
            ..Default::default()
        };

        let (directory, output_path, may_write_model) = match (request.output_path, runs_dir) {
            (Some(output_path), _) if args.no_run_record => {
                std::fs::create_dir_all(output_path)
                    .with_context(|| format!("Failed to create output directory {output_path:?}"))?;
                (None, Some(output_path.to_path_buf()), false)
            }
            (Some(output_path), _) => {
                // Write `model.json` only where it would not overwrite a file of the user's.
                let model = output_path.join(MODEL_FILENAME);
                let may_write_model = !model.exists() || output_path.join(RUN_RECORD_FILENAME).is_file();
                if !may_write_model {
                    warn!(
                        "Not writing the model into {output_path:?}: it already has a {MODEL_FILENAME} that is not from a run"
                    );
                }
                let directory = RunDirectory::at(output_path, record(&metadata, None))?;
                (Some(directory), Some(output_path.to_path_buf()), may_write_model)
            }
            (None, Some(runs_dir)) => {
                check_output_files(&request.output_files, args.allow_external_outputs)?;
                let profile_name = args.profile.as_deref().unwrap_or(DEV_PROFILE);
                let profile = RunProfile::built_in(profile_name).with_context(|| {
                    format!("Unknown profile `{profile_name}`; the profiles are `dev` and `release`")
                })?;
                if profile.require_clean && !args.require_clean {
                    require_clean(
                        metadata.vcs.as_ref(),
                        request.source_dir,
                        &format!("the `{profile_name}` profile"),
                    )?;
                }
                let layout: RunLayout = profile
                    .layout
                    .parse()
                    .with_context(|| format!("The layout of profile `{profile_name}` is not valid"))?;
                let batch = args.batch.clone().unwrap_or_else(|| run_dir::batch_id(at));
                metadata.batch = Some(batch.clone());
                let values = LayoutValues {
                    label: metadata.label.clone().unwrap_or_default(),
                    batch,
                    definition: request.definition.to_string(),
                    run_name: request.run_name.clone().unwrap_or_else(|| DEFAULT_RUN_NAME.to_string()),
                    run_id: metadata.run_id.clone().unwrap_or_default(),
                    git_commit: metadata
                        .vcs
                        .as_ref()
                        .map_or("nogit", VcsMetadata::short_commit)
                        .to_string(),
                    date: run_dir::date(at),
                    user: run_dir::current_host().user.unwrap_or_else(|| "unknown".to_string()),
                };
                let options = CreateOptions {
                    on_exists: profile.on_exists,
                    force: args.force,
                };
                let directory = RunDirectory::create(
                    &runs_dir,
                    &layout.render(&values),
                    options,
                    record(&metadata, Some(profile_name.to_string())),
                )?;
                let path = directory.path().to_path_buf();
                (Some(directory), Some(path), true)
            }
            (None, None) => (None, None, false),
        };

        let mut run = Self {
            directory,
            output_path,
            metadata,
            started,
            may_write_model,
        };
        if let Some(directory) = &mut run.directory {
            if let Some(data_path) = request.data_path {
                // The parent of a bare file name is the empty path, meaning the current directory.
                let data_path = if data_path.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    data_path
                };
                directory.record_mut().data_path = Some(run_dir::relative_path(directory.path(), data_path));
            }
            let log = directory.path().join(RUN_LOG_FILENAME);
            match RUN_LOG.attach(&log) {
                Ok(()) => directory.record_mut().log = Some(RUN_LOG_FILENAME.to_string()),
                Err(error) => warn!("Failed to create the run log {log:?}: {error}"),
            }
            directory.write_record()?;
            info!("Run directory: {}", directory.path().display());
        } else {
            // A run without a directory has no log file to keep records for.
            RUN_LOG.detach();
        }
        Ok(run)
    }

    /// The directory the model's relative output paths are resolved against.
    pub fn output_path(&self) -> Option<&Path> {
        self.output_path.as_deref()
    }

    /// The metadata to record in the run's outputs.
    pub fn metadata(&self) -> RunMetadata {
        self.metadata.clone()
    }

    /// Write `model`, the model as it will run, into the run directory.
    pub fn write_model(&mut self, model: &impl Serialize) -> Result<()> {
        let Some(directory) = &mut self.directory else {
            return Ok(());
        };
        if !self.may_write_model {
            return Ok(());
        }
        let path = directory.path().join(MODEL_FILENAME);
        let json = serde_json::to_string_pretty(model).context("Failed to serialise the model")?;
        std::fs::write(&path, json + "\n").with_context(|| format!("Failed to write the model to {path:?}"))?;
        directory.record_mut().model = Some(MODEL_FILENAME.to_string());
        directory.write_record()?;
        Ok(())
    }

    /// Record how the run ended, and pass on its result.
    pub fn finish<T>(self, result: Result<T>) -> Result<T> {
        let Some(mut directory) = self.directory else {
            return result;
        };
        let (status, error) = match &result {
            Ok(_) => (RunStatus::Completed, None),
            Err(error) => (RunStatus::Failed, Some(format!("{error:#}"))),
        };
        // Allow for file systems that keep modification times only to the second or two.
        let since = self.started.checked_sub(Duration::from_secs(2)).unwrap_or(self.started);
        directory.record_mut().outputs = written_files(directory.path(), since);
        info!("Run {status}: {}", directory.path().display());
        if let Err(error) = &result {
            // The error is printed to stderr when the command exits; put it in the log too.
            RUN_LOG.note(&format!("Error: {error:?}"));
        }
        RUN_LOG.detach();
        let recorded = directory
            .finish(run_dir::now(), status, error)
            .with_context(|| format!("Failed to record the end of the run in {:?}", directory.path()));
        let value = result?;
        recorded?;
        Ok(value)
    }
}

/// Fail if any of `files` would be written outside the run directory, or only warn if that is
/// `allowed`.
fn check_output_files(files: &[OutputFile], allowed: bool) -> Result<()> {
    let escaping: Vec<_> = files
        .iter()
        .filter(|file| file.escapes_output_directory())
        .map(|file| format!("  - {file}"))
        .collect();
    if escaping.is_empty() {
        return Ok(());
    }
    let list = escaping.join("\n");
    if allowed {
        warn!("Outputs write outside the run directory:\n{list}");
        return Ok(());
    }
    bail!(
        "Outputs would write outside the run directory, which would then not hold all of the run's outputs:\n{list}\nGive them relative file names without `..`, or pass --allow-external-outputs."
    )
}

fn require_clean(vcs: Option<&VcsMetadata>, dir: &Path, by: &str) -> Result<()> {
    match vcs {
        None => bail!("{by} requires a clean git working tree, but {dir:?} is not in a git repository"),
        Some(vcs) if vcs.dirty => bail!(
            "{by} requires a clean git working tree, but {dir:?} has changes ({}); commit them first",
            vcs.describe.as_deref().unwrap_or(&vcs.commit)
        ),
        Some(_) => Ok(()),
    }
}

/// The files below `dir` changed since `since`, other than the run's own record, model and
/// log, relative to `dir` with `/` separators and sorted.
fn written_files(dir: &Path, since: SystemTime) -> Vec<String> {
    const OWN_FILES: [&str; 4] = [RUN_RECORD_FILENAME, "run.json.tmp", MODEL_FILENAME, RUN_LOG_FILENAME];
    let mut files = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(file_type) = entry.file_type() else { continue };
            if file_type.is_dir() {
                pending.push(path);
                continue;
            }
            let modified = entry.metadata().and_then(|metadata| metadata.modified());
            if modified.is_ok_and(|modified| modified >= since) {
                let relative = run_dir::relative_path(dir, &path);
                if current.as_path() != dir || !OWN_FILES.contains(&relative.as_str()) {
                    files.push(relative);
                }
            }
        }
    }
    files.sort();
    files
}

/// What the run whose `model.json` is `model` recorded, if it is one.
pub struct EarlierRun {
    /// The directory the model's relative data paths were resolved against when it ran.
    pub data_path: Option<PathBuf>,
    /// The project definition it was composed from.
    pub definition: Option<String>,
}

/// What the run whose `model.json` is `model` recorded, if `model` is the model of a run.
pub fn earlier_run(model: &Path) -> Option<EarlierRun> {
    if model.file_name()? != MODEL_FILENAME {
        return None;
    }
    let dir = model.parent()?;
    let record = run_dir::read_record(dir).ok()?;
    Some(EarlierRun {
        data_path: record.data_path.map(|data_path| dir.join(data_path)),
        definition: record.metadata.project.map(|project| project.definition),
    })
}

/// Fail if `output_path` is the run directory of the run whose `model.json` is `model`, so
/// that re-running a run never overwrites it.
pub fn check_not_rerunning_into(model: &Path, output_path: Option<&Path>) -> Result<()> {
    let (Some(output_path), Some(dir)) = (output_path, model.parent()) else {
        return Ok(());
    };
    let same = match (output_path.canonicalize(), dir.canonicalize()) {
        (Ok(output), Ok(dir)) => output == dir,
        _ => false,
    };
    if same && dir.join(RUN_RECORD_FILENAME).is_file() {
        bail!("{output_path:?} is the run directory {model:?} came from; write the new run somewhere else");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn request<'a>(args: &'a RunDirArgs, source: &'a Path, runs: Option<PathBuf>) -> RunRequest<'a> {
        RunRequest {
            args,
            output_path: None,
            default_runs_dir: runs,
            source_dir: source,
            definition: "baseline",
            run_name: None,
            project: None,
            data_path: Some(source),
            solver: "clp".to_string(),
            threads: 1,
            output_files: Vec::new(),
        }
    }

    fn output_file(network: Option<&str>, filename: &str) -> OutputFile {
        OutputFile {
            network: network.map(str::to_string),
            output: "flows".to_string(),
            filename: filename.into(),
        }
    }

    #[test]
    fn outputs_outside_a_laid_out_run_directory_are_refused_unless_allowed() {
        let workspace = tempdir().unwrap();
        let runs = workspace.path().join("runs");
        let absolute = workspace.path().join("flows.csv");
        let files = vec![
            output_file(None, "inside.csv"),
            output_file(None, "../flows.csv"),
            output_file(Some("upstream"), absolute.to_str().unwrap()),
        ];
        let args = RunDirArgs::default();
        let error = Run::start(RunRequest {
            output_files: files.clone(),
            ..request(&args, workspace.path(), Some(runs.clone()))
        })
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("the output `flows` writes `../flows.csv`"), "{error}");
        assert!(error.contains("of network `upstream`"), "{error}");
        assert!(!error.contains("inside.csv"), "{error}");
        assert!(error.contains("--allow-external-outputs"), "{error}");
        // Nothing was claimed.
        assert!(!runs.exists());

        let args = RunDirArgs {
            allow_external_outputs: true,
            ..Default::default()
        };
        let run = Run::start(RunRequest {
            output_files: files.clone(),
            ..request(&args, workspace.path(), Some(runs.clone()))
        })
        .unwrap();
        run.finish(Ok(())).unwrap();

        // A directory named with `--output-path` is not checked.
        let args = RunDirArgs::default();
        let out = workspace.path().join("out");
        Run::start(RunRequest {
            output_path: Some(&out),
            output_files: files,
            ..request(&args, workspace.path(), None)
        })
        .unwrap()
        .finish(Ok(()))
        .unwrap();
    }

    #[test]
    fn a_managed_run_records_itself_and_its_outputs() {
        let workspace = tempdir().unwrap();
        let runs = workspace.path().join("runs");
        let args = RunDirArgs::default();
        let mut run = Run::start(request(&args, workspace.path(), Some(runs.clone()))).unwrap();
        let dir = runs.join("dev/baseline/latest");
        assert_eq!(run.output_path(), Some(dir.as_path()));
        assert!(run.metadata().run_id.is_some());
        assert!(run.metadata().batch.is_some());

        run.write_model(&serde_json::json!({"model": true})).unwrap();
        fs::create_dir(dir.join("upstream")).unwrap();
        fs::write(dir.join("upstream/outputs.csv"), "").unwrap();
        fs::write(dir.join("flows.csv"), "").unwrap();
        run.finish(Ok(())).unwrap();

        let record = run_dir::read_record(&dir).unwrap();
        assert_eq!(record.status, RunStatus::Completed);
        assert_eq!(record.profile.as_deref(), Some("dev"));
        assert_eq!(record.model.as_deref(), Some(MODEL_FILENAME));
        // The run's log is its own file, not one of its outputs.
        assert_eq!(record.log.as_deref(), Some(RUN_LOG_FILENAME));
        assert!(dir.join(RUN_LOG_FILENAME).is_file());
        assert_eq!(record.outputs, ["flows.csv", "upstream/outputs.csv"]);
        assert_eq!(record.data_path.as_deref(), Some("../../../.."));
        assert!(
            fs::read_to_string(dir.join(MODEL_FILENAME))
                .unwrap()
                .contains("\"model\": true")
        );

        // The dev profile replaces the run.
        let run = Run::start(request(&args, workspace.path(), Some(runs.clone()))).unwrap();
        assert!(!dir.join("flows.csv").exists());
        assert!(run.finish::<()>(Err(anyhow::anyhow!("no solution"))).is_err());
        let record = run_dir::read_record(&dir).unwrap();
        assert_eq!(record.status, RunStatus::Failed);
        assert_eq!(record.error.as_deref(), Some("no solution"));
    }

    #[test]
    fn the_release_profile_needs_a_clean_tree_and_never_replaces() {
        let workspace = tempdir().unwrap();
        let runs = workspace.path().join("runs");
        let args = RunDirArgs {
            profile: Some("release".to_string()),
            batch: Some("batch-1".to_string()),
            ..Default::default()
        };
        let error = Run::start(request(&args, workspace.path(), Some(runs.clone())))
            .err()
            .unwrap();
        assert!(error.to_string().contains("not in a git repository"), "{error}");

        let args = RunDirArgs {
            require_clean: false,
            label: Some("v1".to_string()),
            ..args
        };
        // With a label but no git repository, the profile still requires a clean tree.
        assert!(Run::start(request(&args, workspace.path(), Some(runs))).is_err());
    }

    #[test]
    fn an_empty_data_path_is_the_current_directory() {
        let workspace = tempdir().unwrap();
        let runs = workspace.path().join("runs");
        let args = RunDirArgs::default();
        let run = Run::start(RunRequest {
            data_path: Some(Path::new("")),
            ..request(&args, workspace.path(), Some(runs.clone()))
        })
        .unwrap();
        run.finish(Ok(())).unwrap();
        let record = run_dir::read_record(&runs.join("dev/baseline/latest")).unwrap();
        let expected = run_dir::relative_path(&runs.join("dev/baseline/latest"), Path::new("."));
        assert_eq!(record.data_path, Some(expected));
        assert_ne!(record.data_path.as_deref(), Some(""));
    }

    #[test]
    fn an_unknown_profile_is_an_error() {
        let workspace = tempdir().unwrap();
        let args = RunDirArgs {
            profile: Some("prod".to_string()),
            ..Default::default()
        };
        let error = Run::start(request(&args, workspace.path(), Some(workspace.path().join("runs"))))
            .err()
            .unwrap();
        assert!(error.to_string().contains("Unknown profile `prod`"), "{error}");
    }

    #[test]
    fn a_named_output_directory_keeps_a_record_but_never_overwrites_a_users_model() {
        let workspace = tempdir().unwrap();
        let out = workspace.path().join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join(MODEL_FILENAME), "mine").unwrap();
        let args = RunDirArgs::default();
        let mut run = Run::start(RunRequest {
            output_path: Some(&out),
            ..request(&args, workspace.path(), None)
        })
        .unwrap();
        run.write_model(&serde_json::json!({})).unwrap();
        run.finish(Ok(())).unwrap();
        assert_eq!(fs::read_to_string(out.join(MODEL_FILENAME)).unwrap(), "mine");
        let record = run_dir::read_record(&out).unwrap();
        assert_eq!(record.profile, None);
        assert_eq!(record.model, None);
        assert_eq!(record.metadata.batch, None);

        // A second run into the same directory may replace the model the first one wrote.
        fs::remove_file(out.join(MODEL_FILENAME)).unwrap();
        for _ in 0..2 {
            let mut run = Run::start(RunRequest {
                output_path: Some(&out),
                ..request(&args, workspace.path(), None)
            })
            .unwrap();
            run.write_model(&serde_json::json!({"again": true})).unwrap();
            run.finish(Ok(())).unwrap();
        }
        assert_eq!(
            run_dir::read_record(&out).unwrap().model.as_deref(),
            Some(MODEL_FILENAME)
        );
    }

    #[test]
    fn no_run_record_writes_nothing() {
        let workspace = tempdir().unwrap();
        let out = workspace.path().join("out");
        let args = RunDirArgs {
            no_run_record: true,
            ..Default::default()
        };
        let mut run = Run::start(RunRequest {
            output_path: Some(&out),
            ..request(&args, workspace.path(), None)
        })
        .unwrap();
        run.write_model(&serde_json::json!({})).unwrap();
        run.finish(Ok(())).unwrap();
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    }

    #[test]
    fn rerunning_a_run_uses_its_data_path_and_not_its_directory() {
        let workspace = tempdir().unwrap();
        let runs = workspace.path().join("runs");
        let args = RunDirArgs::default();
        let mut run = Run::start(request(&args, workspace.path(), Some(runs.clone()))).unwrap();
        run.write_model(&serde_json::json!({})).unwrap();
        run.finish(Ok(())).unwrap();

        let dir = runs.join("dev/baseline/latest");
        let model = dir.join(MODEL_FILENAME);
        let earlier = earlier_run(&model).unwrap();
        assert_eq!(
            earlier.data_path.unwrap().canonicalize().unwrap(),
            workspace.path().canonicalize().unwrap()
        );
        assert_eq!(earlier.definition, None);
        assert!(check_not_rerunning_into(&model, Some(&dir)).is_err());
        assert!(check_not_rerunning_into(&model, Some(workspace.path())).is_ok());
        assert!(earlier_run(&workspace.path().join("other.json")).is_none());
    }
}
