//! Discovery of the workspace files to mirror.

use crate::metadata::path_to_slash;
use rmx::ignore::WalkBuilder;
use rmx::ignore::overrides::OverrideBuilder;
use rmx::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};

/// Files larger than this are listed but not rendered.
const MAX_RENDERED_SIZE: u64 = 1024 * 1024;

pub struct SourceFile {
    /// Workspace-relative path with `/` separators.
    pub path: String,
    pub size: u64,
    /// The contents, if the file is UTF-8 text small enough to render.
    pub text: Option<String>,
}

impl SourceFile {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    pub fn dir(&self) -> &str {
        self.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
    }
}

/// Walk the workspace, honoring `.gitignore` and skipping hidden files, `excludes`,
/// and files matching any of `exclude_globs`.
///
/// The globs have `.gitignore` syntax, relative to `root`.
/// Returns files sorted by path.
pub fn walk(
    root: &Path,
    excludes: &[PathBuf],
    exclude_globs: &[String],
) -> AnyResult<Vec<SourceFile>> {
    let excludes: Vec<PathBuf> = excludes
        .iter()
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    // In an override, a glob selects files and `!` excludes them.
    let mut overrides = OverrideBuilder::new(root);
    for glob in exclude_globs {
        overrides
            .add(&format!("!{glob}"))
            .with_context(|| format!("invalid exclude pattern `{glob}`"))?;
    }
    let walker = WalkBuilder::new(root)
        .overrides(overrides.build()?)
        .filter_entry(move |entry| {
            let Ok(path) = entry.path().canonicalize() else {
                return true;
            };
            !excludes.iter().any(|e| path.starts_with(e))
        })
        .build();

    let mut files = Vec::new();
    for entry in walker {
        let entry = entry?;
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let rel = entry.path().strip_prefix(root)?;
        let size = entry.metadata()?.len();
        let text = if size <= MAX_RENDERED_SIZE {
            let bytes = fs::read(entry.path())
                .with_context(|| format!("failed to read {}", entry.path().display()))?;
            String::from_utf8(bytes).ok().filter(|t| !t.contains('\0'))
        } else {
            None
        };
        files.push(SourceFile {
            path: path_to_slash(rel),
            size,
            text,
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclude_globs_leave_files_out() {
        let dir = rmx::tempfile::tempdir().unwrap();
        let root = dir.path();
        for path in [
            "src/lib.rs",
            "tests/a.expected",
            "tests/a.dl",
            "data/big/x.rs",
            "README.md",
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x\n").unwrap();
        }

        let paths = |globs: &[&str]| -> Vec<String> {
            let globs: Vec<String> = globs.iter().map(|g| g.to_string()).collect();
            walk(root, &[], &globs)
                .unwrap()
                .into_iter()
                .map(|f| f.path)
                .collect()
        };

        assert_eq!(
            paths(&[]),
            [
                "README.md",
                "data/big/x.rs",
                "src/lib.rs",
                "tests/a.dl",
                "tests/a.expected"
            ]
        );
        assert_eq!(
            paths(&["*.expected", "data/"]),
            ["README.md", "src/lib.rs", "tests/a.dl"]
        );
    }
}
