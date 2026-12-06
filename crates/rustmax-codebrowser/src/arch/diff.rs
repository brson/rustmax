//! Changes in the architecture between two graphs, as markdown.
//!
//! Items are matched by path, crates by name, and contexts by kind and name,
//! so changes in rank alone, or in node numbering, are not changes.
//! What counts: crates and the dependencies between them, which items are key abstractions,
//! the implementors of key traits, the fields of key types, where key types run,
//! the channels between contexts, and which contexts call each step of a trait's lifecycle.

use super::view::Budget;
use super::{Arch, ChannelKind, EdgeKind, NodeId, Role};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// Names listed in one line before the rest are counted.
const MAX_NAMES: usize = 8;

/// Describe how the architecture changed from `old` to `new`, as markdown.
pub fn diff(old: &Arch, new: &Arch, budget: Budget) -> String {
    let sections = [
        ("Crates", crates(old, new)),
        ("Key abstractions", key_abstractions(old, new, budget)),
        ("Implementors", implementors(old, new, budget)),
        ("Fields", fields(old, new, budget)),
        ("Execution", execution(old, new, budget)),
    ];

    let mut out = String::new();
    writeln!(out, "# Architecture changes\n").unwrap();
    if sections.iter().all(|(_, lines)| lines.is_empty()) {
        writeln!(out, "No changes in the architecture.").unwrap();
        return out;
    }
    for (title, lines) in sections {
        if lines.is_empty() {
            continue;
        }
        writeln!(out, "## {title}\n").unwrap();
        for line in lines {
            writeln!(out, "- {line}").unwrap();
        }
        writeln!(out).unwrap();
    }
    out
}

fn names<'a>(items: impl IntoIterator<Item = &'a str>) -> String {
    let items: Vec<&str> = items.into_iter().collect();
    let shown: Vec<String> = items
        .iter()
        .take(MAX_NAMES)
        .map(|n| format!("`{n}`"))
        .collect();
    match items.len().saturating_sub(MAX_NAMES) {
        0 => shown.join(", "),
        more => format!("{}, and {more} more", shown.join(", ")),
    }
}

/// Node ids by path.
fn by_path(arch: &Arch) -> BTreeMap<&str, NodeId> {
    arch.nodes
        .iter()
        .enumerate()
        .map(|(id, n)| (n.path.as_str(), id as NodeId))
        .collect()
}

fn crates(old: &Arch, new: &Arch) -> Vec<String> {
    let mut lines = Vec::new();
    let names_of =
        |a: &Arch| -> BTreeSet<String> { a.crates.iter().map(|c| c.name.clone()).collect() };
    let (before, after) = (names_of(old), names_of(new));
    for c in after.difference(&before) {
        lines.push(format!("new crate `{c}`"));
    }
    for c in before.difference(&after) {
        lines.push(format!("removed crate `{c}`"));
    }
    let deps = |a: &Arch| -> BTreeMap<(String, String), Vec<String>> {
        a.crate_deps
            .iter()
            .map(|d| {
                (
                    (d.from.clone(), d.to.clone()),
                    d.items
                        .iter()
                        .map(|i| a.nodes[*i as usize].name.clone())
                        .collect(),
                )
            })
            .collect()
    };
    let (before, after) = (deps(old), deps(new));
    for ((from, to), items) in &after {
        if !before.contains_key(&(from.clone(), to.clone())) {
            lines.push(format!(
                "`{from}` now uses `{to}`: {}",
                names(items.iter().map(String::as_str))
            ));
        }
    }
    for (from, to) in before.keys() {
        if !after.contains_key(&(from.clone(), to.clone())) {
            lines.push(format!("`{from}` no longer uses `{to}`"));
        }
    }
    lines
}

fn key_abstractions(old: &Arch, new: &Arch, budget: Budget) -> Vec<String> {
    let mut lines = Vec::new();
    let keys = |a: &Arch| -> BTreeSet<String> {
        a.key_nodes(budget)
            .iter()
            .map(|id| a.nodes[*id as usize].path.clone())
            .collect()
    };
    let (before, after) = (keys(old), keys(new));
    let (old_paths, new_paths) = (by_path(old), by_path(new));
    for path in new
        .key_nodes(budget)
        .iter()
        .map(|id| &new.nodes[*id as usize].path)
    {
        if before.contains(path) {
            continue;
        }
        let node = &new.nodes[new_paths[path.as_str()] as usize];
        let how = if old_paths.contains_key(path.as_str()) {
            "now key"
        } else {
            "new"
        };
        let summary = node
            .summary
            .as_deref()
            .map(|s| format!(": {s}"))
            .unwrap_or_default();
        lines.push(format!(
            "{how}: `{}`, {} in `{}`{summary}",
            node.name,
            node.role.name(),
            node.krate
        ));
    }
    for path in old
        .key_nodes(budget)
        .iter()
        .map(|id| &old.nodes[*id as usize].path)
    {
        if after.contains(path) {
            continue;
        }
        let node = &old.nodes[old_paths[path.as_str()] as usize];
        let how = if new_paths.contains_key(path.as_str()) {
            "no longer key"
        } else {
            "removed"
        };
        lines.push(format!(
            "{how}: `{}`, {} in `{}`",
            node.name,
            node.role.name(),
            node.krate
        ));
    }
    lines
}

