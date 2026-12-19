//! Markdown to HTML rendering with syntax highlighting and intra-doc link resolution.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt::{self, Write};
use std::sync::Arc;

use comrak::{markdown_to_html_with_plugins, Arena, Options, ResolvedReference};
use comrak::adapters::{SyntaxHighlightMeta, SyntaxHighlighterAdapter};
use comrak::nodes::NodeValue;
use comrak::options::{BrokenLinkReference, Plugins};
use rustdoc_types::ItemKind;

use super::highlight::Highlighter;
use super::signature::html_escape;
use crate::{GlobalItemIndex, ItemLocation};

/// Render markdown to HTML with syntax highlighting.
pub fn render_markdown(md: &str, highlighter: &Highlighter) -> String {
    let options = markdown_options();

    let adapter = HighlightAdapter { highlighter };
    let mut plugins = Plugins::default();
    plugins.render.codefence_syntax_highlighter = Some(&adapter);

    markdown_to_html_with_plugins(md, &options, &plugins)
}

/// Render markdown to HTML with intra-doc link resolution.
///
/// Resolves Rust path references like `` [`Vec`] `` or `[text](std::option::Option)`
/// to actual HTML documentation URLs.
///
/// `pre_resolved_links` maps link text to pre-resolved URLs from the item's
/// rustdoc JSON `links` field. These take priority over global index resolution.
///
/// Like rustdoc, shortcut and reference links with no matching reference
/// definition, `` [`Vec`] `` or `[text][Vec]`, are offered to the resolver.
/// One that does not resolve stays text, brackets included.
pub fn render_markdown_with_links(
    md: &str,
    highlighter: &Highlighter,
    global_index: Option<&GlobalItemIndex>,
    current_crate: &str,
    current_depth: usize,
    pre_resolved_links: &HashMap<String, String>,
) -> String {
    let Some(index) = global_index else {
        return render_markdown(md, highlighter);
    };

    let resolve_label = |reference: BrokenLinkReference| {
        let url = resolve_link_label(reference.original, pre_resolved_links, index, current_crate, current_depth)?;
        Some(ResolvedReference::new(url, ""))
    };

    let arena = Arena::new();
    let mut options = markdown_options();
    options.parse.broken_link_callback = Some(Arc::new(resolve_label));
    let root = comrak::parse_document(&arena, md, &options);

    // Resolve the destinations of inline links and reference definitions.
    let mut unresolved = Vec::new();
    for node in root.descendants() {
        let mut data = node.data.borrow_mut();
        let NodeValue::Link(ref mut link) = data.value else { continue };
        if let Some(url) = pre_resolved_links.get(&link.url) {
            link.url = url.clone();
        } else if let Some(path) = intra_doc_path(&link.url) {
            match resolve_rust_path(&path, index, current_crate, current_depth) {
                Some(resolved) => link.url = resolved,
                None => {
                    eprintln!("warning: unresolved intra-doc link: {}", link.url);
                    unresolved.push(node);
                }
            }
        }
    }

    // An unresolved intra-doc link would be a dead link; keep its text instead.
    for node in unresolved {
        let children: Vec<_> = node.children().collect();
        for child in children {
            node.insert_before(child);
        }
        node.detach();
    }

    // Render to HTML with syntax highlighting.
    let adapter = HighlightAdapter { highlighter };
    let mut plugins = Plugins::default();
    plugins.render.codefence_syntax_highlighter = Some(&adapter);

    let mut html = String::new();
    comrak::format_html_with_plugins(root, &options, &mut html, &plugins).unwrap();
    html
}

/// Resolve the label of a shortcut or reference link that has no reference definition.
///
/// Labels in rustdoc's own `links` map resolve to it. Others resolve through
/// the global index only when in backticks, `` [`Vec`] ``, since a plain
/// `[x]` is as likely prose as a link.
fn resolve_link_label(
    label: &str,
    pre_resolved_links: &HashMap<String, String>,
    index: &GlobalItemIndex,
    current_crate: &str,
    current_depth: usize,
) -> Option<String> {
    let unticked = label.trim_matches('`');
    if let Some(url) = pre_resolved_links.get(unticked) {
        return Some(url.clone());
    }
    if unticked.len() == label.len() {
        return None;
    }
    let path = intra_doc_path(unticked)?;
    let resolved = resolve_rust_path(&path, index, current_crate, current_depth);
    if resolved.is_none() {
        eprintln!("warning: unresolved intra-doc link: {label}");
    }
    resolved
}

