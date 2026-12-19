//! Documentation rendering.

pub mod module;
pub mod item;
pub mod signature;
pub mod markdown;
pub mod highlight;
pub mod sidebar;

use rmx::prelude::*;
use rmx::tera::Tera;
use rustdoc_types::{Crate, Id, ItemEnum, ItemKind};
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;

use crate::{RenderConfig, ModuleTree, GlobalItemIndex};
use crate::types::{build_module_tree, build_impl_index, build_pages, get_type_id, ImplIndex, Pages};

/// Context for rendering documentation.
pub struct RenderContext<'a> {
    /// The rustdoc crate data.
    pub krate: &'a Crate,
    /// Rendering configuration.
    pub config: &'a RenderConfig,
    /// Template engine.
    pub tera: Tera,
    /// The module tree.
    pub module_tree: ModuleTree<'a>,
    /// Syntax highlighter.
    pub highlighter: highlight::Highlighter,
    /// Index of impl blocks.
    pub impl_index: ImplIndex<'a>,
    /// Global item index for cross-crate linking (optional).
    pub global_index: Option<&'a GlobalItemIndex>,
    /// All crates for resolving glob re-exports (optional, for multi-crate mode).
    pub all_crates: Option<&'a BTreeMap<String, Crate>>,
    /// Where each item in this crate has its page.
    pub pages: Pages,
    /// Map from an associated item's ID to the ID its page lives on: the
    /// implementing type for an impl member, or the trait itself.
    assoc_item_parents: HashMap<Id, Id>,
    /// The types and traits in `krate.paths` that can have members, by crate ID and path.
    member_parents: HashMap<(u32, &'a [String]), (Id, ItemKind)>,
    /// The crate's sidebar tree script, as a URL path from the output directory.
    pub sidebar_tree: String,
}

impl<'a> RenderContext<'a> {
    /// Create a new render context.
    pub fn new(krate: &'a Crate, config: &'a RenderConfig) -> AnyResult<Self> {
        Self::new_full(krate, config, None, None)
    }

    /// Create a new render context with a global item index for cross-crate linking.
    pub fn new_with_index(
        krate: &'a Crate,
        config: &'a RenderConfig,
        global_index: impl Into<Option<&'a GlobalItemIndex>>,
    ) -> AnyResult<Self> {
        Self::new_full(krate, config, global_index, None)
    }

    /// Create a new render context with full options.
    pub fn new_full(
        krate: &'a Crate,
        config: &'a RenderConfig,
        global_index: impl Into<Option<&'a GlobalItemIndex>>,
        all_crates: impl Into<Option<&'a BTreeMap<String, Crate>>>,
    ) -> AnyResult<Self> {
        let tera = load_templates()?;
        let module_tree = build_module_tree(krate)?;
        let highlighter = highlight::Highlighter::new();
        let impl_index = build_impl_index(krate);
        let pages = build_pages(krate, &module_tree);
        let assoc_item_parents = build_assoc_item_parents(krate);
        let member_parents = build_member_parents(krate);
        let sidebar_tree = sidebar::tree_script_path(&module_tree).display().to_string();

        Ok(Self {
            krate,
            config,
            tera,
            module_tree,
            highlighter,
            impl_index,
            global_index: global_index.into(),
            all_crates: all_crates.into(),
            pages,
            assoc_item_parents,
            member_parents,
            sidebar_tree,
        })
    }


    /// Get the crate name.
    pub fn crate_name(&self) -> &str {
        self.module_tree.name.as_str()
    }

    /// Resolve an item ID to a relative URL from a given depth.
    ///
    /// Returns the URL path to the item's documentation page, relative to the current page.
    /// The `current_depth` is how many path segments deep the current page is.
    /// For local items, prefers re-export locations over internal definition paths.
    pub fn resolve_item_url(&self, id: &Id, current_depth: usize) -> Option<String> {
        // Delegate to resolve_reexport_url which handles re-exports, variants, and methods.
        self.resolve_reexport_url(id, current_depth)
    }

    /// Resolve a cross-crate item path to a URL.
    ///
    /// Items in crates we are rendering get relative links through the global index.
    /// Anything else links to the crate's published docs, see [`Self::external_item_url`].
    fn resolve_cross_crate_url(
        &self,
        path: &[String],
        kind: ItemKind,
        crate_id: u32,
        current_depth: usize,
    ) -> Option<String> {
        let path_str = path.join("::");
        if let Some(location) = self.global_index.and_then(|index| index.items.get(&path_str)) {
            return self.build_item_url(&location.path, location.kind, current_depth);
        }
        self.external_item_url(path, kind, crate_id)
    }

