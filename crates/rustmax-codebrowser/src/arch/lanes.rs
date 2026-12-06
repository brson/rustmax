//! The execution view: a lane per context, the leading nodes that run in each,
//! and the channels between them, with the trait lifecycles beneath.

use super::view::{self, Page, PageKind};
use super::{Arch, ChannelKind, ContextKind, Lifecycle, LifecycleMethod, Links, NodeId, Role};
use crate::highlight::escape;
use rmx::prelude::*;
use rmx::serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;

/// Nodes per lane, besides the channel ends it must show.
const LANE_BUDGET: usize = 7;
const MAX_LANES: usize = 6;
const MAX_WIRES: usize = 12;
/// Wires drawn for one channel: the leading pair of holders stands for the rest.
const WIRES_PER_CHANNEL: usize = 1;
const MAX_LIFECYCLES: usize = 8;

const NODE_HEIGHT: f64 = 40.0;
const ROW_GAP: f64 = 20.0;
const HEADER: f64 = 56.0;
const LANE_PAD: f64 = 12.0;
/// The narrowest gap between lanes, and the room either side of a channel label in a gap.
const MIN_GAP: f64 = 60.0;
const LABEL_MARGIN: f64 = 30.0;
const LABEL_SPACING: f64 = 20.0;
const PADDING: f64 = 14.0;
const TITLE_CHAR: f64 = 8.2;
const SUBTITLE_CHAR: f64 = 6.1;
const LABEL_CHAR: f64 = 6.6;

struct Lane {
    /// The contexts, or none for the lane of nodes several contexts run.
    ///
    /// Callbacks one workspace function runs share a lane, like the jobs a pool runs.
    contexts: Vec<u32>,
    nodes: Vec<NodeId>,
}

/// A channel drawn between two boxes, as indexes into the boxes.
struct Wire {
    from: usize,
    to: usize,
    label: String,
    kind: ChannelKind,
}

struct Lanes {
    lanes: Vec<Lane>,
    /// Every box, as `(node, lane)`, lane by lane.
    boxes: Vec<(NodeId, usize)>,
    wires: Vec<Wire>,
}

/// Write the execution page to `dir/exec.html`.
pub fn write(arch: &Arch, dir: &Path, links: &Links) -> AnyResult<()> {
    let lanes = select(arch);
    let html = page(arch, &lanes, links);
    let path = dir.join("exec.html");
    std::fs::write(&path, html).with_context(|| format!("failed to write {}", path.display()))
}

/// The nodes with a box in some lane.
pub(super) fn shown_nodes(arch: &Arch) -> HashSet<NodeId> {
    select(arch).boxes.iter().map(|(id, _)| *id).collect()
}

