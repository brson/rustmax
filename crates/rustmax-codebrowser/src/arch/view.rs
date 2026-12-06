//! The concept map: a page showing the leading traits, components, and data,
//! and how they relate.
//!
//! The map shows a fixed budget of nodes per role. Implementors of a shown
//! trait that are not themselves shown collapse into one family node.
//! Owners sit above what they hold, implementors above their traits,
//! and a trait above the traits adapted to it.

use super::{Arch, EdgeKind, Links, NodeId, Role};
use crate::graph::{self, LayerEdge};
use crate::highlight::escape;
use rmx::prelude::*;
use rmx::serde_json::{self, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;

const CSS: &str = include_str!("../../assets/arch.css");
const JS: &str = include_str!("../../assets/arch.js");

const NODE_HEIGHT: f64 = 40.0;
const V_GAP: f64 = 56.0;
const PADDING: f64 = 14.0;
const TITLE_CHAR: f64 = 8.2;
const SUBTITLE_CHAR: f64 = 6.1;
const MAX_ROW_WIDTH: f64 = 1400.0;
/// Implementors not shown get a family box when there are at least this many.
const MIN_FAMILY: usize = 3;

/// How many nodes of each role the map shows.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    pub traits: usize,
    pub components: usize,
    pub data: usize,
}

impl Default for Budget {
    fn default() -> Budget {
        Budget {
            traits: 10,
            components: 14,
            data: 8,
        }
    }
}

/// A box on the map.
#[derive(Debug, PartialEq)]
enum Item {
    Node(NodeId),
    /// Implementors of a shown trait that are not shown themselves.
    Family {
        of: NodeId,
        members: Vec<NodeId>,
    },
}

#[derive(Debug, PartialEq)]
struct MapEdge {
    from: usize,
    to: usize,
    kind: EdgeKind,
}

#[derive(Debug)]
struct Map {
    items: Vec<Item>,
    edges: Vec<MapEdge>,
}

/// Write the concept map page to `dir/index.html`.
pub fn write(arch: &Arch, dir: &Path, budget: Budget, links: &Links) -> AnyResult<()> {
    let map = select(arch, budget);
    let html = page(arch, &map, links);
    std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let path = dir.join("index.html");
    std::fs::write(&path, html).with_context(|| format!("failed to write {}", path.display()))
}

/// The nodes with a box of their own on the concept map.
pub(super) fn shown_nodes(arch: &Arch, budget: Budget) -> HashSet<NodeId> {
    select(arch, budget)
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Node(id) => Some(*id),
            Item::Family { .. } => None,
        })
        .collect()
}

fn select(arch: &Arch, budget: Budget) -> Map {
    let mut items: Vec<Item> = arch.key_nodes(budget).into_iter().map(Item::Node).collect();
    let index: HashMap<NodeId, usize> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| match item {
            Item::Node(id) => Some((*id, i)),
            Item::Family { .. } => None,
        })
        .collect();

    // Edges between shown nodes. Bounds and signatures are only drawn from traits,
    // as supertraits and interface types, and only where nothing stronger joins the pair.
    let mut pairs: BTreeMap<(usize, usize), Vec<EdgeKind>> = BTreeMap::new();
    for e in &arch.edges {
        let (Some(&from), Some(&to)) = (index.get(&e.from), index.get(&e.to)) else {
            continue;
        };
        pairs.entry((from, to)).or_default().push(e.kind);
    }
    let mut edges = Vec::new();
    for ((from, to), kinds) in pairs {
        let strong = kinds.iter().any(|k| {
            matches!(
                k,
                EdgeKind::Owns | EdgeKind::Shares | EdgeKind::Implements | EdgeKind::Adapts
            )
        });
        for kind in &kinds {
            let keep = match kind {
                EdgeKind::Bound => {
                    let traits = [from, to].iter().all(|i| match items[*i] {
                        Item::Node(id) => arch.nodes[id as usize].role == Role::Trait,
                        Item::Family { .. } => false,
                    });
                    traits && !strong
                }
                // A trait's signatures name the types of its interface.
                EdgeKind::Signature => match items[from] {
                    Item::Node(id) => arch.nodes[id as usize].role == Role::Trait && !strong,
                    Item::Family { .. } => false,
                },
                _ => true,
            };
            if keep {
                edges.push(MapEdge {
                    from,
                    to,
                    kind: *kind,
                });
            }
        }
    }

    let shown_traits: Vec<(usize, NodeId)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| match item {
            Item::Node(id) if arch.nodes[*id as usize].role == Role::Trait => Some((i, *id)),
            _ => None,
        })
        .collect();
    for (trait_index, trait_id) in shown_traits {
        let members: Vec<NodeId> = arch
            .edges
            .iter()
            .filter(|e| {
                e.to == trait_id && e.kind == EdgeKind::Implements && !index.contains_key(&e.from)
            })
            .map(|e| e.from)
            .collect();
        if members.len() >= MIN_FAMILY {
            edges.push(MapEdge {
                from: items.len(),
                to: trait_index,
                kind: EdgeKind::Implements,
            });
            items.push(Item::Family {
                of: trait_id,
                members,
            });
        }
    }
    Map { items, edges }
}

