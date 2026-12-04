//! Removing template indentation from rendered HTML.

/// Strip leading whitespace from every line, and drop blank lines, outside `<pre>`.
///
/// Templates are indented for reading, and their control tags leave blank lines.
/// Across hundreds of thousands of pages that is a fifth of the output.
/// Outside `<pre>` a line's leading whitespace collapses into the line break
/// before it, so removing it changes nothing on the page.
/// Inside `<pre>` it is content, and lines are kept as they are.
pub fn compact_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut pre_depth = 0usize;
    for line in html.split_inclusive('\n') {
        let kept = if pre_depth > 0 { line } else { line.trim_start() };
        if !kept.is_empty() {
            out.push_str(kept);
        }
        pre_depth = pre_depth_after(line, pre_depth);
    }
    out
}

/// The `<pre>` nesting depth at the end of `line`, given the depth at its start.
fn pre_depth_after(line: &str, mut depth: usize) -> usize {
    let mut rest = line;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        if let Some(after) = rest.strip_prefix("pre") {
            if after.starts_with(['>', ' ', '\t', '\n']) {
                depth += 1;
            }
        } else if let Some(after) = rest.strip_prefix("/pre") {
            if after.starts_with(['>', ' ', '\t', '\n']) {
                depth = depth.saturating_sub(1);
            }
        }
    }
    depth
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indentation_and_blank_lines_are_removed() {
        let html = "<main>\n    <h1>Title</h1>\n\n        \n    <p>Text\n    more</p>\n</main>\n";
        assert_eq!(compact_html(html), "<main>\n<h1>Title</h1>\n<p>Text\nmore</p>\n</main>\n");
    }

    #[test]
    fn pre_content_is_kept() {
        let html = concat!(
            "    <section>\n",
            "        <pre><code>impl Foo\n",
            "where\n",
            "    A: Copy,\n",
            "\n",
            "    B: Clone,</code></pre>\n",
            "        <p>after</p>\n",
        );
        assert_eq!(compact_html(html), concat!(
            "<section>\n",
            "<pre><code>impl Foo\n",
            "where\n",
            "    A: Copy,\n",
            "\n",
            "    B: Clone,</code></pre>\n",
            "<p>after</p>\n",
        ));
    }

    #[test]
    fn pre_with_attributes_and_similar_tags() {
        let html = "<pre class=\"x\">a\n  b</pre>\n  <preface>\n  c\n";
        assert_eq!(compact_html(html), "<pre class=\"x\">a\n  b</pre>\n<preface>\nc\n");
    }

    #[test]
    fn nested_pre_closes_at_the_outer_end() {
        let html = "<pre>a\n<pre>b\n  c</pre>\n  d</pre>\n  e\n";
        assert_eq!(compact_html(html), "<pre>a\n<pre>b\n  c</pre>\n  d</pre>\ne\n");
    }
}
