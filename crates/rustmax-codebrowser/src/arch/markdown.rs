//! `arch.md`: the architecture as markdown, a compact map of the workspace to hand an agent,
//! or to diff between commits.
//!
//! It holds what the pages show, as text: subsystems and their crates,
//! the leading traits, components, and data with what they are for and how they relate,
//! the execution contexts and the channels between them, and the trait lifecycles.
//! Scores are left out, since they shift with every edit; order alone carries rank.

use super::view::Budget;
use super::{Arch, ChannelKind, ContextKind, EdgeKind, NodeId, Note, Role, Step, StepKind};
use std::fmt::Write;

/// Items listed in one relation of a node, before the rest are counted.
const MAX_RELATED: usize = 5;
const MAX_FIELDS: usize = 6;
const MAX_LIFECYCLES: usize = 8;
/// Levels of each call spine at most, below its entry.
const SPINE_DEPTH: usize = 3;
/// Lines of each call spine: it goes as deep as fits.
const SPINE_LINES: usize = 30;
const MAX_SPINES: usize = 8;

/// Render the architecture as markdown.
pub fn markdown(arch: &Arch, budget: Budget) -> String {
    let mut out = String::new();
    let w = &mut out;
    let title = super::view::workspace_title(arch);
    writeln!(w, "# {title} architecture\n").unwrap();
    writeln!(
        w,
        "Inferred from the code by `rustmax arch`. Items are listed most important first. \
         Contexts are where code runs: the caller's thread, and the threads, tasks, callbacks, \
         and processes the code starts.\n"
    )
    .unwrap();
    subsystems(arch, w);
    abstractions(arch, budget, w);
    execution(arch, w);
    spines(arch, w);
    out
}

fn subsystems(arch: &Arch, w: &mut String) {
    let system = super::system::build(arch);
    writeln!(w, "## Subsystems\n").unwrap();
    for members in &system.subsystems {
        let name = super::system::subsystem_name(&system, members);
        writeln!(w, "### {name}\n").unwrap();
        // Crates that build on others first, down to those everything builds on.
        let depends_on = |c: usize| -> usize {
            let mut seen = vec![false; system.crates.len()];
            let mut stack = vec![c];
            while let Some(c) = stack.pop() {
                for d in system.deps.iter().filter(|d| d.from == c) {
                    if !std::mem::replace(&mut seen[d.to], true) {
                        stack.push(d.to);
                    }
                }
            }
            seen.iter().filter(|s| **s).count()
        };
        let mut ordered = members.clone();
        ordered.sort_by_key(|c| (std::cmp::Reverse(depends_on(*c)), system.crates[*c].clone()));
        for c in ordered {
            let krate = &system.crates[c];
            let summary = arch
                .crates
                .iter()
                .find(|k| &k.name == krate)
                .and_then(|k| k.summary.as_deref());
            write!(w, "- `{krate}`:").unwrap();
            if let Some(summary) = summary {
                write!(w, " {summary}").unwrap();
            }
            let exports = super::system::exports(arch, krate);
            if !exports.is_empty() {
                write!(w, " Exports {}.", code_list(arch, &exports)).unwrap();
            }
            let uses: Vec<&str> = system
                .deps
                .iter()
                .filter(|d| d.from == c && !d.implied)
                .map(|d| system.crates[d.to].as_str())
                .collect();
            if !uses.is_empty() {
                let uses: Vec<String> = uses.iter().map(|u| format!("`{u}`")).collect();
                write!(w, " Uses {}.", uses.join(", ")).unwrap();
            }
            writeln!(w).unwrap();
        }
        writeln!(w).unwrap();
    }
}

