//! Architecture analysis: the abstractions that carry a workspace's design.
//!
//! Builds a graph of the workspace's types, traits and free functions,
//! with methods, fields and variants folded into the item that owns them,
//! and relations between them from rustdoc JSON (implements, owns, bounds,
//! signatures) and from rust-analyzer's SCIP output (uses in bodies).
//! Then ranks the nodes, so the few that matter can be shown
//! and the rest hidden. See `botdocs/arch-viewer.md`.

mod diff;
mod exec;
mod facts;
mod lanes;
mod markdown;
mod own;
mod rank;
mod report;
mod since;
mod spine;
mod system;
mod view;

use crate::index::{self, Index};
use crate::metadata::Metadata;
use rmx::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub use diff::diff;
pub use exec::{Channel, ChannelKind, Context, ContextKind, Exec, Lifecycle, LifecycleMethod};
pub use markdown::markdown;
pub use report::report;
pub use since::analyze_since;
pub use spine::{Note, Spine, Step, StepKind};
pub use view::Budget;

/// Options for analyzing a workspace.
#[derive(Debug, Clone)]
pub struct Config {
    /// Any directory inside the workspace.
    pub workspace: PathBuf,
    /// An existing SCIP index to use instead of running rust-analyzer.
    pub scip: Option<PathBuf>,
}

/// Corrections to the inference, from `rmx-arch.toml` at the workspace root.
///
/// ```toml
/// [hide]
/// # Items left out, with everything inside them and any contexts they start.
/// paths = ["synth4_cli::dsp_report::tests", "synth4_sandbox::device::spawn_threaded"]
/// crates = ["synth4-integration-tests"]
///
/// [contexts]
/// # Names for contexts, by the path of the function they enter or of the one that starts them.
/// "synth4_backend::driver::DriverCallback::process" = "audio thread"
/// caller = "control thread"
///
/// [spines]
/// # Functions to draw call spines from, besides the binaries' `main`s and each context's entries.
/// entries = ["synth4_engine::RtParallelEngine::process"]
/// ```
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Overrides {
    pub hide: Hide,
    pub contexts: BTreeMap<String, String>,
    pub spines: Spines,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Spines {
    /// Paths of functions to draw call spines from, besides the binaries' `main`s and the contexts.
    pub entries: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hide {
    /// Item paths, each hiding the item and everything whose path it begins.
    pub paths: Vec<String>,
    /// Package names.
    pub crates: Vec<String>,
}

impl Overrides {
    pub const FILE: &str = "rmx-arch.toml";

    /// Read the overrides in a workspace root, if it has any.
    pub fn load(workspace_root: &Path) -> AnyResult<Option<Overrides>> {
        let path = workspace_root.join(Overrides::FILE);
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let overrides = rmx::toml::from_str(&text)
            .with_context(|| format!("failed to parse {}", path.display()))?;
        Ok(Some(overrides))
    }

    /// Read the overrides in a workspace root, saying so, or none.
    pub(crate) fn load_or_default(workspace_root: &Path) -> AnyResult<Overrides> {
        let overrides = Overrides::load(workspace_root)?;
        if overrides.is_some() {
            eprintln!(
                "Applying {}.",
                workspace_root.join(Overrides::FILE).display()
            );
        }
        Ok(overrides.unwrap_or_default())
    }

    /// The hidden path prefix covering an item path, if any.
    fn hiding(&self, path: &str) -> Option<&str> {
        let path = without_generics(path);
        self.hide.paths.iter().map(String::as_str).find(|p| {
            path == *p
                || path
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with("::"))
        })
    }

    /// The name given to a function's context, by its path.
    fn context_name(&self, path: &str) -> Option<&str> {
        self.contexts
            .get(without_generics(path).as_str())
            .map(String::as_str)
    }
}

/// A path without generic arguments, as written in overrides: `a::Lfo::new` for `a::Lfo<T, Math>::new`.
fn without_generics(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut depth = 0;
    for c in path.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// The architecture graph of a workspace.
#[derive(Debug, Serialize, Deserialize)]
pub struct Arch {
    #[serde(skip)]
    pub target_directory: PathBuf,
    pub crates: Vec<CrateInfo>,
    /// Uses of one workspace crate's items by code in another.
    pub crate_deps: Vec<CrateDep>,
    /// Sorted by score, highest first.
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub exec: Exec,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CrateInfo {
    pub name: String,
    /// The first sentence of the crate's root docs.
    pub summary: Option<String>,
    /// Whether it has a library target. Other crates can refer to nothing in a crate without one.
    #[serde(default = "has_lib_by_default")]
    pub lib: bool,
}

/// Graphs written before crates recorded their targets treated every crate as a library.
fn has_lib_by_default() -> bool {
    true
}

impl Arch {
    /// The crates with library targets, whose items other crates can use.
    pub(super) fn lib_crates(&self) -> HashSet<&str> {
        self.crates
            .iter()
            .filter(|c| c.lib)
            .map(|c| c.name.as_str())
            .collect()
    }
}

/// Code in crate `from` refers to `items` of crate `to`.
#[derive(Debug, Serialize, Deserialize)]
pub struct CrateDep {
    pub from: String,
    pub to: String,
    /// Best ranked first.
    pub items: Vec<NodeId>,
}

pub type NodeId = u32;

/// A type, trait, or free function defined in the workspace.
#[derive(Debug, Serialize, Deserialize)]
pub struct Node {
    pub path: String,
    pub name: String,
    pub kind: NodeKind,
    #[serde(rename = "crate")]
    pub krate: String,
    pub file: String,
    /// Zero-based.
    pub line: u32,
    pub public: bool,
    /// The first sentence of the item's docs.
    pub summary: Option<String>,
    /// References from code that is not inside any documented item:
    /// imports, tests, and examples.
    pub loose_refs: u32,
    /// Whether the type implements `Copy`, or the trait requires it.
    pub copy: bool,
    /// Fields of a struct or union, or of all an enum's variants.
    pub fields: u32,
    pub role: Role,
    pub score: f64,
    pub metrics: rank::Metrics,
    /// The execution contexts that run the node's code, as indexes into `Exec::contexts`.
    pub contexts: Vec<u32>,
    /// The context the node belongs to, if one stands out.
    pub context: Option<u32>,
    /// The fields of a struct, union, or enum, in declaration order.
    pub holds: Vec<Field>,
}

/// A field of a type, and the workspace items its type mentions.
#[derive(Debug, Serialize, Deserialize)]
pub struct Field {
    /// The field's name, or for an enum, `Variant.field`. Tuple fields are numbered.
    pub name: String,
    /// The type, compactly, like `Vec<Box<dyn AudioDevice>>`.
    pub ty: String,
    pub targets: Vec<NodeId>,
    /// Whether it holds them behind `Arc`, `Rc`, or a lock.
    pub shared: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Trait,
    Struct,
    Enum,
    Union,
    TypeAlias,
    Function,
}

/// What part a node plays in the design.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// A trait other types plug into.
    Trait,
    /// A type with behavior: it implements a workspace trait,
    /// or holds a trait object, a bounded generic, or another component.
    Component,
    /// A structure holding only data.
    Data,
    /// A small value: `Copy`, a fieldless enum, or a newtype.
    Value,
    Function,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Trait => "trait",
            Role::Component => "component",
            Role::Data => "data",
            Role::Value => "value",
            Role::Function => "function",
        }
    }
}

