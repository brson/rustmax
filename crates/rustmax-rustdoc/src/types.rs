//! Types for organizing and rendering documentation.

use rmx::prelude::*;
use rustdoc_types::{Crate, Id, Impl, Item, ItemEnum, ItemKind, Type};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// A renderable documentation item with computed paths.
#[derive(Debug, Clone)]
pub struct RenderableItem<'a> {
    /// The item's unique ID.
    pub id: &'a Id,
    /// The item data.
    pub item: &'a Item,
    /// Full module path (e.g., ["crate", "foo", "bar"]).
    pub path: Vec<String>,
    /// Output HTML file path relative to output root.
    pub html_path: PathBuf,
}

/// A node in the module tree hierarchy.
#[derive(Debug)]
pub struct ModuleTree<'a> {
    /// Module name.
    pub name: String,
    /// Module's own documentation item (None for the crate root pseudo-module).
    pub module_item: Option<RenderableItem<'a>>,
    /// Items directly contained in this module (functions, structs, etc.).
    pub items: Vec<RenderableItem<'a>>,
    /// Submodules.
    pub submodules: Vec<ModuleTree<'a>>,
    /// Glob re-exports from external crates.
    pub glob_reexports: Vec<GlobReexport>,
    /// Targets of re-exports `as _`, which bring a trait's methods into scope without its name.
    pub unnamed_reexports: Vec<&'a Id>,
}

/// A glob re-export of a module in another crate.
#[derive(Debug, Clone)]
pub struct GlobReexport {
    /// The canonical path of the globbed module (e.g., `["std", "prelude", "rust_2021"]`).
    pub target_path: Vec<String>,
}

/// Builds a module tree from the rustdoc crate data.
pub fn build_module_tree<'a>(
    krate: &'a Crate,
) -> AnyResult<ModuleTree<'a>> {
    let mut id_to_path: HashMap<&Id, Vec<String>> = HashMap::new();

    // Build path map from krate.paths.
    for (id, summary) in &krate.paths {
        id_to_path.insert(id, summary.path.clone());
    }

    // Get the root module.
    let root_item = krate.index.get(&krate.root)
        .ok_or_else(|| anyhow!("Root item not found in index"))?;

    let crate_name = root_item.name.clone().unwrap_or_else(|| "crate".to_string());

    // Build tree starting from root.
    let mut expanding = HashSet::new();
    build_tree_recursive(
        krate,
        &krate.root,
        vec![crate_name.clone()],
        &id_to_path,
        &mut expanding,
    )
}

fn build_tree_recursive<'a>(
    krate: &'a Crate,
    module_id: &'a Id,
    current_path: Vec<String>,
    id_to_path: &HashMap<&Id, Vec<String>>,
    expanding: &mut HashSet<&'a Id>,
) -> AnyResult<ModuleTree<'a>> {
    let (module_id, module_item) = krate.index.get_key_value(module_id)
        .ok_or_else(|| anyhow!("Module {} not found in index", module_id.0))?;

    // The path's last segment, not the item name, so a module re-exported
    // under another name is named for where it is presented.
    let module_name = current_path.last().cloned().unwrap_or_default();

    let ItemEnum::Module(module) = &module_item.inner else {
        bail!("Expected module, got {:?}", module_item.inner);
    };

    let mut items = Vec::new();
    let mut submodules = Vec::new();
    let mut glob_reexports = Vec::new();
    let mut unnamed_reexports = Vec::new();

    let newly_expanding = expanding.insert(module_id);

    collect_module_children(
        krate,
        &module.items,
        &current_path,
        id_to_path,
        &mut items,
        &mut submodules,
        &mut glob_reexports,
        &mut unnamed_reexports,
        expanding,
    )?;

    if newly_expanding {
        expanding.remove(module_id);
    }

    // Inlining globs can reach the same item along more than one path,
    // as `libc` does with its per-platform modules,
    // so drop repeats of an item already collected under the same name.
    // Distinct items that share a name are kept:
    // `libc` has both a `flock` struct and a `flock` function.
    let mut seen = HashSet::new();
    items.retain(|item| seen.insert((item_name(item.item), item_target_id(item))));
    let mut seen_submodules = HashSet::new();
    submodules.retain(|submodule| seen_submodules.insert(submodule.name.clone()));

    // Sort items by name for consistent ordering.
    items.sort_by(|a, b| {
        a.item.name.as_deref().unwrap_or("")
            .cmp(b.item.name.as_deref().unwrap_or(""))
    });
    submodules.sort_by(|a, b| a.name.cmp(&b.name));

    let module_html_path = path_to_html(&current_path, Some(ItemKind::Module));
    let module_renderable = RenderableItem {
        id: module_id,
        item: module_item,
        path: current_path,
        html_path: module_html_path,
    };

    Ok(ModuleTree {
        name: module_name,
        module_item: Some(module_renderable),
        items,
        submodules,
        glob_reexports,
        unnamed_reexports,
    })
}