fn select(arch: &Arch) -> Lanes {
    let exec = &arch.exec;
    // The caller's context first, then those with the most channels to other contexts,
    // then those whose leading nodes rank highest.
    let mut crossings = vec![0usize; exec.contexts.len()];
    for ch in &exec.channels {
        let mut touched: BTreeSet<u32> = BTreeSet::new();
        let ends: Vec<Option<u32>> = ch
            .senders
            .iter()
            .chain(&ch.receivers)
            .map(|id| arch.nodes[*id as usize].context)
            .collect();
        for a in &ends {
            if let Some(c) = a
                && ends.iter().any(|b| b != a)
            {
                touched.insert(*c);
            }
        }
        for c in touched {
            crossings[c as usize] += 1;
        }
    }
    let mut weight = vec![0.0f64; exec.contexts.len()];
    let mut taken = vec![0usize; exec.contexts.len()];
    for node in arch
        .nodes
        .iter()
        .filter(|n| n.role != Role::Value && !n.copy)
    {
        if let Some(c) = node.context
            && taken[c as usize] < 5
        {
            weight[c as usize] += node.score;
            taken[c as usize] += 1;
        }
    }
    // Callbacks are grouped by the function that runs them; other contexts stand alone.
    let mut groups: Vec<Vec<u32>> = Vec::new();
    let mut by_spawner: HashMap<&str, usize> = HashMap::new();
    for c in (1..exec.contexts.len() as u32).filter(|c| exec.contexts[*c as usize].reach > 0) {
        let ctx = &exec.contexts[c as usize];
        match (ctx.kind, ctx.via.as_deref()) {
            (ContextKind::Callback, Some(via)) => match by_spawner.get(via) {
                Some(g) => groups[*g].push(c),
                None => {
                    by_spawner.insert(via, groups.len());
                    groups.push(vec![c]);
                }
            },
            _ => groups.push(vec![c]),
        }
    }
    let sum =
        |values: &[f64], group: &[u32]| group.iter().map(|c| values[*c as usize]).sum::<f64>();
    let crossings: Vec<f64> = crossings.iter().map(|n| *n as f64).collect();
    groups.sort_by(|a, b| {
        sum(&crossings, b)
            .total_cmp(&sum(&crossings, a))
            .then(sum(&weight, b).total_cmp(&sum(&weight, a)))
    });
    groups.insert(0, vec![0]);
    groups.truncate(MAX_LANES);
    let mut lanes: Vec<Lane> = groups
        .iter()
        .map(|g| Lane {
            contexts: g.clone(),
            nodes: Vec::new(),
        })
        .collect();
    lanes.push(Lane {
        contexts: Vec::new(),
        nodes: Vec::new(),
    });
    let shared_lane = lanes.len() - 1;
    let lane_of = |id: NodeId| -> Option<usize> {
        let node = &arch.nodes[id as usize];
        match node.context {
            Some(c) => groups.iter().position(|g| g.contains(&c)),
            None if node.contexts.len() > 1 => Some(shared_lane),
            None => None,
        }
    };

    // Channels between lanes, as node pairs; their ends must be shown.
    let mut pairs: Vec<(NodeId, NodeId, String, ChannelKind)> = Vec::new();
    for ch in &exec.channels {
        let candidates: Vec<(NodeId, NodeId)> = match ch.kind {
            ChannelKind::Queue => ch
                .senders
                .iter()
                .flat_map(|s| ch.receivers.iter().map(move |r| (*s, *r)))
                .collect(),
            ChannelKind::SharedMemory => ch
                .senders
                .iter()
                .enumerate()
                .flat_map(|(i, a)| ch.senders[i + 1..].iter().map(move |b| (*a, *b)))
                .collect(),
        };
        let label = format!("{} · {}", short_item(&ch.item), short_family(&ch.family));
        let crossing = candidates
            .into_iter()
            .filter(|(a, b)| match (lane_of(*a), lane_of(*b)) {
                (Some(la), Some(lb)) => la != lb,
                _ => false,
            });
        for (a, b) in crossing.take(WIRES_PER_CHANNEL) {
            pairs.push((a, b, label.clone(), ch.kind));
        }
    }
    pairs.truncate(MAX_WIRES);

    let mut required: Vec<BTreeSet<NodeId>> = vec![BTreeSet::new(); lanes.len()];
    for (a, b, _, _) in &pairs {
        for id in [a, b] {
            required[lane_of(*id).expect("crossing pairs have lanes")].insert(*id);
        }
    }
    for (lane, req) in lanes.iter_mut().zip(&required) {
        lane.nodes.extend(req.iter().copied());
    }
    // Then the leading nodes of each lane, in rank order.
    let mut counts: Vec<usize> = required.iter().map(BTreeSet::len).collect();
    for (id, node) in arch.nodes.iter().enumerate() {
        let id = id as NodeId;
        if node.copy || node.role == Role::Value {
            continue;
        }
        let Some(lane) = lane_of(id) else { continue };
        if counts[lane] < LANE_BUDGET && !required[lane].contains(&id) {
            lanes[lane].nodes.push(id);
            counts[lane] += 1;
        }
    }
    // The shared lane goes beside the lane it has the most channels with,
    // preferring started contexts, since those are what run shared code.
    let mut wires_with = vec![0usize; lanes.len()];
    for (a, b, _, _) in &pairs {
        let (la, lb) = (
            lane_of(*a).expect("crossing pairs have lanes"),
            lane_of(*b).expect("crossing pairs have lanes"),
        );
        if la == shared_lane {
            wires_with[lb] += 1;
        } else if lb == shared_lane {
            wires_with[la] += 1;
        }
    }
    let best = |lanes: std::ops::Range<usize>| {
        lanes
            .rev()
            .max_by_key(|l| wires_with[*l])
            .filter(|l| wires_with[*l] > 0)
    };
    let beside = best(1..shared_lane).or_else(|| best(0..1));
    if let Some(beside) = beside {
        let shared = lanes.pop().expect("the shared lane is last");
        lanes.insert(beside + 1, shared);
    }
    // A lane whose contexts run nothing of their own, like jobs running code the caller runs too,
    // shows where they start.
    let mut placed: BTreeSet<NodeId> = lanes.iter().flat_map(|l| l.nodes.iter().copied()).collect();
    for lane in lanes.iter_mut().filter(|l| l.nodes.is_empty()) {
        let entries = lane
            .contexts
            .iter()
            .flat_map(|c| &exec.contexts[*c as usize].entry_nodes);
        for id in entries {
            if lane.nodes.len() < LANE_BUDGET && placed.insert(*id) {
                lane.nodes.push(*id);
            }
        }
    }
    lanes.retain(|l| !l.nodes.is_empty());

    // Channel ends first, ordered to face the ends they connect to in lanes to the left.
    let partners: HashMap<NodeId, Vec<NodeId>> =
        pairs.iter().fold(HashMap::new(), |mut m, (a, b, _, _)| {
            m.entry(*a).or_insert_with(Vec::new).push(*b);
            m.entry(*b).or_insert_with(Vec::new).push(*a);
            m
        });
    let mut position: HashMap<NodeId, f64> = HashMap::new();
    for lane in &mut lanes {
        let key = |id: &NodeId| -> (u8, f64, NodeId) {
            let placed: Vec<f64> = partners
                .get(id)
                .into_iter()
                .flatten()
                .filter_map(|p| position.get(p).copied())
                .collect();
            match (partners.contains_key(id), placed.is_empty()) {
                (true, false) => (0, placed.iter().sum::<f64>() / placed.len() as f64, *id),
                (true, true) => (1, 0.0, *id),
                (false, _) => (2, 0.0, *id),
            }
        };
        let mut keyed: Vec<((u8, f64, NodeId), NodeId)> =
            lane.nodes.iter().map(|id| (key(id), *id)).collect();
        keyed.sort_by(|a, b| {
            a.0.0
                .cmp(&b.0.0)
                .then(a.0.1.total_cmp(&b.0.1))
                .then(a.0.2.cmp(&b.0.2))
        });
        lane.nodes = keyed.into_iter().map(|(_, id)| id).collect();
        for (i, id) in lane.nodes.iter().enumerate() {
            position.insert(*id, i as f64);
        }
    }

    let boxes: Vec<(NodeId, usize)> = lanes
        .iter()
        .enumerate()
        .flat_map(|(l, lane)| lane.nodes.iter().map(move |id| (*id, l)))
        .collect();
    let index: HashMap<NodeId, usize> = boxes
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (*id, i))
        .collect();
    let wires = pairs
        .into_iter()
        .filter_map(|(a, b, label, kind)| {
            Some(Wire {
                from: *index.get(&a)?,
                to: *index.get(&b)?,
                label,
                kind,
            })
        })
        .collect();
    Lanes {
        lanes,
        boxes,
        wires,
    }
}

