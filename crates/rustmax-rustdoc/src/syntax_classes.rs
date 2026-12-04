//! Pruning syntect's scope classes to the ones `rustmax-syntax.css` styles.
//!
//! syntect gives every scope a span with a class per scope atom, like
//! `<span class="punctuation section group end rust">`, and most scopes,
//! `meta` and `source` among them, are not styled at all.
//! In highlighted code that markup is most of the bytes.

use std::sync::LazyLock;

/// The class sets of the stylesheet's selectors, like `["entity", "name", "function"]`.
static SELECTORS: LazyLock<Vec<Vec<&'static str>>> = LazyLock::new(|| parse_selectors(crate::assets::SYNTAX_CSS));

/// Parse the `pre code .a.b` selectors of a syntax stylesheet.
///
/// Panics on any other selector under `pre code`,
/// because pruning is only exact for compound class selectors.
fn parse_selectors(css: &'static str) -> Vec<Vec<&'static str>> {
    let mut selectors = Vec::new();
    for line in css.lines() {
        let Some((selector_list, _)) = line.split_once('{') else {
            continue;
        };
        for selector in selector_list.split(',') {
            let Some(classes) = selector.trim().strip_prefix("pre code ") else {
                continue;
            };
            let classes = classes.trim();
            assert!(
                classes.starts_with('.') && classes[1..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.'),
                "unsupported syntax selector `{selector}`",
            );
            selectors.push(classes.split('.').filter(|c| !c.is_empty()).collect());
        }
    }
    selectors
}

/// The classes of `classes` that some matching selector uses, in their original order.
///
/// A compound class selector matches an element if the element has all its classes,
/// so keeping exactly the classes of the selectors that match
/// leaves the same selectors matching, and the same styles applied.
fn styled_classes(classes: &str, selectors: &[Vec<&str>]) -> String {
    let atoms: Vec<&str> = classes.split_ascii_whitespace().collect();
    let mut used = Vec::new();
    for selector in selectors {
        if selector.iter().all(|c| atoms.contains(c)) {
            used.extend(selector.iter().copied());
        }
    }
    let kept: Vec<&str> = atoms.into_iter().filter(|a| used.contains(a)).collect();
    kept.join(" ")
}

/// Rewrite syntect's spans to carry only styled classes, dropping spans left with none.
///
/// The input is highlighted HTML: escaped text, and tags that are not
/// `<span class="...">` are passed through unchanged, as are their contents.
pub fn prune_syntax_classes(html: &str) -> String {
    prune_with(html, &SELECTORS)
}

fn prune_with(html: &str, selectors: &[Vec<&str>]) -> String {
    const OPEN: &str = "<span class=\"";
    const CLOSE: &str = "</span>";

    let mut out = String::with_capacity(html.len() / 2);
    // Whether each open span was kept.
    let mut open = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some(after) = rest.strip_prefix(OPEN)
            && let Some((classes, after)) = after.split_once("\">")
        {
            let kept = styled_classes(classes, selectors);
            if kept.is_empty() {
                open.push(false);
            } else {
                out.push_str(OPEN);
                out.push_str(&kept);
                out.push_str("\">");
                open.push(true);
            }
            rest = after;
        } else if let Some(after) = rest.strip_prefix(CLOSE) {
            if open.pop().expect("spans are balanced") {
                out.push_str(CLOSE);
            }
            rest = after;
        } else {
            // Any other tag, including other spans, is kept, and so is its close.
            if rest.starts_with("<span") {
                open.push(true);
            }
            let end = rest.find('>').map_or(rest.len(), |e| e + 1);
            out.push_str(&rest[..end]);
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
    fn unstyled_spans_are_dropped_and_styled_ones_pruned() {
        let html = concat!(
            r#"<span class="source rust"><span class="meta function rust">"#,
            r#"<span class="entity name function rust">main</span>"#,
            r#"<span class="punctuation section group begin rust">(</span>"#,
            r#"</span></span>"#,
        );
        assert_eq!(
            prune_with(html, &selectors()),
            r#"<span class="entity name function">main</span><span class="punctuation">(</span>"#,
        );
    }

    #[test]
    fn classes_of_every_matching_selector_are_kept() {
        // Both `.punctuation` and `.string` match, and which one wins is the
        // stylesheet's business, so both classes stay.
        let html = r#"<span class="punctuation definition string begin rust">&quot;</span>"#;
        assert_eq!(prune_with(html, &selectors()), r#"<span class="punctuation string">&quot;</span>"#);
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
    fn stylesheet_selectors_parse() {
        let selectors = parse_selectors(crate::assets::SYNTAX_CSS);
        assert!(selectors.contains(&vec!["entity", "name", "function", "macro"]));
        assert!(selectors.contains(&vec!["comment"]));
    }
}