fn abstractions(arch: &Arch, budget: Budget, w: &mut String) {
    writeln!(w, "## Key abstractions\n").unwrap();
    for (role, title) in [
        (Role::Trait, "Traits"),
        (Role::Component, "Components"),
        (Role::Data, "Data"),
    ] {
        writeln!(w, "### {title}\n").unwrap();
        for id in arch
            .key_nodes(budget)
            .into_iter()
            .filter(|id| arch.nodes[*id as usize].role == role)
        {
            let node = &arch.nodes[id as usize];
            write!(
                w,
                "- `{}` in `{}` (`{}:{}`)",
                node.name,
                node.krate,
                node.file,
                node.line + 1
            )
            .unwrap();
            if let Some(summary) = &node.summary {
                write!(w, ": {summary}").unwrap();
            }
            writeln!(w).unwrap();
            let mut facts: Vec<String> = Vec::new();
            if role == Role::Trait {
                let impls = related(arch, id, EdgeKind::Implements, false);
                if !impls.is_empty() {
                    facts.push(format!(
                        "{} implementors in {} files, like {}",
                        node.metrics.impls,
                        node.metrics.impl_files,
                        code_list(arch, &impls[..impls.len().min(MAX_RELATED)])
                    ));
                }
                for (kind, outgoing, label) in [
                    (EdgeKind::Adapts, false, "adapted from"),
                    (EdgeKind::Adapts, true, "adapts to"),
                ] {
                    let others = related(arch, id, kind, outgoing);
                    if !others.is_empty() {
                        facts.push(format!("{label} {}", capped(arch, &others)));
                    }
                }
            } else {
                let traits = related(arch, id, EdgeKind::Implements, true);
                if !traits.is_empty() {
                    facts.push(format!("implements {}", capped(arch, &traits)));
                }
                let fields: Vec<String> = node
                    .holds
                    .iter()
                    .filter(|f| !super::own::shown_targets(arch, f).is_empty())
                    .take(MAX_FIELDS)
                    .map(|f| {
                        let end = super::facts::channel_end(f.ty.split('<').next().unwrap_or(""));
                        let note = match (end, f.shared) {
                            (Some(true), _) => " (sends)",
                            (Some(false), _) => " (receives)",
                            (None, true) => " (shared)",
                            (None, false) => "",
                        };
                        format!("`{}: {}`{note}", f.name, f.ty)
                    })
                    .collect();
                if !fields.is_empty() {
                    facts.push(format!("holds {}", fields.join(", ")));
                }
                let holders = related(arch, id, EdgeKind::Owns, false);
                if !holders.is_empty() {
                    facts.push(format!("held by {}", capped(arch, &holders)));
                }
            }
            if !node.contexts.is_empty() {
                let names: Vec<String> = node
                    .contexts
                    .iter()
                    .map(|c| arch.exec.contexts[*c as usize].name.clone())
                    .collect();
                facts.push(format!("runs in {}", names.join(", ")));
            }
            for fact in facts {
                writeln!(w, "  - {fact}").unwrap();
            }
        }
        writeln!(w).unwrap();
    }
}