/// Layout edges: every structural edge points from the upper item to the lower,
/// with edges closing a cycle left unlayered.
fn layer_edges(map: &Map) -> Vec<LayerEdge> {
    let n = map.items.len();
    let mut down: Vec<(usize, usize)> = Vec::new();
    for e in &map.edges {
        match e.kind {
            EdgeKind::Owns
            | EdgeKind::Shares
            | EdgeKind::Implements
            | EdgeKind::Bound
            | EdgeKind::Signature => down.push((e.from, e.to)),
            EdgeKind::Adapts => down.push((e.to, e.from)),
            EdgeKind::Uses => {}
        }
    }

    // Depth-first from items in rank order; an edge to an item still on the stack closes a cycle.
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (k, (from, to)) in down.iter().enumerate() {
        if from != to {
            out[*from].push(k);
        }
    }
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        Open,
        Done,
    }
    let mut state = vec![State::New; n];
    let mut back = vec![false; down.len()];
    for root in 0..n {
        if state[root] != State::New {
            continue;
        }
        let mut stack = vec![(root, 0usize)];
        state[root] = State::Open;
        while let Some((node, next)) = stack.last_mut() {
            if let Some(&k) = out[*node].get(*next) {
                *next += 1;
                let to = down[k].1;
                match state[to] {
                    State::New => {
                        state[to] = State::Open;
                        stack.push((to, 0));
                    }
                    State::Open => back[k] = true,
                    State::Done => {}
                }
            } else {
                state[*node] = State::Done;
                stack.pop();
            }
        }
    }

    let mut edges: Vec<LayerEdge> = down
        .iter()
        .zip(back)
        .map(|((from, to), back)| LayerEdge {
            from: *from,
            to: *to,
            layered: !back,
        })
        .collect();
    for e in map.edges.iter().filter(|e| e.kind == EdgeKind::Uses) {
        edges.push(LayerEdge {
            from: e.from,
            to: e.to,
            layered: false,
        });
    }
    edges
}

struct Label {
    title: String,
    subtitle: String,
    class: &'static str,
}

fn label(arch: &Arch, item: &Item) -> Label {
    match item {
        Item::Node(id) => {
            let node = &arch.nodes[*id as usize];
            let role = node.role.name();
            Label {
                title: node.name.clone(),
                subtitle: format!("{role} · {}", node.krate),
                class: role,
            }
        }
        Item::Family { of, members } => Label {
            title: format!("{} more", members.len()),
            subtitle: format!("implementors of {}", arch.nodes[*of as usize].name),
            class: "family",
        },
    }
}

fn kind_name(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Implements => "implements",
        EdgeKind::Adapts => "adapts",
        EdgeKind::Owns => "owns",
        EdgeKind::Shares => "shares",
        EdgeKind::Bound => "bound",
        EdgeKind::Signature => "signature",
        EdgeKind::Uses => "uses",
    }
}

