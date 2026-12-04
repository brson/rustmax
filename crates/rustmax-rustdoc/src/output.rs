//! Output file writing.

use rayon::prelude::*;
use rmx::prelude::*;
use rustdoc_types::ItemEnum;
use std::fs;
use std::path::Path;

use crate::render::{self, RenderContext};
use crate::types::{ModuleTree, RenderableItem};

/// Write all documentation to the output directory.
pub fn write_docs(ctx: &RenderContext) -> AnyResult<()> {
    // Create output directory.
    fs::create_dir_all(&ctx.config.output_dir)
        .with_context(|| format!("Failed to create output directory: {}", ctx.config.output_dir.display()))?;

    // Write CSS.
    write_css(&ctx.config.output_dir)?;

    write_sidebar(ctx)?;

    // Write module pages recursively.
    write_module_tree(ctx, &ctx.module_tree)?;

    info!("Documentation written to {}", ctx.config.output_dir.display());

    Ok(())
}

fn write_module_tree(ctx: &RenderContext, tree: &ModuleTree) -> AnyResult<()> {
    let module_item = tree.module_item.as_ref().expect("modules in the tree have module items");
    // A module presented at more than one path is written once, at its page.
    if !ctx.pages.is_canonical(module_item.id, &module_item.path) {
        return Ok(());
    }

    let html = render::module::render_module(ctx, tree)?;
    write_page(ctx, &module_item.html_path, &html)?;

    tree.items.par_iter().try_for_each(|item| write_item(ctx, item))?;
    tree.submodules.par_iter().try_for_each(|submodule| write_module_tree(ctx, submodule))
}

/// Write an item's page, if this is where the item has it.
///
/// A re-export's page documents its target.
fn write_item(ctx: &RenderContext, item: &RenderableItem) -> AnyResult<()> {
    let target_id = match &item.item.inner {
        ItemEnum::Use(use_item) => match &use_item.id {
            Some(id) => id,
            None => return Ok(()),
        },
        _ => item.id,
    };
    if !ctx.pages.is_canonical(target_id, &item.path) {
        return Ok(());
    }
    let (target_id, target_item) = ctx.krate.index.get_key_value(target_id)
        .expect("items with pages are in the crate");
    let render_item = RenderableItem {
        id: target_id,
        item: target_item,
        path: item.path.clone(),
        html_path: item.html_path.clone(),
    };

    let html = match &render_item.item.inner {
        ItemEnum::Struct(_) => render::item::render_struct(ctx, &render_item)?,
        ItemEnum::Union(_) => render::item::render_union(ctx, &render_item)?,
        ItemEnum::Enum(_) => render::item::render_enum(ctx, &render_item)?,
        ItemEnum::Trait(_) => render::item::render_trait(ctx, &render_item)?,
        ItemEnum::Function(_) => render::item::render_function(ctx, &render_item)?,
        ItemEnum::TypeAlias(_) => render::item::render_type_alias(ctx, &render_item)?,
        ItemEnum::Constant { .. } | ItemEnum::Static(_) => render::item::render_constant(ctx, &render_item)?,
        ItemEnum::Macro(_) | ItemEnum::ProcMacro(_) => render::item::render_macro(ctx, &render_item)?,
        _ => unreachable!("only kinds with pages are canonical"),
    };
    write_page(ctx, &render_item.html_path, &html)
}

fn write_page(ctx: &RenderContext, html_path: &Path, html: &str) -> AnyResult<()> {
    let out_path = ctx.config.output_dir.join(html_path);
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&out_path, crate::compact::compact_html(html))
        .with_context(|| format!("Failed to write {}", out_path.display()))
}

