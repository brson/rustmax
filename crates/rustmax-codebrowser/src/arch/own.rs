//! The ownership trees: what the leading types hold, field by field, as collapsible trees.
//!
//! A field's type, as written, gives its multiplicity: `Vec<ProcessNode>`, `Option<Box<dyn AudioDevice>>`.
//! Fields holding only values, primitives, or types from outside the workspace are folded into one line.
//! A type already expanded in a tree is not expanded again, and traits are leaves.

use super::view::{self, Page, PageKind};
use super::{Arch, Field, Links, NodeId, NodeKind, Role};
use crate::highlight::escape;
use rmx::prelude::*;
use rmx::serde_json::json;
use std::collections::HashSet;
use std::fmt::Write;
use std::path::Path;

const MAX_ROOTS: usize = 30;
const MAX_DEPTH: usize = 6;
/// Levels open when the page loads.
const OPEN_DEPTH: usize = 2;

/// Write the ownership trees to `dir/own.html`.
pub fn write(arch: &Arch, dir: &Path, links: &Links) -> AnyResult<()> {
    let html = page(arch, links);
    let path = dir.join("own.html");
    std::fs::write(&path, html).with_context(|| format!("failed to write {}", path.display()))
}

/// The types with trees: the leading components and data that hold something worth showing.
pub(super) fn roots(arch: &Arch) -> Vec<NodeId> {
    arch.nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| matches!(n.role, Role::Component | Role::Data) && !n.copy)
        .filter(|(_, n)| n.holds.iter().any(|f| !shown_targets(arch, f).is_empty()))
        .take(MAX_ROOTS)
        .map(|(id, _)| id as NodeId)
        .collect()
}

/// The page anchor of a root's tree.
pub(super) fn anchor(id: NodeId) -> String {
    format!("own-{id}")
}

/// The targets of a field worth a branch: workspace types that are not small values.
pub(super) fn shown_targets(arch: &Arch, field: &Field) -> Vec<NodeId> {
    field
        .targets
        .iter()
        .copied()
        .filter(|t| {
            let n = &arch.nodes[*t as usize];
            n.role != Role::Value && !n.copy && n.kind != NodeKind::Function
        })
        .collect()
}

struct Tree<'a> {
    arch: &'a Arch,
    roots: HashSet<NodeId>,
    source_base: Option<&'a str>,
    /// Types expanded so far in the current tree.
    expanded: HashSet<NodeId>,
    out: String,
}