fn svg(arch: &Arch, map: &Map) -> String {
    let labels: Vec<Label> = map.items.iter().map(|i| label(arch, i)).collect();
    let widths: Vec<f64> = labels
        .iter()
        .map(|l| {
            let title = l.title.chars().count() as f64 * TITLE_CHAR;
            let subtitle = l.subtitle.chars().count() as f64 * SUBTITLE_CHAR;
            title.max(subtitle) + 2.0 * PADDING
        })
        .collect();
    // Rank order, so ties in a row put the more important item first.
    let keys: Vec<String> = (0..map.items.len()).map(|i| format!("{i:05}")).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    let layout = graph::layered(
        &widths,
        &keys,
        &layer_edges(map),
        NODE_HEIGHT,
        V_GAP,
        Some(MAX_ROW_WIDTH),
    );

    let mut s = String::new();
    let (w, h) = (layout.width, layout.height + 24.0);
    write!(s, r#"<svg id="map" xmlns="http://www.w3.org/2000/svg" width="{w:.0}" height="{h:.0}" viewBox="0 -24 {w:.0} {h:.0}" data-width="{w:.0}" data-height="{h:.0}">"#).unwrap();
    s.push_str(concat!(
        "<defs>",
        r#"<marker id="m-arrow" viewBox="0 0 10 10" refX="10" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path class="mk-fill" d="M0 0L10 5L0 10z"/></marker>"#,
        r#"<marker id="m-tri" viewBox="0 0 12 12" refX="12" refY="6" markerWidth="10" markerHeight="10" orient="auto-start-reverse"><path class="mk-hollow" d="M1 1L11 6L1 11z"/></marker>"#,
        r#"<marker id="m-diamond" viewBox="0 0 14 10" refX="0" refY="5" markerWidth="12" markerHeight="9" orient="auto"><path class="mk-fill" d="M0 5L7 0L14 5L7 10z"/></marker>"#,
        r#"<marker id="m-odiamond" viewBox="0 0 14 10" refX="0" refY="5" markerWidth="12" markerHeight="9" orient="auto"><path class="mk-hollow" d="M1 5L7 1L13 5L7 9z"/></marker>"#,
        "</defs>",
    ));

    s.push_str(r#"<g class="edges">"#);
    for e in &map.edges {
        let (fx, fy, fw) = layout.boxes[e.from];
        let (tx, ty, tw) = layout.boxes[e.to];
        let (x1, x2) = (fx + fw / 2.0, tx + tw / 2.0);
        let d = if (fy - ty).abs() < 1.0 {
            // Same row: an arc over the top.
            let lift = 28.0 + (x2 - x1).abs() / 8.0;
            format!(
                "M{x1:.1} {fy:.1}C{x1:.1} {c:.1} {x2:.1} {c:.1} {x2:.1} {ty:.1}",
                c = fy - lift
            )
        } else {
            let (y1, y2) = if ty > fy {
                (fy + NODE_HEIGHT, ty)
            } else {
                (fy, ty + NODE_HEIGHT)
            };
            let bend = (y2 - y1) / 2.0;
            format!(
                "M{x1:.1} {y1:.1}C{x1:.1} {c1:.1} {x2:.1} {c2:.1} {x2:.1} {y2:.1}",
                c1 = y1 + bend,
                c2 = y2 - bend
            )
        };
        let markers = match e.kind {
            EdgeKind::Implements => r#" marker-end="url(#m-tri)""#,
            EdgeKind::Owns => r#" marker-start="url(#m-diamond)" marker-end="url(#m-arrow)""#,
            EdgeKind::Shares => r#" marker-start="url(#m-odiamond)" marker-end="url(#m-arrow)""#,
            _ => r#" marker-end="url(#m-arrow)""#,
        };
        let kind = kind_name(e.kind);
        write!(
            s,
            r#"<path class="e e-{kind}" data-from="{}" data-to="{}" d="{d}"{markers}/>"#,
            e.from, e.to
        )
        .unwrap();
    }
    s.push_str("</g>");

    s.push_str(r#"<g class="nodes">"#);
    for (i, (l, (x, y, w))) in labels.iter().zip(&layout.boxes).enumerate() {
        write!(
            s,
            r#"<g class="n r-{class}" data-id="{i}" transform="translate({x:.1} {y:.1})"><rect class="box" width="{w:.1}" height="{NODE_HEIGHT}" rx="4"/><rect class="bar" width="4" height="{NODE_HEIGHT}" rx="2"/><text class="t1" x="{PADDING}" y="17">{title}</text><text class="t2" x="{PADDING}" y="32">{subtitle}</text></g>"#,
            class = l.class,
            title = escape(&l.title),
            subtitle = escape(&l.subtitle),
        )
        .unwrap();
    }
    s.push_str("</g></svg>");
    s
}

/// What the side panel shows for each item, as JSON for the page script.
fn panel_data(arch: &Arch, map: &Map, links: &Links) -> Value {
    let source_base = links.source.as_deref();
    let shown: HashMap<NodeId, usize> = map
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| match item {
            Item::Node(id) => Some((*id, i)),
            Item::Family { .. } => None,
        })
        .collect();
    let href = |id: NodeId| {
        let node = &arch.nodes[id as usize];
        source_base.map(|base| format!("{base}{}.html#L{}", node.file, node.line + 1))
    };
    let link = |id: NodeId| json!([arch.nodes[id as usize].name, shown.get(&id), href(id)]);

    let items: Vec<Value> = map
        .items
        .iter()
        .map(|item| match item {
            Item::Node(id) => node_panel(arch, *id, &link, &href, links),
            Item::Family { of, members } => {
                let mut by_dir: BTreeMap<String, Vec<Value>> = BTreeMap::new();
                for m in members {
                    by_dir.entry(super::report::family_dir(&arch.nodes[*m as usize].file)).or_default().push(link(*m));
                }
                let groups: Vec<Value> = by_dir
                    .into_iter()
                    .map(|(dir, links)| json!({ "title": dir, "total": links.len(), "links": links }))
                    .collect();
                json!({
                    "name": format!("{} more implementors", members.len()),
                    "path": arch.nodes[*of as usize].path,
                    "role": "family",
                    "summary": format!("Implementors of {} not shown on the map, by directory.", arch.nodes[*of as usize].name),
                    "groups": groups,
                })
            }
        })
        .collect();
    json!(items)
}

/// What the side panel shows for a node: its summary, why it ranked, where it runs, and its relations.
///
/// `link` renders a related node for the panel script, and `href` gives a node's source link.
pub(super) fn node_panel(
    arch: &Arch,
    id: NodeId,
    link: &dyn Fn(NodeId) -> Value,
    href: &dyn Fn(NodeId) -> Option<String>,
    links: &Links,
) -> Value {
    let node = &arch.nodes[id as usize];
    let mut groups: Vec<Value> = Vec::new();
    let outgoing = [
        (EdgeKind::Implements, "implements"),
        (EdgeKind::Adapts, "adapts to"),
        (EdgeKind::Owns, "holds"),
        (EdgeKind::Shares, "shares"),
        (EdgeKind::Bound, "bounded by"),
        (EdgeKind::Uses, "uses"),
    ];
    let incoming = [
        (EdgeKind::Implements, "implemented by"),
        (EdgeKind::Adapts, "adapted from"),
        (EdgeKind::Owns, "held by"),
        (EdgeKind::Shares, "shared by"),
        (EdgeKind::Bound, "bounds"),
        (EdgeKind::Uses, "used by"),
    ];
    for (dir_out, list) in [(true, &outgoing), (false, &incoming)] {
        for (kind, title) in list.iter() {
            let mut related: Vec<(u32, NodeId)> = arch
                .edges
                .iter()
                .filter(|e| e.kind == *kind && if dir_out { e.from == id } else { e.to == id })
                .map(|e| (e.count, if dir_out { e.to } else { e.from }))
                .collect();
            if related.is_empty() {
                continue;
            }
            // Most referenced first for uses, otherwise by rank.
            related.sort_by_key(|(count, other)| (std::cmp::Reverse(*count), *other));
            let total = related.len();
            let links: Vec<Value> = related
                .iter()
                .take(16)
                .map(|(_, other)| link(*other))
                .collect();
            groups.push(json!({ "title": title, "total": total, "links": links }));
        }
    }
    let runs: Vec<&str> = node
        .contexts
        .iter()
        .map(|c| arch.exec.contexts[*c as usize].name.as_str())
        .collect();
    json!({
        "node": id,
        "doc": links.docs.get(&node.path),
        "name": node.name,
        "path": node.path,
        "role": node.role.name(),
        "crate": node.krate,
        "summary": node.summary,
        "href": href(id),
        "loc": format!("{}:{}", node.file, node.line + 1),
        "why": super::report::reasons(node),
        "runs": runs,
        "tree": super::own::roots(arch).contains(&id).then(|| format!("own.html#{}", super::own::anchor(id))),
        "groups": groups,
    })
}

/// The pages of the site, in navigation order.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum PageKind {
    System,
    Concepts,
    Execution,
    Spines,
    Ownership,
}

impl PageKind {
    const ALL: [PageKind; 5] = [
        PageKind::System,
        PageKind::Concepts,
        PageKind::Execution,
        PageKind::Spines,
        PageKind::Ownership,
    ];

    fn file(self) -> &'static str {
        match self {
            PageKind::System => "system.html",
            PageKind::Concepts => "index.html",
            PageKind::Execution => "exec.html",
            PageKind::Spines => "spine.html",
            PageKind::Ownership => "own.html",
        }
    }

    fn title(self) -> &'static str {
        match self {
            PageKind::System => "system map",
            PageKind::Concepts => "concept map",
            PageKind::Execution => "execution",
            PageKind::Spines => "call spines",
            PageKind::Ownership => "ownership",
        }
    }

    /// Whether the page is a map of boxes, with zoom and a side panel.
    fn is_map(self) -> bool {
        !matches!(self, PageKind::Ownership | PageKind::Spines)
    }
}

