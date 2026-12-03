//! Run directories: the `run.json` record a run leaves beside its outputs, the profiles that
//! decide where runs go, and the layout templates that name their directories.
//!
//! Everything here is data and pure logic. Creating directories, reading git and scanning for
//! runs need the `run-dir` feature.
use crate::RunMetadata;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

/// The name of the run record file in a run directory.
pub const RUN_RECORD_FILENAME: &str = "run.json";

/// The label of a run whose project is not in a git repository and that was given no label.
pub const DEFAULT_LABEL: &str = "unversioned";

/// The run name of a run that was given none.
pub const DEFAULT_RUN_NAME: &str = "latest";

/// The name of the profile used when none is chosen.
pub const DEV_PROFILE: &str = "dev";

/// The name of the built-in profile for production runs.
pub const RELEASE_PROFILE: &str = "release";

/// The version control state of the project a run came from.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct VcsMetadata {
    /// The full hash of the commit checked out.
    pub commit: String,
    /// `git describe --tags --always --dirty` of the working tree, with `-dirty` appended
    /// whenever [`dirty`](Self::dirty) is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub describe: Option<String>,
    /// Whether the working tree had changes, including files git does not track and does not
    /// ignore, since a new file in a network set changes the model.
    pub dirty: bool,
    /// The branch checked out; absent when the head is detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

impl VcsMetadata {
    /// The commit hash shortened to 7 characters, as the `{git_commit}` layout token uses it.
    pub fn short_commit(&self) -> &str {
        self.commit.get(..7).unwrap_or(&self.commit)
    }
}

/// The label of a run given no label of its own: the git description of its project, or
/// `fallback` if there is none.
pub fn label_from_vcs<'a>(vcs: Option<&'a VcsMetadata>, fallback: &'a str) -> &'a str {
    vcs.and_then(|vcs| vcs.describe.as_deref()).unwrap_or(fallback)
}

/// What to do when a run's directory already exists.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnExists {
    /// Refuse to run.
    #[default]
    Error,
    /// Replace the earlier run, if it is a run that has finished.
    Replace,
    /// Keep the earlier run and add `-2`, `-3`, … to the new run's directory name.
    New,
}

impl fmt::Display for OnExists {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Error => "error",
            Self::Replace => "replace",
            Self::New => "new",
        })
    }
}

/// A named way of laying out and protecting runs.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunProfile {
    /// The path of a run's directory below the runs root, as a [`RunLayout`] template.
    pub layout: String,
    /// What to do when the directory already exists.
    #[serde(default)]
    pub on_exists: OnExists,
    /// Whether to refuse to run unless the project's git working tree is clean.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_clean: bool,
}

impl RunProfile {
    /// The built-in `dev` profile: one directory per definition and run name, replaced on
    /// each run.
    pub fn dev() -> Self {
        Self {
            layout: "dev/{definition}/{run_name}".to_string(),
            on_exists: OnExists::Replace,
            require_clean: false,
        }
    }

    /// The built-in `release` profile: runs grouped by label and batch, never replaced, from a
    /// clean working tree only.
    pub fn release() -> Self {
        Self {
            layout: "{label}/{batch}/{definition}".to_string(),
            on_exists: OnExists::Error,
            require_clean: true,
        }
    }

    /// The built-in profile called `name`, if there is one.
    pub fn built_in(name: &str) -> Option<Self> {
        match name {
            DEV_PROFILE => Some(Self::dev()),
            RELEASE_PROFILE => Some(Self::release()),
            _ => None,
        }
    }
}

/// A value a [`RunLayout`] template can refer to as `{token}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutToken {
    Label,
    Batch,
    Definition,
    RunName,
    RunId,
    GitCommit,
    Date,
    User,
}

impl LayoutToken {
    /// Every token, in the order they are documented.
    pub const ALL: [Self; 8] = [
        Self::Label,
        Self::Batch,
        Self::Definition,
        Self::RunName,
        Self::RunId,
        Self::GitCommit,
        Self::Date,
        Self::User,
    ];

