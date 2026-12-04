//! Custom rustdoc HTML renderer for rustmax documentation.
//!
//! This crate parses rustdoc JSON output and renders it to custom HTML,
//! providing an alternative frontend to the standard rustdoc output.

mod parse;
mod glob;
mod types;
mod render;
mod output;
mod compact;
mod syntax_classes;

pub use parse::{load_json, load_json_dir, load_json_files};
pub use types::{ModuleTree, Pages, RenderableItem};
pub use render::RenderContext;
pub use output::write_docs;
pub use compact::compact_html;
pub use syntax_classes::{prune_syntax_classes, syntax_css};

/// The `rustdoc-types` version this crate parses, for consumers of [`load_json`].
pub use rustdoc_types;

/// The nightly toolchain whose rustdoc JSON matches the `rustdoc-types` version used here.
///
/// Keep in sync with `nightly` in the justfile.
pub const JSON_TOOLCHAIN: &str = "nightly-2026-10-09";

/// Fail with installation instructions unless [`JSON_TOOLCHAIN`] is installed.
///
/// Call this before a long run, so a missing toolchain is reported up front.
pub fn check_json_toolchain() -> AnyResult<()> {
    let output = std::process::Command::new("rustup")
        .args(["run", JSON_TOOLCHAIN, "rustdoc", "--version"])
        .output()
        .context("failed to run `rustup`")?;
    if !output.status.success() {
        bail!(
            "toolchain {JSON_TOOLCHAIN} is required for rustdoc JSON; \
             install it with `rustup toolchain install {JSON_TOOLCHAIN} --profile minimal`",
        );
    }
    Ok(())
}

/// The rustdoc JSON files for the standard libraries of [`JSON_TOOLCHAIN`].
///
/// These come from the toolchain's `rust-docs-json` component.
pub fn std_json_files() -> AnyResult<Vec<PathBuf>> {
    let output = std::process::Command::new("rustup")
        .args(["run", JSON_TOOLCHAIN, "rustc", "--print", "sysroot"])
        .output()
        .context("failed to run `rustup`")?;
    if !output.status.success() {
        bail!(
            "failed to find the sysroot of {JSON_TOOLCHAIN}:\n{}",
            String::from_utf8_lossy(&output.stderr),
        );
    }
    let sysroot = PathBuf::from(String::from_utf8(output.stdout)?.trim());
    let dir = sysroot.join("share/doc/rust/json");
    if !dir.is_dir() {
        bail!(
            "standard library rustdoc JSON is missing from {JSON_TOOLCHAIN}; \
             install it with `rustup component add rust-docs-json --toolchain {JSON_TOOLCHAIN}`",
        );
    }
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "json") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// Stylesheets shared by the rustmax HTML frontends.
pub mod assets {
    /// Fonts and colors, copied from `www/` at build time.
    pub const THEMES_CSS: &str = include_str!("../assets/rustmax-themes.css");
    /// Colors for syntect's spaced CSS classes, copied from `www/` at build time.
    ///
    /// Pages written here use the short classes of [`crate::syntax_css`] instead.
    pub(crate) const SYNTAX_CSS: &str = include_str!("../assets/rustmax-syntax.css");
}

use rayon::prelude::*;
use rmx::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Configuration for documentation rendering.
#[derive(Debug, Clone)]
pub struct RenderConfig {
    /// Output directory for generated HTML.
    pub output_dir: PathBuf,
    /// Base URL for docs of crates that are not rendered and have no `html_root_url`.
    ///
    /// Links go to `<base>/<crate>/latest/`, the docs.rs layout.
    pub external_base_url: String,
    /// Crate version to display.
    pub crate_version: Option<String>,
    /// Links from item pages to their source in a code browser, if there is one.
    pub source_links: Option<SourceLinks>,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            output_dir: PathBuf::from("target/rmxdoc"),
            external_base_url: "https://docs.rs".to_string(),
            crate_version: None,
            source_links: None,
        }
    }
}

/// Links from item pages to their source, in a code browser generated alongside the docs.
///
/// The browser mirrors a workspace, with a page per file at
/// `<base_url><path>.html` and an anchor per line, `#L<n>`.
#[derive(Debug, Clone)]
pub struct SourceLinks {
    /// The workspace root.
    ///
    /// rustdoc writes spans in workspace crates relative to it, and in other crates absolute.
    pub workspace_root: PathBuf,
    /// The browser's root, relative to the docs root, like `../src/`.
    pub base_url: String,
    /// The workspace-relative paths, with `/` separators, of the files the browser has pages for.
    pub files: HashSet<String>,
}