    /// Build an absolute URL to an item in another crate's published docs.
    ///
    /// The base is the crate's `html_root_url`, which cargo sets to the
    /// dependency's versioned docs.rs page and rustdoc sets for the standard library.
    /// Without one it is [`RenderConfig::external_base_url`] with the latest version.
    /// The path is the item's definition path, which may go through private modules;
    /// rustdoc writes redirect pages at those paths.
    fn external_item_url(&self, path: &[String], kind: ItemKind, crate_id: u32) -> Option<String> {
        let external = self.krate.external_crates.get(&crate_id)?;
        let mut url = match &external.html_root_url {
            Some(root) => root.clone(),
            None => format!(
                "{}/{}/latest/",
                self.config.external_base_url.trim_end_matches('/'),
                external.name,
            ),
        };
        if !url.ends_with('/') {
            url.push('/');
        }
        url.push_str(&item_url_path(path, kind)?);
        Some(url)
    }

    /// Build a URL to an item in a crate being rendered, given its canonical path.
    ///
    /// The global index maps a canonical path that goes through private modules
    /// to where the item is presented.
    pub fn canonical_item_url(&self, path: &[String], kind: ItemKind, current_depth: usize) -> Option<String> {
        match self.global_index.and_then(|index| index.items.get(&path.join("::"))) {
            Some(location) => self.build_item_url(&location.path, location.kind, current_depth),
            None => self.build_item_url(path, kind, current_depth),
        }
    }

    /// Build a URL for an item given its path and kind.
    pub fn build_item_url(&self, path: &[String], kind: ItemKind, current_depth: usize) -> Option<String> {
        let item_path = item_url_path(path, kind)?;
        Some(format!("{}{item_path}", "../".repeat(current_depth)))
    }

    /// Pre-resolve an item's `links` field into a URL map.
    ///
    /// Takes the item's `links` field (mapping link text to item IDs) and resolves
    /// each ID to an actual HTML URL. The keys are normalized to strip backtick
    /// wrappers, which the markdown renderer strips from link labels too.
    pub fn resolve_item_links<S: BuildHasher>(
        &self,
        links: &std::collections::HashMap<String, Id, S>,
        current_depth: usize,
    ) -> HashMap<String, String> {
        let mut resolved = HashMap::new();
        for (text, id) in links {
            // The links field keys may have backtick wrappers (`` `Builder` ``).
            let clean_key = text.trim_matches('`').to_string();
            if let Some(url) = self.resolve_reexport_url(id, current_depth) {
                resolved.insert(clean_key, url);
            } else if let Some(url) = self.resolve_method_from_link_text(&clean_key, current_depth) {
                // Fallback: parse "Type::method" from the link text when the
                // method ID isn't in our index (common for cross-crate methods).
                resolved.insert(clean_key, url);
            }
        }
        resolved
    }

    /// Resolve an item ID to a URL, preferring the re-export location.
    ///
    /// Handles items with pages, and members without: methods, fields,
    /// associated constants and types, and enum variants.
    fn resolve_reexport_url(&self, id: &Id, current_depth: usize) -> Option<String> {
        if let Some(summary) = self.krate.paths.get(id) {
            // A function is a member when its parent is a type or trait,
            // otherwise it has a page of its own.
            if is_member_kind(summary.kind)
                && let Some(url) = self.resolve_member_url(&summary.path, summary.kind, summary.crate_id, current_depth)
            {
                return Some(url);
            }

            if summary.crate_id == 0 {
                // Local items without a page, private ones, are not linked.
                return self.page_url(id, current_depth);
            } else {
                return self.resolve_cross_crate_url(
                    &summary.path,
                    summary.kind,
                    summary.crate_id,
                    current_depth,
                );
            }
        }

        // Not in paths - check if it's a method/associated item in the index.
        if let Some(item) = self.krate.index.get(id) {
            if matches!(item.inner, ItemEnum::Function(_)) {
                return self.resolve_method_url(id, item, current_depth);
            }
        }

        None
    }