    /// The token's name, as written between braces.
    pub fn name(self) -> &'static str {
        match self {
            Self::Label => "label",
            Self::Batch => "batch",
            Self::Definition => "definition",
            Self::RunName => "run_name",
            Self::RunId => "run_id",
            Self::GitCommit => "git_commit",
            Self::Date => "date",
            Self::User => "user",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|token| token.name() == name)
    }
}

/// The values of a run's [`LayoutToken`]s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutValues {
    pub label: String,
    pub batch: String,
    pub definition: String,
    pub run_name: String,
    pub run_id: String,
    pub git_commit: String,
    /// The UTC date the run started, as `YYYY-MM-DD`.
    pub date: String,
    pub user: String,
}

impl LayoutValues {
    fn get(&self, token: LayoutToken) -> &str {
        match token {
            LayoutToken::Label => &self.label,
            LayoutToken::Batch => &self.batch,
            LayoutToken::Definition => &self.definition,
            LayoutToken::RunName => &self.run_name,
            LayoutToken::RunId => &self.run_id,
            LayoutToken::GitCommit => &self.git_commit,
            LayoutToken::Date => &self.date,
            LayoutToken::User => &self.user,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum LayoutPart {
    Text(String),
    Token(LayoutToken),
}

/// A template for the path of a run's directory below the runs root, such as
/// `{label}/{batch}/{definition}`.
///
/// The template is a `/`-separated list of segments, each made of text and `{token}`s (see
/// [`LayoutToken`]). It must be relative, and no segment may be empty, `.` or `..`. When the
/// template is rendered, each segment becomes one directory name: token values are made safe
/// by [`sanitise_segment`], so a value such as the git tag `release/1.4` cannot add a level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunLayout {
    template: String,
    segments: Vec<Vec<LayoutPart>>,
}

/// A problem with a [`RunLayout`] template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunLayoutError {
    /// The template is empty.
    Empty,
    /// The template starts with `/` or a drive.
    Absolute,
    /// A segment is empty, `.` or `..`. Holds the segment's position, counted from 1.
    InvalidSegment { position: usize, segment: String },
    /// A `{` without a matching `}`, or a `}` without a matching `{`.
    UnmatchedBrace,
    /// A `{token}` that is not one of the [`LayoutToken`]s.
    UnknownToken(String),
    /// Text that is not allowed in a directory name on every platform, such as `\` or `:`.
    InvalidCharacter(char),
}

impl fmt::Display for RunLayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("the layout is empty"),
            Self::Absolute => f.write_str("the layout must be a relative path"),
            Self::InvalidSegment { position, segment } => {
                write!(
                    f,
                    "segment {position} of the layout is `{segment}`; it must name a directory"
                )
            }
            Self::UnmatchedBrace => f.write_str("the layout has an unmatched `{` or `}`"),
            Self::UnknownToken(token) => {
                let known: Vec<_> = LayoutToken::ALL
                    .iter()
                    .map(|token| format!("{{{}}}", token.name()))
                    .collect();
                write!(
                    f,
                    "the layout uses an unknown token `{{{token}}}`; known tokens are {}",
                    known.join(", ")
                )
            }
            Self::InvalidCharacter(c) => {
                write!(f, "the layout contains `{c}`, which cannot be used in a directory name")
            }
        }
    }
}

impl std::error::Error for RunLayoutError {}

impl FromStr for RunLayout {
    type Err = RunLayoutError;

    fn from_str(template: &str) -> Result<Self, Self::Err> {
        if template.is_empty() {
            return Err(RunLayoutError::Empty);
        }
        if template.starts_with('/') || template.as_bytes().get(1) == Some(&b':') {
            return Err(RunLayoutError::Absolute);
        }
        let segments = template
            .split('/')
            .enumerate()
            .map(|(i, segment)| {
                if matches!(segment, "" | "." | "..") {
                    return Err(RunLayoutError::InvalidSegment {
                        position: i + 1,
                        segment: segment.to_string(),
                    });
                }
                parse_segment(segment)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            template: template.to_string(),
            segments,
        })
    }
}

