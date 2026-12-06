//! A static, cross-referenced source browser for cargo workspaces.
//!
//! The browser mirrors the workspace as a tree of HTML pages,
//! one per text file plus a listing per directory.
//! Rust source is highlighted and every identifier is linked:
//! references go to definitions in the workspace or to external documentation,
//! and definitions open a list of their references.
//!
//! Cross-references come from rust-analyzer's SCIP output
//! and workspace structure from `cargo metadata`.
//! Per-symbol data is written to sharded files loaded on demand,
//! so pages stay small and the site works from `file://` URLs.
//! Optionally, rustdoc JSON adds trait and impl navigation,
//! which SCIP does not provide.

pub mod arch;
mod docs;
mod files;
mod graph;
mod highlight;
mod index;
mod metadata;
mod outline;
mod render;
mod rustdoc;
mod summary;
mod symbol;

use rmx::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub use docs::Docs;
pub use render::Stats;

/// Architecture pages generated alongside the browser, to link symbols to.
pub struct ArchLinks {
    /// The architecture site's root, relative to the browser root, like `../arch/`.
    pub base_url: String,
    /// The page showing each node, by symbol path, relative to the architecture root,
    /// from [`arch::node_pages`].
    pub pages: HashMap<String, String>,
}

/// Options for building a browser site.
#[derive(Debug, Clone)]
pub struct Config {
    /// Any directory inside the workspace.
    pub workspace: PathBuf,
    /// Output directory, defaulting to `target/rmxbrowse`.
    pub output: Option<PathBuf>,
    /// An existing SCIP index to use instead of running rust-analyzer.
    pub scip: Option<PathBuf>,
    /// Add trait and impl relations from rustdoc JSON, which needs the pinned nightly.
    pub rustdoc: bool,
    /// Also analyze the architecture, from the same index and rustdoc JSON.
    ///
    /// The relations come with it, since the JSON is generated anyway.
    pub arch: bool,
    /// Files to leave out, as `.gitignore`-style globs relative to the workspace root.
    pub exclude: Vec<String>,
}

/// Build the browser site, returning where it was written and what it contains.
pub fn build(config: &Config) -> AnyResult<(PathBuf, Stats)> {
    let prepared = prepare(config)?;
    let stats = prepared.render(None, None)?;
    Ok((prepared.output, stats))
}

/// A workspace indexed and walked, ready to render.
///
/// Building in two steps lets API docs generated alongside the browser
/// learn which files it has pages for before either is rendered.
pub struct Prepared {
    metadata: metadata::Metadata,
    index: index::Index,
    files: Vec<files::SourceFile>,
    output: PathBuf,
    arch: Option<arch::Arch>,
}

/// Index and walk the workspace.
pub fn prepare(config: &Config) -> AnyResult<Prepared> {
    let metadata = metadata::Metadata::load(&config.workspace)?;
    let root = &metadata.workspace_root;
    let output = config
        .output
        .clone()
        .unwrap_or_else(|| render::default_output(&metadata));

    let scip_path = match &config.scip {
        Some(path) => path.clone(),
        None => {
            let path = metadata
                .target_directory
                .join("rmxbrowse-scip")
                .join("index.scip");
            eprintln!("Indexing {} with rust-analyzer...", root.display());
            index::run_rust_analyzer(root, &path)?;
            path
        }
    };
    let mut index = index::Index::load(&scip_path)?;
    let mut arch = None;
    if config.arch {
        // One rustdoc pass for both: the relations are applied after the architecture is built from the index.
        let mut edits = Vec::new();
        let overrides = arch::Overrides::load_or_default(root)?;
        arch = Some(arch::analyze_index(
            &metadata,
            &index,
            overrides,
            |krate| edits.extend(rustdoc::relations(&index, krate)),
        )?);
        let relations = rustdoc::apply(&mut index, edits);
        eprintln!("Added {relations} trait and impl relations from rustdoc JSON.");
    } else if config.rustdoc {
        rustmax_rustdoc::check_json_toolchain()?;
        let relations = rustdoc::add_relations(&metadata, &mut index)?;
        eprintln!("Added {relations} trait and impl relations from rustdoc JSON.");
    }

    let excludes = [output.clone(), metadata.target_directory.clone()];
    let files = files::walk(root, &excludes, &config.exclude)?;
    Ok(Prepared {
        metadata,
        index,
        files,
        output,
        arch,
    })
}

impl Prepared {
    pub fn workspace_root(&self) -> &Path {
        &self.metadata.workspace_root
    }

    pub fn output(&self) -> &Path {
        &self.output
    }

    /// The workspace-relative paths, with `/` separators, of the files that get pages.
    pub fn rendered_files(&self) -> HashSet<String> {
        self.files
            .iter()
            .filter(|f| f.text.is_some())
            .map(|f| f.path.clone())
            .collect()
    }

    /// The architecture, if [`Config::arch`] asked for it.
    pub fn arch(&self) -> Option<&arch::Arch> {
        self.arch.as_ref()
    }

    /// The URLs of the API docs of workspace symbols with the paths in `paths`,
    /// relative to the browser root, by path.
    pub fn doc_urls(&self, docs: &Docs, paths: &HashSet<&str>) -> HashMap<String, String> {
        let mut urls = HashMap::new();
        for symbol in self.index.symbols.iter().filter(|s| s.def.is_some()) {
            let path = symbol.display_path();
            if paths.contains(path.as_str())
                && !urls.contains_key(&path)
                && let Some(url) = symbol.scip.as_ref().and_then(|scip| docs.url(scip))
            {
                urls.insert(path, url);
            }
        }
        urls
    }

    /// Render the site, linking symbols to `docs` and to `arch` where they have them.
    pub fn render(&self, docs: Option<&Docs>, arch: Option<&ArchLinks>) -> AnyResult<Stats> {
        eprintln!(
            "Rendering {} files to {}...",
            self.files.len(),
            self.output.display()
        );
        if self.output.exists() {
            clear_output(&self.output)?;
        }
        let site = render::Site {
            metadata: &self.metadata,
            index: &self.index,
            files: &self.files,
            output: &self.output,
            docs,
            arch,
        };
        render::render(&site)
    }
}

/// Remove a previous build, refusing to delete a directory that does not look like one.
fn clear_output(output: &Path) -> AnyResult<()> {
    if !output.join("_rmx").join("browse.js").exists() {
        bail!(
            "output directory {} exists and is not a previous browser build; remove it or choose another",
            output.display(),
        );
    }
    std::fs::remove_dir_all(output)
        .with_context(|| format!("failed to remove {}", output.display()))
}
