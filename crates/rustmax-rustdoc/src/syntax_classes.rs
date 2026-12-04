//! Short syntax highlighting classes, and the stylesheet that styles them.
//!
//! syntect gives every scope a span with a class per scope atom, like
//! `<span class="punctuation section group end rust">`, and most scopes,
//! `meta` and `source` among them, are not styled at all.
//! In highlighted code that markup is most of the bytes.
//!
//! `rustmax-syntax.css`, shared with the website and books, styles those
//! atoms with compound class selectors like `pre code .entity.name.function`.
//! Here each distinct selector gets a short class, `h0`, `h1`, and so on,
//! and [`prune_syntax_classes`] gives each span the short classes of the
//! selectors it matched, dropping spans that matched none.
//! [`syntax_css`] is the stylesheet with each selector rewritten to its
//! short class, repeated once per class it had, like `pre code .h3.h3.h3`,
//! so selectors keep their specificity and order, and the same rule wins.

use std::sync::LazyLock;

/// The distinct class sets of the stylesheet's selectors, like `["entity", "name", "function"]`.
///
/// A selector's short class is `h` and its index here.
static SELECTORS: LazyLock<Vec<Vec<&'static str>>> = LazyLock::new(|| parse_selectors(crate::assets::SYNTAX_CSS));