/// Paths of a node's neighbors by `kind`, incoming or outgoing.
fn neighbors(arch: &Arch, id: NodeId, kind: EdgeKind, outgoing: bool) -> BTreeSet<&str> {
    arch.edges
        .iter()
        .filter(|e| e.kind == kind && if outgoing { e.from == id } else { e.to == id })
        .map(|e| {
            arch.nodes[if outgoing { e.to } else { e.from } as usize]
                .path
                .as_str()
        })
        .collect()
}

/// The last segment of a path, to name an item briefly.
fn short(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn implementors(old: &Arch, new: &Arch, budget: Budget) -> Vec<String> {
    let mut lines = Vec::new();
    let old_paths = by_path(old);
    for id in new.key_nodes(budget) {
        let tr = &new.nodes[id as usize];
        if tr.role != Role::Trait {
            continue;
        }
        let Some(&old_id) = old_paths.get(tr.path.as_str()) else {
            continue;
        };
        let (before, after) = (
            neighbors(old, old_id, EdgeKind::Implements, false),
            neighbors(new, id, EdgeKind::Implements, false),
        );
        let added: Vec<&str> = after.difference(&before).map(|p| short(p)).collect();
        let removed: Vec<&str> = before.difference(&after).map(|p| short(p)).collect();
        if !added.is_empty() {
            lines.push(format!(
                "`{}` gained {}: {}",
                tr.name,
                count(added.len(), "implementor"),
                names(added)
            ));
        }
        if !removed.is_empty() {
            lines.push(format!(
                "`{}` lost {}: {}",
                tr.name,
                count(removed.len(), "implementor"),
                names(removed)
            ));
        }
        // An extension point that reaches a new crate is a new kind of use of it.
        let crates_of = |a: &Arch, set: &BTreeSet<&str>| -> BTreeSet<String> {
            let paths = by_path(a);
            set.iter()
                .map(|p| a.nodes[paths[p] as usize].krate.clone())
                .collect()
        };
        for krate in crates_of(new, &after).difference(&crates_of(old, &before)) {
            lines.push(format!("`{}` is now implemented in `{krate}`", tr.name));
        }
        let (before, after) = (
            neighbors(old, old_id, EdgeKind::Adapts, false),
            neighbors(new, id, EdgeKind::Adapts, false),
        );
        for p in after.difference(&before) {
            lines.push(format!("`{}` is now adapted to `{}`", short(p), tr.name));
        }
        for p in before.difference(&after) {
            lines.push(format!(
                "`{}` is no longer adapted to `{}`",
                short(p),
                tr.name
            ));
        }
    }
    lines
}

fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

fn fields(old: &Arch, new: &Arch, budget: Budget) -> Vec<String> {
    let mut lines = Vec::new();
    let old_paths = by_path(old);
    for id in new.key_nodes(budget) {
        let node = &new.nodes[id as usize];
        if node.role == Role::Trait {
            continue;
        }
        let Some(&old_id) = old_paths.get(node.path.as_str()) else {
            continue;
        };
        let before: BTreeMap<&str, &str> = old.nodes[old_id as usize]
            .holds
            .iter()
            .map(|f| (f.name.as_str(), f.ty.as_str()))
            .collect();
        let after: BTreeMap<&str, &str> = node
            .holds
            .iter()
            .map(|f| (f.name.as_str(), f.ty.as_str()))
            .collect();
        let mut changes = Vec::new();
        for (name, ty) in &after {
            match before.get(name) {
                None => changes.push(format!("added `{name}: {ty}`")),
                Some(old_ty) if old_ty != ty => {
                    changes.push(format!("`{name}` changed from `{old_ty}` to `{ty}`"))
                }
                Some(_) => {}
            }
        }
        for (name, ty) in &before {
            if !after.contains_key(name) {
                changes.push(format!("removed `{name}: {ty}`"));
            }
        }
        if !changes.is_empty() {
            lines.push(format!("`{}`: {}", node.name, changes.join("; ")));
        }
    }
    lines
}

fn execution(old: &Arch, new: &Arch, budget: Budget) -> Vec<String> {
    let mut lines = Vec::new();
    // Contexts by key, to their names; only those running some code count.
    let contexts = |a: &Arch| -> BTreeMap<String, String> {
        a.exec
            .contexts
            .iter()
            .filter(|c| c.reach > 0)
            .map(|c| (c.key.clone(), c.name.clone()))
            .collect()
    };
    let (before, after) = (contexts(old), contexts(new));
    for (key, name) in &after {
        match before.get(key) {
            None => lines.push(format!("new context: {name} ({key})")),
            Some(old_name) if old_name != name => {
                lines.push(format!("context {old_name} is now named {name}"))
            }
            Some(_) => {}
        }
    }
    for (key, name) in &before {
        if !after.contains_key(key) {
            lines.push(format!("removed context: {name} ({key})"));
        }
    }
    // Contexts in both, by key, named as they are now. Coming and going wholesale is said above.
    let kept = |a: &Arch, contexts: &[u32]| -> BTreeSet<String> {
        contexts
            .iter()
            .map(|c| &a.exec.contexts[*c as usize].key)
            .filter(|k| before.contains_key(*k) && after.contains_key(*k))
            .cloned()
            .collect()
    };
    let name = |key: &str| after[key].clone();

    // Where key types run.
    let old_paths = by_path(old);
    let runs_in = |a: &Arch, id: NodeId| kept(a, &a.nodes[id as usize].contexts);
    for id in new.key_nodes(budget) {
        let node = &new.nodes[id as usize];
        let Some(&old_id) = old_paths.get(node.path.as_str()) else {
            continue;
        };
        let (before, after) = (runs_in(old, old_id), runs_in(new, id));
        let added: Vec<String> = after.difference(&before).map(|k| name(k)).collect();
        let removed: Vec<String> = before.difference(&after).map(|k| name(k)).collect();
        if !added.is_empty() {
            lines.push(format!(
                "`{}` now also runs in {}",
                node.name,
                added.join(", ")
            ));
        }
        if !removed.is_empty() {
            lines.push(format!(
                "`{}` no longer runs in {}",
                node.name,
                removed.join(", ")
            ));
        }
        // The context a type belongs to can change while the ones it runs in do not.
        let home = |a: &Arch, id: NodeId| a.nodes[id as usize].context.map(|c| kept(a, &[c]));
        let (old_home, new_home) = (home(old, old_id), home(new, id));
        let gone = |h: &Option<BTreeSet<String>>| h.as_ref().is_some_and(|k| k.is_empty());
        if old_home != new_home && !gone(&old_home) && !gone(&new_home) {
            let one = |h: Option<BTreeSet<String>>| {
                h.and_then(|k| k.into_iter().next()).map(|key| name(&key))
            };
            lines.push(match (one(old_home), one(new_home)) {
                (Some(from), Some(to)) => format!("`{}` moved from {from} to {to}", node.name),
                (Some(from), None) => format!("`{}` no longer belongs to {from} alone", node.name),
                (None, Some(to)) => format!("`{}` now belongs to {to} alone", node.name),
                (None, None) => unreachable!("the homes differ"),
            });
        }
    }

    let channels = |a: &Arch| -> BTreeSet<String> {
        a.exec
            .channels
            .iter()
            .map(|ch| match ch.kind {
                ChannelKind::Queue => format!("`{}` over `{}`", short(&ch.item), ch.family),
                ChannelKind::SharedMemory => format!("shared memory `{}`", ch.item),
            })
            .collect()
    };
    let (before, after) = (channels(old), channels(new));
    for ch in after.difference(&before) {
        lines.push(format!("new channel: {ch}"));
    }
    for ch in before.difference(&after) {
        lines.push(format!("removed channel: {ch}"));
    }

    let lifecycles = |a: &Arch| -> BTreeMap<String, BTreeSet<String>> {
        let mut steps = BTreeMap::new();
        for l in &a.exec.lifecycles {
            let tr = &a.nodes[l.trait_ as usize].name;
            for m in &l.methods {
                let callers = kept(a, &m.contexts);
                steps.insert(format!("{tr}::{}", m.name), callers);
            }
        }
        steps
    };
    let (before, after) = (lifecycles(old), lifecycles(new));
    let key_traits: BTreeSet<&str> = new
        .key_nodes(budget)
        .into_iter()
        .map(|id| &new.nodes[id as usize])
        .filter(|n| n.role == Role::Trait)
        .map(|n| n.name.as_str())
        .collect();
    for (step, callers) in &after {
        if !key_traits.contains(step.split("::").next().unwrap_or("")) {
            continue;
        }
        let Some(old_callers) = before.get(step) else {
            continue;
        };
        let added: Vec<String> = callers.difference(old_callers).map(|k| name(k)).collect();
        let removed: Vec<String> = old_callers.difference(callers).map(|k| name(k)).collect();
        if !added.is_empty() {
            lines.push(format!("`{step}` is now called from {}", added.join(", ")));
        }
        if !removed.is_empty() {
            lines.push(format!(
                "`{step}` is no longer called from {}",
                removed.join(", ")
            ));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::{
        Context, ContextKind, CrateDep, CrateInfo, Edge, Field, Node, NodeKind, rank::Metrics,
    };

    fn node(name: &str, role: Role) -> Node {
        Node {
            path: format!("k::{name}"),
            name: name.to_string(),
            kind: if role == Role::Trait {
                NodeKind::Trait
            } else {
                NodeKind::Struct
            },
            krate: "k".to_string(),
            file: String::new(),
            line: 0,
            public: true,
            summary: None,
            loose_refs: 0,
            copy: false,
            fields: 1,
            role,
            score: 0.0,
            metrics: Metrics::default(),
            contexts: Vec::new(),
            context: None,
            holds: Vec::new(),
        }
    }

    fn arch(nodes: Vec<Node>, edges: Vec<(u32, u32)>, deps: Vec<(&str, &str)>) -> Arch {
        Arch {
            target_directory: Default::default(),
            crates: ["k", "app"]
                .iter()
                .map(|n| CrateInfo {
                    name: n.to_string(),
                    summary: None,
                    lib: true,
                })
                .collect(),
            crate_deps: deps
                .into_iter()
                .map(|(from, to)| CrateDep {
                    from: from.to_string(),
                    to: to.to_string(),
                    items: vec![0],
                })
                .collect(),
            nodes,
            edges: edges
                .into_iter()
                .map(|(from, to)| Edge {
                    from,
                    to,
                    kind: EdgeKind::Implements,
                    count: 1,
                })
                .collect(),
            exec: Default::default(),
        }
    }

    #[test]
    fn same_graph_has_no_changes() {
        let a = || {
            arch(
                vec![node("Device", Role::Trait), node("Synth", Role::Component)],
                vec![(1, 0)],
                vec![],
            )
        };
        assert!(diff(&a(), &a(), Budget::default()).contains("No changes"));
    }

    #[test]
    fn reports_implementors_fields_and_dependencies() {
        let mut engine = node("Engine", Role::Component);
        engine.holds = vec![Field {
            name: "nodes".to_string(),
            ty: "Vec<Node>".to_string(),
            targets: Vec::new(),
            shared: false,
        }];
        let old = arch(
            vec![
                node("Device", Role::Trait),
                node("Synth", Role::Component),
                engine,
            ],
            vec![(1, 0)],
            vec![],
        );

        let mut engine = node("Engine", Role::Component);
        engine.holds = vec![Field {
            name: "nodes".to_string(),
            ty: "Box<[Node]>".to_string(),
            targets: Vec::new(),
            shared: false,
        }];
        // Numbered differently, with a new implementor.
        let new = arch(
            vec![
                node("Device", Role::Trait),
                engine,
                node("Synth", Role::Component),
                node("Reverb", Role::Component),
            ],
            vec![(2, 0), (3, 0)],
            vec![("app", "k")],
        );
        let text = diff(&old, &new, Budget::default());
        assert!(text.contains("`app` now uses `k`"), "{text}");
        assert!(text.contains("new: `Reverb`, component in `k`"), "{text}");
        assert!(
            text.contains("`Device` gained 1 implementor: `Reverb`"),
            "{text}"
        );
        assert!(
            text.contains("`Engine`: `nodes` changed from `Vec<Node>` to `Box<[Node]>`"),
            "{text}"
        );
        assert!(!text.contains("Synth"), "{text}");
    }

    #[test]
    fn renamed_contexts_are_one_change() {
        let context = |key: &str, name: &str| Context {
            key: key.to_string(),
            name: name.to_string(),
            kind: ContextKind::Callback,
            via: None,
            spawner: None,
            file: None,
            line: 0,
            entries: Vec::new(),
            entry_nodes: Vec::new(),
            reach: 1,
        };
        let with = |name: &str| {
            let mut synth = node("Synth", Role::Component);
            synth.contexts = vec![0];
            let mut a = arch(
                vec![node("Device", Role::Trait), synth],
                vec![(1, 0)],
                vec![],
            );
            a.exec.contexts = vec![context("callback k::start", name)];
            a
        };
        let text = diff(
            &with("Driver::process"),
            &with("audio thread"),
            Budget::default(),
        );
        assert!(
            text.contains("context Driver::process is now named audio thread"),
            "{text}"
        );
        assert!(!text.contains("runs in"), "{text}");
    }
}