fn parse_segment(segment: &str) -> Result<Vec<LayoutPart>, RunLayoutError> {
    let mut parts = Vec::new();
    let mut rest = segment;
    while !rest.is_empty() {
        match rest.find(['{', '}']) {
            Some(i) if rest.as_bytes()[i] == b'{' => {
                push_text(&mut parts, &rest[..i])?;
                let after = &rest[i + 1..];
                let end = after.find('}').ok_or(RunLayoutError::UnmatchedBrace)?;
                let name = &after[..end];
                if name.contains('{') {
                    return Err(RunLayoutError::UnmatchedBrace);
                }
                let token =
                    LayoutToken::from_name(name).ok_or_else(|| RunLayoutError::UnknownToken(name.to_string()))?;
                parts.push(LayoutPart::Token(token));
                rest = &after[end + 1..];
            }
            Some(_) => return Err(RunLayoutError::UnmatchedBrace),
            None => {
                push_text(&mut parts, rest)?;
                rest = "";
            }
        }
    }
    Ok(parts)
}

fn push_text(parts: &mut Vec<LayoutPart>, text: &str) -> Result<(), RunLayoutError> {
    if let Some(c) = text.chars().find(|&c| is_unportable(c)) {
        return Err(RunLayoutError::InvalidCharacter(c));
    }
    if !text.is_empty() {
        parts.push(LayoutPart::Text(text.to_string()));
    }
    Ok(())
}

impl RunLayout {
    /// The template the layout was parsed from.
    pub fn template(&self) -> &str {
        &self.template
    }

    /// Whether the template uses `token`.
    pub fn uses(&self, token: LayoutToken) -> bool {
        self.segments
            .iter()
            .flatten()
            .any(|part| *part == LayoutPart::Token(token))
    }

    /// The path of a run's directory below the runs root, with the run's token values.
    pub fn render(&self, values: &LayoutValues) -> PathBuf {
        self.segments
            .iter()
            .map(|parts| {
                let segment: String = parts
                    .iter()
                    .map(|part| match part {
                        LayoutPart::Text(text) => text.as_str(),
                        LayoutPart::Token(token) => values.get(*token),
                    })
                    .collect();
                sanitise_segment(&segment)
            })
            .collect()
    }
}

impl fmt::Display for RunLayout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.template)
    }
}

/// The longest directory name [`sanitise_segment`] gives, in characters.
pub const MAX_SEGMENT_LENGTH: usize = 100;

fn is_unportable(c: char) -> bool {
    matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
}

/// `value` made into a directory name that is valid on every platform.
///
/// Path separators and other characters Windows does not allow in a file name become `-`;
/// leading dots, which would hide the directory, are removed, as are trailing dots and
/// spaces, which Windows drops. A name Windows reserves for a device, such as `CON` or
/// `com1.txt`, gets a `_` after its stem. The result is at most [`MAX_SEGMENT_LENGTH`]
/// characters, and an empty result is `_`.
pub fn sanitise_segment(value: &str) -> String {
    let replaced: String = value
        .chars()
        .map(|c| if is_unportable(c) { '-' } else { c })
        .take(MAX_SEGMENT_LENGTH)
        .collect();
    let mut name = replaced
        .trim_start_matches('.')
        .trim_end_matches(['.', ' '])
        .to_string();
    if name.is_empty() {
        return "_".to_string();
    }
    let stem_len = name.find('.').unwrap_or(name.len());
    if is_reserved_device_name(&name[..stem_len]) {
        name.insert(stem_len, '_');
    }
    name
}

fn is_reserved_device_name(stem: &str) -> bool {
    let stem = stem.to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && matches!(stem.as_bytes()[3], b'1'..=b'9')
        }
    }
}

/// The state of a run, as its [`RunRecord`] gives it.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// The run has started and not finished, or its process stopped without finishing it.
    #[default]
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        })
    }
}

/// The version of the `run.json` format.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub enum RunRecordFormat {
    #[default]
    #[serde(rename = "pywr-run/v1")]
    V1,
}

/// Where a run ran.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct RunHost {
    /// The name of the user who started the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// The name of the machine the run ran on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// The id of the process that ran it, used with the host name to tell a run that is still
    /// going from one whose process stopped without finishing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// How a run was started.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct RunCommand {
    /// The command-line arguments, without the program name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<usize>,
}

