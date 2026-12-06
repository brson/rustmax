//! Scoring nodes by how much of the design they carry.
//!
//! The signals, roughly in order of weight:
//! use from other crates, appearance in other crates' signatures and fields,
//! implementations spread across many files, adapting one trait to another,
//! and centrality in the graph as a whole.

use super::{Arch, EdgeKind, NodeKind, Role};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The measurements behind a node's score.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Metrics {
    /// Other crates whose items relate to this one in any way.
    pub user_crates: u32,
    /// Other files whose items relate to this one in any way.
    pub user_files: u32,
    /// References from code in other files.
    pub refs: u32,
    /// Other crates whose signatures, fields, or bounds mention this one.
    pub vocab_crates: u32,
    /// Implementing types, for traits.
    pub impls: u32,
    pub impl_files: u32,
    pub impl_crates: u32,
    /// Whether the node is either side of an `adapts` edge.
    pub adapter: bool,
    /// PageRank, scaled so the mean is 1.
    pub centrality: f64,
}

pub fn rank(arch: &mut Arch) {
    let n = arch.nodes.len();
    let mut user_crates = vec![BTreeSet::new(); n];
    let mut user_files = vec![BTreeSet::new(); n];
    let mut vocab_crates = vec![BTreeSet::new(); n];
    let mut impl_files = vec![BTreeSet::new(); n];
    let mut impl_crates = vec![BTreeSet::new(); n];
    let mut metrics = vec![Metrics::default(); n];
    let libs = arch.lib_crates();

    for e in &arch.edges {
        let (from, to) = (&arch.nodes[e.from as usize], &arch.nodes[e.to as usize]);
        let t = e.to as usize;
        // Other crates cannot refer to a binary's items. An edge from one is an impl the binary
        // writes for another crate's type, which the graph credits to the type.
        let across = from.krate != to.krate && libs.contains(to.krate.as_str());
        if across {
            user_crates[t].insert(from.krate.as_str());
        }
        if from.file != to.file {
            user_files[t].insert(from.file.as_str());
            if e.kind == EdgeKind::Uses {
                metrics[t].refs += e.count;
            }
        }
        match e.kind {
            EdgeKind::Implements => {
                metrics[t].impls += 1;
                impl_files[t].insert(from.file.as_str());
                if across || from.krate == to.krate {
                    impl_crates[t].insert(from.krate.as_str());
                }
            }
            EdgeKind::Signature | EdgeKind::Owns | EdgeKind::Shares | EdgeKind::Bound if across => {
                vocab_crates[t].insert(from.krate.as_str());
            }
            EdgeKind::Adapts => {
                metrics[t].adapter = true;
                metrics[e.from as usize].adapter = true;
            }
            _ => {}
        }
    }

    let centrality = pagerank(arch);
    for (i, m) in metrics.iter_mut().enumerate() {
        m.user_crates = user_crates[i].len() as u32;
        m.user_files = user_files[i].len() as u32;
        m.vocab_crates = vocab_crates[i].len() as u32;
        m.impl_files = impl_files[i].len() as u32;
        m.impl_crates = impl_crates[i].len() as u32;
        m.centrality = centrality[i];
    }

    for (node, m) in arch.nodes.iter_mut().zip(metrics) {
        node.score = score(node.kind, &node.name, &m);
        node.metrics = m;
    }
    assign_roles(arch);
    propagate_ownership(arch);

    // Sort nodes by score, renumbering edges to match.
    let mut order: Vec<usize> = (0..n).collect();
    // Ties go by path, so the order, and everything shown in it, is the same from run to run.
    order.sort_by(|a, b| {
        let (a, b) = (&arch.nodes[*a], &arch.nodes[*b]);
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
    });
    let mut new_id = vec![0; n];
    for (new, old) in order.iter().enumerate() {
        new_id[*old] = new as u32;
    }
    let mut nodes: Vec<_> = std::mem::take(&mut arch.nodes)
        .into_iter()
        .map(Some)
        .collect();
    arch.nodes = order
        .iter()
        .map(|old| nodes[*old].take().expect("each node once"))
        .collect();
    for e in &mut arch.edges {
        e.from = new_id[e.from as usize];
        e.to = new_id[e.to as usize];
    }
    arch.edges.sort_by_key(|e| (e.from, e.to, e.kind));
    arch.exec.renumber(&new_id);
    for dep in &mut arch.crate_deps {
        for item in &mut dep.items {
            *item = new_id[*item as usize];
        }
        dep.items.sort();
    }
    for node in &mut arch.nodes {
        for field in &mut node.holds {
            for t in &mut field.targets {
                *t = new_id[*t as usize];
            }
        }
    }
}

