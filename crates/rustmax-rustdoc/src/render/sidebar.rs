//! Sidebar navigation.
//!
//! The sidebar is the crate's whole module tree, the same on every page but
//! for the `../` prefix of its links and the module marked as current.
//! Inlined into every page, it made a crate's output grow with its pages
//! times its modules, so the tree is instead written once per crate, by
//! [`tree_script`], and built into each page by `rustdoc-sidebar.js`.

use serde_json::{Value, json};
use std::path::PathBuf;

use crate::types::{ModuleTree, Pages};

/// The script that builds a page's sidebar from its crate's tree.
pub const SIDEBAR_JS: &str = include_str!("../../assets/rustdoc-sidebar.js");

/// The script that collapses and expands the sidebar.
pub const NAV_JS: &str = include_str!("../../assets/rustdoc-nav.js");

/// The crate's module tree as a script defining `rmxSidebarTree`.
///
/// Each module is a `[name, href, path, submodules]` array,
/// with `href` relative to the output directory and `path` joined by `::`.
/// Modules presented again under another path appear only at their page.
pub fn tree_script(tree: &ModuleTree, pages: &Pages) -> String {
    format!("window.rmxSidebarTree = {};\n", tree_node(tree, pages))
}

/// Where [`tree_script`] is written, relative to the output directory.
pub fn tree_script_path(tree: &ModuleTree) -> PathBuf {
    let root = tree.module_item.as_ref().expect("the crate root has a module item");
    root.html_path.with_file_name("sidebar-tree.js")
}

fn tree_node(tree: &ModuleTree, pages: &Pages) -> Value {
    let module = tree.module_item.as_ref().expect("modules in the tree have module items");
    let href = module.html_path.display().to_string();
    let path = module.path.join("::");
    let submodules: Vec<Value> = tree.submodules.iter()
        .filter(|sub| {
            let m = sub.module_item.as_ref().expect("modules in the tree have module items");
            pages.is_canonical(m.id, &m.path)
        })
        .map(|sub| tree_node(sub, pages))
        .collect();
    json!([tree.name, href, path, submodules])
}