impl SourceLinks {
    /// The URL of a span's first line, relative to the docs root,
    /// if its file has a page in the browser.
    pub fn url(&self, span: &rustdoc_types::Span) -> Option<String> {
        let path = span.filename.strip_prefix(&self.workspace_root).unwrap_or(&span.filename);
        if path.is_absolute() {
            return None;
        }
        let path = path.components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        self.files.contains(&path).then(|| format!("{}{path}.html#L{}", self.base_url, span.begin.0))
    }
}

/// Main documentation builder.
pub struct RustDoc {
    /// The parsed rustdoc JSON crate data.
    pub krate: rustdoc_types::Crate,
    /// Rendering configuration.
    pub config: RenderConfig,
}

impl RustDoc {
    /// Load documentation from a rustdoc JSON file.
    pub fn from_json(path: &Path) -> AnyResult<Self> {
        let krate = parse::load_json(path)?;
        Ok(Self {
            krate,
            config: RenderConfig::default(),
        })
    }

    /// Load documentation from JSON bytes.
    pub fn from_bytes(json: &[u8]) -> AnyResult<Self> {
        let krate = parse::load_bytes(json)?;
        Ok(Self {
            krate,
            config: RenderConfig::default(),
        })
    }

    /// Set the output directory.
    pub fn output_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config.output_dir = dir.into();
        self
    }

    /// Set the external documentation base URL.
    pub fn external_base_url(mut self, url: impl Into<String>) -> Self {
        self.config.external_base_url = url.into();
        self
    }

    /// Set the crate version to display.
    pub fn crate_version(mut self, version: impl Into<String>) -> Self {
        self.config.crate_version = Some(version.into());
        self
    }

    /// Render the documentation to HTML.
    pub fn render(&self) -> AnyResult<()> {
        // Build a local index for intra-doc link resolution.
        let global_index = self.build_local_index()?;
        let ctx = render::RenderContext::new_with_index(&self.krate, &self.config, &global_index)?;
        output::write_docs(&ctx)
    }

    /// Build a local item index from this crate's pages.
    fn build_local_index(&self) -> AnyResult<GlobalItemIndex> {
        let mut index = GlobalItemIndex::default();
        let tree = types::build_module_tree(&self.krate)?;
        let pages = types::build_pages(&self.krate, &tree);
        index_pages(&mut index, &tree.name, &self.krate, &pages);
        Ok(index)
    }
}

/// Documentation builder for multiple crates.
///
/// Use this when you want to render documentation for a crate and all its dependencies,
/// with cross-crate links working correctly.
pub struct RustDocSet {
    /// Map from crate name to parsed crate data.
    pub crates: BTreeMap<String, rustdoc_types::Crate>,
    /// Rendering configuration.
    pub config: RenderConfig,
}

impl RustDocSet {
    /// Load documentation from a directory containing rustdoc JSON files.
    ///
    /// The directory should contain `*.json` files generated by
    /// `RUSTDOCFLAGS="-Z unstable-options --output-format json" cargo +nightly doc`.
    pub fn from_json_dir(path: &Path) -> AnyResult<Self> {
        let crates = parse::load_json_dir(path)?;
        Ok(Self {
            crates,
            config: RenderConfig::default(),
        })
    }

    /// Load documentation from the given rustdoc JSON files.
    pub fn from_json_files(paths: &[PathBuf]) -> AnyResult<Self> {
        let crates = parse::load_json_files(paths)?;
        Ok(Self {
            crates,
            config: RenderConfig::default(),
        })
    }