/// The name an item is known by in its containing module.
///
/// Re-exports carry their name in the `use`, not in the item.
fn item_name(item: &Item) -> String {
    if let ItemEnum::Use(use_item) = &item.inner {
        use_item.name.clone()
    } else {
        item.name.clone().unwrap_or_default()
    }
}

/// The id identifying what an item actually refers to.
///
/// For a re-export that is the target's id, so that the same target
/// reached by two different paths compares equal.
fn item_target_id<'a>(item: &RenderableItem<'a>) -> &'a Id {
    match &item.item.inner {
        ItemEnum::Use(use_item) => use_item.id.as_ref().unwrap_or(item.id),
        _ => item.id,
    }
}

/// Collect a module's children into the tree being built for it.
///
/// A glob re-export of a module in the same crate is spliced in place,
/// so its items appear as the re-exporting module's own,
/// which is how rustdoc presents them.
/// Crates that define their whole API in private modules and
/// re-export it from the crate root — `libm`'s `pub use self::math::*`,
/// for instance — document nothing at all without this.
///
/// Only globs that leave the crate become [`GlobReexport`]s,
/// which the renderer links to the original crate rather than inlining.
///
/// `expanding` holds the modules on the current traversal chain.
/// Globbing a module that is already being expanded — `use super::*`
/// in a submodule, for instance — would otherwise recurse forever.
#[allow(clippy::too_many_arguments)]
fn collect_module_children<'a>(
    krate: &'a Crate,
    child_ids: &'a [Id],
    current_path: &[String],
    id_to_path: &HashMap<&Id, Vec<String>>,
    items: &mut Vec<RenderableItem<'a>>,
    submodules: &mut Vec<ModuleTree<'a>>,
    glob_reexports: &mut Vec<GlobReexport>,
    unnamed_reexports: &mut Vec<&'a Id>,
    expanding: &mut HashSet<&'a Id>,
) -> AnyResult<()> {
    for child_id in child_ids {
        let Some(child_item) = krate.index.get(child_id) else {
            continue;
        };

        // Skip private items.
        // But always include modules (they're navigable) and check re-exports by their target.
        if is_private(child_item, krate) {
            continue;
        }

        // Handle glob re-exports specially.
        if let ItemEnum::Use(use_item) = &child_item.inner {
            if use_item.is_glob {
                let local_module = use_item.id.as_ref()
                    .and_then(|target_id| krate.index.get_key_value(target_id))
                    .and_then(|(target_id, target_item)| match &target_item.inner {
                        ItemEnum::Module(target_module) => Some((target_id, target_module)),
                        _ => None,
                    });

                if let Some((target_id, target_module)) = local_module {
                    if expanding.insert(target_id) {
                        collect_module_children(
                            krate,
                            &target_module.items,
                            current_path,
                                                id_to_path,
                            items,
                            submodules,
                            glob_reexports,
                            unnamed_reexports,
                            expanding,
                        )?;
                        expanding.remove(target_id);
                    }
                    continue;
                }

                let target_path = use_item.id.as_ref()
                    .and_then(|target_id| krate.paths.get(target_id))
                    .filter(|summary| summary.kind == ItemKind::Module)
                    .map(|summary| summary.path.clone());

                // Globs of enums bring in variants, which have no listing of their own.
                if let Some(target_path) = target_path {
                    glob_reexports.push(GlobReexport { target_path });
                }
                continue;
            }

            // `as _` binds no name, so it has no path and no page of its own.
            if use_item.name == "_" {
                unnamed_reexports.extend(use_item.id.as_ref());
                continue;
            }
        }

        let mut child_path = current_path.to_vec();
        child_path.push(item_name(child_item));

        // A named re-export of a local module becomes a submodule at the re-export path,
        // as `alloc` does with `pub use rcs::rc` out of its private `rcs` module.
        if let ItemEnum::Use(use_item) = &child_item.inner {
            let local_module = use_item.id.as_ref()
                .and_then(|target_id| krate.index.get_key_value(target_id))
                .filter(|(_, target_item)| matches!(target_item.inner, ItemEnum::Module(_)));

            if let Some((target_id, _)) = local_module {
                if !expanding.contains(target_id) {
                    let subtree = build_tree_recursive(
                        krate,
                        target_id,
                        child_path,
                                        id_to_path,
                        expanding,
                    )?;
                    submodules.push(subtree);
                }
                continue;
            }
        }

        match &child_item.inner {
            ItemEnum::Module(_) => {
                // Recurse into submodule.
                let subtree = build_tree_recursive(
                    krate,
                    child_id,
                    child_path,
                                id_to_path,
                    expanding,
                )?;
                submodules.push(subtree);
            }
            _ => {
                // Regular item. For re-exports, determine kind from target.
                let kind = item_or_target_kind(krate, child_item);
                let html_path = path_to_html(&child_path, kind);
                items.push(RenderableItem {
                    id: child_id,
                    item: child_item,
                    path: child_path,
                    html_path,
                });
            }
        }
    }

    Ok(())
}

