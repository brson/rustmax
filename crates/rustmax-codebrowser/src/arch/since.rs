//! The architecture as it was at an earlier commit, to diff against.
//!
//! The commit is checked out in a temporary git worktree in the target directory and analyzed
//! there, with the current overrides, so that what they hide and name is the same on both sides.
//! Its SCIP index is kept, named by commit, since a commit's source never changes. rustdoc runs in
//! the current target directory, so the two analyses share their compiled dependencies.

use super::{Arch, Config, Overrides, analyze_index};
use crate::index::{self, Index};
use crate::metadata::Metadata;
use rmx::prelude::*;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Analyze the workspace as it was at the git revision `rev`.
pub fn analyze_since(config: &Config, rev: &str) -> AnyResult<Arch> {
    let metadata = Metadata::load(&config.workspace)?;
    let root = &metadata.workspace_root;
    let toplevel = PathBuf::from(git(root, &["rev-parse", "--show-toplevel"])?);
    let commit = git(
        root,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?;
    // The workspace may be a subdirectory of the repository.
    let within = root
        .strip_prefix(&toplevel)
        .with_context(|| format!("{} is not inside {}", root.display(), toplevel.display()))?;

    let dir = metadata.target_directory.join("rmxarch-since");
    std::fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let worktree = Worktree::add(root, &dir.join(format!("worktree-{commit}")), &commit)?;
    let old_root = if within.as_os_str().is_empty() {
        worktree.path.clone()
    } else {
        worktree.path.join(within)
    };
    eprintln!(
        "Analyzing {rev} ({}) in {}...",
        &commit[..12.min(commit.len())],
        old_root.display()
    );

    let mut old_metadata = Metadata::load(&old_root)?;
    old_metadata.target_directory = metadata.target_directory.clone();
    let scip_path = dir.join(format!("{commit}.scip"));
    if !scip_path.exists() {
        eprintln!("Indexing {} with rust-analyzer...", old_root.display());
        // Written aside and renamed, so an interrupted run leaves no partial index under the commit's name.
        let partial = dir.join(format!("{commit}.scip.partial"));
        index::run_rust_analyzer(&old_root, &partial)?;
        std::fs::rename(&partial, &scip_path)
            .with_context(|| format!("failed to write {}", scip_path.display()))?;
    }
    let index = Index::load(&scip_path)?;
    let overrides = Overrides::load_or_default(root)?;
    analyze_index(&old_metadata, &index, overrides, |_| {})
}

/// Run git in `dir`, returning its trimmed output.
fn git(dir: &Path, args: &[&str]) -> AnyResult<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .context("failed to run git")?;
    if !output.status.success() {
        bail!(
            "`git {}` failed:\n{}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// A detached git worktree, removed when dropped.
struct Worktree {
    repo: PathBuf,
    path: PathBuf,
}

impl Worktree {
    fn add(repo: &Path, path: &Path, commit: &str) -> AnyResult<Worktree> {
        // One left by an interrupted run.
        if path.exists() {
            git(
                repo,
                &["worktree", "remove", "--force", &path.to_string_lossy()],
            )?;
        }
        git(
            repo,
            &[
                "worktree",
                "add",
                "--detach",
                &path.to_string_lossy(),
                commit,
            ],
        )?;
        Ok(Worktree {
            repo: repo.to_path_buf(),
            path: path.to_path_buf(),
        })
    }
}

impl Drop for Worktree {
    fn drop(&mut self) {
        if let Err(e) = git(
            &self.repo,
            &[
                "worktree",
                "remove",
                "--force",
                &self.path.to_string_lossy(),
            ],
        ) {
            eprintln!(
                "warning: failed to remove the worktree {}: {e}",
                self.path.display()
            );
        }
    }
}