    /// Resolve a member of a type or trait to its parent's page and the member's anchor.
    ///
    /// Returns `None` when the parent is not a type or trait with a page.
    fn resolve_member_url(
        &self,
        path: &[String],
        kind: ItemKind,
        crate_id: u32,
        current_depth: usize,
    ) -> Option<String> {
        let (name, parent_path) = path.split_last()?;
        let local_parent = self.member_parents.get(&(crate_id, parent_path));

        // Whether the parent's page is one rmxdoc renders, rather than an external one.
        let (parent_url, parent_kind, rendered) = if crate_id == 0 {
            let (parent_id, parent_kind) = local_parent?;
            (self.page_url(parent_id, current_depth)?, *parent_kind, true)
        } else if let Some(location) = self.global_index
            .and_then(|index| index.items.get(&parent_path.join("::")))
            .filter(|location| is_member_parent_kind(location.kind))
        {
            (self.build_item_url(&location.path, location.kind, current_depth)?, location.kind, true)
        } else {
            // A variant's parent is an enum even when rustdoc did not list it.
            let parent_kind = match (local_parent, kind) {
                (Some((_, parent_kind)), _) => *parent_kind,
                (None, ItemKind::Variant) => ItemKind::Enum,
                (None, _) => return None,
            };
            (self.external_item_url(parent_path, parent_kind, crate_id)?, parent_kind, false)
        };

        let anchor = match (kind, parent_kind) {
            (ItemKind::Variant, ItemKind::Enum) => "variant",
            (ItemKind::Variant, _) => return None,
            (ItemKind::StructField, _) => "structfield",
            (ItemKind::Function, _) => "method",
            (ItemKind::AssocConst, ItemKind::Trait) => "associatedconstant",
            (ItemKind::AssocType, ItemKind::Trait) => "associatedtype",
            // rmxdoc anchors every impl member as a method, rustdoc by its kind.
            (ItemKind::AssocConst | ItemKind::AssocType, _) if rendered => "method",
            (ItemKind::AssocConst, _) => "associatedconstant",
            (ItemKind::AssocType, _) => "associatedtype",
            _ => return None,
        };
        Some(format!("{parent_url}#{anchor}.{name}"))
    }

    /// Resolve a method/associated function to a URL with #method.name anchor.
    fn resolve_method_url(
        &self,
        method_id: &Id,
        method_item: &rustdoc_types::Item,
        current_depth: usize,
    ) -> Option<String> {
        let method_name = method_item.name.as_deref()?;
        let parent_id = self.assoc_item_parents.get(method_id)?;
        let parent_url = self.resolve_reexport_url(parent_id, current_depth)?;
        let base_url = parent_url.split('#').next().unwrap_or(&parent_url);
        Some(format!("{}#method.{}", base_url, method_name))
    }

    /// Resolve a "Type::method" pattern from link text.
    ///
    /// Fallback when the method ID isn't in our index (cross-crate methods).
    /// Parses the link text to find the parent type, resolves it, and appends
    /// a `#method.name` anchor.
    fn resolve_method_from_link_text(
        &self,
        text: &str,
        current_depth: usize,
    ) -> Option<String> {
        // Split "Type::method" or "mod::Type::method" on last "::".
        let (type_part, method_name) = text.rsplit_once("::")?;

        // Search krate.paths for the type by matching the last path segment,
        // preferring types/traits over modules.
        let type_name = signature::last_path_segment(type_part);
        let mut best: Option<(String, usize)> = None;

        for (id, summary) in &self.krate.paths {
            let is_type = matches!(
                summary.kind,
                ItemKind::Struct | ItemKind::Enum | ItemKind::Trait | ItemKind::Union
            );
            if !is_type {
                continue;
            }
            if summary.path.last().map(|s| s.as_str()) != Some(type_name) {
                continue;
            }
            if let Some(type_url) = self.resolve_reexport_url(id, current_depth) {
                let base_url = type_url.split('#').next().unwrap_or(&type_url);
                let url = format!("{}#method.{}", base_url, method_name);
                let path_len = summary.path.len();
                // Prefer shorter paths (more likely the canonical public location).
                if best.as_ref().map_or(true, |(_, len)| path_len < *len) {
                    best = Some((url, path_len));
                }
            }
        }

        best.map(|(url, _)| url)
    }

    /// The URL of an item's source in the code browser, from a page `current_depth` deep,
    /// if the docs have one and it has the item's file.
    pub fn source_url(&self, item: &rustdoc_types::Item, current_depth: usize) -> Option<String> {
        let url = self.config.source_links.as_ref()?.url(item.span.as_ref()?)?;
        Some(format!("{}{url}", "../".repeat(current_depth)))
    }

    /// The URL of a local item's page, if it has one.
    pub fn page_url(&self, id: &Id, current_depth: usize) -> Option<String> {
        let (path, kind) = self.pages.canonical.get(id)?;
        self.build_item_url(path, *kind, current_depth)
    }

    /// Render markdown to HTML.
    pub fn render_markdown(&self, md: &str) -> String {
        markdown::render_markdown(md, &self.highlighter)
    }

    /// Render markdown to HTML with intra-doc link resolution.
    pub fn render_markdown_with_links(&self, md: &str, current_depth: usize) -> String {
        let empty = HashMap::new();
        self.render_markdown_with_item_links(md, current_depth, &empty)
    }

    /// Render markdown to HTML with intra-doc link resolution and pre-resolved item links.
    pub fn render_markdown_with_item_links(
        &self,
        md: &str,
        current_depth: usize,
        pre_resolved_links: &HashMap<String, String>,
    ) -> String {
        markdown::render_markdown_with_links(
            md,
            &self.highlighter,
            self.global_index,
            self.crate_name(),
            current_depth,
            pre_resolved_links,
        )
    }