/// The parts of a page that differ between views.
pub(super) struct Page<'a> {
    pub kind: PageKind,
    pub controls: &'a str,
    pub canvas: &'a str,
    pub footer: &'a str,
    pub hint: &'a str,
    /// Panel data, one entry per box.
    pub items: &'a Value,
    /// The site the pages are part of, linked from the header.
    pub home: Option<&'a str>,
}

/// The workspace's name, for titles: the crate the others are named after.
pub(super) fn workspace_title(arch: &Arch) -> &str {
    let names: Vec<&str> = arch.crates.iter().map(|c| c.name.as_str()).collect();
    let prefixes = |name: &str| {
        names
            .iter()
            .filter(|n| {
                n.strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with(['-', '_']))
            })
            .count()
    };
    names
        .iter()
        .copied()
        .max_by_key(|n| (prefixes(n), std::cmp::Reverse(n.len())))
        .unwrap_or("workspace")
}

/// A complete page around a view: header with navigation, canvas, side panel, footer, and script.
pub(super) fn shell(arch: &Arch, page: Page) -> String {
    let data = serde_json::to_string(page.items).expect("JSON values serialize");
    // Keep `</script>` in strings from ending the script element.
    let data = data.replace("</", "<\\/");
    let title = escape(workspace_title(arch));
    let view = page.kind.title();
    let nav: Vec<String> = PageKind::ALL
        .iter()
        .map(|k| {
            if *k == page.kind {
                format!("<b>{}</b>", k.title())
            } else {
                format!(r#"<a href="{}">{}</a>"#, k.file(), k.title())
            }
        })
        .collect();
    let mut nav = nav.join(" ");
    if let Some(home) = page.home {
        nav = format!(r#"<a href="{}">docs and source</a> | {nav}"#, escape(home));
    }
    let (zoom, panel, script) = if page.kind.is_map() {
        (
            r#"<span class="zoom"><button data-zoom="out" title="Zoom out">-</button><button data-zoom="fit" title="Fit to width">fit</button><button data-zoom="in" title="Zoom in">+</button></span>"#,
            format!(
                r#"<aside id="panel"><p class="hint">{}</p></aside>"#,
                page.hint
            ),
            format!("<script>const ITEMS = {data};</script>\n<script>{JS}</script>"),
        )
    } else {
        ("", String::new(), String::new())
    };
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title} {view}</title>
<style>{CSS}</style>
</head>
<body>
<header>
  <h1>{title} <span>{view}</span></h1>
  <nav>{nav}</nav>
  <div class="controls">
    {controls}
    {zoom}
  </div>
</header>
<main>
  <div id="canvas">{canvas}</div>
  {panel}
</main>
<footer>
{footer}
</footer>
{script}
</body>
</html>
"#,
        controls = page.controls,
        canvas = page.canvas,
        footer = page.footer,
    )
}

