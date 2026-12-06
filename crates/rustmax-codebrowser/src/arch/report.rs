//! A plain-text report of the ranked architecture.

use super::{Arch, ChannelKind, EdgeKind, Lifecycle, Node, NodeKind, Role};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// Render the `top` highest-ranked nodes of each role, each crate's leading nodes, and the trait families.
pub fn report(arch: &Arch, top: usize) -> String {
    let mut out = String::new();
    let w = &mut out;

    let sections = [
        (Role::Trait, "Traits"),
        (Role::Component, "Components"),
        (Role::Data, "Data"),
        (Role::Value, "Vocabulary"),
        (Role::Function, "Functions"),
    ];
    for (role, title) in sections {
        writeln!(w, "# {title}\n").unwrap();
        for (id, node) in arch
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.role == role)
            .take(top)
        {
            writeln!(
                w,
                "{:5.1}  {:<6} {:<32} {:<20} {}",
                node.score,
                kind_label(node.kind),
                node.name,
                node.krate,
                reasons(node)
            )
            .unwrap();
            if let Some(summary) = &node.summary {
                writeln!(w, "{:14}{}", "", truncate(summary, 100)).unwrap();
            }
            for (label, kinds) in [
                ("implements", &[EdgeKind::Implements][..]),
                ("holds", &[EdgeKind::Owns][..]),
                ("shares", &[EdgeKind::Shares][..]),
            ] {
                let names = neighbors(arch, id as u32, kinds);
                if !names.is_empty() && matches!(role, Role::Component | Role::Data) {
                    writeln!(w, "{:14}{label} {}", "", names.join(", ")).unwrap();
                }
            }
        }
        writeln!(w).unwrap();
    }

    writeln!(w, "# Crates\n").unwrap();
    for info in &arch.crates {
        let leaders: Vec<&str> = arch
            .nodes
            .iter()
            .filter(|n| n.krate == info.name && n.metrics.user_crates > 0)
            .take(4)
            .map(|n| n.name.as_str())
            .collect();
        writeln!(
            w,
            "{:<28} {}",
            info.name,
            info.summary
                .as_deref()
                .map(|s| truncate(s, 90))
                .unwrap_or_default()
        )
        .unwrap();
        if !leaders.is_empty() {
            writeln!(w, "{:<28} exports {}", "", leaders.join(", ")).unwrap();
        }
    }

    execution(arch, top, w);

    writeln!(w, "\n# Trait families\n").unwrap();
    for (id, node) in arch
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.role == Role::Trait)
        .take(top)
    {
        if node.metrics.impls == 0 {
            continue;
        }
        let mut by_dir: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for e in arch
            .edges
            .iter()
            .filter(|e| e.to == id as u32 && e.kind == EdgeKind::Implements)
        {
            let imp = &arch.nodes[e.from as usize];
            by_dir
                .entry(family_dir(&imp.file))
                .or_default()
                .push(&imp.name);
        }
        let adapters: Vec<&str> = arch
            .edges
            .iter()
            .filter(|e| e.kind == EdgeKind::Adapts && e.from == id as u32)
            .map(|e| arch.nodes[e.to as usize].name.as_str())
            .collect();
        writeln!(w, "{} ({} impls)", node.path, node.metrics.impls).unwrap();
        if !adapters.is_empty() {
            writeln!(w, "    adapted to {}", adapters.join(", ")).unwrap();
        }
        let dirs = by_dir.len();
        for (dir, names) in by_dir.into_iter().take(10) {
            let shown: Vec<&str> = names.iter().take(6).copied().collect();
            let more = if names.len() > shown.len() {
                format!(", +{}", names.len() - shown.len())
            } else {
                String::new()
            };
            writeln!(
                w,
                "    {:<36} {:>3}  {}{}",
                dir,
                names.len(),
                shown.join(", "),
                more
            )
            .unwrap();
        }
        if dirs > 10 {
            writeln!(w, "    +{} more directories", dirs - 10).unwrap();
        }
    }
    out
}