/// Parse the distinct `pre code .a.b` selectors of a syntax stylesheet, in order.
///
/// Panics on any other selector under `pre code`,
/// because rewriting is only exact for compound class selectors.
fn parse_selectors(css: &'static str) -> Vec<Vec<&'static str>> {
    let mut selectors: Vec<Vec<&str>> = Vec::new();
    for line in css.lines() {
        let Some((selector_list, _)) = line.split_once('{') else {
            continue;
        };
        for selector in selector_list.split(',') {
            let Some(classes) = syntax_selector_classes(selector) else {
                continue;
            };
            if !selectors.contains(&classes) {
                selectors.push(classes);
            }
        }
    }
    selectors
}

/// The classes of a `pre code .a.b` selector, or `None` for any other selector.
fn syntax_selector_classes(selector: &str) -> Option<Vec<&str>> {
    let classes = selector.trim().strip_prefix("pre code ")?.trim();
    assert!(
        classes.starts_with('.') && classes[1..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.'),
        "unsupported syntax selector `{selector}`",
    );
    Some(classes.split('.').filter(|c| !c.is_empty()).collect())
}

/// `rustmax-syntax.css` with its selectors rewritten to the short classes.
pub fn syntax_css() -> String {
    rewrite_css(crate::assets::SYNTAX_CSS, &SELECTORS)
}

fn rewrite_css(css: &str, selectors: &[Vec<&str>]) -> String {
    let mut out = String::with_capacity(css.len());
    for line in css.split_inclusive('\n') {
        let Some((selector_list, rest)) = line.split_once('{') else {
            out.push_str(line);
            continue;
        };
        let rewritten: Vec<String> = selector_list
            .split(',')
            .map(|selector| match syntax_selector_classes(selector) {
                Some(classes) => {
                    let index = selectors.iter().position(|s| *s == classes).expect("selectors are parsed from this stylesheet");
                    format!("pre code {} ", format!(".h{index}").repeat(classes.len()))
                }
                None => selector.to_string(),
            })
            .collect();
        out.push_str(&rewritten.join(","));
        out.push('{');
        out.push_str(rest);
    }
    out
}

/// The short classes of the selectors that match an element with `classes`.
fn short_classes(classes: &str, selectors: &[Vec<&str>]) -> String {
    let atoms: Vec<&str> = classes.split_ascii_whitespace().collect();
    let mut short = String::new();
    for (index, selector) in selectors.iter().enumerate() {
        if selector.iter().all(|c| atoms.contains(c)) {
            if !short.is_empty() {
                short.push(' ');
            }
            short.push('h');
            short.push_str(&index.to_string());
        }
    }
    short
}

/// Rewrite syntect's spans to the short classes of [`syntax_css`].
///
/// Spans matching no selector are dropped,
/// and a span directly after a sibling with the same classes is merged into it.
/// The input is highlighted HTML: escaped text, and tags that are not
/// `<span class="...">` are passed through unchanged, as are their contents.
pub fn prune_syntax_classes(html: &str) -> String {
    prune_with(html, &SELECTORS)
}

fn prune_with(html: &str, selectors: &[Vec<&str>]) -> String {
    const OPEN: &str = "<span class=\"";
    const CLOSE: &str = "</span>";

    /// A span open in the input.
    enum Open {
        /// A syntax span that matched no selector, written without tags.
        Dropped,
        /// A syntax span written with these short classes.
        Kept(String),
        /// Some other span, written unchanged.
        Other,
    }

    let mut out = String::with_capacity(html.len() / 2);
    let mut open = Vec::new();
    // The classes of the last kept span closed, and where its close ends in `out`.
    let mut last_closed: Option<(String, usize)> = None;
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some(after) = rest.strip_prefix(OPEN)
            && let Some((classes, after)) = after.split_once("\">")
        {
            let short = short_classes(classes, selectors);
            if short.is_empty() {
                open.push(Open::Dropped);
            } else {
                if last_closed.as_ref().is_some_and(|(c, end)| *c == short && *end == out.len()) {
                    // Reopen the sibling just closed instead.
                    out.truncate(out.len() - CLOSE.len());
                } else {
                    out.push_str(OPEN);
                    out.push_str(&short);
                    out.push_str("\">");
                }
                open.push(Open::Kept(short));
                last_closed = None;
            }
            rest = after;
        } else if let Some(after) = rest.strip_prefix(CLOSE) {
            match open.pop().expect("spans are balanced") {
                Open::Dropped => {}
                Open::Kept(classes) => {
                    out.push_str(CLOSE);
                    last_closed = Some((classes, out.len()));
                }
                Open::Other => {
                    out.push_str(CLOSE);
                    last_closed = None;
                }
            }
            rest = after;
        } else {
            // Any other tag, including other spans, is kept, and so is its close.
            if rest.starts_with("<span") {
                open.push(Open::Other);
            }
            let end = rest.find('>').map_or(rest.len(), |e| e + 1);
            out.push_str(&rest[..end]);
            last_closed = None;
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selectors() -> Vec<Vec<&'static str>> {
        vec![vec!["punctuation"], vec!["string"], vec!["entity", "name"], vec!["entity", "name", "function"], vec!["meta", "annotation"]]
    }

    #[test]
    fn unstyled_spans_are_dropped_and_styled_ones_shortened() {
        let html = concat!(
            r#"<span class="source rust"><span class="meta function rust">"#,
            r#"<span class="entity name function rust">main</span>"#,
            r#"<span class="punctuation section group begin rust">(</span>"#,
            r#"</span></span>"#,
        );
        assert_eq!(
            prune_with(html, &selectors()),
            r#"<span class="h2 h3">main</span><span class="h0">(</span>"#,
        );
    }

    #[test]
    fn classes_of_every_matching_selector_are_kept() {
        let html = r#"<span class="punctuation definition string begin rust">&quot;</span>"#;
        assert_eq!(prune_with(html, &selectors()), r#"<span class="h0 h1">&quot;</span>"#);
    }

    #[test]
    fn adjacent_siblings_with_the_same_classes_merge() {
        let html = concat!(
            r#"<span class="punctuation a">(</span><span class="punctuation b">)</span>"#,
            r#"<span class="meta x"></span><span class="punctuation c">{</span>"#,
            r#" <span class="punctuation d">}</span>"#,
        );
        assert_eq!(prune_with(html, &selectors()), r#"<span class="h0">(){</span> <span class="h0">}</span>"#);
    }

    #[test]
    fn nested_spans_do_not_merge_with_their_parent() {
        let html = r#"<span class="string">a<span class="string x">b</span></span><span class="string">c</span>"#;
        assert_eq!(
            prune_with(html, &selectors()),
            r#"<span class="h1">a<span class="h1">b</span>c</span>"#,
        );
    }

    #[test]
    fn other_tags_pass_through() {
        let html = concat!(
            r#"<span class="meta path rust"><a href="x.html">Foo</a></span>"#,
            r#"<span id="L1"><span class="meta block rust">x</span></span>"#,
        );
        assert_eq!(prune_with(html, &selectors()), r#"<a href="x.html">Foo</a><span id="L1">x</span>"#);
    }

    #[test]
    fn stylesheet_is_rewritten_keeping_specificity() {
        let css = "pre code .string { a }\npre code .entity.name, pre code .meta.annotation { b }\n:root { c }\n";
        assert_eq!(
            rewrite_css(css, &selectors()),
            "pre code .h1 { a }\npre code .h2.h2 ,pre code .h4.h4 { b }\n:root { c }\n",
        );
    }

    #[test]
    fn stylesheet_selectors_parse() {
        let selectors = parse_selectors(crate::assets::SYNTAX_CSS);
        assert!(selectors.contains(&vec!["entity", "name", "function", "macro"]));
        assert!(selectors.contains(&vec!["comment"]));
        assert!(!syntax_css().contains(".entity"));
    }
}
