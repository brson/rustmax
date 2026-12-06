//! The system map: the workspace's crates, grouped into subsystems,
//! each crate showing its leading exports and each dependency labeled with what crosses it.
//!
//! Dependencies come from the graph's edges between items of different crates,
//! not from manifests, so they are dependencies the code actually uses.
//! Crates connected by dependencies form a subsystem.
//! Each subsystem is laid out on its own, dependents above dependencies,
//! with dependencies implied by others left undrawn.

use super::view::{self, Page, PageKind};
use super::{Arch, Links, NodeId, Role};
use crate::graph::{self, LayerEdge};
use crate::highlight::escape;
use rmx::prelude::*;
use rmx::serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

const NODE_HEIGHT: f64 = 40.0;
const V_GAP: f64 = 64.0;
const PADDING: f64 = 14.0;
const TITLE_CHAR: f64 = 8.2;
const SUBTITLE_CHAR: f64 = 6.1;
const LABEL_CHAR: f64 = 6.0;
/// Subsystems wrap onto a new row past this width.
const MAX_WIDTH: f64 = 2600.0;
const FRAME_PAD: f64 = 20.0;
const FRAME_HEADER: f64 = 30.0;
const FRAME_GAP: f64 = 40.0;
/// Exports named on a crate's box, and items named on a dependency.
const BOX_EXPORTS: usize = 3;
const EDGE_ITEMS: usize = 2;

/// A dependency between crates: the items of `to` that `from` uses, best ranked first.
pub(super) struct Dep {
    pub from: usize,
    pub to: usize,
    pub items: Vec<NodeId>,
    /// Whether a path through other crates implies it.
    pub implied: bool,
}

pub(super) struct System {
    pub crates: Vec<String>,
    pub deps: Vec<Dep>,
    /// Groups of crate indexes, largest first.
    pub subsystems: Vec<Vec<usize>>,
}

/// Write the system map to `dir/system.html`.
pub fn write(arch: &Arch, dir: &Path, links: &Links) -> AnyResult<()> {
    let system = build(arch);
    let html = page(arch, &system, links);
    let path = dir.join("system.html");
    std::fs::write(&path, html).with_context(|| format!("failed to write {}", path.display()))
}

pub(super) fn build(arch: &Arch) -> System {
    let crates: Vec<String> = arch.crates.iter().map(|c| c.name.clone()).collect();
    let index: BTreeMap<&str, usize> = crates
        .iter()
        .enumerate()
        .map(|(i, c)| (c.as_str(), i))
        .collect();
    let mut deps: Vec<Dep> = arch
        .crate_deps
        .iter()
        .filter_map(|d| {
            Some(Dep {
                from: *index.get(d.from.as_str())?,
                to: *index.get(d.to.as_str())?,
                items: d.items.clone(),
                implied: false,
            })
        })
        .collect();

    // A dependency is implied if its target is reachable through another dependency.
    let n = crates.len();
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for d in &deps {
        out[d.from].push(d.to);
    }
    for d in &mut deps {
        let mut seen = vec![false; n];
        let mut stack: Vec<usize> = out[d.from].iter().copied().filter(|t| *t != d.to).collect();
        while let Some(c) = stack.pop() {
            if c == d.to {
                d.implied = true;
                break;
            }
            if !std::mem::replace(&mut seen[c], true) {
                stack.extend(&out[c]);
            }
        }
    }

    // Subsystems: connected components, ignoring direction.
    let mut group: Vec<usize> = (0..n).collect();
    fn root(group: &mut [usize], mut c: usize) -> usize {
        while group[c] != c {
            group[c] = group[group[c]];
            c = group[c];
        }
        c
    }
    for d in &deps {
        let (a, b) = (root(&mut group, d.from), root(&mut group, d.to));
        group[a.max(b)] = a.min(b);
    }
    let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for c in 0..n {
        let r = root(&mut group, c);
        by_root.entry(r).or_default().push(c);
    }
    // Crates alone share one group of standalone crates, last.
    let (mut subsystems, alone): (Vec<Vec<usize>>, Vec<Vec<usize>>) =
        by_root.into_values().partition(|g| g.len() > 1);
    subsystems.sort_by_key(|g| std::cmp::Reverse(g.len()));
    let alone: Vec<usize> = alone.into_iter().flatten().collect();
    if !alone.is_empty() {
        subsystems.push(alone);
    }
    System {
        crates,
        deps,
        subsystems,
    }
}