/// A relation from one node to another.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edge {
    pub from: NodeId,
    pub to: NodeId,
    pub kind: EdgeKind,
    /// For `uses`, the number of references. Otherwise 1.
    pub count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    /// A type implements a trait.
    Implements,
    /// A trait is lifted to another, as in `impl<P: A> B for W<P>`. From `A` to `B`.
    Adapts,
    /// A type holds another in a field, directly or in a container.
    Owns,
    /// A type holds another behind `Arc`, `Rc`, or a lock.
    Shares,
    /// An item's generics are bounded by a trait, or a trait has a supertrait.
    Bound,
    /// A function's or method's signature mentions a type.
    Signature,
    /// Code inside an item refers to another.
    Uses,
}

impl Arch {
    /// Read a graph written by [`write_site`] as `arch.json`.
    pub fn load(path: &Path) -> AnyResult<Arch> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        rmx::serde_json::from_str(&text)
            .with_context(|| format!("failed to parse {}", path.display()))
    }

    /// The key abstractions: the leading traits, components, and data, within `budget`, best ranked first.
    pub fn key_nodes(&self, budget: Budget) -> Vec<NodeId> {
        let mut keys = Vec::new();
        for (role, count) in [
            (Role::Trait, budget.traits),
            (Role::Component, budget.components),
            (Role::Data, budget.data),
        ] {
            let chosen = self
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n.role == role && !n.copy)
                .take(count);
            keys.extend(chosen.map(|(id, _)| id as NodeId));
        }
        keys
    }
}

/// Index the workspace and build its architecture graph.
pub fn analyze(config: &Config) -> AnyResult<Arch> {
    let metadata = Metadata::load(&config.workspace)?;
    let root = &metadata.workspace_root;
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
    let index = Index::load(&scip_path)?;
    let overrides = Overrides::load_or_default(root)?;
    analyze_index(&metadata, &index, overrides, |_| {})
}

/// Analyze a workspace whose SCIP index is loaded, calling `also` with each crate's rustdoc JSON,
/// so that other uses of the JSON need no pass of their own.
pub(crate) fn analyze_index(
    metadata: &Metadata,
    index: &Index,
    overrides: Overrides,
    mut also: impl FnMut(&rustmax_rustdoc::rustdoc_types::Crate),
) -> AnyResult<Arch> {
    rustmax_rustdoc::check_json_toolchain()?;
    let mut builder = facts::Builder::new(metadata, index, overrides)?;
    crate::rustdoc::for_each_crate(metadata, |krate, is_lib| {
        builder.add_crate(krate, is_lib);
        also(krate);
        Ok(())
    })?;
    let mut arch = builder.finish(metadata.target_directory.clone())?;
    rank::rank(&mut arch);
    Ok(arch)
}