fn execution(arch: &Arch, w: &mut String) {
    let exec = &arch.exec;
    writeln!(w, "## Execution\n").unwrap();
    writeln!(w, "### Contexts\n").unwrap();
    for (id, ctx) in exec.contexts.iter().enumerate() {
        if ctx.reach == 0 {
            continue;
        }
        match ctx.kind {
            ContextKind::Caller => {
                write!(w, "- {}: code nothing in the workspace starts", ctx.name).unwrap()
            }
            kind => {
                write!(w, "- {}: {}", ctx.name, kind.name()).unwrap();
                if let Some(via) = &ctx.via {
                    write!(w, " via `{via}`").unwrap();
                }
                if let (Some(spawner), Some(file)) = (ctx.spawner, &ctx.file) {
                    write!(
                        w,
                        " in `{}` (`{file}:{}`)",
                        arch.nodes[spawner as usize].name,
                        ctx.line + 1
                    )
                    .unwrap();
                }
            }
        }
        let members: Vec<NodeId> = arch
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.context == Some(id as u32) && n.role != Role::Value && !n.copy)
            .take(MAX_RELATED)
            .map(|(i, _)| i as NodeId)
            .collect();
        if !members.is_empty() {
            write!(w, "; runs {}", code_list(arch, &members)).unwrap();
        }
        writeln!(w).unwrap();
    }
    writeln!(w).unwrap();

    // Channels whose ends are in different contexts are the ones that matter to the design.
    let context_of = |id: &NodeId| arch.nodes[*id as usize].context;
    let crossing: Vec<_> = exec
        .channels
        .iter()
        .filter(|ch| {
            let contexts: Vec<Option<u32>> = ch
                .senders
                .iter()
                .chain(&ch.receivers)
                .map(context_of)
                .collect();
            contexts.iter().any(|c| *c != contexts[0])
        })
        .collect();
    if !crossing.is_empty() {
        writeln!(w, "### Channels between contexts\n").unwrap();
        let side = |ids: &[NodeId]| -> String {
            let mut seen = std::collections::HashSet::new();
            ids.iter()
                .map(|id| {
                    let where_ = context_of(id)
                        .map(|c| exec.contexts[c as usize].name.as_str())
                        .unwrap_or("shared");
                    format!("`{}` ({where_})", arch.nodes[*id as usize].name)
                })
                .filter(|entry| seen.insert(entry.clone()))
                .take(MAX_RELATED)
                .collect::<Vec<_>>()
                .join(", ")
        };
        for ch in crossing {
            match ch.kind {
                ChannelKind::Queue => writeln!(
                    w,
                    "- `{}` over `{}`: {} to {}",
                    ch.item,
                    ch.family,
                    side(&ch.senders),
                    side(&ch.receivers)
                )
                .unwrap(),
                ChannelKind::SharedMemory => {
                    writeln!(w, "- shared memory `{}`: {}", ch.item, side(&ch.senders)).unwrap()
                }
            }
        }
        writeln!(w).unwrap();
    }

    let shown: Vec<_> = exec
        .lifecycles
        .iter()
        .filter(|l| super::report::shows_lifecycle(arch, l))
        .take(MAX_LIFECYCLES)
        .collect();
    if !shown.is_empty() {
        writeln!(w, "### Trait lifecycles\n").unwrap();
        writeln!(w, "Which contexts call each method.\n").unwrap();
        for l in shown {
            let methods: Vec<String> = l
                .methods
                .iter()
                .map(|m| {
                    let names: Vec<&str> = m
                        .contexts
                        .iter()
                        .map(|c| exec.contexts[*c as usize].name.as_str())
                        .collect();
                    let names = if names.is_empty() {
                        "none".to_string()
                    } else {
                        names.join(", ")
                    };
                    format!("`{}` ({names})", m.name)
                })
                .collect();
            writeln!(
                w,
                "- `{}`: {}",
                arch.nodes[l.trait_ as usize].name,
                methods.join("; ")
            )
            .unwrap();
        }
        writeln!(w).unwrap();
    }
}

/// The nodes related to `id` by edges of `kind`, best ranked first.
fn related(arch: &Arch, id: NodeId, kind: EdgeKind, outgoing: bool) -> Vec<NodeId> {
    let mut others: Vec<NodeId> = arch
        .edges
        .iter()
        .filter(|e| e.kind == kind && if outgoing { e.from == id } else { e.to == id })
        .map(|e| if outgoing { e.to } else { e.from })
        .collect();
    others.sort();
    others.dedup();
    others
}