/// Write the crate's sidebar tree, and the script that builds it into pages.
fn write_sidebar(ctx: &RenderContext) -> AnyResult<()> {
    let output_dir = &ctx.config.output_dir;

    let tree_path = output_dir.join(&ctx.sidebar_tree);
    if let Some(parent) = tree_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&tree_path, render::sidebar::tree_script(&ctx.module_tree, &ctx.pages))
        .with_context(|| format!("Failed to write {}", tree_path.display()))?;

    for (name, script) in [
        ("rustdoc-sidebar.js", render::sidebar::SIDEBAR_JS),
        ("rustdoc-nav.js", render::sidebar::NAV_JS),
    ] {
        let path = output_dir.join(name);
        fs::write(&path, script).with_context(|| format!("Failed to write {}", path.display()))?;
    }
    Ok(())
}

fn write_css(output_dir: &Path) -> AnyResult<()> {
    // Copy shared theme CSS (colors and fonts).
    let themes_path = output_dir.join("rustmax-themes.css");
    fs::write(&themes_path, crate::assets::THEMES_CSS)
        .with_context(|| format!("Failed to write themes CSS to {}", themes_path.display()))?;

    // Write main rustdoc CSS.
    let css = generate_css();
    let path = output_dir.join("rustdoc.css");
    fs::write(&path, css)
        .with_context(|| format!("Failed to write CSS to {}", path.display()))?;

    // The shared syntax highlighting CSS, rewritten to the short classes code is highlighted with.
    let syntax_path = output_dir.join("rustmax-syntax.css");
    fs::write(&syntax_path, crate::syntax_css())
        .with_context(|| format!("Failed to write syntax CSS to {}", syntax_path.display()))
}

fn generate_css() -> &'static str {
    r#"/* rustmax-rustdoc styles
 * Colors and fonts come from rustmax-themes.css
 */
:root {
    --rmx-sidebar-width: 280px;
}

* { box-sizing: border-box; }

html, body {
    margin: 0;
    padding: 0;
    font: var(--rmx-font-text);
    font-feature-settings: "onum" 1, "kern" 1;
    line-height: 1.6;
    background: var(--rmx-color-bg);
    color: var(--rmx-color-fg);
}

body {
    display: flex;
    min-height: 100vh;
}

a { color: var(--rmx-color-links); text-decoration: none; }
a:hover { text-decoration: underline; }

/* Nav toggle button */
.nav-toggle {
    position: sticky;
    top: 0.5rem;
    align-self: flex-start;
    flex-shrink: 0;
    width: 36px;
    height: 36px;
    margin: 0.5rem;
    padding: 0;
    border: 1px solid var(--rmx-color-border);
    border-radius: 4px;
    background: var(--rmx-color-bg);
    cursor: pointer;
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 100;
}

.nav-toggle::before {
    content: '';
    width: 18px;
    height: 2px;
    background: var(--rmx-color-fg);
    box-shadow: 0 6px 0 var(--rmx-color-fg), 0 -6px 0 var(--rmx-color-fg);
}

.nav-toggle:hover {
    background: var(--rmx-color-bg-alt);
}

/* Sidebar */
.sidebar {
    flex-shrink: 0;
    width: var(--rmx-sidebar-width);
    height: 100vh;
    position: sticky;
    top: 0;
    overflow-y: auto;
    overflow-x: hidden;
    background: var(--rmx-color-bg-alt);
    border-right: 1px solid var(--rmx-color-border);
    padding: 1rem;
    transition: width 0.2s ease, padding 0.2s ease;
}

.nav-collapsed .sidebar {
    width: 0;
    padding: 0;
    border-right: none;
}

.sidebar-title {
    font-weight: bold;
    font-size: 1.2rem;
    margin-bottom: 1rem;
    padding-bottom: 0.5rem;
    border-bottom: 1px solid var(--rmx-color-border);
    white-space: nowrap;
}

.sidebar-title a { color: var(--rmx-color-fg); }

.module-tree {
    list-style: none;
    padding: 0;
    margin: 0;
}

.module-tree ul {
    list-style: none;
    padding-left: 1rem;
    margin: 0;
}

.module-tree li {
    margin: 0.2rem 0;
    white-space: nowrap;
}

.module-tree .current > a { font-weight: bold; }