/// The path an intra-doc link names, if the link names one rather than a URL.
///
/// The suffixes rustdoc accepts as disambiguators, `()` for a function and `!`
/// for a macro, become the equivalent prefixes, `fn@` and `macro@`.
fn intra_doc_path(link: &str) -> Option<Cow<'_, str>> {
    let link = link.trim();
    let path = if let Some(path) = link.strip_suffix("()") {
        Cow::Owned(format!("fn@{path}"))
    } else if let Some(path) = link.strip_suffix('!') {
        Cow::Owned(format!("macro@{path}"))
    } else {
        Cow::Borrowed(link)
    };
    is_rust_path(&path).then_some(path)
}

/// Create standard markdown options.
fn markdown_options() -> Options<'static> {
    let mut options = Options::default();
    options.extension.strikethrough = true;
    options.extension.table = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options.extension.header_id_prefix = Some("".to_string());
    options.render.r#unsafe = true;
    options
}

/// Check if a string looks like a Rust path (not a URL).
fn is_rust_path(s: &str) -> bool {
    // URLs have slashes, Rust paths don't.
    if s.contains('/') || s.contains('#') {
        return false;
    }
    // Empty or whitespace is not a path.
    if s.is_empty() || s.chars().all(|c| c.is_whitespace()) {
        return false;
    }
    // Skip bare keywords and literals that can't be resolved.
    if matches!(s, "self" | "true" | "false" | "None" | "Some") {
        return false;
    }
    // Must start with identifier char or disambiguator.
    let path = strip_disambiguator(s).1;
    if path.is_empty() {
        return false;
    }
    // Check it matches Rust identifier pattern.
    let first = path.chars().next().unwrap();
    if !first.is_ascii_alphabetic() && first != '_' && first != ':' {
        return false;
    }
    // Valid chars: alphanumeric, underscore, colon.
    path.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

/// Parse and strip disambiguator prefix from a path.
///
/// Returns (optional ItemKind constraint, remaining path).
fn strip_disambiguator(s: &str) -> (Option<ItemKind>, &str) {
    if let Some(rest) = s.strip_prefix("struct@") {
        return (Some(ItemKind::Struct), rest);
    }
    if let Some(rest) = s.strip_prefix("enum@") {
        return (Some(ItemKind::Enum), rest);
    }
    if let Some(rest) = s.strip_prefix("trait@") {
        return (Some(ItemKind::Trait), rest);
    }
    if let Some(rest) = s.strip_prefix("union@") {
        return (Some(ItemKind::Union), rest);
    }
    if let Some(rest) = s.strip_prefix("mod@") {
        return (Some(ItemKind::Module), rest);
    }
    if let Some(rest) = s.strip_prefix("module@") {
        return (Some(ItemKind::Module), rest);
    }
    if let Some(rest) = s.strip_prefix("fn@") {
        return (Some(ItemKind::Function), rest);
    }
    if let Some(rest) = s.strip_prefix("function@") {
        return (Some(ItemKind::Function), rest);
    }
    if let Some(rest) = s.strip_prefix("method@") {
        return (Some(ItemKind::Function), rest);
    }
    if let Some(rest) = s.strip_prefix("const@") {
        return (Some(ItemKind::Constant), rest);
    }
    if let Some(rest) = s.strip_prefix("constant@") {
        return (Some(ItemKind::Constant), rest);
    }
    if let Some(rest) = s.strip_prefix("static@") {
        return (Some(ItemKind::Static), rest);
    }
    if let Some(rest) = s.strip_prefix("type@") {
        return (Some(ItemKind::TypeAlias), rest);
    }
    if let Some(rest) = s.strip_prefix("macro@") {
        return (Some(ItemKind::Macro), rest);
    }
    // No disambiguator.
    (None, s)
}

/// Resolve a Rust path to an HTML URL.
fn resolve_rust_path(
    path: &str,
    index: &GlobalItemIndex,
    current_crate: &str,
    current_depth: usize,
) -> Option<String> {
    let (kind_filter, clean_path) = strip_disambiguator(path);

    // Track if path explicitly refers to external crate (starts with ::).
    let is_external_crate_ref = clean_path.starts_with("::");

    // Handle crate:: prefix and :: prefix for external crates.
    let lookup_path = if let Some(rest) = clean_path.strip_prefix("crate::") {
        format!("{}::{}", current_crate, rest)
    } else if let Some(rest) = clean_path.strip_prefix("::") {
        // `::crate_name::path` refers to an external crate, not current crate.
        rest.to_string()
    } else {
        clean_path.to_string()
    };

    // std re-exports most of core/alloc, so try core::/alloc:: FIRST.
    // This ensures std::error::Error resolves to core, not a crate's re-export.
    // Also handle crate::std::... patterns (e.g., rustmax::std::error::Error).
    let std_rest = lookup_path.strip_prefix("std::")
        .or_else(|| lookup_path.strip_prefix(&format!("{}::std::", current_crate)));
    if let Some(rest) = std_rest {
        for alt_crate in ["core", "alloc"] {
            let alt_lookup = format!("{}::{}", alt_crate, rest);
            if let Some(location) = index.items.get(&alt_lookup) {
                if matches_kind_filter(location, kind_filter) {
                    return Some(build_url(location, current_depth));
                }
            }
        }
    }

    // For paths without ::, try current crate prefix FIRST.
    // This ensures `anyhow` in rustmax docs resolves to `rustmax::anyhow` (module)
    // rather than `anyhow` (external crate).
    // BUT skip this if the path explicitly started with :: (external crate reference).
    if !is_external_crate_ref && !lookup_path.contains("::") {
        let crate_prefixed = format!("{}::{}", current_crate, lookup_path);
        if let Some(location) = index.items.get(&crate_prefixed) {
            if matches_kind_filter(location, kind_filter) {
                return Some(build_url(location, current_depth));
            }
        }
    }

    // Try exact match.
    if let Some(location) = index.items.get(&lookup_path) {
        if matches_kind_filter(location, kind_filter) {
            return Some(build_url(location, current_depth));
        }
    }

    // Try with current crate prefix for qualified paths.
    if lookup_path.contains("::") {
        let crate_prefixed = format!("{}::{}", current_crate, lookup_path);
        if let Some(location) = index.items.get(&crate_prefixed) {
            if matches_kind_filter(location, kind_filter) {
                return Some(build_url(location, current_depth));
            }
        }
    }

    // Handle re-exported crate items: rustmax::ahash::AHasher -> ahash::AHasher.
    // When a crate does `pub use some_crate::*;`, the path current_crate::some_crate::Item
    // should resolve to some_crate::Item.
    if let Some(rest) = lookup_path.strip_prefix(&format!("{}::", current_crate)) {
        if let Some(location) = index.items.get(rest) {
            if matches_kind_filter(location, kind_filter) {
                return Some(build_url(location, current_depth));
            }
        }
    }

    // For single-segment paths, fall back to any item with that name. The
    // candidates come back ordered by full path, so the choice is stable.
    if !lookup_path.contains("::") {
        for full_path in index.paths_named(&lookup_path) {
            let Some(location) = index.items.get(full_path) else { continue };
            if matches_kind_filter(location, kind_filter) {
                return Some(build_url(location, current_depth));
            }
        }
    }

    None
}

/// Check if an item location matches the optional kind filter.
fn matches_kind_filter(location: &ItemLocation, filter: Option<ItemKind>) -> bool {
    match filter {
        None => true,
        Some(kind) => location.kind == kind,
    }
}

/// Build an HTML URL from an item location.
pub(crate) fn build_url(location: &ItemLocation, current_depth: usize) -> String {
    let prefix = "../".repeat(current_depth);

    // Handle enum variants: link to parent enum with #variant.Name anchor.
    if location.kind == ItemKind::Variant && location.path.len() >= 2 {
        let variant_name = location.path.last().unwrap();
        let enum_path = &location.path[..location.path.len() - 1];
        let enum_name = enum_path.last().unwrap();
        let module_path = &enum_path[..enum_path.len() - 1];
        return format!(
            "{}{}enum.{}.html#variant.{}",
            prefix,
            if module_path.is_empty() {
                String::new()
            } else {
                format!("{}/", module_path.join("/"))
            },
            enum_name,
            variant_name,
        );
    }

    let kind_prefix = match location.kind {
        ItemKind::Struct => "struct.",
        ItemKind::Enum => "enum.",
        ItemKind::Trait => "trait.",
        ItemKind::Function => "fn.",
        ItemKind::TypeAlias => "type.",
        ItemKind::Constant => "constant.",
        ItemKind::Static => "static.",
        ItemKind::Module => "",
        ItemKind::Macro => "macro.",
        ItemKind::Union => "union.",
        ItemKind::ProcDerive => "derive.",
        ItemKind::ProcAttribute => "attr.",
        _ => "",
    };

    if location.path.len() <= 1 {
        // Crate root.
        format!("{}{}/index.html", prefix, location.crate_name)
    } else {
        let module_path = &location.path[..location.path.len() - 1];
        let item_name = location.path.last().unwrap();

        if matches!(location.kind, ItemKind::Module) {
            // Module pages are at module/index.html.
            format!("{}{}/index.html", prefix, location.path.join("/"))
        } else {
            format!(
                "{}{}/{}{}.html",
                prefix,
                module_path.join("/"),
                kind_prefix,
                item_name
            )
        }
    }
}

struct HighlightAdapter<'a> {
    highlighter: &'a Highlighter,
}

