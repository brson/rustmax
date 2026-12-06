//! Architecture analysis: the abstractions that carry a workspace's design.
//!
//! Builds a graph of the workspace's types, traits and free functions,
//! with methods, fields and variants folded into the item that owns them,
//! and relations between them from rustdoc JSON (implements, owns, bounds,
//! signatures) and from rust-analyzer's SCIP output (uses in bodies).
//! Then ranks the nodes, so the few that matter can be shown
//! and the rest hidden. See `botdocs/arch-viewer.md`.

mod exec;
mod facts;
mod lanes;
mod markdown;
mod own;
mod rank;
mod report;
mod system;
mod view;

use crate::index::{self, Index};
use crate::metadata::Metadata;
use rmx::prelude::*;
use serde::Serialize;
use std::path::{Path, PathBuf};

pub use exec::{Channel, ChannelKind, Context, ContextKind, Exec, Lifecycle};
pub use markdown::markdown;
pub use report::report;
pub use view::Budget;

/// Options for analyzing a workspace.
#[derive(Debug, Clone)]
pub struct Config {
    /// Any directory inside the workspace.
    pub workspace: PathBuf,
    /// An existing SCIP index to use instead of running rust-analyzer.
    pub scip: Option<PathBuf>,
}

/// The architecture graph of a workspace.
#[derive(Debug, Serialize)]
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

#[derive(Debug, Serialize)]
pub struct CrateInfo {
    pub name: String,
    /// The first sentence of the crate's root docs.
    pub summary: Option<String>,
}

/// Code in crate `from` refers to `items` of crate `to`.
#[derive(Debug, Serialize)]
pub struct CrateDep {
    pub from: String,
    pub to: String,
    /// Best ranked first.
    pub items: Vec<NodeId>,
}

pub type NodeId = u32;

/// A type, trait, or free function defined in the workspace.
#[derive(Debug, Serialize)]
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
#[derive(Debug, Serialize)]
pub struct Field {
    /// The field's name, or for an enum, `Variant.field`. Tuple fields are numbered.
    pub name: String,
    /// The type, compactly, like `Vec<Box<dyn AudioDevice>>`.
    pub ty: String,
    pub targets: Vec<NodeId>,
    /// Whether it holds them behind `Arc`, `Rc`, or a lock.
    pub shared: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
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
#[derive(Debug, Clone, Serialize)]
pub struct Edge {
    pub from: NodeId,
    pub to: NodeId,
    pub kind: EdgeKind,
    /// For `uses`, the number of references. Otherwise 1.
    pub count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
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

/// Index the workspace and build its architecture graph.
pub fn analyze(config: &Config) -> AnyResult<Arch> {
    let metadata = Metadata::load(&config.workspace)?;
    let root = &metadata.workspace_root;
    let scip_path = match &config.scip {
        Some(path) => path.clone(),
        None => {
            let path = metadata.target_directory.join("rmxbrowse-scip").join("index.scip");
            eprintln!("Indexing {} with rust-analyzer...", root.display());
            index::run_rust_analyzer(root, &path)?;
            path
        }
    };
    let index = Index::load(&scip_path)?;
    rustmax_rustdoc::check_json_toolchain()?;
    let mut builder = facts::Builder::new(&metadata, &index)?;
    crate::rustdoc::for_each_crate(&metadata, |krate, is_lib| {
        builder.add_crate(krate, is_lib);
        Ok(())
    })?;
    let mut arch = builder.finish(metadata.target_directory.clone())?;
    rank::rank(&mut arch);
    Ok(arch)
}

/// Write the system map, concept map, execution view, and ownership trees,
/// the architecture as markdown, and the graph as JSON, to `output`, by default `target/rmxarch`.
///
/// Nodes link to their source in a code browser site
/// if one has been built in its default place, `target/rmxbrowse`.
/// Returns the output directory.
pub fn write_site(arch: &Arch, output: Option<&Path>, budget: Budget) -> AnyResult<PathBuf> {
    let output = output.map(Path::to_path_buf).unwrap_or_else(|| arch.target_directory.join("rmxarch"));
    let browser = arch.target_directory.join("rmxbrowse");
    let source_base = browser.join("_rmx").join("browse.js").exists().then(|| {
        if output == arch.target_directory.join("rmxarch") {
            "../rmxbrowse/".to_string()
        } else {
            format!("file://{}/", browser.display())
        }
    });
    view::write(arch, &output, budget, source_base.as_deref())?;
    lanes::write(arch, &output, source_base.as_deref())?;
    system::write(arch, &output, source_base.as_deref())?;
    own::write(arch, &output, source_base.as_deref())?;
    let md = output.join("arch.md");
    std::fs::write(&md, markdown(arch, budget)).with_context(|| format!("failed to write {}", md.display()))?;
    let json = output.join("arch.json");
    std::fs::write(&json, rmx::serde_json::to_string_pretty(arch)?)
        .with_context(|| format!("failed to write {}", json.display()))?;
    Ok(output)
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
    fn first_sentences() {
        assert_eq!(first_sentence("Does a thing. Then more.").as_deref(), Some("Does a thing."));
        assert_eq!(first_sentence("Wraps\nlines.\n\nSecond paragraph.").as_deref(), Some("Wraps lines."));
        assert_eq!(first_sentence("Uses `a.b` calls").as_deref(), Some("Uses `a.b` calls"));
        assert_eq!(first_sentence("# Heading"), None);
        assert_eq!(first_sentence(""), None);
    }
}