/// Node names as code, each name once: distinct items can share one.
fn code_list(arch: &Arch, ids: &[NodeId]) -> String {
    let mut seen = std::collections::HashSet::new();
    ids.iter()
        .map(|id| arch.nodes[*id as usize].name.as_str())
        .filter(|name| seen.insert(*name))
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Up to a few nodes, then a count of the rest.
fn capped(arch: &Arch, ids: &[NodeId]) -> String {
    let list = code_list(arch, &ids[..ids.len().min(MAX_RELATED)]);
    match ids.len().saturating_sub(MAX_RELATED) {
        0 => list,
        more => format!("{list}, and {more} more"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arch::{CrateDep, CrateInfo, Edge, Field, Node, NodeKind, rank::Metrics};

    fn node(name: &str, role: Role, krate: &str) -> Node {
        Node {
            path: format!("{krate}::{name}"),
            name: name.to_string(),
            kind: if role == Role::Trait {
                NodeKind::Trait
            } else {
                NodeKind::Struct
            },
            krate: krate.to_string(),
            file: format!("{krate}/src/lib.rs"),
            line: 9,
            public: true,
            summary: Some(format!("The {name}.")),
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

    #[test]
    fn renders_subsystems_and_abstractions() {
        let mut engine = node("Engine", Role::Component, "engine");
        engine.holds = vec![Field {
            name: "devices".to_string(),
            ty: "Vec<Box<dyn Device>>".to_string(),
            targets: vec![0],
            shared: false,
        }];
        let arch = Arch {
            target_directory: Default::default(),
            crates: vec![
                CrateInfo {
                    name: "core".to_string(),
                    summary: Some("Core types.".to_string()),
                    lib: true,
                },
                CrateInfo {
                    name: "engine".to_string(),
                    summary: None,
                    lib: true,
                },
            ],
            crate_deps: vec![CrateDep {
                from: "engine".to_string(),
                to: "core".to_string(),
                items: vec![0],
            }],
            nodes: vec![node("Device", Role::Trait, "core"), engine],
            edges: vec![Edge {
                from: 1,
                to: 0,
                kind: EdgeKind::Owns,
                count: 1,
            }],
            exec: Default::default(),
        };
        let md = markdown(&arch, Budget::default());
        assert!(md.starts_with("# core architecture\n"));
        // Crates that build on others come first.
        let (engine_at, core_at) = (
            md.find("- `engine`:").unwrap(),
            md.find("- `core`: Core types.").unwrap(),
        );
        assert!(engine_at < core_at);
        assert!(md.contains("Uses `core`."));
        assert!(md.contains("- `Device` in `core` (`core/src/lib.rs:10`): The Device."));
        assert!(md.contains("  - holds `devices: Vec<Box<dyn Device>>`"));
    }
}

fn spines(arch: &Arch, w: &mut String) {
    if arch.exec.spines.is_empty() {
        return;
    }
    writeln!(w, "## Call spines\n").unwrap();
    writeln!(
        w,
        "What happens from each entry point, in order: calls that leave the caller's file, \
         calls through traits, and contexts started, a few levels deep.\n"
    )
    .unwrap();
    for spine in arch.exec.spines.iter().take(MAX_SPINES) {
        let context = &arch.exec.contexts[spine.context as usize].name;
        // A spine from one function is headed by it.
        let steps = match &spine.steps[..] {
            [only] if only.label == spine.title => &only.steps[..],
            steps => steps,
        };
        if steps.is_empty() {
            continue;
        }
        if *context == spine.title {
            writeln!(w, "### {context}\n").unwrap();
        } else {
            writeln!(w, "### `{}`, in {context}\n", spine.title).unwrap();
        }
        let mut depth = (1..=SPINE_DEPTH)
            .rev()
            .find(|d| count_steps(steps, *d) <= SPINE_LINES)
            .unwrap_or(1);
        // Too little to say anything: a level more, cut short.
        if depth < SPINE_DEPTH && count_steps(steps, depth) < SPINE_LINES / 3 {
            depth += 1;
        }
        let mut lines = 0;
        spine_steps(steps, 0, depth, &mut lines, w);
        if lines >= SPINE_LINES {
            writeln!(w, "- ...").unwrap();
        }
        writeln!(w).unwrap();
    }
}

/// The number of steps in the top `depth` levels.
fn count_steps(steps: &[Step], depth: usize) -> usize {
    if depth == 0 {
        return 0;
    }
    steps
        .iter()
        .map(|s| 1 + count_steps(&s.steps, depth - 1))
        .sum()
}

fn spine_steps(steps: &[Step], depth: usize, max_depth: usize, lines: &mut usize, w: &mut String) {
    for step in steps {
        if *lines >= SPINE_LINES {
            return;
        }
        *lines += 1;
        let indent = "  ".repeat(depth);
        let text = match step.kind {
            StepKind::Call => format!("`{}`", step.label),
            StepKind::Dispatch => format!("`{}`, through the trait", step.label),
            StepKind::Spawn => format!("starts {}", step.label),
        };
        let note = match step.note {
            Some(Note::Above) => " (above)".to_string(),
            Some(Note::More(n)) => format!(" (and {n} more implementations)"),
            Some(Note::Deeper) => String::new(),
            None => String::new(),
        };
        writeln!(w, "{indent}- {text}{note}").unwrap();
        if depth + 1 < max_depth {
            spine_steps(&step.steps, depth + 1, max_depth, lines, w);
        }
    }
}