impl SyntaxHighlighterAdapter for HighlightAdapter<'_> {
    fn write_highlighted(
        &self,
        output: &mut dyn Write,
        hl: &SyntaxHighlightMeta<'_>,
    ) -> fmt::Result {
        // Extract base language, stripping modifiers like ",ignore", ",no_run", etc.
        // Rustdoc assumes unlabeled code blocks are Rust.
        let base_lang = hl.lang.split(',').next().unwrap_or(hl.lang).trim();
        let base_lang = if base_lang.is_empty() { "rust" } else { base_lang };
        let code = hl.code;

        // "text" means no syntax highlighting.
        if base_lang == "text" {
            write!(output, "{}", html_escape(code))
        } else {
            let highlighted = self.highlighter.highlight(code, base_lang);
            write!(output, "{}", highlighted)
        }
    }

    fn write_pre_tag(
        &self,
        output: &mut dyn Write,
        _hl: &SyntaxHighlightMeta<'_>,
        attributes: BTreeMap<&str, Cow<'_, str>>,
    ) -> fmt::Result {
        let mut attrs = String::new();
        for (key, value) in &attributes {
            attrs.push_str(&format!(" {}=\"{}\"", key, html_escape(value)));
        }
        write!(output, "<pre class=\"highlight\"{}>", attrs)
    }

    fn write_code_tag(
        &self,
        output: &mut dyn Write,
        _hl: &SyntaxHighlightMeta<'_>,
        attributes: BTreeMap<&str, Cow<'_, str>>,
    ) -> fmt::Result {
        let lang = attributes.get("class")
            .and_then(|c| c.strip_prefix("language-"))
            .unwrap_or("rust");
        write!(output, "<code class=\"language-{}\">", html_escape(lang))
    }
}