fn page(arch: &Arch, map: &Map, links: &Links) -> String {
    let source_base = links.source.as_deref();
    let mut table = String::new();
    for node in arch
        .nodes
        .iter()
        .filter(|n| matches!(n.role, Role::Trait | Role::Component | Role::Data))
        .take(150)
    {
        let name = match source_base {
            Some(base) => format!(
                r#"<a href="{}">{}</a>"#,
                escape(&format!("{base}{}.html#L{}", node.file, node.line + 1)),
                escape(&node.name)
            ),
            None => escape(&node.name),
        };
        write!(
            table,
            "<tr><td>{name}</td><td>{}</td><td>{}</td><td class=\"num\">{:.1}</td><td>{}</td></tr>",
            node.role.name(),
            escape(&node.krate),
            node.score,
            escape(&super::report::reasons(node)),
        )
        .unwrap();
    }
    let controls = r#"<label><input type="checkbox" data-kind="implements" checked> implements</label>
    <label><input type="checkbox" data-kind="adapts" checked> adapts</label>
    <label><input type="checkbox" data-kind="owns" checked> owns</label>
    <label><input type="checkbox" data-kind="shares" checked> shares</label>
    <label><input type="checkbox" data-kind="bound" checked> supertrait</label>
    <label><input type="checkbox" data-kind="signature" checked> in signature</label>
    <label><input type="checkbox" data-kind="uses"> uses</label>"#;
    let footer = format!(
        r#"  <div class="legend">
    <span class="key"><i class="sw r-trait"></i>trait</span>
    <span class="key"><i class="sw r-component"></i>component: implements or holds behavior</span>
    <span class="key"><i class="sw r-data"></i>data</span>
    <span class="key"><i class="sw r-family"></i>collapsed implementors</span>
    <span class="key"><svg width="44" height="12"><path class="e e-implements" d="M2 6H32" marker-end="url(#m-tri)"/></svg>implements</span>
    <span class="key"><svg width="44" height="12"><path class="e e-adapts" d="M2 6H34" marker-end="url(#m-arrow)"/></svg>adapts (lower trait becomes upper)</span>
    <span class="key"><svg width="44" height="12"><path class="e e-owns" d="M12 6H36"/><path class="mk-fill" d="M0 6L6 2L12 6L6 10z"/></svg>owns (owner above)</span>
    <span class="key"><svg width="44" height="12"><path class="e e-shares" d="M12 6H36"/><path class="mk-hollow" d="M1 6L6 2.5L11 6L6 9.5z"/></svg>shares (Arc, locks)</span>
    <span class="key"><svg width="44" height="12"><path class="e e-signature" d="M2 6H34" marker-end="url(#m-arrow)"/></svg>trait's methods take or return</span>
  </div>
  <details>
    <summary>All ranked traits, components, and data</summary>
    <table>
      <thead><tr><th>name</th><th>role</th><th>crate</th><th class="num">score</th><th>why</th></tr></thead>
      <tbody>{table}</tbody>
    </table>
  </details>"#
    );
    shell(
        arch,
        Page {
            kind: PageKind::Concepts,
            controls,
            canvas: &svg(arch, map),
            footer: &footer,
            hint: "Select a box to see what it is and how it relates to the rest.",
            home: links.home.as_deref(),
            items: &panel_data(arch, map, links),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::{Edge, Node, NodeKind, rank::Metrics};

    fn node(name: &str, role: Role) -> Node {
        Node {
            path: format!("a::{name}"),
            name: name.to_string(),
            kind: if role == Role::Trait {
                NodeKind::Trait
            } else {
                NodeKind::Struct
            },
            krate: "a".to_string(),
            file: format!("a/src/{name}.rs"),
            line: 0,
            public: true,
            summary: None,
            loose_refs: 0,
            copy: false,
            fields: 2,
            role,
            score: 0.0,
            metrics: Metrics::default(),
            contexts: Vec::new(),
            context: None,
            holds: Vec::new(),
        }
    }

    fn arch() -> Arch {
        let edge = |from, to, kind| Edge {
            from,
            to,
            kind,
            count: 1,
        };
        Arch {
            target_directory: Default::default(),
            crates: Vec::new(),
            crate_deps: Vec::new(),
            nodes: vec![
                node("Device", Role::Trait),
                node("Engine", Role::Component),
                node("Node", Role::Component),
                node("Processor", Role::Trait),
                node("Osc", Role::Component),
                node("Filter", Role::Component),
                node("Delay", Role::Component),
            ],
            edges: vec![
                edge(1, 2, EdgeKind::Owns),
                edge(2, 0, EdgeKind::Owns),
                // A cycle back up.
                edge(0, 1, EdgeKind::Uses),
                edge(2, 1, EdgeKind::Owns),
                edge(3, 0, EdgeKind::Adapts),
                edge(4, 3, EdgeKind::Implements),
                edge(5, 3, EdgeKind::Implements),
                edge(6, 3, EdgeKind::Implements),
            ],
            exec: Default::default(),
        }
    }

    #[test]
    fn unshown_implementors_collapse_into_a_family() {
        let arch = arch();
        let map = select(
            &arch,
            Budget {
                traits: 2,
                components: 2,
                data: 0,
            },
        );
        assert_eq!(map.items.len(), 5);
        assert_eq!(
            map.items[4],
            Item::Family {
                of: 3,
                members: vec![4, 5, 6]
            }
        );
        assert!(map.edges.contains(&MapEdge {
            from: 4,
            to: 1,
            kind: EdgeKind::Implements
        }));
    }

    #[test]
    fn owners_above_owned_and_adapted_traits_below() {
        let arch = arch();
        let map = select(
            &arch,
            Budget {
                traits: 2,
                components: 2,
                data: 0,
            },
        );
        let edges = layer_edges(&map);
        let widths = vec![50.0; map.items.len()];
        let keys: Vec<String> = (0..map.items.len()).map(|i| i.to_string()).collect();
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let layout = graph::layered(&widths, &keys, &edges, NODE_HEIGHT, V_GAP, None);
        let y = |i: usize| layout.boxes[i].1;
        // Items: 0 Device, 1 Processor, 2 Engine, 3 Node, 4 family.
        assert!(y(2) < y(3), "Engine above the Node it owns");
        assert!(y(3) < y(0), "Node above the Device it owns");
        assert!(y(0) < y(1), "Device above the Processor adapted to it");
        assert!(y(4) < y(1), "implementors above their trait");
        // Node owns Engine back: one of the two edges is left out of the layering.
        assert_eq!(
            edges
                .iter()
                .filter(|e| !e.layered && (e.from, e.to) == (3, 2))
                .count(),
            1
        );
    }

    #[test]
    fn page_escapes_script_ends() {
        let mut arch = arch();
        arch.nodes[0].summary = Some("Ends </script> early.".to_string());
        let map = select(&arch, Budget::default());
        let html = page(&arch, &map, &Links::default());
        assert!(!html.contains("Ends </script>"));
    }
}