    /// Set the output directory.
    pub fn output_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.config.output_dir = dir.into();
        self
    }

    /// Set the external documentation base URL.
    pub fn external_base_url(mut self, url: impl Into<String>) -> Self {
        self.config.external_base_url = url.into();
        self
    }

    /// Link item pages to their source in a code browser.
    pub fn source_links(mut self, links: SourceLinks) -> Self {
        self.config.source_links = Some(links);
        self
    }

    /// Render all crates to HTML.
    pub fn render(&self) -> AnyResult<()> {
        self.render_with_index(&self.build_global_index()?)
    }

    /// Render all crates to HTML, with an index from [`Self::build_global_index`].
    ///
    /// The index locates every item's page,
    /// so a code browser generated alongside the docs can link to them too.
    pub fn render_with_index(&self, global_index: &GlobalItemIndex) -> AnyResult<()> {
        // Render each crate in parallel.
        self.crates.par_iter().try_for_each(|(crate_name, krate)| {
            eprintln!("Rendering {}...", crate_name);
            let ctx = render::RenderContext::new_full(
                krate,
                &self.config,
                global_index,
                &self.crates,
            )?;
            output::write_docs(&ctx)
        })
    }

    /// Build a global index mapping item paths to their crate and URL.
    ///
    /// Items are entered under their definition paths, which may go through private modules,
    /// and every path they are presented at, all leading to their one page.
    pub fn build_global_index(&self) -> AnyResult<GlobalItemIndex> {
        let pages = self.crates.par_iter()
            .map(|(crate_name, krate)| {
                let tree = types::build_module_tree(krate)?;
                Ok((crate_name, types::build_pages(krate, &tree)))
            })
            .collect::<AnyResult<BTreeMap<_, _>>>()?;

        let mut index = GlobalItemIndex::default();
        for (crate_name, krate) in &self.crates {
            index_pages(&mut index, crate_name, krate, &pages[crate_name]);
        }

        // Paths that lead to other crates' items are entered after every crate's pages,
        // so they can lead to the page the item has in its own crate.
        let mut entries = Vec::new();
        for (crate_name, krate) in &self.crates {
            // Re-exports of other crates' items.
            self.index_reexports(krate, crate_name, &index, &mut entries);

            // Items from doc links.
            // This catches items re-exported via glob imports (like thiserror::Error).
            self.index_doc_links(krate, crate_name, &pages[crate_name], &index, &mut entries);
        }
        for (path, location) in entries {
            index.items.entry(path).or_insert(location);
        }

        Ok(index)
    }

    /// Index items referenced in doc links.
    ///
    /// When docs contain links like `crate::thiserror::Error`, rustdoc resolves them
    /// and stores the mapping in the item's `links` field. We use this to index
    /// items that are re-exported via glob imports.
    fn index_doc_links(
        &self,
        krate: &rustdoc_types::Crate,
        crate_name: &str,
        pages: &Pages,
        index: &GlobalItemIndex,
        entries: &mut Vec<(String, ItemLocation)>,
    ) {
        for (_id, item) in &krate.index {
            for (link_text, target_id) in &item.links {
                // Only process crate:: links.
                let Some(relative_path) = link_text.strip_prefix("crate::") else {
                    continue;
                };

                // Look up the target in paths.
                let Some(path_info) = krate.paths.get(target_id) else {
                    continue;
                };

                // Build the full path as it would appear in this crate.
                let full_path = format!("{}::{}", crate_name, relative_path);

                // External items link to their page in their own crate,
                // so rustmax::anyhow::Error links to anyhow/Error.
                // Local items link to their page.
                let location = if path_info.crate_id != 0 {
                    let Some(location) = index.items.get(&path_info.path.join("::")) else {
                        continue;
                    };
                    location.clone()
                } else {
                    let Some((path, kind)) = pages.canonical.get(target_id) else {
                        continue;
                    };
                    ItemLocation { crate_name: crate_name.to_string(), path: path.clone(), kind: *kind }
                };

                entries.push((full_path, location));
            }
        }
    }

    /// Index re-exports of other crates' items.
    fn index_reexports(
        &self,
        krate: &rustdoc_types::Crate,
        crate_name: &str,
        index: &GlobalItemIndex,
        entries: &mut Vec<(String, ItemLocation)>,
    ) {
        use rustdoc_types::ItemEnum;

        // Build a map from item ID to its parent module path.
        let mut item_to_parent_path: HashMap<&rustdoc_types::Id, Vec<String>> = HashMap::new();

        // Start from the root module.
        if krate.index.contains_key(&krate.root) {
            let root_path = vec![crate_name.to_string()];
            self.collect_module_paths(krate, &krate.root, &root_path, &mut item_to_parent_path);
        }

        // Now walk all items and find Use items.
        for (id, item) in &krate.index {
            if let ItemEnum::Use(use_item) = &item.inner {
                // Skip glob imports, primitive re-exports, and `as _`, which binds no name.
                if use_item.is_glob || use_item.id.is_none() || use_item.name == "_" {
                    continue;
                }

                // Skip non-public items.
                if item.visibility != rustdoc_types::Visibility::Public {
                    continue;
                }

                let target_id = use_item.id.as_ref().unwrap();

                // Local items are indexed at their pages by `index_pages`.
                let Some(path_info) = krate.paths.get(target_id)
                    .filter(|summary| summary.crate_id != 0)
                else {
                    continue;
                };
                // The target's page in its own crate,
                // which is not rendered if it is not loaded.
                let Some(location) = index.items.get(&path_info.path.join("::")) else {
                    continue;
                };

                if let Some(parent_path) = item_to_parent_path.get(id) {
                    let mut reexport_path = parent_path.clone();
                    reexport_path.push(use_item.name.clone());
                    entries.push((reexport_path.join("::"), location.clone()));
                }
            }
        }
    }

    /// Recursively collect module paths for all items.
    fn collect_module_paths<'a>(
        &self,
        krate: &'a rustdoc_types::Crate,
        module_id: &'a rustdoc_types::Id,
        module_path: &[String],
        item_to_parent_path: &mut HashMap<&'a rustdoc_types::Id, Vec<String>>,
    ) {
        use rustdoc_types::ItemEnum;

        let Some(module_item) = krate.index.get(module_id) else {
            return;
        };

        let ItemEnum::Module(module) = &module_item.inner else {
            return;
        };

        // Record the parent path for all items in this module.
        for child_id in &module.items {
            item_to_parent_path.insert(child_id, module_path.to_vec());

            // Recurse into submodules.
            if let Some(child_item) = krate.index.get(child_id) {
                if let ItemEnum::Module(_) = &child_item.inner {
                    if let Some(name) = &child_item.name {
                        let mut child_path = module_path.to_vec();
                        child_path.push(name.clone());
                        self.collect_module_paths(krate, child_id, &child_path, item_to_parent_path);
                    }
                }
            }
        }
    }
}