/// Extract first paragraph from markdown.
///
/// Stops at a blank line or at the start of a new block element
/// (list item, heading, code fence, blockquote) even without
/// a preceding blank line.
fn extract_first_paragraph(md: &str) -> String {
    let trimmed = md.trim();
    let mut offset = 0;

    for (i, line) in trimmed.split('\n').enumerate() {
        if i > 0 {
            let stripped = line.trim_start();

            let is_break = stripped.is_empty()
                || stripped.starts_with("* ")
                || stripped.starts_with("- ")
                || stripped.starts_with("+ ")
                || stripped.starts_with("> ")
                || stripped.starts_with("# ")
                || stripped.starts_with("```")
                || stripped.chars().next().map_or(false, |c| {
                    c.is_ascii_digit() && stripped.contains(". ")
                });

            if is_break {
                return trimmed[..offset].to_string();
            }
        }
        // Advance past this line (including the '\n').
        offset += line.len() + 1;
    }

    trimmed.to_string()
}

/// Strip wrapping `<p>...</p>` tags from HTML for inline display.
///
/// Only a single wrapping paragraph is stripped. Input holding more than one
/// paragraph is returned unchanged, since removing the outermost tags there
/// would leave the inner `</p>` and `<p>` behind.
fn strip_paragraph_wrapper(html: &str) -> String {
    let trimmed = html.trim();
    let inner = trimmed.strip_prefix("<p>").and_then(|s| s.strip_suffix("</p>"));

    match inner {
        Some(inner) if !inner.contains("</p>") => inner.to_string(),
        _ => trimmed.to_string(),
    }
}