/// Contexts with the nodes that belong to them, channels, and trait lifecycles.
fn execution(arch: &Arch, top: usize, w: &mut String) {
    let exec = &arch.exec;
    let ctx_name = |c: u32| exec.contexts[c as usize].name.as_str();
    writeln!(w, "# Contexts\n").unwrap();
    for (id, ctx) in exec.contexts.iter().enumerate() {
        let started = match (&ctx.via, ctx.spawner) {
            (Some(via), Some(spawner)) => {
                format!(" via {via} in {}", arch.nodes[spawner as usize].name)
            }
            (Some(via), None) => format!(" via {via}"),
            _ => String::new(),
        };
        writeln!(
            w,
            "{:?} {}{started}, reaches {}",
            ctx.kind, ctx.name, ctx.reach
        )
        .unwrap();
        if !ctx.entries.is_empty() {
            writeln!(w, "    enters {}", ctx.entries.join(", ")).unwrap();
        }
        let members: Vec<&str> = arch
            .nodes
            .iter()
            .filter(|n| n.context == Some(id as u32) && n.role != Role::Value)
            .take(top)
            .map(|n| n.name.as_str())
            .collect();
        if !members.is_empty() {
            writeln!(w, "    runs {}", members.join(", ")).unwrap();
        }
    }
    let shared: Vec<String> = arch
        .nodes
        .iter()
        .filter(|n| {
            n.context.is_none()
                && n.contexts.iter().filter(|c| **c != 0).count() > 1
                && n.role != Role::Value
        })
        .take(top)
        .map(|n| {
            let names: Vec<&str> = n.contexts.iter().map(|c| ctx_name(*c)).collect();
            format!("{} ({})", n.name, names.join(", "))
        })
        .collect();
    if !shared.is_empty() {
        writeln!(w, "Shared by several:\n    {}", shared.join("\n    ")).unwrap();
    }

    writeln!(w, "\n# Channels\n").unwrap();
    let side = |ids: &[u32]| -> String {
        ids.iter()
            .map(|id| {
                let n = &arch.nodes[*id as usize];
                match n.context {
                    Some(c) => format!("{} [{}]", n.name, ctx_name(c)),
                    None => format!("{} [?]", n.name),
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    for ch in &exec.channels {
        match ch.kind {
            ChannelKind::Queue => writeln!(
                w,
                "{} {}: {} -> {}",
                ch.family,
                ch.item,
                side(&ch.senders),
                side(&ch.receivers)
            )
            .unwrap(),
            ChannelKind::SharedMemory => {
                writeln!(w, "shared memory {}: {}", ch.item, side(&ch.senders)).unwrap()
            }
        }
    }

    writeln!(w, "\n# Lifecycles\n").unwrap();
    let ranked: Vec<&Lifecycle> = {
        let mut l: Vec<&Lifecycle> = exec
            .lifecycles
            .iter()
            .filter(|l| shows_lifecycle(arch, l))
            .collect();
        l.sort_by_key(|l| l.trait_);
        l.into_iter().take(top).collect()
    };
    for l in ranked {
        writeln!(w, "{}", arch.nodes[l.trait_ as usize].name).unwrap();
        for m in &l.methods {
            let names: Vec<&str> = m.contexts.iter().map(|c| ctx_name(*c)).collect();
            writeln!(w, "    {:<24} {}", m.name, names.join(", ")).unwrap();
        }
    }
}

/// Whether a trait's lifecycle says something.
///
/// The trait is an extension point, not a numeric abstraction,
/// and more than one context calls it.
pub(super) fn shows_lifecycle(arch: &Arch, l: &Lifecycle) -> bool {
    let tr = &arch.nodes[l.trait_ as usize];
    let callers: BTreeSet<u32> = l
        .methods
        .iter()
        .flat_map(|m| m.contexts.iter().copied())
        .collect();
    tr.role == Role::Trait && !tr.copy && tr.metrics.impls > 0 && callers.len() > 1
}

/// The names of the up to six highest-ranked nodes, other than values, that `id` relates to by `kinds`.
fn neighbors(arch: &Arch, id: u32, kinds: &[EdgeKind]) -> Vec<String> {
    let mut targets: Vec<u32> = arch
        .edges
        .iter()
        .filter(|e| e.from == id && kinds.contains(&e.kind))
        .filter(|e| {
            arch.nodes[e.to as usize].role != Role::Value && !arch.nodes[e.to as usize].copy
        })
        .map(|e| e.to)
        .collect();
    // Nodes are sorted by score, so ids are ranks.
    targets.sort();
    targets.dedup();
    let more = targets.len().saturating_sub(6);
    let mut names: Vec<String> = targets
        .iter()
        .take(6)
        .map(|t| arch.nodes[*t as usize].name.clone())
        .collect();
    if more > 0 {
        names.push(format!("+{more}"));
    }
    names
}

fn kind_label(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Trait => "trait",
        NodeKind::Struct => "struct",
        NodeKind::Enum => "enum",
        NodeKind::Union => "union",
        NodeKind::TypeAlias => "type",
        NodeKind::Function => "fn",
    }
}

pub(super) fn reasons(node: &Node) -> String {
    let m = &node.metrics;
    let mut parts = Vec::new();
    if m.user_crates > 0 {
        parts.push(format!("{} crates", m.user_crates));
    }
    if m.user_files > 0 {
        parts.push(format!("{} files", m.user_files));
    }
    if m.vocab_crates > 0 {
        parts.push(format!("vocabulary of {}", m.vocab_crates));
    }
    if m.impls > 0 {
        parts.push(format!("{} impls in {} files", m.impls, m.impl_files));
    }
    if m.adapter {
        parts.push("adapter".to_string());
    }
    if m.centrality >= 2.0 {
        parts.push(format!("central {:.0}x", m.centrality));
    }
    parts.join(", ")
}

/// The directory of a file, which groups a family's members.
pub(super) fn family_dir(file: &str) -> String {
    file.rsplit_once('/')
        .map(|(d, _)| d)
        .unwrap_or("")
        .to_string()
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max - 3).collect();
        format!("{cut}...")
    }
}