/// Index a crate's items at their pages.
///
/// Each item is entered under its definition path and every path it is presented at,
/// all leading to its page, so a link by any of them finds it.
/// Variants are entered under their enum's paths, leading to the enum's page.
fn index_pages(
    index: &mut GlobalItemIndex,
    crate_name: &str,
    krate: &rustdoc_types::Crate,
    pages: &Pages,
) {
    let location = |(path, kind): &(Vec<String>, rustdoc_types::ItemKind)| ItemLocation {
        crate_name: crate_name.to_string(),
        path: path.clone(),
        kind: *kind,
    };

    // Entered in order, so where items share a path the same one wins every run.
    let mut canonical: Vec<_> = pages.canonical.iter().collect();
    canonical.sort_by(|(a_id, (a_path, _)), (b_id, (b_path, _))| (a_path, a_id).cmp(&(b_path, b_id)));

    let impl_index = types::build_impl_index(krate);
    let mut by_definition = HashMap::new();
    for (id, page) in canonical {
        let anchors = render::item::page_anchors(krate, &impl_index, id);
        if !anchors.is_empty() {
            let url = render::markdown::build_url(&location(page), 0);
            index.anchors.entry(url).or_default().extend(anchors);
        }
        insert_location(index, page.0.join("::"), location(page));
        if let Some(summary) = krate.paths.get(id) {
            insert_location(index, summary.path.join("::"), location(page));
            by_definition.insert(summary.path.as_slice(), page);
        }
    }
    for (path, id) in &pages.aliases {
        index.items.entry(path.join("::")).or_insert_with(|| location(&pages.canonical[id]));
    }

    for summary in krate.paths.values() {
        if summary.crate_id != 0 || summary.kind != rustdoc_types::ItemKind::Variant {
            continue;
        }
        let Some((name, enum_path)) = summary.path.split_last() else {
            continue;
        };
        let Some((enum_page, _)) = by_definition.get(enum_path) else {
            continue;
        };
        let mut path = enum_page.clone();
        path.push(name.clone());
        let variant = ItemLocation {
            crate_name: crate_name.to_string(),
            path: path.clone(),
            kind: rustdoc_types::ItemKind::Variant,
        };
        index.items.insert(summary.path.join("::"), variant.clone());
        index.items.entry(path.join("::")).or_insert(variant);
    }
}