/// Render the first paragraph of documentation as inline HTML.
///
/// Only the first paragraph is rendered. Rustdoc-style shortcut links
/// within it are resolved via the global index and pre-resolved links,
/// so appending reference definitions from the full doc is unnecessary
/// (and harmful, since many rustdoc ref-def lines are not valid
/// CommonMark and get rendered as visible text).
pub fn render_short_doc(
    full_docs: &str,
    highlighter: &Highlighter,
    global_index: Option<&GlobalItemIndex>,
    current_crate: &str,
    current_depth: usize,
    pre_resolved_links: &HashMap<String, String>,
) -> String {
    let first_para = extract_first_paragraph(full_docs);

    let html = render_markdown_with_links(
        &first_para,
        highlighter,
        global_index,
        current_crate,
        current_depth,
        pre_resolved_links,
    );

    strip_paragraph_wrapper(&html)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_index() -> GlobalItemIndex {
        let mut index = GlobalItemIndex::default();
        index.items.insert("mycrate::MyStruct".to_string(), ItemLocation {
            crate_name: "mycrate".to_string(),
            path: vec!["mycrate".to_string(), "MyStruct".to_string()],
            kind: ItemKind::Struct,
        });
        index.items.insert("mycrate::module::MyEnum".to_string(), ItemLocation {
            crate_name: "mycrate".to_string(),
            path: vec!["mycrate".to_string(), "module".to_string(), "MyEnum".to_string()],
            kind: ItemKind::Enum,
        });
        index.items.insert("mycrate::MyTrait".to_string(), ItemLocation {
            crate_name: "mycrate".to_string(),
            path: vec!["mycrate".to_string(), "MyTrait".to_string()],
            kind: ItemKind::Trait,
        });
        index.items.insert("mycrate::my_fn".to_string(), ItemLocation {
            crate_name: "mycrate".to_string(),
            path: vec!["mycrate".to_string(), "my_fn".to_string()],
            kind: ItemKind::Function,
        });
        index
    }

    #[test]
    fn test_is_rust_path() {
        assert!(is_rust_path("Foo"));
        assert!(is_rust_path("foo::Bar"));
        assert!(is_rust_path("crate::foo::Bar"));
        assert!(is_rust_path("struct@Foo"));
        assert!(is_rust_path("::crate_root::Item"));

        assert!(!is_rust_path("https://example.com"));
        assert!(!is_rust_path("/path/to/file"));
        assert!(!is_rust_path("foo#section"));
        assert!(!is_rust_path(""));
        assert!(!is_rust_path("   "));
    }

    #[test]
    fn test_strip_disambiguator() {
        assert_eq!(strip_disambiguator("Foo"), (None, "Foo"));
        assert_eq!(strip_disambiguator("struct@Foo"), (Some(ItemKind::Struct), "Foo"));
        assert_eq!(strip_disambiguator("enum@Bar"), (Some(ItemKind::Enum), "Bar"));
        assert_eq!(strip_disambiguator("trait@Baz"), (Some(ItemKind::Trait), "Baz"));
        assert_eq!(strip_disambiguator("fn@func"), (Some(ItemKind::Function), "func"));
        assert_eq!(strip_disambiguator("mod@module"), (Some(ItemKind::Module), "module"));
        assert_eq!(strip_disambiguator("macro@mac"), (Some(ItemKind::Macro), "mac"));
    }

    /// Render `md` from the crate root of `mycrate`, against the test index.
    fn render_links(md: &str, pre_resolved: &[(&str, &str)]) -> String {
        let index = test_index();
        let highlighter = Highlighter::new();
        let pre_resolved = pre_resolved.iter()
            .map(|(text, url)| (text.to_string(), url.to_string()))
            .collect();
        render_markdown_with_links(md, &highlighter, Some(&index), "mycrate", 0, &pre_resolved)
    }

    #[test]
    fn test_intra_doc_path() {
        assert_eq!(intra_doc_path("Foo").as_deref(), Some("Foo"));
        assert_eq!(intra_doc_path("my_fn()").as_deref(), Some("fn@my_fn"));
        assert_eq!(intra_doc_path("my_macro!").as_deref(), Some("macro@my_macro"));
        assert_eq!(intra_doc_path("https://example.com"), None);
        assert_eq!(intra_doc_path("Vec<T>"), None);
    }

    #[test]
    fn test_shortcut_links() {
        let html = render_links("See [`MyStruct`] and [`module::MyEnum`].", &[]);
        assert!(html.contains(r#"<a href="mycrate/struct.MyStruct.html"><code>MyStruct</code></a>"#), "got: {html}");
        assert!(html.contains(r#"href="mycrate/module/enum.MyEnum.html""#), "got: {html}");

        let html = render_links("Call [`my_fn()`].", &[]);
        assert!(html.contains(r#"<a href="mycrate/fn.my_fn.html"><code>my_fn()</code></a>"#), "got: {html}");
    }

    #[test]
    fn test_shortcut_links_followed_by_colon() {
        // Neither is a reference definition: one is mid-line, the other has prose after the colon.
        let html = render_links("One of [`MyStruct`]: a struct.", &[]);
        assert!(html.contains(r#"href="mycrate/struct.MyStruct.html""#), "got: {html}");

        let md = "Intro.\n\n[`MyTrait`]: what it does, at length.\n\nSee [`MyTrait`] again.";
        let html = render_links(md, &[]);
        assert_eq!(html.matches(r#"href="mycrate/trait.MyTrait.html""#).count(), 2, "got: {html}");
    }

    #[test]
    fn test_reference_definitions() {
        let md = "See [`Thing`] and [other][Other].\n\n[`Thing`]: crate::MyStruct\n[Other]: MyTrait";
        let html = render_links(md, &[]);
        assert!(html.contains(r#"<a href="mycrate/struct.MyStruct.html"><code>Thing</code></a>"#), "got: {html}");
        assert!(html.contains(r#"<a href="mycrate/trait.MyTrait.html">other</a>"#), "got: {html}");
        assert!(!html.contains("crate::MyStruct"), "got: {html}");

        // An explicit link destination is not replaced.
        let html = render_links("See [`MyStruct`](https://example.com/).", &[]);
        assert!(html.contains(r#"href="https://example.com/""#), "got: {html}");
    }

    #[test]
    fn test_plain_shortcut_links_need_rustdoc() {
        // Rustdoc resolved `[MyStruct]`, so it is in the links map. `[i]` is prose.
        let html = render_links("A [MyStruct] at [i].", &[("MyStruct", "elsewhere.html")]);
        assert!(html.contains(r#"<a href="elsewhere.html">MyStruct</a>"#), "got: {html}");
        assert!(html.contains("[i]"), "got: {html}");

        // Without rustdoc's resolution a plain label is not guessed at.
        let html = render_links("A [MyStruct].", &[]);
        assert!(!html.contains("<a "), "got: {html}");
    }

    #[test]
    fn test_unresolved_links_are_text() {
        let html = render_links("See [the thing](Self::missing) and [`Missing`].", &[]);
        assert!(!html.contains("<a "), "got: {html}");
        assert!(html.contains("See the thing and [<code>Missing</code>]."), "got: {html}");
    }

    #[test]
    fn test_resolve_rust_path_exact() {
        let index = test_index();
        let url = resolve_rust_path("mycrate::MyStruct", &index, "mycrate", 1);
        assert_eq!(url, Some("../mycrate/struct.MyStruct.html".to_string()));
    }

    #[test]
    fn test_resolve_rust_path_crate_prefixed() {
        let index = test_index();
        // Should find MyStruct when looking up just "MyStruct" from within mycrate.
        let url = resolve_rust_path("MyStruct", &index, "mycrate", 1);
        assert_eq!(url, Some("../mycrate/struct.MyStruct.html".to_string()));
    }

    #[test]
    fn test_resolve_rust_path_crate_prefix_syntax() {
        let index = test_index();
        let url = resolve_rust_path("crate::MyStruct", &index, "mycrate", 1);
        assert_eq!(url, Some("../mycrate/struct.MyStruct.html".to_string()));
    }

    #[test]
    fn test_resolve_rust_path_nested_module() {
        let index = test_index();
        let url = resolve_rust_path("mycrate::module::MyEnum", &index, "mycrate", 2);
        assert_eq!(url, Some("../../mycrate/module/enum.MyEnum.html".to_string()));
    }

    #[test]
    fn test_resolve_rust_path_disambiguator() {
        let index = test_index();
        let url = resolve_rust_path("struct@MyStruct", &index, "mycrate", 0);
        assert_eq!(url, Some("mycrate/struct.MyStruct.html".to_string()));

        // Should not match if kind doesn't match.
        let url = resolve_rust_path("enum@MyStruct", &index, "mycrate", 0);
        assert_eq!(url, None);
    }

    #[test]
    fn test_resolve_rust_path_unresolved() {
        let index = test_index();
        let url = resolve_rust_path("NonExistent", &index, "mycrate", 0);
        assert_eq!(url, None);
    }

    #[test]
    fn test_resolve_rust_path_last_resort_is_deterministic() {
        // Several crates export an item of the same name. The index is ordered,
        // so the lexicographically first path always wins.
        let mut index = GlobalItemIndex::default();
        for krate in ["zcrate", "mcrate", "acrate"] {
            index.items.insert(format!("{krate}::Duration"), ItemLocation {
                crate_name: krate.to_string(),
                path: vec![krate.to_string(), "Duration".to_string()],
                kind: ItemKind::Struct,
            });
        }

        let url = resolve_rust_path("Duration", &index, "mycrate", 0);
        assert_eq!(url, Some("acrate/struct.Duration.html".to_string()));
    }

    #[test]
    fn test_render_markdown_with_links() {
        let index = test_index();
        let highlighter = Highlighter::new();
        let md = "See [`mycrate::MyStruct`].\n\n```rust\nfn main() {}\n```\n";

        let html = render_markdown_with_links(
            md,
            &highlighter,
            Some(&index),
            "mycrate",
            1,
            &HashMap::new(),
        );

        assert!(html.contains(r#"href="../mycrate/struct.MyStruct.html""#), "got: {html}");
        assert!(html.contains(r#"<pre class="highlight""#), "got: {html}");
        let function = crate::prune_syntax_classes(r#"<span class="entity name function rust">main</span>"#);
        assert!(html.contains(&function), "got: {html}");
    }

    #[test]
    fn test_render_markdown_with_links_prefers_pre_resolved() {
        let index = test_index();
        let highlighter = Highlighter::new();
        let mut pre_resolved = HashMap::new();
        pre_resolved.insert(
            "mycrate::MyStruct".to_string(),
            "../elsewhere/struct.MyStruct.html".to_string(),
        );

        let html = render_markdown_with_links(
            "See [`mycrate::MyStruct`].",
            &highlighter,
            Some(&index),
            "mycrate",
            1,
            &pre_resolved,
        );

        assert!(html.contains(r#"href="../elsewhere/struct.MyStruct.html""#), "got: {html}");
    }

    #[test]
    fn test_render_markdown_with_links_without_index() {
        // With no global index, links are left as written.
        let highlighter = Highlighter::new();
        let html = render_markdown_with_links(
            "See [`mycrate::MyStruct`].",
            &highlighter,
            None,
            "mycrate",
            1,
            &HashMap::new(),
        );

        assert!(html.contains("MyStruct"), "got: {html}");
        assert!(!html.contains("struct.MyStruct.html"), "got: {html}");
    }

    #[test]
    fn test_render_short_doc() {
        let index = test_index();
        let highlighter = Highlighter::new();
        let docs = "Does a thing with [`mycrate::MyStruct`].\n\nMore detail here.";

        let html = render_short_doc(docs, &highlighter, Some(&index), "mycrate", 0, &HashMap::new());

        assert!(!html.contains("More detail"), "got: {html}");
        assert!(!html.starts_with("<p>"), "got: {html}");
        assert!(html.contains(r#"href="mycrate/struct.MyStruct.html""#), "got: {html}");
    }

    #[test]
    fn test_extract_first_paragraph() {
        assert_eq!(extract_first_paragraph("Only one."), "Only one.");
        assert_eq!(
            extract_first_paragraph("One.\nStill one.\n\nTwo."),
            "One.\nStill one.\n"
        );
        // A new block element ends the paragraph even without a blank line.
        assert_eq!(extract_first_paragraph("Lead in.\n- item\n- item"), "Lead in.\n");
        assert_eq!(extract_first_paragraph("Lead in.\n# Heading"), "Lead in.\n");
        assert_eq!(extract_first_paragraph("Lead in.\n```\ncode\n```"), "Lead in.\n");
    }

    #[test]
    fn test_strip_paragraph_wrapper() {
        assert_eq!(strip_paragraph_wrapper("<p>hello</p>"), "hello");
        assert_eq!(strip_paragraph_wrapper("\n<p>hello</p>\n"), "hello");
        assert_eq!(strip_paragraph_wrapper("<div>hello</div>"), "<div>hello</div>");
        // Nested markup within the one paragraph is preserved.
        assert_eq!(strip_paragraph_wrapper("<p>a <code>b</code></p>"), "a <code>b</code>");
        // More than one paragraph is left alone.
        assert_eq!(
            strip_paragraph_wrapper("<p>one</p>\n<p>two</p>"),
            "<p>one</p>\n<p>two</p>"
        );
    }

    #[test]
    fn test_heading_ids() {
        let highlighter = Highlighter::new();
        let html = render_markdown("### Profile: `rmx-profile-no-std`", &highlighter);
        assert!(html.contains("id=\"profile-rmx-profile-no-std\""), "got: {html}");

        let html = render_markdown("### Feature: `rmx-feature-derive`", &highlighter);
        assert!(html.contains("id=\"feature-rmx-feature-derive\""), "got: {html}");

        let html = render_markdown("### Rustlib: `rmx-rustlib-core`", &highlighter);
        assert!(html.contains("id=\"rustlib-rmx-rustlib-core\""), "got: {html}");
    }

    #[test]
    fn test_build_url_various_kinds() {
        let struct_loc = ItemLocation {
            crate_name: "foo".to_string(),
            path: vec!["foo".to_string(), "Bar".to_string()],
            kind: ItemKind::Struct,
        };
        assert_eq!(build_url(&struct_loc, 0), "foo/struct.Bar.html");

        let enum_loc = ItemLocation {
            crate_name: "foo".to_string(),
            path: vec!["foo".to_string(), "mod".to_string(), "Baz".to_string()],
            kind: ItemKind::Enum,
        };
        assert_eq!(build_url(&enum_loc, 1), "../foo/mod/enum.Baz.html");

        let fn_loc = ItemLocation {
            crate_name: "foo".to_string(),
            path: vec!["foo".to_string(), "func".to_string()],
            kind: ItemKind::Function,
        };
        assert_eq!(build_url(&fn_loc, 2), "../../foo/fn.func.html");
    }

    #[test]
    fn test_build_url_variant() {
        // Enum variants should produce anchor URLs, not file paths.
        let variant_loc = ItemLocation {
            crate_name: "core".to_string(),
            path: vec!["core".to_string(), "result".to_string(), "Result".to_string(), "Err".to_string()],
            kind: ItemKind::Variant,
        };
        assert_eq!(
            build_url(&variant_loc, 2),
            "../../core/result/enum.Result.html#variant.Err"
        );

        // Variant at crate root.
        let variant_loc = ItemLocation {
            crate_name: "foo".to_string(),
            path: vec!["foo".to_string(), "MyEnum".to_string(), "A".to_string()],
            kind: ItemKind::Variant,
        };
        assert_eq!(
            build_url(&variant_loc, 0),
            "foo/enum.MyEnum.html#variant.A"
        );
    }
}