/// Convert a module path to an HTML file path.
fn path_to_html(path: &[String], kind: Option<ItemKind>) -> PathBuf {
    if path.is_empty() {
        return PathBuf::from("index.html");
    }

    let prefix = match kind {
        Some(ItemKind::Module) => "",
        Some(ItemKind::Struct) => "struct.",
        Some(ItemKind::Enum) => "enum.",
        Some(ItemKind::Trait) => "trait.",
        Some(ItemKind::Function) => "fn.",
        Some(ItemKind::TypeAlias) => "type.",
        Some(ItemKind::Constant) => "constant.",
        Some(ItemKind::Static) => "static.",
        Some(ItemKind::Macro) => "macro.",
        Some(ItemKind::Union) => "union.",
        Some(ItemKind::ProcDerive) => "derive.",
        Some(ItemKind::ProcAttribute) => "attr.",
        _ => "",
    };

    let (dir_parts, name) = path.split_at(path.len() - 1);
    let mut result = PathBuf::new();

    for part in dir_parts {
        result.push(part);
    }

    if kind == Some(ItemKind::Module) {
        result.push(&name[0]);
        result.push("index.html");
    } else {
        let filename = format!("{}{}.html", prefix, name[0]);
        result.push(filename);
    }

    result
}

pub(crate) fn item_kind(inner: &ItemEnum) -> Option<ItemKind> {
    match inner {
        ItemEnum::Module(_) => Some(ItemKind::Module),
        ItemEnum::Struct(_) => Some(ItemKind::Struct),
        ItemEnum::Enum(_) => Some(ItemKind::Enum),
        ItemEnum::Trait(_) => Some(ItemKind::Trait),
        ItemEnum::Function(_) => Some(ItemKind::Function),
        ItemEnum::TypeAlias(_) => Some(ItemKind::TypeAlias),
        ItemEnum::Constant { .. } => Some(ItemKind::Constant),
        ItemEnum::Static(_) => Some(ItemKind::Static),
        ItemEnum::Macro(_) => Some(ItemKind::Macro),
        ItemEnum::ProcMacro(pm) => Some(match pm.kind {
            rustdoc_types::MacroKind::Derive => ItemKind::ProcDerive,
            rustdoc_types::MacroKind::Attr => ItemKind::ProcAttribute,
            rustdoc_types::MacroKind::Bang => ItemKind::Macro,
        }),
        ItemEnum::Union(_) => Some(ItemKind::Union),
        _ => None,
    }
}

/// The kind of an item, or for a re-export, of its target.
pub(crate) fn item_or_target_kind(krate: &Crate, item: &Item) -> Option<ItemKind> {
    match &item.inner {
        ItemEnum::Use(use_item) => {
            use_item.id.as_ref().and_then(|target_id| {
                krate.index.get(target_id)
                    .and_then(|t| item_kind(&t.inner))
                    .or_else(|| krate.paths.get(target_id).map(|s| s.kind))
            })
        }
        other => item_kind(other),
    }
}

/// Whether an item is left out of the module tree.
///
/// Anything not `pub` is private, including modules:
/// their public contents reach the tree through re-exports.
/// rustdoc JSON marks `pub(crate)` and `pub(in path)` items `Crate` and `Restricted`;
/// `Default` is a plain private item.
/// A re-export is private if the `use` is, or if its target is,
/// unless the target is a module, which a `pub use` may expose.
fn is_private(item: &Item, krate: &Crate) -> bool {
    use rustdoc_types::Visibility;

    if item.visibility != Visibility::Public {
        return true;
    }

    if let ItemEnum::Use(use_item) = &item.inner {
        // An unresolved target is in another crate, which only exports public items.
        let Some(target) = use_item.id.as_ref().and_then(|id| krate.index.get(id)) else {
            return false;
        };
        if matches!(target.inner, ItemEnum::Module(_)) {
            return false;
        }
        return target.visibility != Visibility::Public;
    }

    false
}