/// The last segments of an item type as written, enough to name it.
fn short_item(item: &str) -> &str {
    item.rsplit("::").next().unwrap_or(item)
}

/// A channel family without its crate's internal module, like `mpsc` for `futures_channel::mpsc`.
fn short_family(family: &str) -> &str {
    family.rsplit("::").next().unwrap_or(family)
}

/// A lane's title and subtitle.
fn lane_heading(arch: &Arch, lane: &Lane) -> (String, String) {
    match lane.contexts[..] {
        [] => ("shared".to_string(), "run by several contexts".to_string()),
        [first, ..] if lane.contexts.len() > 1 => {
            let ctx = &arch.exec.contexts[first as usize];
            let via = ctx.via.as_deref().unwrap_or("");
            let starters: BTreeSet<&str> = lane
                .contexts
                .iter()
                .filter_map(|c| arch.exec.contexts[*c as usize].spawner)
                .map(|n| arch.nodes[n as usize].name.as_str())
                .collect();
            let from = match starters.len() {
                1 => format!("from {}", starters.first().expect("one")),
                n => format!("from {n} places"),
            };
            (format!("{} callbacks via {via}", lane.contexts.len()), from)
        }
        [c, ..] => {
            let ctx = &arch.exec.contexts[c as usize];
            match ctx.kind {
                ContextKind::Caller => {
                    (ctx.name.clone(), "not started by the workspace".to_string())
                }
                kind => {
                    let via = ctx
                        .via
                        .as_deref()
                        .map(|v| format!(" via {v}"))
                        .unwrap_or_default();
                    (ctx.name.clone(), format!("{}{via}", kind.name()))
                }
            }
        }
    }
}