/// The record a run keeps of itself in its directory's `run.json`.
///
/// It holds the run's [`RunMetadata`], which is also written into its Arrow and Parquet
/// outputs, together with what only the directory needs: how the run went, where its data
/// came from and which files it wrote. Times are RFC 3339 timestamps in UTC. Paths are
/// relative to the run directory, with `/` separators, unless they could not be made so.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct RunRecord {
    pub format: RunRecordFormat,
    #[serde(flatten)]
    pub metadata: RunMetadata,
    /// The profile that laid out the run's directory; absent for a directory named directly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub status: RunStatus,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pywr_version: Option<String>,
    #[serde(default)]
    pub host: RunHost,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<RunCommand>,
    /// The directory the model's relative data paths were resolved against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_path: Option<String>,
    /// The model the run ran, as written into the run directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The run's log file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    /// The output files the run wrote.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<String>,
    /// Why the run failed, if it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn values() -> LayoutValues {
        LayoutValues {
            label: "v1.4.0".to_string(),
            batch: "20261127T103105Z".to_string(),
            definition: "baseline".to_string(),
            run_name: DEFAULT_RUN_NAME.to_string(),
            run_id: "20261127T103105Z-7f3a".to_string(),
            git_commit: "ab12cd3".to_string(),
            date: "2026-11-27".to_string(),
            user: "analyst".to_string(),
        }
    }

    #[test]
    fn built_in_profiles_have_valid_layouts() {
        for name in [DEV_PROFILE, RELEASE_PROFILE] {
            let profile = RunProfile::built_in(name).unwrap();
            profile.layout.parse::<RunLayout>().unwrap();
        }
        assert_eq!(RunProfile::built_in("other"), None);
    }

    #[test]
    fn renders_the_built_in_layouts() {
        let dev: RunLayout = RunProfile::dev().layout.parse().unwrap();
        assert_eq!(dev.render(&values()), Path::new("dev/baseline/latest"));
        let release: RunLayout = RunProfile::release().layout.parse().unwrap();
        assert_eq!(release.render(&values()), Path::new("v1.4.0/20261127T103105Z/baseline"));
        assert!(release.uses(LayoutToken::Batch));
        assert!(!release.uses(LayoutToken::RunId));
    }

    #[test]
    fn renders_text_and_tokens_in_one_segment() {
        let layout: RunLayout = "runs-{date}/{definition}_{run_name}".parse().unwrap();
        assert_eq!(layout.render(&values()), Path::new("runs-2026-11-27/baseline_latest"));
    }

    #[test]
    fn a_token_value_cannot_add_a_level() {
        let layout: RunLayout = "{label}/{definition}".parse().unwrap();
        let mut values = values();
        values.label = "release/1.4".to_string();
        values.definition = "../escape".to_string();
        assert_eq!(layout.render(&values), Path::new("release-1.4/-escape"));
    }

    #[test]
    fn rejects_invalid_layouts() {
        let error = |template: &str| template.parse::<RunLayout>().unwrap_err();
        assert_eq!(error(""), RunLayoutError::Empty);
        assert_eq!(error("/runs/{definition}"), RunLayoutError::Absolute);
        assert_eq!(error("C:/runs"), RunLayoutError::Absolute);
        assert_eq!(
            error("{label}//{definition}"),
            RunLayoutError::InvalidSegment {
                position: 2,
                segment: String::new()
            }
        );
        assert_eq!(
            error("../{definition}"),
            RunLayoutError::InvalidSegment {
                position: 1,
                segment: "..".to_string()
            }
        );
        assert_eq!(error("{label"), RunLayoutError::UnmatchedBrace);
        assert_eq!(error("label}"), RunLayoutError::UnmatchedBrace);
        assert_eq!(error("{{label}}"), RunLayoutError::UnmatchedBrace);
        assert_eq!(
            error("{scenario}"),
            RunLayoutError::UnknownToken("scenario".to_string())
        );
        assert_eq!(error("ab:c/{definition}"), RunLayoutError::InvalidCharacter(':'));
        assert_eq!(error("a\\b"), RunLayoutError::InvalidCharacter('\\'));
    }

    #[test]
    fn unknown_token_error_lists_the_known_tokens() {
        let message = "{scenario}".parse::<RunLayout>().unwrap_err().to_string();
        assert!(message.contains("{scenario}"), "{message}");
        assert!(message.contains("{run_name}"), "{message}");
    }

    #[test]
    fn sanitises_directory_names() {
        assert_eq!(sanitise_segment("release/1.4"), "release-1.4");
        assert_eq!(sanitise_segment("a\\b:c*d?e\"f<g>h|i"), "a-b-c-d-e-f-g-h-i");
        assert_eq!(sanitise_segment("tab\there"), "tab-here");
        assert_eq!(sanitise_segment(".hidden"), "hidden");
        assert_eq!(sanitise_segment("trailing. "), "trailing");
        assert_eq!(sanitise_segment(""), "_");
        assert_eq!(sanitise_segment("..."), "_");
        assert_eq!(sanitise_segment("CON"), "CON_");
        assert_eq!(sanitise_segment("nul"), "nul_");
        assert_eq!(sanitise_segment("com1.txt"), "com1_.txt");
        assert_eq!(sanitise_segment("LPT9"), "LPT9_");
        assert_eq!(sanitise_segment("COM0"), "COM0");
        assert_eq!(sanitise_segment("console"), "console");
        assert_eq!(sanitise_segment("v1.4.0-3-gab12cd3-dirty"), "v1.4.0-3-gab12cd3-dirty");
        assert_eq!(sanitise_segment(&"é".repeat(150)).chars().count(), MAX_SEGMENT_LENGTH);
    }

    #[test]
    fn profile_defaults_and_round_trip() {
        let profile: RunProfile = serde_json::from_str(r#"{"layout": "{definition}"}"#).unwrap();
        assert_eq!(profile.on_exists, OnExists::Error);
        assert!(!profile.require_clean);
        assert_eq!(
            serde_json::to_value(&profile).unwrap(),
            serde_json::json!({"layout": "{definition}", "on_exists": "error"})
        );

        let release = RunProfile::release();
        let json = serde_json::to_string(&release).unwrap();
        assert_eq!(serde_json::from_str::<RunProfile>(&json).unwrap(), release);
        assert!(serde_json::from_str::<RunProfile>(r#"{"layout": "x", "other": 1}"#).is_err());
    }

    #[test]
    fn label_falls_back_without_a_description() {
        let vcs = VcsMetadata {
            commit: "ab12cd34ef".to_string(),
            describe: Some("v1.4.0".to_string()),
            dirty: false,
            branch: None,
        };
        assert_eq!(label_from_vcs(Some(&vcs), DEFAULT_LABEL), "v1.4.0");
        assert_eq!(label_from_vcs(None, DEFAULT_LABEL), "unversioned");
        assert_eq!(vcs.short_commit(), "ab12cd3");
    }

    #[test]
    fn run_record_round_trips_with_flattened_metadata() {
        let record = RunRecord {
            metadata: RunMetadata {
                run_name: Some("try-2".to_string()),
                run_id: Some("20261127T103105Z-7f3a-try-2".to_string()),
                batch: Some("20261127T103105Z".to_string()),
                label: Some("v1.4.0".to_string()),
                ..Default::default()
            },
            profile: Some(DEV_PROFILE.to_string()),
            status: RunStatus::Completed,
            started_at: "2026-11-27T10:31:05Z".to_string(),
            finished_at: Some("2026-11-27T10:33:41Z".to_string()),
            host: RunHost {
                user: None,
                hostname: Some("host".to_string()),
                pid: Some(42),
            },
            outputs: vec!["outputs.parquet".to_string()],
            ..Default::default()
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["format"], "pywr-run/v1");
        assert_eq!(json["run_id"], "20261127T103105Z-7f3a-try-2");
        assert_eq!(json["status"], "completed");
        assert!(json.get("metadata").is_none(), "{json}");
        assert_eq!(serde_json::from_value::<RunRecord>(json).unwrap(), record);
    }
}