/// Where each item gets its one page.
///
/// An item can be presented at several paths: re-exported by name,
/// spliced into more than one module by globs, listed in a prelude.
/// It gets one page, and listings and links everywhere else point to it.
/// The page goes where rustdoc's markers and conventions put the item's docs,
/// in this order of preference:
///
/// - not a `#[doc(no_inline)]` re-export, nor in a prelude;
/// - a `#[doc(inline)]` re-export, such as `serde_json::Value`;
/// - the item's definition path, if public;
/// - a path under the item's own name rather than a rename;
/// - the shortest path, then the first in module order.
#[derive(Debug, Default)]
pub struct Pages {
    /// Map from an item's ID to the path and kind of its page.
    pub canonical: HashMap<Id, (Vec<String>, ItemKind)>,
    /// Every path an item with a page is presented at, the page's own included.
    pub aliases: Vec<(Vec<String>, Id)>,
}

impl Pages {
    /// Whether the item presented at `path` has its page there.
    pub fn is_canonical(&self, id: &Id, path: &[String]) -> bool {
        self.canonical.get(id).is_some_and(|(canonical, _)| canonical == path)
    }
}

/// Choose the page for every module and item in the tree.
///
/// Modules are chosen first, and items are only taken from modules that get pages,
/// so a module presented twice does not give its items a page under the copy.
pub fn build_pages(krate: &Crate, tree: &ModuleTree) -> Pages {
    let mut candidates: HashMap<Id, Vec<Candidate>> = HashMap::new();
    let mut aliases = Vec::new();
    collect_module_candidates(tree, &mut candidates);
    let modules = choose_pages(krate, candidates);

    let mut candidates = HashMap::new();
    collect_item_candidates(krate, tree, &modules, &mut candidates, &mut aliases);
    let mut canonical = choose_pages(krate, candidates);
    canonical.extend(modules);

    aliases.retain(|(_, id)| canonical.contains_key(id));
    Pages { canonical, aliases }
}

/// A path an item is presented at, which might be its page.
struct Candidate {
    path: Vec<String>,
    kind: ItemKind,
    /// The `#[doc(inline)]` or `#[doc(no_inline)]` on the re-export presenting it here.
    inline: Option<bool>,
}

/// Whether a re-export is marked `#[doc(inline)]`, `#[doc(no_inline)]`, or neither.
fn doc_inline(item: &Item) -> Option<bool> {
    item.attrs.iter().find_map(|attr| match attr {
        rustdoc_types::Attribute::Other(attr) if attr == "#[doc(inline)]" => Some(true),
        rustdoc_types::Attribute::Other(attr) if attr == "#[doc(no_inline)]" => Some(false),
        _ => None,
    })
}

fn collect_module_candidates(
    tree: &ModuleTree,
    candidates: &mut HashMap<Id, Vec<Candidate>>,
) {
    let module = tree.module_item.as_ref().expect("modules in the tree have module items");
    candidates.entry(*module.id).or_default().push(Candidate {
        path: module.path.clone(),
        kind: ItemKind::Module,
        inline: None,
    });
    for submodule in &tree.submodules {
        collect_module_candidates(submodule, candidates);
    }
}

fn collect_item_candidates(
    krate: &Crate,
    tree: &ModuleTree,
    modules: &HashMap<Id, (Vec<String>, ItemKind)>,
    candidates: &mut HashMap<Id, Vec<Candidate>>,
    aliases: &mut Vec<(Vec<String>, Id)>,
) {
    let module = tree.module_item.as_ref().expect("modules in the tree have module items");
    aliases.push((module.path.clone(), *module.id));
    let has_page = modules.get(module.id).is_some_and(|(path, _)| *path == module.path);

    for item in &tree.items {
        let target_id = item_target_id(item);
        // Re-exports of other crates' items have their pages there.
        if !krate.index.contains_key(target_id) {
            continue;
        }
        let Some(kind) = item_or_target_kind(krate, item.item).filter(|k| kind_has_page(*k)) else {
            continue;
        };
        aliases.push((item.path.clone(), *target_id));
        if has_page {
            let inline = match &item.item.inner {
                ItemEnum::Use(_) => doc_inline(item.item),
                _ => None,
            };
            candidates.entry(*target_id).or_default().push(Candidate {
                path: item.path.clone(),
                kind,
                inline,
            });
        }
    }
    for submodule in &tree.submodules {
        collect_item_candidates(krate, submodule, modules, candidates, aliases);
    }
}