/// Enter a page's location, unless the path already leads to an item it should not displace.
///
/// The index is keyed by path alone, but a path can name items in different namespaces:
/// `core::clone::Clone` is a trait and a derive macro.
/// Links are far more often to the trait, so macros give way to other items,
/// and otherwise the first item entered keeps the path.
fn insert_location(index: &mut GlobalItemIndex, path: String, location: ItemLocation) {
    use rustdoc_types::ItemKind;
    let is_macro = |kind| matches!(kind, ItemKind::Macro | ItemKind::ProcDerive | ItemKind::ProcAttribute);
    index.items.entry(path)
        .and_modify(|existing| {
            if is_macro(existing.kind) && !is_macro(location.kind) {
                *existing = location.clone();
            }
        })
        .or_insert(location);
}

/// Global index of items across all crates.
#[derive(Debug, Default)]
pub struct GlobalItemIndex {
    /// Map from full path (like "serde::Serialize") to item location.
    pub items: BTreeMap<String, ItemLocation>,
    /// Full paths grouped by their last segment, built on first use.
    by_last_segment: std::sync::OnceLock<BTreeMap<String, Vec<String>>>,
    /// The member anchors, like `method.new`, on each type and trait page, by page URL.
    anchors: HashMap<String, HashSet<String>>,
}

impl GlobalItemIndex {
    /// The URL, relative to the docs root, and kind of the page for the item at `path`,
    /// like `serde_core::de::Deserialize`.
    ///
    /// A variant's URL is its enum's page, with the variant's anchor.
    pub fn page_url(&self, path: &str) -> Option<(String, rustdoc_types::ItemKind)> {
        let location = self.items.get(path)?;
        Some((render::markdown::build_url(location, 0), location.kind))
    }

    /// Whether the page at `page_url`, from [`Self::page_url`],
    /// documents a member with the anchor `anchor`, like `method.new`.
    ///
    /// Private members, for instance, are not documented.
    pub fn has_anchor(&self, page_url: &str, anchor: &str) -> bool {
        self.anchors.get(page_url).is_some_and(|anchors| anchors.contains(anchor))
    }

    /// The full paths of every item whose last segment is `name`, in order.
    ///
    /// Resolving a bare name like `Duration` otherwise means scanning the
    /// whole index, which for a documentation set spanning hundreds of crates
    /// is the single most expensive thing the renderer does.
    pub fn paths_named(&self, name: &str) -> &[String] {
        let by_name = self.by_last_segment.get_or_init(|| {
            let mut by_name: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for full_path in self.items.keys() {
                let last = full_path.rsplit("::").next().unwrap_or(full_path);
                by_name.entry(last.to_string()).or_default().push(full_path.clone());
            }
            by_name
        });
        by_name.get(name).map(Vec::as_slice).unwrap_or_default()
    }
}

/// Location of an item in the documentation.
#[derive(Debug, Clone)]
pub struct ItemLocation {
    /// The crate this item belongs to.
    pub crate_name: String,
    /// Path components (e.g., ["serde", "Serialize"]).
    pub path: Vec<String>,
    /// The kind of item.
    pub kind: rustdoc_types::ItemKind,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_links_resolve_workspace_files_with_pages() {
        let links = SourceLinks {
            workspace_root: PathBuf::from("/ws"),
            base_url: "../src/".to_string(),
            files: ["crates/a/src/lib.rs".to_string()].into_iter().collect(),
        };
        let span = |filename: &str| rustdoc_types::Span {
            filename: PathBuf::from(filename),
            begin: (12, 1),
            end: (20, 2),
        };
        // Workspace crates' spans are relative, but absolute ones in the workspace work too.
        assert_eq!(links.url(&span("crates/a/src/lib.rs")).as_deref(), Some("../src/crates/a/src/lib.rs.html#L12"));
        assert_eq!(links.url(&span("/ws/crates/a/src/lib.rs")).as_deref(), Some("../src/crates/a/src/lib.rs.html#L12"));
        // Files outside the workspace, or without a page, have no link.
        assert_eq!(links.url(&span("/registry/serde/src/lib.rs")), None);
        assert_eq!(links.url(&span("crates/a/src/other.rs")), None);
    }
}