/// A subsystem's name: its crate with the shortest name, or "standalone" for crates on their own.
pub(super) fn subsystem_name<'a>(system: &'a System, members: &[usize]) -> &'a str {
    let connected = system.deps.iter().any(|d| members.contains(&d.from));
    if !connected {
        return "standalone";
    }
    let names: Vec<&str> = members.iter().map(|c| system.crates[*c].as_str()).collect();
    // The first word most of the crates' names share, like `synth4` for `synth4-core` and `synth4-dsp`,
    // or else the shortest name.
    let mut words: BTreeMap<&str, usize> = BTreeMap::new();
    for n in &names {
        *words
            .entry(n.split(['-', '_']).next().unwrap_or(n))
            .or_default() += 1;
    }
    if let Some((word, count)) = words.into_iter().max_by_key(|(_, count)| *count)
        && count * 2 > names.len()
    {
        return word;
    }
    names
        .into_iter()
        .min_by_key(|n| (n.len(), *n))
        .unwrap_or("")
}

/// A crate's leading exports: its best-ranked items that other crates use.
pub(super) fn exports(arch: &Arch, krate: &str) -> Vec<NodeId> {
    // A binary exports nothing.
    if !arch.crates.iter().any(|c| c.name == krate && c.lib) {
        return Vec::new();
    }
    arch.nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.krate == krate && n.metrics.user_crates > 0 && n.role != Role::Value)
        .take(BOX_EXPORTS)
        .map(|(id, _)| id as NodeId)
        .collect()
}

fn names(arch: &Arch, ids: &[NodeId], max: usize) -> String {
    let shown: Vec<&str> = ids
        .iter()
        .take(max)
        .map(|id| arch.nodes[*id as usize].name.as_str())
        .collect();
    let more = ids.len().saturating_sub(max);
    let more = if more > 0 {
        format!(", +{more}")
    } else {
        String::new()
    };
    format!("{}{more}", shown.join(", "))
}