/// Pick each item's page from the paths it is presented at, in module order.
///
/// See [`Pages`] for the order of preference.
fn choose_pages(
    krate: &Crate,
    candidates: HashMap<Id, Vec<Candidate>>,
) -> HashMap<Id, (Vec<String>, ItemKind)> {
    candidates
        .into_iter()
        .map(|(id, candidates)| {
            let definition = krate.paths.get(&id).map(|summary| &summary.path);
            let name = krate.index.get(&id).and_then(|item| item.name.as_ref());
            // Lower is better.
            let rank = |c: &Candidate| {
                let avoided = c.inline == Some(false) || c.path.iter().any(|segment| segment == "prelude");
                (
                    avoided,
                    c.inline != Some(true),
                    Some(&c.path) != definition,
                    c.path.last() != name,
                    c.path.len(),
                )
            };
            let chosen = candidates
                .into_iter()
                .reduce(|best, next| if rank(&next) < rank(&best) { next } else { best })
                .expect("every candidate list is non-empty");
            (id, (chosen.path, chosen.kind))
        })
        .collect()
}

/// Whether items of this kind are documented on a page of their own.
pub(crate) fn kind_has_page(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Module
            | ItemKind::Struct
            | ItemKind::Union
            | ItemKind::Enum
            | ItemKind::Trait
            | ItemKind::Function
            | ItemKind::TypeAlias
            | ItemKind::Constant
            | ItemKind::Static
            | ItemKind::Macro
            | ItemKind::ProcDerive
            | ItemKind::ProcAttribute
    )
}

/// Information about an impl block.
#[derive(Debug, Clone)]
pub struct ImplInfo<'a> {
    /// The impl item ID.
    pub id: &'a Id,
    /// The impl data.
    pub impl_: &'a Impl,
    /// The type this impl is for.
    pub for_type: &'a Type,
    /// Trait being implemented (None for inherent impls).
    pub trait_path: Option<String>,
    /// Trait ID if this is a trait impl.
    pub trait_id: Option<&'a Id>,
}

/// Indices mapping types and traits to their implementations.
#[derive(Debug, Default)]
pub struct ImplIndex<'a> {
    /// Map from trait ID to implementations of that trait.
    pub trait_impls: HashMap<&'a Id, Vec<ImplInfo<'a>>>,
    /// Map from type ID to implementations for that type (both inherent and trait).
    pub type_impls: HashMap<&'a Id, Vec<ImplInfo<'a>>>,
}

/// Build an index of all impl blocks in the crate.
pub fn build_impl_index<'a>(krate: &'a Crate) -> ImplIndex<'a> {
    let mut index = ImplIndex::default();

    for (id, item) in &krate.index {
        let ItemEnum::Impl(impl_) = &item.inner else {
            continue;
        };

        // Get trait info if this is a trait impl.
        let (trait_path, trait_id) = if let Some(ref trait_) = impl_.trait_ {
            (Some(trait_.path.clone()), Some(&trait_.id))
        } else {
            (None, None)
        };

        let info = ImplInfo {
            id,
            impl_,
            for_type: &impl_.for_,
            trait_path,
            trait_id,
        };

        // Add to trait_impls if this is a trait impl.
        if let Some(trait_id) = trait_id {
            index.trait_impls
                .entry(trait_id)
                .or_default()
                .push(info.clone());
        }

        // Add to type_impls if we can identify the type's ID.
        if let Some(type_id) = get_type_id(&impl_.for_) {
            index.type_impls
                .entry(type_id)
                .or_default()
                .push(info);
        }
    }

    index
}