/// Where the architecture pages link to: source pages, API docs, and the site they are part of.
#[derive(Default)]
pub struct Links {
    /// The code browser's root, relative to the pages, like `../src/`.
    pub source: Option<String>,
    /// API docs of nodes by path, relative to the pages.
    pub docs: HashMap<String, String>,
    /// A page the architecture is part of, relative to the pages, like `../index.html`.
    pub home: Option<String>,
}

/// Write the system map, concept map, execution view, call spines, and ownership trees,
/// the architecture as markdown, and the graph as JSON, to `output`, by default `target/rmxarch`.
///
/// Nodes link to their source in a code browser site
/// if one has been built in its default place, `target/rmxbrowse`.
/// Returns the output directory.
pub fn write_site(arch: &Arch, output: Option<&Path>, budget: Budget) -> AnyResult<PathBuf> {
    let output = output
        .map(Path::to_path_buf)
        .unwrap_or_else(|| arch.target_directory.join("rmxarch"));
    let browser = arch.target_directory.join("rmxbrowse");
    let source = browser.join("_rmx").join("browse.js").exists().then(|| {
        if output == arch.target_directory.join("rmxarch") {
            "../rmxbrowse/".to_string()
        } else {
            format!("file://{}/", browser.display())
        }
    });
    write_site_linked(
        arch,
        &output,
        budget,
        &Links {
            source,
            ..default()
        },
    )?;
    Ok(output)
}

/// Write the site to `output`, as [`write_site`] does, linking where `links` says.
pub fn write_site_linked(
    arch: &Arch,
    output: &Path,
    budget: Budget,
    links: &Links,
) -> AnyResult<()> {
    std::fs::create_dir_all(output)
        .with_context(|| format!("failed to create {}", output.display()))?;
    view::write(arch, output, budget, links)?;
    lanes::write(arch, output, links)?;
    system::write(arch, output, links)?;
    own::write(arch, output, links)?;
    spine::write(arch, output, links)?;
    let md = output.join("arch.md");
    std::fs::write(&md, markdown(arch, budget))
        .with_context(|| format!("failed to write {}", md.display()))?;
    let json = output.join("arch.json");
    std::fs::write(&json, rmx::serde_json::to_string_pretty(arch)?)
        .with_context(|| format!("failed to write {}", json.display()))?;
    Ok(())
}

/// The page that best shows each node, by path, relative to the pages:
/// the concept map, else the execution view, else its ownership tree.
///
/// Nodes on none of them are left out.
pub fn node_pages(arch: &Arch, budget: Budget) -> HashMap<String, String> {
    let mut pages = HashMap::new();
    let on_map = view::shown_nodes(arch, budget);
    let in_lanes = lanes::shown_nodes(arch);
    let trees: HashSet<NodeId> = own::roots(arch).into_iter().collect();
    for (id, node) in arch.nodes.iter().enumerate() {
        let id = id as NodeId;
        let page = if on_map.contains(&id) {
            format!("index.html#node-{id}")
        } else if in_lanes.contains(&id) {
            format!("exec.html#node-{id}")
        } else if trees.contains(&id) {
            format!("own.html#{}", own::anchor(id))
        } else {
            continue;
        };
        pages.entry(node.path.clone()).or_insert(page);
    }
    pages
}

/// The first sentence of some docs, on one line.
fn first_sentence(docs: &str) -> Option<String> {
    let para = docs.split("\n\n").next()?.trim();
    if para.is_empty() || para.starts_with('#') || para.starts_with("```") {
        return None;
    }
    let para = para.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = para.find(". ").map(|i| i + 1).unwrap_or(para.len());
    Some(para[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_paths_cover_what_they_begin() {
        let overrides: Overrides = rmx::toml::from_str(
            r#"
            [hide]
            paths = ["a::tests", "a::Lfo"]
            [contexts]
            "a::Lfo::run" = "lfo thread"
            "#,
        )
        .unwrap();
        assert_eq!(overrides.hiding("a::tests::helper"), Some("a::tests"));
        assert_eq!(overrides.hiding("a::tests"), Some("a::tests"));
        assert_eq!(overrides.hiding("a::testsuite"), None);
        assert_eq!(overrides.hiding("a::Lfo<T, Math>::new"), Some("a::Lfo"));
        assert_eq!(overrides.context_name("a::Lfo<T>::run"), Some("lfo thread"));
        assert!(rmx::toml::from_str::<Overrides>("[hide]\npath = []").is_err());
    }

    #[test]
    fn first_sentences() {
        assert_eq!(
            first_sentence("Does a thing. Then more.").as_deref(),
            Some("Does a thing.")
        );
        assert_eq!(
            first_sentence("Wraps\nlines.\n\nSecond paragraph.").as_deref(),
            Some("Wraps lines.")
        );
        assert_eq!(
            first_sentence("Uses `a.b` calls").as_deref(),
            Some("Uses `a.b` calls")
        );
        assert_eq!(first_sentence("# Heading"), None);
        assert_eq!(first_sentence(""), None);
    }
}