/// Classify nodes, finding components by fixpoint: a type that holds a component is one.
///
/// Implementing a trait makes a type a component only if the trait is a seam:
/// something is written against it, as a bound, in a signature, or held as `dyn`.
/// An extension trait, which only adds methods to a type, is not.
fn assign_roles(arch: &mut Arch) {
    for node in &mut arch.nodes {
        node.role = match node.kind {
            NodeKind::Trait => Role::Trait,
            NodeKind::Function => Role::Function,
            _ => Role::Data,
        };
    }
    let mut seam = vec![false; arch.nodes.len()];
    for e in &arch.edges {
        if matches!(
            e.kind,
            EdgeKind::Bound | EdgeKind::Signature | EdgeKind::Owns | EdgeKind::Shares
        ) {
            seam[e.to as usize] = true;
        }
    }
    let behavioral = |arch: &Arch, id: u32| {
        let n = &arch.nodes[id as usize];
        (n.role == Role::Trait && !n.copy && seam[id as usize]) || n.role == Role::Component
    };
    loop {
        let mut changed = false;
        for e in &arch.edges {
            let holds = matches!(
                e.kind,
                EdgeKind::Implements | EdgeKind::Owns | EdgeKind::Shares
            );
            if holds && arch.nodes[e.from as usize].role == Role::Data && behavioral(arch, e.to) {
                arch.nodes[e.from as usize].role = Role::Component;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for node in &mut arch.nodes {
        let small = match node.kind {
            NodeKind::Enum => node.fields == 0,
            NodeKind::Struct | NodeKind::Union => node.fields <= 1,
            _ => false,
        };
        if node.role == Role::Data && (node.copy || small) {
            node.role = Role::Value;
        }
    }
}

/// Raise components and data by the importance of what they hold and what holds them,
/// so that the parts on the path between two important nodes show up
/// even when only one crate uses them.
fn propagate_ownership(arch: &mut Arch) {
    let n = arch.nodes.len();
    let mut neighbors: Vec<Vec<f64>> = vec![Vec::new(); n];
    for e in &arch.edges {
        if !matches!(e.kind, EdgeKind::Owns | EdgeKind::Shares) {
            continue;
        }
        let (from, to) = (&arch.nodes[e.from as usize], &arch.nodes[e.to as usize]);
        if matches!(to.role, Role::Trait | Role::Component) && !to.copy {
            neighbors[e.from as usize].push(to.score);
        }
        if from.role == Role::Component {
            neighbors[e.to as usize].push(from.score);
        }
    }
    for (node, mut scores) in arch.nodes.iter_mut().zip(neighbors) {
        if matches!(node.role, Role::Component | Role::Data) {
            scores.sort_by(|a, b| b.total_cmp(a));
            node.score += 0.25 * scores.iter().take(3).sum::<f64>();
        }
    }
}

fn score(kind: NodeKind, name: &str, m: &Metrics) -> f64 {
    let mut s = 2.0 * m.user_crates as f64
        + (m.user_files as f64).sqrt()
        + 1.0 * m.vocab_crates as f64
        + (1.0 + m.refs as f64).ln() * 0.5
        + m.centrality.max(1.0).ln();
    if kind == NodeKind::Trait {
        s += 1.5 * (m.impl_files as f64).sqrt() + m.impl_crates as f64;
    }
    if m.adapter {
        s += 2.0;
    }
    if name.ends_with("Error") {
        s *= 0.3;
    }
    s
}

/// PageRank over all edges, importance flowing from user to used.
fn pagerank(arch: &Arch) -> Vec<f64> {
    let n = arch.nodes.len();
    if n == 0 {
        return Vec::new();
    }
    let weight = |kind: EdgeKind, count: u32| match kind {
        EdgeKind::Uses => (1.0 + count as f64).ln(),
        EdgeKind::Owns | EdgeKind::Shares | EdgeKind::Adapts => 2.0,
        EdgeKind::Implements | EdgeKind::Bound | EdgeKind::Signature => 1.0,
    };
    let mut out_weight = vec![0.0; n];
    for e in &arch.edges {
        out_weight[e.from as usize] += weight(e.kind, e.count);
    }
    let damping = 0.85;
    let mut rank = vec![1.0 / n as f64; n];
    for _ in 0..50 {
        let dangling: f64 = (0..n)
            .filter(|i| out_weight[*i] == 0.0)
            .map(|i| rank[i])
            .sum();
        let base = (1.0 - damping + damping * dangling) / n as f64;
        let mut next = vec![base; n];
        for e in &arch.edges {
            let from = e.from as usize;
            next[e.to as usize] +=
                damping * rank[from] * weight(e.kind, e.count) / out_weight[from];
        }
        rank = next;
    }
    rank.iter().map(|r| r * n as f64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::{CrateInfo, Edge, Node};

    fn node(name: &str, kind: NodeKind, krate: &str) -> Node {
        Node {
            path: format!("{krate}::{name}"),
            name: name.to_string(),
            kind,
            krate: krate.to_string(),
            file: format!("{krate}/src/{}.rs", name.to_lowercase()),
            line: 0,
            public: true,
            summary: None,
            loose_refs: 0,
            copy: false,
            fields: 0,
            role: Role::Data,
            score: 0.0,
            metrics: Metrics::default(),
            contexts: Vec::new(),
            context: None,
            holds: Vec::new(),
        }
    }

    fn crates(names: &[&str], lib: bool) -> Vec<CrateInfo> {
        names
            .iter()
            .map(|n| CrateInfo {
                name: n.to_string(),
                summary: None,
                lib,
            })
            .collect()
    }

    fn edge(from: u32, to: u32, kind: EdgeKind) -> Edge {
        Edge {
            from,
            to,
            kind,
            count: 1,
        }
    }

    #[test]
    fn cross_crate_traits_outrank_helpers() {
        // `Device` is implemented in two crates and used by a third;
        // `helper` is used only from its own crate.
        let mut arch = Arch {
            target_directory: Default::default(),
            crates: crates(&["core", "synths", "effects", "engine", "dsp"], true),
            crate_deps: Vec::new(),
            nodes: vec![
                node("helper", NodeKind::Function, "core"),
                node("Device", NodeKind::Trait, "core"),
                node("Synth", NodeKind::Struct, "synths"),
                node("Reverb", NodeKind::Struct, "effects"),
                node("Engine", NodeKind::Struct, "engine"),
                node("Processor", NodeKind::Trait, "dsp"),
            ],
            edges: vec![
                edge(1, 0, EdgeKind::Uses),
                edge(2, 1, EdgeKind::Implements),
                edge(3, 1, EdgeKind::Implements),
                edge(4, 1, EdgeKind::Owns),
                edge(5, 1, EdgeKind::Adapts),
            ],
            exec: Default::default(),
        };
        rank(&mut arch);
        assert_eq!(arch.nodes[0].name, "Device");
        let device = &arch.nodes[0].metrics;
        assert_eq!(
            (
                device.impls,
                device.impl_crates,
                device.user_crates,
                device.vocab_crates
            ),
            (2, 2, 4, 1)
        );
        assert!(device.adapter);

        // Edges were renumbered with the nodes.
        for e in &arch.edges {
            if e.kind == EdgeKind::Implements {
                assert_eq!(arch.nodes[e.to as usize].name, "Device");
            }
        }
    }

    #[test]
    fn binaries_get_no_credit_from_other_crates() {
        // A binary's trait, implemented there for two library types: the graph credits the
        // impls to the types' crates, but only the binary can refer to the trait.
        let mut arch = Arch {
            target_directory: Default::default(),
            crates: crates(&["dsp", "fx"], true)
                .into_iter()
                .chain(crates(&["cli"], false))
                .collect(),
            crate_deps: Vec::new(),
            nodes: vec![
                node("Measured", NodeKind::Trait, "cli"),
                node("Osc", NodeKind::Struct, "dsp"),
                node("Delay", NodeKind::Struct, "fx"),
            ],
            edges: vec![
                edge(1, 0, EdgeKind::Implements),
                edge(2, 0, EdgeKind::Implements),
            ],
            exec: Default::default(),
        };
        rank(&mut arch);
        let measured = arch
            .nodes
            .iter()
            .find(|n| n.name == "Measured")
            .expect("the trait is ranked");
        assert_eq!(
            (
                measured.metrics.impls,
                measured.metrics.impl_crates,
                measured.metrics.user_crates
            ),
            (2, 0, 0)
        );
        assert!(super::super::system::exports(&arch, "cli").is_empty());
    }
}