/* Main content */
main {
    flex: 1;
    min-width: 0;
    max-width: 50rem;
    margin: 0 auto;
    padding: 2rem 3rem;
}

header { margin-bottom: 2rem; }

header .source { font-size: 0.9rem; }

.breadcrumbs {
    font-size: 0.9rem;
    color: #666;
    margin-bottom: 0.5rem;
}

h1 {
    font-size: 1.8rem;
    letter-spacing: -0.02em;
    color: var(--rmx-color-accents);
    margin: 0;
}

h1 code {
    font-size: inherit;
    background: none;
    padding: 0;
}

h2 {
    font-size: 1.3rem;
    letter-spacing: -0.01em;
    color: var(--rmx-color-accents);
    margin-top: 2rem;
    margin-bottom: 0.5rem;
    border-bottom: 1px solid var(--rmx-color-border);
    padding-bottom: 0.3rem;
}

/* Code */
code {
    font: var(--rmx-font-code);
    font-feature-settings: "lnum" 1;
    font-size: 0.9em;
    background: var(--rmx-color-bg-alt);
    padding: 0.1em 0.3em;
    border-radius: 3px;
}

pre {
    background: var(--rmx-color-bg-alt);
    border-left: 3px solid var(--rmx-color-accents);
    border-radius: 0 3px 3px 0;
    padding: 1rem;
    overflow-x: auto;
}

pre code {
    background: none;
    padding: 0;
}

.signature pre {
    margin: 0;
}

.deprecated {
    border-left: 3px solid var(--rmx-color-accent, currentColor);
    padding: 0.5rem 0.75rem;
    margin-bottom: 1rem;
    font-weight: bold;
}

/* Item lists */
.item-list ul {
    list-style: none;
    padding: 0;
    margin: 0;
}

.item-list li {
    padding: 0.3rem 0;
    border-bottom: 1px solid var(--rmx-color-border);
}

.item-list li:last-child { border-bottom: none; }

.short-doc {
    display: block;
    font-size: 0.9rem;
    color: #666;
    margin-top: 0.2rem;
}

/* Fields */
.fields dl {
    margin: 0;
}

.fields dt {
    margin-top: 1rem;
    font-weight: bold;
}

.fields dd {
    margin-left: 1rem;
    margin-top: 0.3rem;
}

/* Docs section */
.docs {
    margin-top: 1.5rem;
}

.docs p:first-child { margin-top: 0; }

/* Tables */
table {
    border-collapse: collapse;
    width: 100%;
    margin: 1rem 0;
    font-feature-settings: "lnum" 1;
}

th, td {
    border: none;
    border-bottom: 1px solid var(--rmx-color-border);
    padding: 0.5rem;
    text-align: left;
}

th { background: var(--rmx-color-bg-alt); border-bottom-width: 2px; }

/* Blockquotes */
blockquote {
    margin: 1rem 0;
    padding: 0.5rem 1rem;
    border-left: 3px solid var(--rmx-color-accents);
    border-radius: 0 3px 3px 0;
    background: var(--rmx-color-bg-alt);
}

/* Syntax highlighting is in rustmax-syntax.css (shared with www and rmxbook) */

/* Mobile */
@media (max-width: 768px) {
    body { flex-direction: column; }

    .nav-toggle {
        position: relative;
        width: 100%;
        margin: 0;
        border-radius: 0;
        border-left: none;
        border-right: none;
        border-top: none;
    }

    .sidebar {
        position: relative;
        width: 100%;
        height: auto;
        max-height: 60vh;
        border-right: none;
        border-bottom: 1px solid var(--rmx-color-border);
        transition: max-height 0.2s ease, padding 0.2s ease;
    }

    .nav-collapsed .sidebar {
        width: 100%;
        max-height: 0;
        overflow: hidden;
        border-bottom: none;
    }

    .module-tree li {
        white-space: normal;
    }

    main { padding: 1rem; }
}
"#
}