    /// Render a short documentation string (first paragraph only) as inline HTML.
    pub fn render_short_doc(&self, full_docs: &str, current_depth: usize) -> String {
        let empty = HashMap::new();
        self.render_short_doc_with_item_links(full_docs, current_depth, &empty)
    }

    /// Render the short doc of an item from another crate, as a glob brings in.
    ///
    /// Its links are resolved as in its own crate, where `crate::` means that crate.
    pub fn render_foreign_short_doc(&self, full_docs: &str, home_crate: &str, current_depth: usize) -> String {
        markdown::render_short_doc(
            full_docs,
            &self.highlighter,
            self.global_index,
            home_crate,
            current_depth,
            &HashMap::new(),
        )
    }

    /// Render a short doc string with pre-resolved item links.
    pub fn render_short_doc_with_item_links(
        &self,
        full_docs: &str,
        current_depth: usize,
        pre_resolved_links: &HashMap<String, String>,
    ) -> String {
        markdown::render_short_doc(
            full_docs,
            &self.highlighter,
            self.global_index,
            self.crate_name(),
            current_depth,
            pre_resolved_links,
        )
    }
}

/// A breadcrumb navigation entry.
#[derive(serde::Serialize)]
pub struct Breadcrumb {
    pub name: String,
    pub url: Option<String>,
}

/// Build breadcrumb entries for an item page.
///
/// For an item at path `["std", "thread", "spawn"]`, item pages live at
/// `std/thread/fn.spawn.html` (depth = path.len() - 1 = 2). Each ancestor
/// component links to its module's `index.html`.
pub fn build_breadcrumbs(path: &[String], depth: usize) -> Vec<Breadcrumb> {
    path.iter().enumerate().map(|(i, name)| {
        let url = if i == path.len() - 1 {
            None
        } else {
            // Go up `depth` levels to root, then down to the ancestor module.
            let ancestor_path = &path[..=i];
            Some(format!(
                "{}{}index.html",
                "../".repeat(depth),
                ancestor_path.iter()
                    .map(|p| format!("{}/", p))
                    .collect::<String>(),
            ))
        };
        Breadcrumb { name: name.clone(), url }
    }).collect()
}

fn load_templates() -> AnyResult<Tera> {
    let mut tera = Tera::default();

    // Register templates from embedded strings.
    tera.add_raw_template("base.html", include_str!("../templates/base.html"))?;
    tera.add_raw_template("module.html", include_str!("../templates/module.html"))?;
    tera.add_raw_template("struct.html", include_str!("../templates/struct.html"))?;
    tera.add_raw_template("union.html", include_str!("../templates/union.html"))?;
    tera.add_raw_template("enum.html", include_str!("../templates/enum.html"))?;
    tera.add_raw_template("trait.html", include_str!("../templates/trait.html"))?;
    tera.add_raw_template("function.html", include_str!("../templates/function.html"))?;
    tera.add_raw_template("type_alias.html", include_str!("../templates/type_alias.html"))?;
    tera.add_raw_template("constant.html", include_str!("../templates/constant.html"))?;
    tera.add_raw_template("macro.html", include_str!("../templates/macro.html"))?;

    Ok(tera)
}

/// Whether items of this kind can be members of a type or trait, documented on its page.
fn is_member_kind(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Function
            | ItemKind::StructField
            | ItemKind::Variant
            | ItemKind::AssocConst
            | ItemKind::AssocType
    )
}

/// Whether items of this kind document their members on their own page.
fn is_member_parent_kind(kind: ItemKind) -> bool {
    matches!(kind, ItemKind::Struct | ItemKind::Enum | ItemKind::Union | ItemKind::Trait)
}

/// Index the types and traits in `krate.paths` by crate ID and path, for finding a member's parent.
fn build_member_parents(krate: &Crate) -> HashMap<(u32, &[String]), (Id, ItemKind)> {
    krate.paths.iter()
        .filter(|(_, summary)| is_member_parent_kind(summary.kind))
        .map(|(id, summary)| ((summary.crate_id, summary.path.as_slice()), (*id, summary.kind)))
        .collect()
}

/// Map each associated item to the item whose page it is documented on.
///
/// For a method in an impl block that is the type being implemented,
/// unless it is a blanket impl; for a trait member or blanket impl member it is the trait.
fn build_assoc_item_parents(krate: &Crate) -> HashMap<Id, Id> {
    let mut parents = HashMap::new();
    for (id, item) in &krate.index {
        match &item.inner {
            ItemEnum::Impl(impl_) => {
                // Blanket impl members are documented on the trait's page, not the type's.
                let parent = if impl_.blanket_impl.is_some() {
                    impl_.trait_.as_ref().map(|trait_| &trait_.id)
                } else {
                    get_type_id(&impl_.for_)
                };
                let Some(parent) = parent else { continue };
                for member_id in &impl_.items {
                    parents.insert(*member_id, *parent);
                }
            }
            ItemEnum::Trait(trait_) => {
                for member_id in &trait_.items {
                    parents.insert(*member_id, *id);
                }
            }
            _ => {}
        }
    }
    parents
}