/// A node's box text: its name, with the module for free functions, and its role and crate.
fn box_text(arch: &Arch, id: NodeId) -> (String, String) {
    let node = &arch.nodes[id as usize];
    let title = if node.role == Role::Function {
        let mut parts = node.path.rsplit("::");
        match (parts.next(), parts.next()) {
            (Some(name), Some(module)) => format!("{module}::{name}"),
            _ => node.name.clone(),
        }
    } else {
        node.name.clone()
    };
    (title, format!("{} · {}", node.role.name(), node.krate))
}

fn text_width(title: &str, subtitle: &str) -> f64 {
    (title.chars().count() as f64 * TITLE_CHAR).max(subtitle.chars().count() as f64 * SUBTITLE_CHAR)
        + 2.0 * PADDING
}

fn svg(arch: &Arch, lanes: &Lanes) -> String {
    let n_lanes = lanes.lanes.len();
    let headings: Vec<(String, String)> =
        lanes.lanes.iter().map(|l| lane_heading(arch, l)).collect();
    // Every box in a lane is as wide as the lane.
    let lane_w: Vec<f64> = (0..n_lanes)
        .map(|l| {
            let (title, subtitle) = &headings[l];
            let widest = lanes
                .boxes
                .iter()
                .filter(|(_, bl)| *bl == l)
                .map(|(id, _)| {
                    let (t, s) = box_text(arch, *id);
                    text_width(&t, &s)
                })
                .fold(text_width(title, subtitle), f64::max);
            widest + 2.0 * LANE_PAD
        })
        .collect();
    let rows = lanes.lanes.iter().map(|l| l.nodes.len()).max().unwrap_or(0) as f64;
    let height = HEADER + rows * (NODE_HEIGHT + ROW_GAP) + LANE_PAD;

    let mut row_in_lane = vec![0usize; n_lanes];
    let box_y: Vec<f64> = lanes
        .boxes
        .iter()
        .map(|(_, l)| {
            let row = row_in_lane[*l];
            row_in_lane[*l] += 1;
            HEADER + row as f64 * (NODE_HEIGHT + ROW_GAP)
        })
        .collect();

    // Where each wire meets its boxes: ends on the same side of a box are spread along it.
    let rightward = |w: &Wire| lanes.boxes[w.from].1 < lanes.boxes[w.to].1;
    let mut ends: HashMap<(usize, bool), Vec<usize>> = HashMap::new();
    for (w, wire) in lanes.wires.iter().enumerate() {
        let right = rightward(wire);
        ends.entry((wire.from, right)).or_default().push(w);
        ends.entry((wire.to, !right)).or_default().push(w);
    }
    let anchor_y = |b: usize, right: bool, w: usize| -> f64 {
        let list = &ends[&(b, right)];
        let k = list
            .iter()
            .position(|x| *x == w)
            .expect("each wire end is listed");
        box_y[b] + NODE_HEIGHT * (k + 1) as f64 / (list.len() + 1) as f64
    };

    let spans_lanes = |w: &Wire| lanes.boxes[w.from].1.abs_diff(lanes.boxes[w.to].1) > 1;
    let gutter = |y: f64| {
        let pitch = NODE_HEIGHT + ROW_GAP;
        let k = ((y - HEADER + ROW_GAP / 2.0) / pitch)
            .round()
            .clamp(1.0, rows);
        HEADER + k * pitch - ROW_GAP / 2.0
    };
    // Each wire's label sits in the gap beside its sender, facing the receiver.
    // Labels in a gap are stacked so they do not overlap.
    let gap_of = |w: &Wire| {
        let l = lanes.boxes[w.from].1;
        if rightward(w) { l } else { l - 1 }
    };
    let label_w: Vec<f64> = lanes
        .wires
        .iter()
        .map(|w| w.label.chars().count() as f64 * LABEL_CHAR + 12.0)
        .collect();
    let mut gap_w = vec![MIN_GAP; n_lanes.saturating_sub(1)];
    for (w, wire) in lanes.wires.iter().enumerate() {
        let g = gap_of(wire);
        gap_w[g] = gap_w[g].max(label_w[w] + 2.0 * LABEL_MARGIN);
    }
    let mut label_y = vec![0.0; lanes.wires.len()];
    for g in 0..gap_w.len() {
        let mut in_gap: Vec<(f64, usize)> = lanes
            .wires
            .iter()
            .enumerate()
            .filter(|(_, w)| gap_of(w) == g)
            .map(|(i, w)| {
                let right = rightward(w);
                let mid = (anchor_y(w.from, right, i) + anchor_y(w.to, !right, i)) / 2.0;
                // A wire passing other lanes runs along the gutter between their rows.
                let want = if spans_lanes(w) { gutter(mid) } else { mid };
                (want, i)
            })
            .collect();
        in_gap.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut last = f64::NEG_INFINITY;
        for (want, i) in in_gap {
            let y = want.max(last + LABEL_SPACING);
            label_y[i] = y;
            last = y;
        }
    }
    let mut lane_x = Vec::with_capacity(n_lanes);
    let mut x = 0.0;
    for (l, w) in lane_w.iter().enumerate() {
        lane_x.push(x);
        x += w + gap_w.get(l).copied().unwrap_or(0.0);
    }
    let width = x;
    let height = height.max(label_y.iter().fold(0.0, |a: f64, b| a.max(*b)) + 20.0);
    let box_x = |b: usize| lane_x[lanes.boxes[b].1] + LANE_PAD;
    let box_w = |b: usize| lane_w[lanes.boxes[b].1] - 2.0 * LANE_PAD;

    let mut s = String::new();
    write!(s, r#"<svg id="map" xmlns="http://www.w3.org/2000/svg" width="{width:.0}" height="{height:.0}" viewBox="0 0 {width:.0} {height:.0}" data-width="{width:.0}" data-height="{height:.0}">"#).unwrap();
    s.push_str(r#"<defs><marker id="m-arrow" viewBox="0 0 10 10" refX="10" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path class="mk-fill" d="M0 0L10 5L0 10z"/></marker></defs>"#);

    for (l, lane) in lanes.lanes.iter().enumerate() {
        let (title, subtitle) = &headings[l];
        let shared = if lane.contexts.is_empty() {
            " lane-shared"
        } else {
            ""
        };
        write!(
            s,
            r#"<g class="lane{shared}" transform="translate({:.1} 0)"><rect width="{:.1}" height="{height:.1}" rx="6"/><text class="lt1" x="{LANE_PAD}" y="22">{}</text><text class="lt2" x="{LANE_PAD}" y="39">{}</text></g>"#,
            lane_x[l],
            lane_w[l],
            escape(title),
            escape(subtitle),
        )
        .unwrap();
    }

    s.push_str(r#"<g class="edges">"#);
    for (w, wire) in lanes.wires.iter().enumerate() {
        let right = rightward(wire);
        let dir = if right { 1.0 } else { -1.0 };
        let (y1, y2, ly) = (
            anchor_y(wire.from, right, w),
            anchor_y(wire.to, !right, w),
            label_y[w],
        );
        let x1 = if right {
            box_x(wire.from) + box_w(wire.from)
        } else {
            box_x(wire.from)
        };
        let x2 = if right {
            box_x(wire.to)
        } else {
            box_x(wire.to) + box_w(wire.to)
        };
        let g = gap_of(wire);
        let center = lane_x[g] + lane_w[g] + gap_w[g] / 2.0;
        let (near, far) = (
            center - dir * label_w[w] / 2.0,
            center + dir * label_w[w] / 2.0,
        );
        // Run straight to the gap beside the receiver, then turn into it.
        let to_lane = lanes.boxes[wire.to].1;
        let turn = if !spans_lanes(wire) {
            far
        } else if right {
            lane_x[to_lane] - gap_w[to_lane - 1] / 2.0
        } else {
            lane_x[to_lane] + lane_w[to_lane] + gap_w[to_lane] / 2.0
        };
        let (m1, m2) = ((x1 + near) / 2.0, (turn + x2) / 2.0);
        let d = format!(
            "M{x1:.1} {y1:.1}C{m1:.1} {y1:.1} {m1:.1} {ly:.1} {near:.1} {ly:.1}L{turn:.1} {ly:.1}C{m2:.1} {ly:.1} {m2:.1} {y2:.1} {x2:.1} {y2:.1}"
        );
        let (class, markers) = match wire.kind {
            ChannelKind::Queue => ("e-queue", r#" marker-end="url(#m-arrow)""#),
            ChannelKind::SharedMemory => ("e-shm", ""),
        };
        write!(
            s,
            r#"<g class="e wire" data-from="{}" data-to="{}"><path class="{class}" d="{d}"{markers}/><rect class="wl-bg" x="{:.1}" y="{:.1}" width="{:.1}" height="16" rx="3"/><text class="wl" x="{center:.1}" y="{:.1}" text-anchor="middle">{}</text></g>"#,
            wire.from,
            wire.to,
            center - label_w[w] / 2.0,
            ly - 8.0,
            label_w[w],
            ly + 4.0,
            escape(&wire.label),
        )
        .unwrap();
    }
    s.push_str("</g>");

    s.push_str(r#"<g class="nodes">"#);
    for (i, (id, _)) in lanes.boxes.iter().enumerate() {
        let (title, subtitle) = box_text(arch, *id);
        write!(
            s,
            r#"<g class="n r-{class}" data-id="{i}" transform="translate({x:.1} {y:.1})"><rect class="box" width="{w:.1}" height="{NODE_HEIGHT}" rx="4"/><rect class="bar" width="4" height="{NODE_HEIGHT}" rx="2"/><text class="t1" x="{PADDING}" y="17">{title}</text><text class="t2" x="{PADDING}" y="32">{subtitle}</text></g>"#,
            class = arch.nodes[*id as usize].role.name(),
            x = box_x(i),
            y = box_y[i],
            w = box_w(i),
            title = escape(&title),
            subtitle = escape(&subtitle),
        )
        .unwrap();
    }
    s.push_str("</g></svg>");
    s
}

/// Which contexts call each method of the leading traits, as a table with a column per lane.
fn lifecycles(arch: &Arch, lanes: &Lanes) -> String {
    let shown: Vec<&Lifecycle> = arch
        .exec
        .lifecycles
        .iter()
        .filter(|l| super::report::shows_lifecycle(arch, l))
        .take(MAX_LIFECYCLES)
        .collect();
    // A column for each lane whose contexts call some method shown.
    let calls =
        |m: &LifecycleMethod, lane: &Lane| lane.contexts.iter().any(|c| m.contexts.contains(c));
    let columns: Vec<&Lane> = lanes
        .lanes
        .iter()
        .filter(|lane| {
            shown
                .iter()
                .any(|l| l.methods.iter().any(|m| calls(m, lane)))
        })
        .collect();
    let mut s = String::new();
    s.push_str(r#"<section class="below"><h2>Trait lifecycles</h2><p class="note">Which contexts call each method, following calls from where each context starts, through trait methods to their implementations.</p><table class="life"><thead><tr><th>method</th>"#);
    for lane in &columns {
        write!(s, "<th>{}</th>", escape(&lane_heading(arch, lane).0)).unwrap();
    }
    s.push_str("</tr></thead><tbody>");
    for l in shown {
        write!(
            s,
            r#"<tr class="trait"><td colspan="{}">{}</td></tr>"#,
            columns.len() + 1,
            escape(&arch.nodes[l.trait_ as usize].name)
        )
        .unwrap();
        for m in &l.methods {
            let class = if m.receiver { "" } else { r#" class="assoc""# };
            write!(s, "<tr{class}><td>{}</td>", escape(&m.name)).unwrap();
            for lane in &columns {
                let cell = if calls(m, lane) {
                    r#"<i class="dot" title="called"></i>"#
                } else {
                    ""
                };
                write!(s, "<td>{cell}</td>").unwrap();
            }
            s.push_str("</tr>");
        }
    }
    s.push_str("</tbody></table></section>");
    s
}

/// Every context found, with where it starts.
fn context_table(arch: &Arch, links: &Links) -> String {
    let source_base = links.source.as_deref();
    let mut s = String::new();
    for ctx in &arch.exec.contexts {
        let site = match (&ctx.file, source_base) {
            (Some(file), Some(base)) => format!(
                r#"<a href="{}">{}:{}</a>"#,
                escape(&format!("{base}{file}.html#L{}", ctx.line + 1)),
                escape(file),
                ctx.line + 1
            ),
            (Some(file), None) => format!("{}:{}", escape(file), ctx.line + 1),
            (None, _) => String::new(),
        };
        let spawner = ctx
            .spawner
            .map(|n| escape(&arch.nodes[n as usize].name))
            .unwrap_or_default();
        write!(
            s,
            r#"<tr><td>{}</td><td>{}</td><td>{}</td><td>{spawner}</td><td>{site}</td><td class="num">{}</td><td>{}</td></tr>"#,
            escape(&ctx.name),
            ctx.kind.name(),
            escape(ctx.via.as_deref().unwrap_or("")),
            ctx.reach,
            escape(&ctx.entries.join(", ")),
        )
        .unwrap();
    }
    s
}

fn panel_data(arch: &Arch, lanes: &Lanes, links: &Links) -> Value {
    let source_base = links.source.as_deref();
    let shown: HashMap<NodeId, usize> = lanes
        .boxes
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (*id, i))
        .collect();
    let href = |id: NodeId| {
        let node = &arch.nodes[id as usize];
        source_base.map(|base| format!("{base}{}.html#L{}", node.file, node.line + 1))
    };
    let link = |id: NodeId| json!([arch.nodes[id as usize].name, shown.get(&id), href(id)]);
    let items: Vec<Value> = lanes
        .boxes
        .iter()
        .map(|(id, _)| view::node_panel(arch, *id, &link, &href, links))
        .collect();
    json!(items)
}

fn page(arch: &Arch, lanes: &Lanes, links: &Links) -> String {
    let canvas = format!("{}{}", svg(arch, lanes), lifecycles(arch, lanes));
    let footer = format!(
        r#"  <div class="legend">
    <span class="key"><i class="sw lane-key"></i>context: a thread, task, callback, or process the code starts</span>
    <span class="key"><svg width="44" height="12"><path class="e e-queue" d="M2 6H34" marker-end="url(#m-arrow)"/></svg>queue, sender to receiver</span>
    <span class="key"><svg width="44" height="12"><path class="e e-shm" d="M2 6H38"/></svg>shared memory</span>
  </div>
  <details>
    <summary>All contexts found</summary>
    <table>
      <thead><tr><th>context</th><th>kind</th><th>via</th><th>in</th><th>started at</th><th class="num">reach</th><th>enters</th></tr></thead>
      <tbody>{}</tbody>
    </table>
  </details>"#,
        context_table(arch, links)
    );
    view::shell(
        arch,
        Page {
            kind: PageKind::Execution,
            controls: "",
            canvas: &canvas,
            footer: &footer,
            hint: "Each lane is a context the code runs in. Select a box to see what it is and where else it runs.",
            home: links.home.as_deref(),
            items: &panel_data(arch, lanes, links),
        },
    )
}