fn svg(arch: &Arch, system: &System) -> String {
    let subtitles: Vec<String> = system
        .crates
        .iter()
        .map(|c| names(arch, &exports(arch, c), BOX_EXPORTS))
        .collect();
    let widths: Vec<f64> = system
        .crates
        .iter()
        .zip(&subtitles)
        .map(|(c, sub)| {
            (c.chars().count() as f64 * TITLE_CHAR).max(sub.chars().count() as f64 * SUBTITLE_CHAR)
                + 2.0 * PADDING
        })
        .collect();

    // Each subsystem's layout, then the subsystems side by side, wrapping when wide.
    let mut boxes: Vec<(f64, f64, f64)> = vec![(0.0, 0.0, 0.0); system.crates.len()];
    let mut frames: Vec<(f64, f64, f64, f64, String)> = Vec::new();
    let (mut x, mut y, mut row_h, mut width) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for members in &system.subsystems {
        let local: BTreeMap<usize, usize> =
            members.iter().enumerate().map(|(i, c)| (*c, i)).collect();
        let edges: Vec<LayerEdge> = system
            .deps
            .iter()
            .filter(|d| !d.implied)
            .filter_map(|d| {
                Some(LayerEdge {
                    from: *local.get(&d.from)?,
                    to: *local.get(&d.to)?,
                    layered: true,
                })
            })
            .collect();
        let w: Vec<f64> = members.iter().map(|c| widths[*c]).collect();
        let keys: Vec<&str> = members.iter().map(|c| system.crates[*c].as_str()).collect();
        let layout = graph::layered(&w, &keys, &edges, NODE_HEIGHT, V_GAP, None);
        let (fw, fh) = (
            layout.width + 2.0 * FRAME_PAD,
            layout.height + FRAME_HEADER + FRAME_PAD,
        );
        if x > 0.0 && x + fw > MAX_WIDTH {
            x = 0.0;
            y += row_h + FRAME_GAP;
            row_h = 0.0;
        }
        for (i, c) in members.iter().enumerate() {
            let (bx, by, bw) = layout.boxes[i];
            boxes[*c] = (x + FRAME_PAD + bx, y + FRAME_HEADER + by, bw);
        }
        let title = format!(
            "{} · {} crates",
            subsystem_name(system, members),
            members.len()
        );
        frames.push((x, y, fw, fh, title));
        x += fw + FRAME_GAP;
        width = width.max(x - FRAME_GAP);
        row_h = row_h.max(fh);
    }
    let height = y + row_h;

    let mut s = String::new();
    write!(s, r#"<svg id="map" xmlns="http://www.w3.org/2000/svg" width="{width:.0}" height="{height:.0}" viewBox="0 0 {width:.0} {height:.0}" data-width="{width:.0}" data-height="{height:.0}">"#).unwrap();
    s.push_str(r#"<defs><marker id="m-arrow" viewBox="0 0 10 10" refX="10" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path class="mk-fill" d="M0 0L10 5L0 10z"/></marker></defs>"#);
    for (fx, fy, fw, fh, title) in &frames {
        write!(
            s,
            r#"<g class="frame" transform="translate({fx:.1} {fy:.1})"><rect width="{fw:.1}" height="{fh:.1}" rx="8"/><text x="{FRAME_PAD}" y="20">{}</text></g>"#,
            escape(title)
        )
        .unwrap();
    }

    // Dependencies point down, from dependent to dependency, labeled with what they use.
    let mut labels = String::new();
    s.push_str(r#"<g class="edges">"#);
    for d in system.deps.iter().filter(|d| !d.implied) {
        let (fx, fy, fw) = boxes[d.from];
        let (tx, ty, tw) = boxes[d.to];
        let (x1, x2) = (fx + fw / 2.0, tx + tw / 2.0);
        let (y1, y2) = if ty > fy {
            (fy + NODE_HEIGHT, ty)
        } else {
            (fy, ty + NODE_HEIGHT)
        };
        let bend = (y2 - y1) / 2.0;
        let path = format!(
            "M{x1:.1} {y1:.1}C{x1:.1} {:.1} {x2:.1} {:.1} {x2:.1} {y2:.1}",
            y1 + bend,
            y2 - bend
        );
        let label = names(arch, &d.items, EDGE_ITEMS);
        let lw = label.chars().count() as f64 * LABEL_CHAR + 10.0;
        let (lx, ly) = ((x1 + x2) / 2.0, (y1 + y2) / 2.0);
        write!(s, r#"<path class="e e-dep" data-from="{}" data-to="{}" d="{path}" marker-end="url(#m-arrow)"/>"#, d.from, d.to).unwrap();
        // Labels go above every edge, so no edge crosses one.
        write!(
            labels,
            r#"<g class="e wire" data-from="{}" data-to="{}"><rect class="wl-bg" x="{:.1}" y="{:.1}" width="{lw:.1}" height="15" rx="3"/><text class="wl" x="{lx:.1}" y="{:.1}" text-anchor="middle">{}</text></g>"#,
            d.from,
            d.to,
            lx - lw / 2.0,
            ly - 7.5,
            ly + 4.0,
            escape(&label)
        )
        .unwrap();
    }
    s.push_str("</g>");
    // Labels show for the selected crate, or all of them when asked.
    write!(s, r#"<g class="labels">{labels}</g>"#).unwrap();

    s.push_str(r#"<g class="nodes">"#);
    for (i, (name, subtitle)) in system.crates.iter().zip(&subtitles).enumerate() {
        let (x, y, w) = boxes[i];
        write!(
            s,
            r#"<g class="n r-crate" data-id="{i}" transform="translate({x:.1} {y:.1})"><rect class="box" width="{w:.1}" height="{NODE_HEIGHT}" rx="4"/><rect class="bar" width="4" height="{NODE_HEIGHT}" rx="2"/><text class="t1" x="{PADDING}" y="17">{}</text><text class="t2" x="{PADDING}" y="32">{}</text></g>"#,
            escape(name),
            escape(subtitle)
        )
        .unwrap();
    }
    s.push_str("</g></svg>");
    s
}

fn panel_data(arch: &Arch, system: &System, links: &Links) -> Value {
    let source_base = links.source.as_deref();
    let href = |id: NodeId| {
        let node = &arch.nodes[id as usize];
        source_base.map(|base| format!("{base}{}.html#L{}", node.file, node.line + 1))
    };
    let link = |id: NodeId| json!([arch.nodes[id as usize].name, Value::Null, href(id)]);
    let items: Vec<Value> = system
        .crates
        .iter()
        .enumerate()
        .map(|(c, name)| {
            let mut groups: Vec<Value> = Vec::new();
            let exported = exports(arch, name);
            if !exported.is_empty() {
                let links: Vec<Value> = exported.iter().map(|id| link(*id)).collect();
                groups.push(
                    json!({ "title": "leading exports", "total": links.len(), "links": links }),
                );
            }
            for (outgoing, verb) in [(true, "uses from"), (false, "used by")] {
                for d in system
                    .deps
                    .iter()
                    .filter(|d| if outgoing { d.from == c } else { d.to == c })
                {
                    let other = if outgoing { d.to } else { d.from };
                    let links: Vec<Value> = d.items.iter().take(12).map(|id| link(*id)).collect();
                    let title = format!("{verb} {}", system.crates[other]);
                    groups.push(json!({ "title": title, "total": d.items.len(), "links": links }));
                }
            }
            let summary = arch
                .crates
                .iter()
                .find(|k| &k.name == name)
                .and_then(|k| k.summary.clone());
            json!({
                "name": name,
                "path": name,
                "role": "crate",
                "summary": summary,
                "groups": groups,
            })
        })
        .collect();
    json!(items)
}

fn page(arch: &Arch, system: &System, links: &Links) -> String {
    let footer = r#"  <div class="legend">
    <span class="key"><i class="sw r-crate"></i>crate, with its leading exports</span>
    <span class="key"><svg width="44" height="12"><path class="e e-dep" d="M2 6H34" marker-end="url(#m-arrow)"/></svg>uses, labeled with the leading items used</span>
    <span class="key">Dependencies implied through other crates are not drawn; the panel lists them all.</span>
  </div>"#;
    view::shell(
        arch,
        Page {
            kind: PageKind::System,
            controls: r#"<label><input type="checkbox" data-kind="labels"> label every dependency</label>"#,
            canvas: &svg(arch, system),
            footer,
            hint: "Select a crate to see what it exports, what it uses, and from whom.",
            home: links.home.as_deref(),
            items: &panel_data(arch, system, links),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::{CrateDep, CrateInfo, Node, NodeKind, rank::Metrics};

    fn node(name: &str, krate: &str) -> Node {
        Node {
            path: format!("{krate}::{name}"),
            name: name.to_string(),
            kind: NodeKind::Struct,
            krate: krate.to_string(),
            file: String::new(),
            line: 0,
            public: true,
            summary: None,
            loose_refs: 0,
            copy: false,
            fields: 2,
            role: Role::Component,
            score: 0.0,
            metrics: Metrics::default(),
            contexts: Vec::new(),
            context: None,
            holds: Vec::new(),
        }
    }

    #[test]
    fn subsystems_and_implied_dependencies() {
        let krate = |name: &str| CrateInfo {
            name: name.to_string(),
            summary: None,
            lib: true,
        };
        let dep = |from: &str, to: &str| CrateDep {
            from: from.to_string(),
            to: to.to_string(),
            items: vec![0],
        };
        let arch = Arch {
            target_directory: Default::default(),
            crates: vec![
                krate("app"),
                krate("core"),
                krate("db"),
                krate("engine"),
                krate("tool"),
            ],
            // app uses engine and core; engine uses core. db and tool stand apart.
            crate_deps: vec![
                dep("app", "engine"),
                dep("app", "core"),
                dep("engine", "core"),
            ],
            nodes: vec![node("Core", "core")],
            edges: Vec::new(),
            exec: Default::default(),
        };
        let system = build(&arch);
        assert_eq!(system.subsystems, [vec![0, 1, 3], vec![2, 4]]);
        assert_eq!(subsystem_name(&system, &system.subsystems[0]), "app");
        let named = |names: &[&str]| System {
            crates: names.iter().map(|n| n.to_string()).collect(),
            deps: vec![Dep {
                from: 0,
                to: 1,
                items: Vec::new(),
                implied: false,
            }],
            subsystems: Vec::new(),
        };
        let synth = named(&["synth-core", "synth-dsp", "loudness"]);
        assert_eq!(subsystem_name(&synth, &[0, 1, 2]), "synth");
        assert_eq!(subsystem_name(&system, &system.subsystems[1]), "standalone");
        let implied: Vec<(usize, usize)> = system
            .deps
            .iter()
            .filter(|d| d.implied)
            .map(|d| (d.from, d.to))
            .collect();
        assert_eq!(implied, [(0, 1)]);
    }
}