/// The URL of an item's page relative to the docs root, as rustdoc lays them out.
///
/// Returns `None` for kinds that have no page of their own.
fn item_url_path(path: &[String], kind: ItemKind) -> Option<String> {
    let (name, dirs) = path.split_last()?;
    let file = match kind {
        ItemKind::Module => format!("{name}/index.html"),
        ItemKind::Struct => format!("struct.{name}.html"),
        ItemKind::Union => format!("union.{name}.html"),
        ItemKind::Enum => format!("enum.{name}.html"),
        ItemKind::Trait => format!("trait.{name}.html"),
        ItemKind::Function => format!("fn.{name}.html"),
        ItemKind::TypeAlias => format!("type.{name}.html"),
        ItemKind::Constant => format!("constant.{name}.html"),
        ItemKind::Static => format!("static.{name}.html"),
        ItemKind::Macro => format!("macro.{name}.html"),
        ItemKind::ProcDerive => format!("derive.{name}.html"),
        ItemKind::ProcAttribute => format!("attr.{name}.html"),
        _ => return None,
    };
    let mut url = String::new();
    for dir in dirs {
        url.push_str(dir);
        url.push('/');
    }
    url.push_str(&file);
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdoc_types::*;
    use std::path::PathBuf;

    // Numeric IDs for test items.
    const ROOT: u32 = 0;
    const THREAD_MOD: u32 = 1;
    const JH_USE: u32 = 2;
    const SPAWN_USE: u32 = 3;
    const ENUM_USE: u32 = 4;
    const JH_DEF: u32 = 5;
    const SPAWN_DEF: u32 = 6;
    const ENUM_DEF: u32 = 7;
    const OK_VAR: u32 = 8;
    const ERR_VAR: u32 = 9;
    const TRAIT_DEF: u32 = 10;
    const TRAIT_METHOD: u32 = 11;
    const TRAIT_USE: u32 = 12;

    /// Helper to build a minimal Item.
    fn item(id: u32, name: &str, vis: Visibility, inner: ItemEnum) -> (Id, Item) {
        (Id(id), Item {
            id: Id(id),
            crate_id: 0,
            name: Some(name.to_string()),
            span: None,
            visibility: vis,
            docs: None,
            links: Default::default(),
            attrs: vec![],
            deprecation: None,
            inner,
        })
    }

    fn module(is_crate: bool, items: Vec<u32>) -> ItemEnum {
        ItemEnum::Module(Module {
            is_crate,
            items: items.into_iter().map(Id).collect(),
            is_stripped: false,
        })
    }

    fn use_item(source: &str, name: &str, target: u32) -> ItemEnum {
        ItemEnum::Use(Use {
            source: source.to_string(),
            name: name.to_string(),
            id: Some(Id(target)),
            is_glob: false,
        })
    }

    fn empty_struct() -> ItemEnum {
        ItemEnum::Struct(Struct {
            kind: StructKind::Unit,
            generics: Generics { params: vec![], where_predicates: vec![] },
            impls: vec![],
        })
    }

    fn empty_fn() -> ItemEnum {
        ItemEnum::Function(Function {
            sig: FunctionSignature {
                inputs: vec![], output: None, is_c_variadic: false,
            },
            generics: Generics { params: vec![], where_predicates: vec![] },
            header: FunctionHeader {
                is_const: false, is_unsafe: false, is_async: false, abi: Abi::Rust,
            },
            has_body: true,
        })
    }

    fn empty_enum(variant_ids: Vec<u32>) -> ItemEnum {
        ItemEnum::Enum(Enum {
            generics: Generics { params: vec![], where_predicates: vec![] },
            has_stripped_variants: false,
            variants: variant_ids.into_iter().map(Id).collect(),
            impls: vec![],
        })
    }

    fn plain_variant() -> ItemEnum {
        ItemEnum::Variant(Variant {
            kind: VariantKind::Plain,
            discriminant: None,
        })
    }

    fn empty_trait(method_ids: Vec<u32>) -> ItemEnum {
        ItemEnum::Trait(Trait {
            is_auto: false,
            is_unsafe: false,
            is_dyn_compatible: true,
            items: method_ids.into_iter().map(Id).collect(),
            generics: Generics { params: vec![], where_predicates: vec![] },
            bounds: vec![],
            implementations: vec![],
        })
    }

    fn path_entry(crate_id: u32, path: &[&str], kind: ItemKind) -> ItemSummary {
        ItemSummary {
            crate_id,
            path: path.iter().map(|s| s.to_string()).collect(),
            kind,
        }
    }

    /// Build a minimal crate with a re-export scenario:
    ///
    ///   mycrate
    ///   +-- thread (module)
    ///       +-- JoinHandle (re-export from _priv::JoinHandle)
    ///       +-- spawn (re-export from _priv::spawn)
    ///       +-- MyEnum (re-export from _priv::MyEnum)
    ///   +-- _priv (private module, not in public tree)
    ///       +-- JoinHandle (struct def)
    ///       +-- spawn (fn def)
    ///       +-- MyEnum (enum def)
    ///           +-- Ok (variant)
    ///           +-- Err (variant)
    fn test_crate() -> Crate {
        let mut krate = Crate {
            root: Id(ROOT),
            crate_version: None,
            includes_private: false,
            index: Default::default(),
            paths: Default::default(),
            external_crates: Default::default(),
            target: Target { triple: String::new(), target_features: vec![] },
            format_version: 0,
        };
        let index = &mut krate.index;
        let paths = &mut krate.paths;

        // Root module.
        let (id, i) = item(ROOT, "mycrate", Visibility::Public,
            module(true, vec![THREAD_MOD]));
        index.insert(id.clone(), i);
        paths.insert(id, path_entry(0, &["mycrate"], ItemKind::Module));

        // thread module.
        let (id, i) = item(THREAD_MOD, "thread", Visibility::Public,
            module(false, vec![JH_USE, SPAWN_USE, ENUM_USE, TRAIT_USE]));
        index.insert(id.clone(), i);
        paths.insert(id, path_entry(0, &["mycrate", "thread"], ItemKind::Module));

        // Re-export: JoinHandle.
        let (id, i) = item(JH_USE, "JoinHandle", Visibility::Public,
            use_item("mycrate::_priv::JoinHandle", "JoinHandle", JH_DEF));
        index.insert(id, i);

        // Re-export: spawn.
        let (id, i) = item(SPAWN_USE, "spawn", Visibility::Public,
            use_item("mycrate::_priv::spawn", "spawn", SPAWN_DEF));
        index.insert(id, i);

        // Re-export: MyEnum.
        let (id, i) = item(ENUM_USE, "MyEnum", Visibility::Public,
            use_item("mycrate::_priv::MyEnum", "MyEnum", ENUM_DEF));
        index.insert(id, i);

        // JoinHandle definition (in private module).
        let (id, i) = item(JH_DEF, "JoinHandle", Visibility::Public, empty_struct());
        index.insert(id.clone(), i);
        paths.insert(id, path_entry(0,
            &["mycrate", "_priv", "JoinHandle"], ItemKind::Struct));

        // spawn definition (in private module).
        let (id, i) = item(SPAWN_DEF, "spawn", Visibility::Public, empty_fn());
        index.insert(id.clone(), i);
        paths.insert(id, path_entry(0,
            &["mycrate", "_priv", "spawn"], ItemKind::Function));

        // MyEnum definition (in private module).
        let (id, i) = item(ENUM_DEF, "MyEnum", Visibility::Public,
            empty_enum(vec![OK_VAR, ERR_VAR]));
        index.insert(id.clone(), i);
        paths.insert(id, path_entry(0,
            &["mycrate", "_priv", "MyEnum"], ItemKind::Enum));

        // Enum variants.
        let (id, i) = item(OK_VAR, "Ok", Visibility::Public, plain_variant());
        index.insert(id.clone(), i);
        paths.insert(id, path_entry(0,
            &["mycrate", "_priv", "MyEnum", "Ok"], ItemKind::Variant));

        let (id, i) = item(ERR_VAR, "Err", Visibility::Public, plain_variant());
        index.insert(id.clone(), i);
        paths.insert(id, path_entry(0,
            &["mycrate", "_priv", "MyEnum", "Err"], ItemKind::Variant));

        // MyTrait definition (in private module) with one method.
        let (id, i) = item(TRAIT_DEF, "MyTrait", Visibility::Public,
            empty_trait(vec![TRAIT_METHOD]));
        index.insert(id.clone(), i);
        paths.insert(id, path_entry(0,
            &["mycrate", "_priv", "MyTrait"], ItemKind::Trait));

        // Trait method.
        let (id, i) = item(TRAIT_METHOD, "do_stuff", Visibility::Public, empty_fn());
        index.insert(id, i);

        // Re-export: MyTrait.
        let (id, i) = item(TRAIT_USE, "MyTrait", Visibility::Public,
            use_item("mycrate::_priv::MyTrait", "MyTrait", TRAIT_DEF));
        index.insert(id, i);

        krate
    }

    fn test_config() -> RenderConfig {
        RenderConfig {
            output_dir: PathBuf::from("/tmp/test"),
            ..Default::default()
        }
    }

    #[test]
    fn test_resolve_item_url_prefers_reexport() {
        let krate = test_crate();
        let config = test_config();
        let ctx = RenderContext::new(&krate, &config).unwrap();

        // JoinHandle is defined at mycrate::_priv::JoinHandle but re-exported
        // at mycrate::thread::JoinHandle. Should resolve to the re-export path.
        let url = ctx.resolve_item_url(&Id(JH_DEF), 2);
        assert_eq!(url, Some("../../mycrate/thread/struct.JoinHandle.html".to_string()));

        // spawn is defined at mycrate::_priv::spawn but re-exported
        // at mycrate::thread::spawn.
        let url = ctx.resolve_item_url(&Id(SPAWN_DEF), 2);
        assert_eq!(url, Some("../../mycrate/thread/fn.spawn.html".to_string()));
    }

    #[test]
    fn test_resolve_item_url_variant() {
        let krate = test_crate();
        let config = test_config();
        let ctx = RenderContext::new(&krate, &config).unwrap();

        // Enum variants should get anchor URLs on the re-exported enum page.
        let url = ctx.resolve_item_url(&Id(OK_VAR), 2);
        assert_eq!(url, Some("../../mycrate/thread/enum.MyEnum.html#variant.Ok".to_string()));

        let url = ctx.resolve_item_url(&Id(ERR_VAR), 0);
        assert_eq!(url, Some("mycrate/thread/enum.MyEnum.html#variant.Err".to_string()));
    }

    #[test]
    fn test_resolve_item_links() {
        let krate = test_crate();
        let config = test_config();
        let ctx = RenderContext::new(&krate, &config).unwrap();

        // Simulate an item's `links` field mapping "super::spawn" to the spawn ID.
        // Use the same FxHashMap type as Item.links by getting one from a dummy item.
        let (_, dummy) = item(99, "x", Visibility::Public, empty_struct());
        let mut links = dummy.links;
        links.insert("super::spawn".to_string(), Id(SPAWN_DEF));
        links.insert("super::JoinHandle".to_string(), Id(JH_DEF));

        let resolved = ctx.resolve_item_links(&links, 2);

        assert_eq!(
            resolved.get("super::spawn"),
            Some(&"../../mycrate/thread/fn.spawn.html".to_string()),
        );
        assert_eq!(
            resolved.get("super::JoinHandle"),
            Some(&"../../mycrate/thread/struct.JoinHandle.html".to_string()),
        );
    }

    #[test]
    fn test_resolve_trait_method_url() {
        let krate = test_crate();
        let config = test_config();
        let ctx = RenderContext::new(&krate, &config).unwrap();

        // Trait method do_stuff is defined inside MyTrait. It should resolve
        // to the trait page at the re-export location with a #method anchor.
        let url = ctx.resolve_reexport_url(&Id(TRAIT_METHOD), 2);
        assert_eq!(
            url,
            Some("../../mycrate/thread/trait.MyTrait.html#method.do_stuff".to_string()),
        );
    }

    /// The anchors a type or trait page has, which the code browser links members to.
    #[test]
    fn page_anchors_match_rendered_members() {
        let krate = test_crate();
        let impl_index = build_impl_index(&krate);
        assert_eq!(item::page_anchors(&krate, &impl_index, &Id(ENUM_DEF)), ["variant.Ok", "variant.Err"]);
        assert_eq!(item::page_anchors(&krate, &impl_index, &Id(TRAIT_DEF)), ["method.do_stuff"]);
        assert!(item::page_anchors(&krate, &impl_index, &Id(SPAWN_DEF)).is_empty());
    }

    /// Blanket impls are listed by header alone; other impls keep their members' docs.
    #[test]
    fn blanket_impl_members_are_not_rendered() {
        const BLANKET_IMPL: u32 = 20;
        const BLANKET_METHOD: u32 = 21;
        const DIRECT_IMPL: u32 = 22;
        const DIRECT_METHOD: u32 = 23;

        let mut krate = test_crate();
        let for_join_handle = Type::ResolvedPath(Path {
            path: "JoinHandle".to_string(),
            id: Id(JH_DEF),
            args: None,
        });
        let impl_of = |method: u32, blanket_impl: Option<Type>| ItemEnum::Impl(Impl {
            is_unsafe: false,
            generics: Generics { params: vec![], where_predicates: vec![] },
            provided_trait_methods: vec![],
            trait_: Some(Path { path: "MyTrait".to_string(), id: Id(TRAIT_DEF), args: None }),
            for_: for_join_handle.clone(),
            items: vec![Id(method)],
            is_negative: false,
            is_synthetic: false,
            blanket_impl,
        });
        let documented_fn = |id: u32, docs: &str| {
            let (id, mut i) = item(id, "do_stuff", Visibility::Default, empty_fn());
            i.docs = Some(docs.to_string());
            (id, i)
        };
        for (id, i) in [
            item(BLANKET_IMPL, "", Visibility::Default, impl_of(BLANKET_METHOD, Some(Type::Generic("T".to_string())))),
            documented_fn(BLANKET_METHOD, "Blanket member docs."),
            item(DIRECT_IMPL, "", Visibility::Default, impl_of(DIRECT_METHOD, None)),
            documented_fn(DIRECT_METHOD, "Direct member docs."),
        ] {
            krate.index.insert(id, i);
        }

        let config = test_config();
        let ctx = RenderContext::new(&krate, &config).unwrap();
        let (path, _) = ctx.pages.canonical[&Id(JH_DEF)].clone();
        let renderable = crate::types::RenderableItem {
            id: &Id(JH_DEF),
            item: &krate.index[&Id(JH_DEF)],
            path,
            html_path: PathBuf::from("mycrate/thread/struct.JoinHandle.html"),
        };
        let html = item::render_struct(&ctx, &renderable).unwrap();

        assert!(html.contains("Blanket Implementations"), "{html}");
        assert!(html.contains("Direct member docs."), "{html}");
        assert!(!html.contains("Blanket member docs."), "{html}");
        assert_eq!(
            ctx.resolve_item_url(&Id(BLANKET_METHOD), 2).as_deref(),
            Some("../../mycrate/thread/trait.MyTrait.html#method.do_stuff"),
        );
    }

    #[test]
    fn test_resolve_external_item_url() {
        const CORE: u32 = 1;
        const NOROOT: u32 = 2;
        const OPTION: u32 = 100;
        const SOME: u32 = 101;
        const BUFFER: u32 = 102;

        let mut krate = test_crate();
        krate.external_crates.insert(CORE, ExternalCrate {
            name: "core".to_string(),
            html_root_url: Some("https://doc.rust-lang.org/nightly/".to_string()),
        });
        krate.external_crates.insert(NOROOT, ExternalCrate {
            name: "itoa".to_string(),
            html_root_url: None,
        });
        krate.paths.insert(Id(OPTION), path_entry(CORE, &["core", "option", "Option"], ItemKind::Enum));
        krate.paths.insert(Id(SOME), path_entry(CORE, &["core", "option", "Option", "Some"], ItemKind::Variant));
        krate.paths.insert(Id(BUFFER), path_entry(NOROOT, &["itoa", "Buffer"], ItemKind::Struct));
        let config = test_config();
        let ctx = RenderContext::new(&krate, &config).unwrap();

        assert_eq!(
            ctx.resolve_item_url(&Id(OPTION), 2).as_deref(),
            Some("https://doc.rust-lang.org/nightly/core/option/enum.Option.html"),
        );
        assert_eq!(
            ctx.resolve_item_url(&Id(SOME), 2).as_deref(),
            Some("https://doc.rust-lang.org/nightly/core/option/enum.Option.html#variant.Some"),
        );
        assert_eq!(
            ctx.resolve_item_url(&Id(BUFFER), 0).as_deref(),
            Some("https://docs.rs/itoa/latest/itoa/struct.Buffer.html"),
        );
    }

    #[test]
    fn test_build_breadcrumbs_item_page() {
        // Item at std::thread::spawn, depth=2 (file at std/thread/fn.spawn.html).
        let path: Vec<String> = vec!["std", "thread", "spawn"]
            .into_iter().map(String::from).collect();
        let crumbs = build_breadcrumbs(&path, 2);

        assert_eq!(crumbs.len(), 3);
        assert_eq!(crumbs[0].name, "std");
        assert_eq!(crumbs[0].url.as_deref(), Some("../../std/index.html"));
        assert_eq!(crumbs[1].name, "thread");
        assert_eq!(crumbs[1].url.as_deref(), Some("../../std/thread/index.html"));
        assert_eq!(crumbs[2].name, "spawn");
        assert_eq!(crumbs[2].url, None);
    }

    #[test]
    fn test_build_breadcrumbs_module_page() {
        // Module at std::thread, depth=2 (file at std/thread/index.html).
        let path: Vec<String> = vec!["std", "thread"]
            .into_iter().map(String::from).collect();
        let crumbs = build_breadcrumbs(&path, 2);

        assert_eq!(crumbs.len(), 2);
        assert_eq!(crumbs[0].name, "std");
        assert_eq!(crumbs[0].url.as_deref(), Some("../../std/index.html"));
        assert_eq!(crumbs[1].name, "thread");
        assert_eq!(crumbs[1].url, None);
    }

    #[test]
    fn test_build_breadcrumbs_crate_root() {
        // Crate root module, depth=1 (file at std/index.html).
        let path: Vec<String> = vec!["std"]
            .into_iter().map(String::from).collect();
        let crumbs = build_breadcrumbs(&path, 1);

        assert_eq!(crumbs.len(), 1);
        assert_eq!(crumbs[0].name, "std");
        assert_eq!(crumbs[0].url, None);
    }
}