impl Tree<'_> {
    /// A type's name, linking to its own tree if it has one, else to its source.
    fn name(&self, id: NodeId, root: NodeId) -> String {
        let node = &self.arch.nodes[id as usize];
        let class = format!("tn r-{}", node.role.name());
        if id != root && self.roots.contains(&id) {
            return format!(
                r##"<a class="{class}" href="#{}">{}</a>"##,
                anchor(id),
                escape(&node.name)
            );
        }
        match self.source_base {
            Some(base) => format!(
                r#"<a class="{class}" href="{}">{}</a>"#,
                escape(&format!("{base}{}.html#L{}", node.file, node.line + 1)),
                escape(&node.name)
            ),
            None => format!(r#"<span class="{class}">{}</span>"#, escape(&node.name)),
        }
    }

    fn meta(&self, id: NodeId) -> String {
        let node = &self.arch.nodes[id as usize];
        let detail = if node.role == Role::Trait {
            format!("trait, {} implementors", node.metrics.impls)
        } else {
            format!("{} · {}", node.role.name(), node.krate)
        };
        format!(r#" <span class="tm">{}</span>"#, escape(&detail))
    }

    /// The fields of `id` as list items, each with its targets' trees beneath.
    fn fields(&mut self, id: NodeId, root: NodeId, depth: usize) {
        let arch = self.arch;
        let node = &arch.nodes[id as usize];
        let mut plain: Vec<&str> = Vec::new();
        for field in &node.holds {
            let targets = shown_targets(arch, field);
            if targets.is_empty() {
                plain.push(&field.name);
                continue;
            }
            // The end of a queue holds none of its items; they pass through.
            let outer = field.ty.split('<').next().unwrap_or("");
            let end = super::facts::channel_end(outer);
            let badge = match (end, field.shared) {
                (Some(true), _) => r#" <span class="badge">sends</span>"#,
                (Some(false), _) => r#" <span class="badge">receives</span>"#,
                (None, true) => r#" <span class="badge">shared</span>"#,
                (None, false) => "",
            };
            let head = format!(
                r#"<code>{}: {}</code>{badge}"#,
                escape(&field.name),
                escape(&field.ty)
            );
            let leaf = end.is_some();
            if let [one] = targets[..] {
                self.branch(one, root, depth, &head, leaf);
            } else {
                write!(self.out, "<li>{head}<ul>").unwrap();
                for t in targets {
                    self.branch(t, root, depth, "", leaf);
                }
                self.out.push_str("</ul></li>");
            }
        }
        if !plain.is_empty() {
            let more = if plain.len() == 1 {
                "1 plain field".to_string()
            } else {
                format!("{} plain fields", plain.len())
            };
            write!(
                self.out,
                r#"<li class="plain">{more}: {}</li>"#,
                escape(&plain.join(", "))
            )
            .unwrap();
        }
    }

    /// One held type: a leaf, or a collapsible subtree of its own fields.
    ///
    /// Types with trees of their own are leaves linking to them, as are those `leaf` asks for.
    fn branch(&mut self, id: NodeId, root: NodeId, depth: usize, head: &str, leaf: bool) {
        let arch = self.arch;
        let node = &arch.nodes[id as usize];
        let arrow = if head.is_empty() {
            String::new()
        } else {
            format!("{head} ")
        };
        let label = format!("{arrow}{}{}", self.name(id, root), self.meta(id));
        let expandable = node.role != Role::Trait
            && node
                .holds
                .iter()
                .any(|f| !shown_targets(arch, f).is_empty());
        let note = if !expandable || leaf {
            ""
        } else if id != root && self.roots.contains(&id) {
            r#" <span class="tm">(own tree)</span>"#
        } else if id == root || self.expanded.contains(&id) {
            r#" <span class="tm">(shown above)</span>"#
        } else if depth >= MAX_DEPTH {
            r#" <span class="tm">(deeper)</span>"#
        } else {
            self.expanded.insert(id);
            let open = if depth + 1 < OPEN_DEPTH { " open" } else { "" };
            write!(
                self.out,
                "<li><details{open}><summary>{label}</summary><ul>"
            )
            .unwrap();
            self.fields(id, root, depth + 1);
            self.out.push_str("</ul></details></li>");
            return;
        };
        write!(self.out, r#"<li class="leaf">{label}{note}</li>"#).unwrap();
    }
}

fn page(arch: &Arch, links: &Links) -> String {
    let source_base = links.source.as_deref();
    let roots = roots(arch);
    let mut tree = Tree {
        arch,
        roots: roots.iter().copied().collect(),
        source_base,
        expanded: HashSet::new(),
        out: String::new(),
    };
    let mut index = String::new();
    for id in &roots {
        let node = &arch.nodes[*id as usize];
        write!(
            index,
            r##"<li><a href="#{}"><i class="sw r-{}"></i>{}</a></li>"##,
            anchor(*id),
            node.role.name(),
            escape(&node.name)
        )
        .unwrap();
    }
    for id in &roots {
        let node = &arch.nodes[*id as usize];
        tree.expanded.clear();
        tree.expanded.insert(*id);
        write!(
            tree.out,
            r#"<section class="tree" id="{}"><h2>{}{}</h2>"#,
            anchor(*id),
            tree.name(*id, *id),
            tree.meta(*id)
        )
        .unwrap();
        if let Some(summary) = &node.summary {
            write!(tree.out, r#"<p class="note">{}</p>"#, escape(summary)).unwrap();
        }
        tree.out.push_str("<ul>");
        tree.fields(*id, *id, 0);
        tree.out.push_str("</ul></section>");
    }
    let canvas = format!(
        r#"<div class="own"><nav class="roots"><h2>Types</h2><ul>{index}</ul></nav><div class="trees">{}</div></div>"#,
        tree.out
    );
    let footer = r#"  <div class="legend">
    <span class="key">Each field shows its type as written, which says how many it holds.</span>
    <span class="key"><span class="badge">shared</span> held through <code>Arc</code>, <code>Rc</code>, or a lock</span>
    <span class="key">Fields of plain values and outside types are folded.</span>
  </div>"#;
    view::shell(
        arch,
        Page {
            kind: PageKind::Ownership,
            controls: "",
            canvas: &canvas,
            footer,
            hint: "",
            items: &json!([]),
            home: links.home.as_deref(),
        },
    )
}
