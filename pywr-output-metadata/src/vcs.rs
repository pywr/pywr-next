//! The git state of a project, read by running the `git` executable.
//!
//! Running `git` rather than linking a git library keeps the dependencies small and honours
//! the user's own git configuration. Any failure, including git not being installed, gives no
//! state rather than an error: a run never fails for want of git.
use crate::run::VcsMetadata;
use std::path::Path;
use std::process::{Command, Stdio};

/// The git state of the working tree containing `dir`, or `None` if `dir` is not in a git
/// working tree with at least one commit, or git cannot be run.
///
/// The tree is dirty if it has any change, including a file git neither tracks nor ignores:
/// a new file in a network set changes the model. `describe` ends in `-dirty` whenever the
/// tree is dirty, so a label taken from it never looks like a clean tag.
pub fn describe(dir: &Path) -> Option<VcsMetadata> {
    let commit = git(dir, &["rev-parse", "--verify", "HEAD"])?;
    // If the state of the tree cannot be read, take it to be dirty.
    let dirty = git(dir, &["status", "--porcelain"]).is_none_or(|status| !status.is_empty());
    let describe = git(dir, &["describe", "--tags", "--always", "--dirty"]).map(|describe| {
        if dirty && !describe.ends_with("-dirty") {
            format!("{describe}-dirty")
        } else {
            describe
        }
    });
    let branch = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]);
    Some(VcsMetadata {
        commit,
        describe,
        dirty,
        branch,
    })
}

/// The trimmed standard output of `git -C dir args`, if it succeeds.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8(output.stdout).ok()?.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn run(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=Pywr", "-c", "user.email=pywr@example.invalid"])
            .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn describes_a_tagged_tree_and_its_changes() {
        if !git_available() {
            eprintln!("git is not installed; skipping");
            return;
        }
        let repo = tempdir().unwrap();
        let dir = repo.path();
        assert_eq!(describe(dir), None);

        run(dir, &["init", "-q", "-b", "main"]);
        assert_eq!(describe(dir), None, "a repository without commits has no state");

        fs::write(dir.join("model.json"), "{}").unwrap();
        fs::write(dir.join(".gitignore"), "runs/\n").unwrap();
        run(dir, &["add", "."]);
        run(dir, &["commit", "-q", "-m", "first"]);
        run(dir, &["tag", "v1.4.0"]);

        let clean = describe(dir).unwrap();
        assert_eq!(clean.commit.len(), 40);
        assert_eq!(clean.describe.as_deref(), Some("v1.4.0"));
        assert!(!clean.dirty);
        assert_eq!(clean.branch.as_deref(), Some("main"));

        // An ignored file does not make the tree dirty.
        fs::create_dir(dir.join("runs")).unwrap();
        fs::write(dir.join("runs/out.csv"), "").unwrap();
        assert!(!describe(dir).unwrap().dirty);

        // An untracked file does, though `git describe --dirty` alone would not say so.
        fs::write(dir.join("new-network.json"), "{}").unwrap();
        let untracked = describe(dir).unwrap();
        assert!(untracked.dirty);
        assert_eq!(untracked.describe.as_deref(), Some("v1.4.0-dirty"));
        fs::remove_file(dir.join("new-network.json")).unwrap();

        fs::write(dir.join("model.json"), "{\"changed\": true}").unwrap();
        let modified = describe(dir).unwrap();
        assert!(modified.dirty);
        assert_eq!(modified.describe.as_deref(), Some("v1.4.0-dirty"));

        run(dir, &["checkout", "-q", "--detach"]);
        assert_eq!(describe(dir).unwrap().branch, None);
    }
}