/// Try to extract the ID from a Type (works for resolved paths).
pub fn get_type_id(ty: &Type) -> Option<&Id> {
    match ty {
        Type::ResolvedPath(path) => Some(&path.id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdoc_types::*;

    fn item(id: u32, name: &str, inner: ItemEnum) -> (Id, Item) {
        (Id(id), Item {
            id: Id(id),
            crate_id: 0,
            name: Some(name.to_string()),
            span: None,
            visibility: Visibility::Public,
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

    fn glob(source: &str, target: u32) -> ItemEnum {
        ItemEnum::Use(Use {
            source: source.to_string(),
            name: source.rsplit("::").next().unwrap().to_string(),
            id: Some(Id(target)),
            is_glob: true,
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
            sig: FunctionSignature { inputs: vec![], output: None, is_c_variadic: false },
            generics: Generics { params: vec![], where_predicates: vec![] },
            header: FunctionHeader {
                is_const: false, is_unsafe: false, is_async: false, abi: Abi::Rust,
            },
            has_body: true,
        })
    }

    fn empty_crate(root: u32) -> Crate {
        Crate {
            root: Id(root),
            crate_version: None,
            includes_private: false,
            index: Default::default(),
            paths: Default::default(),
            external_crates: Default::default(),
            target: Target { triple: String::new(), target_features: vec![] },
            format_version: 0,
        }
    }

    fn item_names(tree: &ModuleTree) -> Vec<String> {
        tree.items.iter().map(|i| item_name(i.item)).collect()
    }

    /// The sidebar tree holds every module, but no other items.
    #[test]
    fn sidebar_tree_script_lists_modules() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1, 2]));
        index.insert(id, i);
        let (id, i) = item(1, "outer", module(false, vec![3]));
        index.insert(id, i);
        let (id, i) = item(2, "top_fn", empty_fn());
        index.insert(id, i);
        let (id, i) = item(3, "inner", module(false, vec![]));
        index.insert(id, i);

        let tree = build_module_tree(&krate).unwrap();

        assert_eq!(
            crate::render::sidebar::tree_script_path(&tree),
            PathBuf::from("mycrate/sidebar-tree.js"),
        );
        assert_eq!(
            crate::render::sidebar::tree_script(&tree, &build_pages(&krate, &tree)),
            concat!(
                r#"window.rmxSidebarTree = ["mycrate","mycrate/index.html","mycrate",["#,
                r#"["outer","mycrate/outer/index.html","mycrate::outer",["#,
                r#"["inner","mycrate/outer/inner/index.html","mycrate::outer::inner",[]]]]]];"#,
                "\n",
            ),
        );
    }

    /// The `libm` shape: the whole API lives in a private module
    /// that the crate root re-exports with a glob.
    #[test]
    fn glob_of_private_module_is_inlined() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1]));
        index.insert(id, i);
        let (id, i) = item(1, "math", glob("self::math", 2));
        index.insert(id, i);
        let (id, i) = item(2, "math", module(false, vec![3, 4]));
        index.insert(id, i);
        let (id, i) = item(3, "sqrt", empty_fn());
        index.insert(id, i);
        let (id, i) = item(4, "Libm", empty_struct());
        index.insert(id, i);

        let tree = build_module_tree(&krate).unwrap();

        let mut names = item_names(&tree);
        names.sort();
        assert_eq!(names, ["Libm", "sqrt"]);
        assert!(tree.glob_reexports.is_empty());
        // Items are presented at the re-exporting module, not the private one.
        assert_eq!(tree.items[0].path, ["mycrate", "Libm"]);
    }

    /// The `libc` shape: two platform modules glob-export the same item.
    #[test]
    fn item_reached_by_two_globs_is_listed_once() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1, 2]));
        index.insert(id, i);
        let (id, i) = item(1, "unix", glob("self::unix", 3));
        index.insert(id, i);
        let (id, i) = item(2, "linux", glob("self::linux", 4));
        index.insert(id, i);
        let (id, i) = item(3, "unix", module(false, vec![5]));
        index.insert(id, i);
        let (id, i) = item(4, "linux", module(false, vec![6]));
        index.insert(id, i);
        // Both modules re-export the same underlying struct.
        let (id, i) = item(5, "can_frame", ItemEnum::Use(Use {
            source: "crate::defs::can_frame".to_string(),
            name: "can_frame".to_string(),
            id: Some(Id(7)),
            is_glob: false,
        }));
        index.insert(id, i);
        let (id, i) = item(6, "can_frame", ItemEnum::Use(Use {
            source: "crate::defs::can_frame".to_string(),
            name: "can_frame".to_string(),
            id: Some(Id(7)),
            is_glob: false,
        }));
        index.insert(id, i);
        let (id, i) = item(7, "can_frame", empty_struct());
        index.insert(id, i);

        let tree = build_module_tree(&krate).unwrap();

        assert_eq!(item_names(&tree), ["can_frame"]);
    }

    /// `libc` has both a `flock` struct and a `flock` function.
    #[test]
    fn distinct_items_sharing_a_name_are_both_kept() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1]));
        index.insert(id, i);
        let (id, i) = item(1, "defs", glob("self::defs", 2));
        index.insert(id, i);
        let (id, i) = item(2, "defs", module(false, vec![3, 4]));
        index.insert(id, i);
        let (id, i) = item(3, "flock", empty_struct());
        index.insert(id, i);
        let (id, i) = item(4, "flock", empty_fn());
        index.insert(id, i);

        let tree = build_module_tree(&krate).unwrap();

        assert_eq!(item_names(&tree), ["flock", "flock"]);
    }

    /// A submodule globbing its parent must not recurse forever.
    #[test]
    fn glob_cycle_terminates() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1, 2]));
        index.insert(id, i);
        let (id, i) = item(1, "thing", empty_struct());
        index.insert(id, i);
        let (id, i) = item(2, "inner", module(false, vec![3]));
        index.insert(id, i);
        // `inner` globs its parent, which contains `inner`.
        let (id, i) = item(3, "mycrate", glob("super", 0));
        index.insert(id, i);

        let tree = build_module_tree(&krate).unwrap();

        assert_eq!(item_names(&tree), ["thing"]);
        // The glob back into the parent is dropped rather than followed.
        let inner = &tree.submodules[0];
        assert_eq!(inner.name, "inner");
        assert!(item_names(inner).is_empty());
    }

    /// A glob leaving the crate is recorded for the renderer to link,
    /// not inlined.
    #[test]
    fn glob_of_external_crate_is_not_inlined() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1]));
        index.insert(id, i);
        let (id, i) = item(1, "clap_builder", glob("::clap_builder", 9));
        index.insert(id, i);
        krate.paths.insert(Id(9), ItemSummary {
            crate_id: 1,
            path: vec!["clap_builder".to_string()],
            kind: ItemKind::Module,
        });

        let tree = build_module_tree(&krate).unwrap();

        assert!(tree.items.is_empty());
        assert_eq!(tree.glob_reexports.len(), 1);
        assert_eq!(tree.glob_reexports[0].target_path, ["clap_builder"]);
    }

    /// A re-export `as _` binds no name, so it gets no item or page,
    /// but is recorded for the module page to list.
    #[test]
    fn unnamed_reexport_is_not_an_item() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1, 2]));
        index.insert(id, i);
        let (id, i) = item(1, "Ext", ItemEnum::Use(Use {
            source: "other::Ext".to_string(),
            name: "_".to_string(),
            id: Some(Id(9)),
            is_glob: false,
        }));
        index.insert(id, i);
        let (id, i) = item(2, "thing", empty_struct());
        index.insert(id, i);

        let tree = build_module_tree(&krate).unwrap();

        assert_eq!(item_names(&tree), ["thing"]);
        assert_eq!(tree.unnamed_reexports, [&Id(9)]);
    }

    /// The `alloc` shape: a public module defined inside a private one
    /// and re-exported by name from the crate root.
    #[test]
    fn named_reexport_of_module_is_presented_at_reexport_path() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1, 2]));
        index.insert(id, i);
        let (id, i) = item(1, "rcs", module(false, vec![3]));
        index.insert(id, i);
        let (id, i) = item(2, "shared", ItemEnum::Use(Use {
            source: "rcs::rc".to_string(),
            name: "shared".to_string(),
            id: Some(Id(3)),
            is_glob: false,
        }));
        index.insert(id, i);
        let (id, i) = item(3, "rc", module(false, vec![4]));
        index.insert(id, i);
        let (id, i) = item(4, "Rc", empty_struct());
        index.insert(id, i);

        let tree = build_module_tree(&krate).unwrap();

        let names: Vec<&str> = tree.submodules.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["rcs", "shared"]);
        let shared = &tree.submodules[1];
        assert_eq!(shared.module_item.as_ref().unwrap().html_path, PathBuf::from("mycrate/shared/index.html"));
        assert_eq!(item_names(shared), ["Rc"]);
        assert_eq!(shared.items[0].path, ["mycrate", "shared", "Rc"]);
    }

    /// A module re-exporting its own ancestor by name must not recurse forever.
    #[test]
    fn named_module_reexport_cycle_terminates() {
        let mut krate = empty_crate(0);
        let index = &mut krate.index;

        let (id, i) = item(0, "mycrate", module(true, vec![1]));
        index.insert(id, i);
        let (id, i) = item(1, "inner", module(false, vec![2]));
        index.insert(id, i);
        let (id, i) = item(2, "top", ItemEnum::Use(Use {
            source: "crate".to_string(),
            name: "top".to_string(),
            id: Some(Id(0)),
            is_glob: false,
        }));
        index.insert(id, i);

        let tree = build_module_tree(&krate).unwrap();

        let inner = &tree.submodules[0];
        assert!(inner.submodules.is_empty());
        assert!(inner.items.is_empty());
    }

    fn named_use(name: &str, target: u32) -> ItemEnum {
        ItemEnum::Use(Use {
            source: name.to_string(),
            name: name.to_string(),
            id: Some(Id(target)),
            is_glob: false,
        })
    }

    fn page(pages: &Pages, id: u32) -> Vec<String> {
        pages.canonical[&Id(id)].0.clone()
    }

    /// The `core::arch` shape: a private module's items reach two public modules
    /// by globs. The private module is left out, and the item gets one page,
    /// at the first public module in order.
    #[test]
    fn globbed_item_gets_one_page() {
        let mut krate = empty_crate(0);
        let (id, mut i) = item(1, "imp", module(false, vec![4]));
        i.visibility = Visibility::Crate;
        krate.index.insert(id, i);
        for (id, i) in [
            item(0, "mycrate", module(true, vec![1, 2, 3])),
            item(2, "x86_64", module(false, vec![5])),
            item(3, "x86", module(false, vec![6])),
            item(4, "add", empty_fn()),
            item(5, "imp", glob("crate::imp", 1)),
            item(6, "imp", glob("crate::imp", 1)),
        ] {
            krate.index.insert(id, i);
        }
        krate.paths.insert(Id(4), ItemSummary {
            crate_id: 0,
            path: vec!["mycrate".into(), "imp".into(), "add".into()],
            kind: ItemKind::Function,
        });

        let tree = build_module_tree(&krate).unwrap();
        let pages = build_pages(&krate, &tree);

        let names: Vec<&str> = tree.submodules.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["x86", "x86_64"]);
        assert_eq!(page(&pages, 4), ["mycrate", "x86", "add"]);
        assert!(pages.aliases.contains(&(vec!["mycrate".into(), "x86_64".into(), "add".into()], Id(4))));
    }

    /// A public definition path is the page, even when a shorter re-export exists.
    #[test]
    fn public_definition_path_is_the_page() {
        let mut krate = empty_crate(0);
        for (id, i) in [
            item(0, "mycrate", module(true, vec![1, 2])),
            item(1, "types", module(false, vec![3])),
            item(2, "Thing", named_use("Thing", 3)),
            item(3, "Thing", empty_struct()),
        ] {
            krate.index.insert(id, i);
        }
        krate.paths.insert(Id(3), ItemSummary {
            crate_id: 0,
            path: vec!["mycrate".into(), "types".into(), "Thing".into()],
            kind: ItemKind::Struct,
        });

        let tree = build_module_tree(&krate).unwrap();
        let pages = build_pages(&krate, &tree);

        assert_eq!(page(&pages, 3), ["mycrate", "types", "Thing"]);
    }

    /// An item also re-exported under another name has its page under its own name.
    #[test]
    fn renamed_reexport_is_not_the_page() {
        let mut krate = empty_crate(0);
        for (id, i) in [
            item(0, "mycrate", module(true, vec![1, 2])),
            item(1, "i16_add", empty_fn()),
            item(2, "u16_add", named_use("u16_add", 1)),
        ] {
            krate.index.insert(id, i);
        }
        // The re-export has no name of its own, so it sorts before the function.
        krate.index.get_mut(&Id(2)).unwrap().name = None;

        let tree = build_module_tree(&krate).unwrap();
        let pages = build_pages(&krate, &tree);

        assert_eq!(page(&pages, 1), ["mycrate", "i16_add"]);
    }

    /// A `#[doc(inline)]` re-export is the page, even over a public definition path,
    /// the `serde_json::Value` shape.
    #[test]
    fn inline_reexport_is_the_page() {
        let mut krate = empty_crate(0);
        for (id, i) in [
            item(0, "mycrate", module(true, vec![1, 2])),
            item(1, "value", module(false, vec![3])),
            item(2, "Value", named_use("Value", 3)),
            item(3, "Value", empty_struct()),
        ] {
            krate.index.insert(id, i);
        }
        krate.index.get_mut(&Id(2)).unwrap().attrs = vec![Attribute::Other("#[doc(inline)]".into())];
        krate.paths.insert(Id(3), ItemSummary {
            crate_id: 0,
            path: vec!["mycrate".into(), "value".into(), "Value".into()],
            kind: ItemKind::Struct,
        });

        let tree = build_module_tree(&krate).unwrap();
        let pages = build_pages(&krate, &tree);

        assert_eq!(page(&pages, 3), ["mycrate", "Value"]);
    }

    /// Preludes and `#[doc(no_inline)]` re-exports are not the page,
    /// even when they come first or are shorter.
    #[test]
    fn prelude_and_no_inline_reexports_are_not_the_page() {
        let mut krate = empty_crate(0);
        let (id, mut i) = item(1, "imp", module(false, vec![10, 11]));
        i.visibility = Visibility::Crate;
        krate.index.insert(id, i);
        for (id, i) in [
            item(0, "mycrate", module(true, vec![1, 2, 3, 4, 5])),
            item(2, "prelude", module(false, vec![6])),
            item(3, "rngs", module(false, vec![7, 8])),
            item(4, "Thing", named_use("Thing", 11)),
            item(5, "a", module(false, vec![])),
            item(6, "Rng", named_use("Rng", 10)),
            item(7, "Rng", named_use("Rng", 10)),
            item(8, "Thing", named_use("Thing", 11)),
            item(10, "Rng", empty_struct()),
            item(11, "Thing", empty_struct()),
        ] {
            krate.index.insert(id, i);
        }
        krate.index.get_mut(&Id(4)).unwrap().attrs = vec![Attribute::Other("#[doc(no_inline)]".into())];

        let tree = build_module_tree(&krate).unwrap();
        let pages = build_pages(&krate, &tree);

        assert_eq!(page(&pages, 10), ["mycrate", "rngs", "Rng"]);
        assert_eq!(page(&pages, 11), ["mycrate", "rngs", "Thing"]);
    }
}
