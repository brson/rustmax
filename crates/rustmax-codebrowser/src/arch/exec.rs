//! Execution contexts, the channels between them, and which context calls which trait methods.
//!
//! A context is a thread, task, callback, or process the workspace starts,
//! found where code passes a closure to a function that runs it elsewhere:
//! `std::thread::spawn` and its kin, or a workspace function
//! with a `Send` closure parameter, like an audio backend's `start`.
//! Everything not started that way runs in the caller's context.
//!
//! Functions are assigned to contexts by following calls from each context's entry,
//! through trait methods to their implementations.
//! Calls inside a closure belong to the context it starts, not the function around it,
//! so closures are located with `syn`, since neither rustdoc nor SCIP records their spans.
//!
//! Channels are found by type: fields and parameters holding the ends of a queue,
//! and types that map shared memory.

use super::spine::{self, Spine, Step};
use super::{Edge, EdgeKind, Node, NodeId, Overrides};
use crate::index::{Index, SymId, Target};
use rmx::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use syn::spanned::Spanned;
use syn::visit::Visit;

/// Facts gathered from rustdoc JSON while the graph is built.
#[derive(Default)]
pub(super) struct Facts {
    /// Function and method spans per file, as zero-based `(first line, last line, function)`.
    pub fn_spans: HashMap<String, Vec<(u32, u32, SymId)>>,
    /// Each trait's methods in declaration order, and whether each takes `self`.
    pub trait_methods: HashMap<SymId, TraitMethods>,
    /// Trait methods to the impl methods implementing them.
    pub dispatch: HashMap<SymId, Vec<SymId>>,
    /// Workspace functions that take a closure they run in another context.
    pub spawners: HashMap<SymId, Spawner>,
    pub endpoints: Vec<Endpoint>,
    /// Traits with `Copy` as a supertrait, like numeric abstractions.
    pub value_traits: HashSet<SymId>,
}

/// A workspace function that runs closures it is given in another context.
pub(super) struct Spawner {
    /// The positions of the closures among its inputs, `self` included.
    pub sent: Vec<usize>,
    /// Whether its first input is `self`, which method syntax passes outside the parentheses.
    pub receiver: bool,
}

/// A field or parameter holding one end of a channel.
pub(super) struct Endpoint {
    /// The type holding the field, or the function taking the parameter.
    pub holder: SymId,
    /// The channel's module, like `rtrb` or `std::sync::mpsc`.
    pub family: String,
    pub send: bool,
    /// The item type, as written.
    pub item: String,
    pub item_sym: Option<SymId>,
}

/// The execution side of the architecture.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Exec {
    /// The caller's context first, then the rest by how much they run.
    pub contexts: Vec<Context>,
    pub channels: Vec<Channel>,
    /// For each trait some context calls, which contexts call each method.
    pub lifecycles: Vec<Lifecycle>,
    /// What happens from each entry point.
    #[serde(default)]
    pub spines: Vec<Spine>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Context {
    /// What identifies the context from one run to the next, whatever its name:
    /// its kind and the function starting it.
    pub key: String,
    pub name: String,
    pub kind: ContextKind,
    /// The function that starts it, like `std::thread::spawn`.
    pub via: Option<String>,
    /// The node whose code starts it.
    pub spawner: Option<NodeId>,
    pub file: Option<String>,
    /// Zero-based.
    pub line: u32,
    /// The functions it calls first, as `Owner::name`.
    pub entries: Vec<String>,
    /// The nodes of the functions it calls first: the functions, or the types whose methods they are.
    #[serde(default)]
    pub entry_nodes: Vec<NodeId>,
    /// The number of nodes whose code it runs.
    pub reach: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextKind {
    /// Whatever thread calls into the workspace's code.
    Caller,
    Thread,
    Task,
    /// A closure handed to a workspace function that runs it elsewhere.
    Callback,
    Process,
}

impl ContextKind {
    pub fn name(self) -> &'static str {
        match self {
            ContextKind::Caller => "caller",
            ContextKind::Thread => "thread",
            ContextKind::Task => "task",
            ContextKind::Callback => "callback",
            ContextKind::Process => "process",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Channel {
    pub kind: ChannelKind,
    /// The channel's module, or for shared memory, "shared memory".
    pub family: String,
    /// The item type, or the type mapping the memory.
    pub item: String,
    pub item_node: Option<NodeId>,
    /// Holders of the sending end, or of the shared memory.
    pub senders: Vec<NodeId>,
    pub receivers: Vec<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind {
    Queue,
    SharedMemory,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Lifecycle {
    #[serde(rename = "trait")]
    pub trait_: NodeId,
    pub methods: Vec<LifecycleMethod>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LifecycleMethod {
    pub name: String,
    /// Whether it takes `self`, as the steps of an object's lifecycle do.
    pub receiver: bool,
    /// The contexts whose code calls it.
    pub contexts: Vec<u32>,
}

impl Exec {
    /// Renumber node ids after nodes are reordered.
    pub(super) fn renumber(&mut self, new_id: &[u32]) {
        for c in &mut self.contexts {
            c.spawner = c.spawner.map(|n| new_id[n as usize]);
            for n in &mut c.entry_nodes {
                *n = new_id[*n as usize];
            }
        }
        for ch in &mut self.channels {
            ch.item_node = ch.item_node.map(|n| new_id[n as usize]);
            for list in [&mut ch.senders, &mut ch.receivers] {
                for n in list.iter_mut() {
                    *n = new_id[*n as usize];
                }
            }
        }
        for l in &mut self.lifecycles {
            l.trait_ = new_id[l.trait_ as usize];
        }
        fn renumber_steps(steps: &mut [Step], new_id: &[u32]) {
            for step in steps {
                step.node = step.node.map(|n| new_id[n as usize]);
                renumber_steps(&mut step.steps, new_id);
            }
        }
        for spine in &mut self.spines {
            renumber_steps(&mut spine.steps, new_id);
        }
        // Most important first: by the best-ranked node at either end.
        self.channels
            .sort_by_key(|ch| ch.senders.iter().chain(&ch.receivers).min().copied());
        self.lifecycles.sort_by_key(|l| l.trait_);
    }
}

/// Spines written: the binaries' `main`s and the overrides' entries first, then contexts by reach.
const MAX_SPINES: usize = 16;

/// What kind of context an external function starts, if any.
fn external_spawn(path: &str) -> Option<ContextKind> {
    let (krate, last) = (path.split("::").next()?, path.rsplit("::").next()?);
    match (krate, last) {
        ("std", "spawn" | "spawn_scoped" | "spawn_unchecked")
            if path.starts_with("std::thread::") =>
        {
            Some(ContextKind::Thread)
        }
        (
            "rayon" | "rayon_core",
            "spawn" | "spawn_fifo" | "spawn_broadcast" | "join" | "join_context" | "scope"
            | "scope_fifo",
        ) => Some(ContextKind::Thread),
        // A parallel iterator runs the closures it is given on rayon's pool.
        (
            "rayon",
            "for_each" | "for_each_with" | "for_each_init" | "try_for_each" | "try_for_each_with"
            | "try_for_each_init" | "map" | "map_with" | "map_init" | "flat_map" | "flat_map_iter"
            | "filter" | "filter_map" | "fold" | "reduce" | "try_fold" | "try_reduce" | "any"
            | "all" | "find_any" | "find_first" | "find_map_any" | "inspect",
        ) if path.contains("ParallelIterator::") => Some(ContextKind::Thread),
        (
            "tokio" | "async_std" | "smol" | "futures_util" | "futures_executor" | "futures_task",
            "spawn" | "spawn_local" | "spawn_blocking" | "spawn_obj" | "spawn_local_obj",
        ) => Some(ContextKind::Task),
        (
            "cpal",
            "build_output_stream"
            | "build_input_stream"
            | "build_output_stream_raw"
            | "build_input_stream_raw",
        ) => Some(ContextKind::Callback),
        ("std", "new") if path == "std::process::Command::new" => Some(ContextKind::Process),
        _ => None,
    }
}

/// Whether an external function maps shared memory.
fn maps_memory(path: &str) -> bool {
    let last = path.rsplit("::").next().unwrap_or(path);
    matches!(last, "mmap" | "memfd_create" | "shm_open")
        || path.starts_with("memmap2::")
        || path.starts_with("shared_memory::")
}

/// A zero-based `(line, byte column)` position.
pub(super) type Pos = (u32, u32);
/// A start and an end position, exclusive.
type Range = (Pos, Pos);

/// A context started at a call site, before it is known to call anything.
struct Site {
    kind: ContextKind,
    via: SymId,
    file: String,
    line: u32,
    /// The position of the called function's name.
    at: Pos,
    /// The function the call is in.
    caller: SymId,
    /// The call's arguments, whose code runs in the new context.
    args: Vec<Range>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Caller {
    Fn(SymId),
    Context(u32),
}

pub(super) struct Input<'a> {
    pub facts: Facts,
    pub index: &'a Index,
    pub workspace_root: &'a Path,
    pub nodes: &'a [Node],
    pub edges: &'a [Edge],
    pub resolve: &'a dyn Fn(SymId) -> Option<NodeId>,
    pub overrides: &'a Overrides,
}

/// What [`build`] finds: contexts and channels, and for each node,
/// the contexts that run its code and the one it belongs to, if one stands out.
pub(super) struct Built {
    pub exec: Exec,
    pub node_contexts: Vec<Vec<u32>>,
    pub homes: Vec<Option<u32>>,
    /// The context names from the overrides that were used.
    pub used_names: Vec<String>,
}

/// Each trait's methods: name, symbol, and whether it takes `self`.
type TraitMethods = Vec<(String, SymId, bool)>;

pub(super) fn build(input: Input) -> AnyResult<Built> {
    let Input {
        facts,
        index,
        workspace_root,
        nodes,
        edges,
        resolve,
        overrides,
    } = input;
    let mut used_names = Vec::new();
    let fn_set: HashSet<SymId> = facts
        .fn_spans
        .values()
        .flatten()
        .map(|s| s.2)
        .chain(facts.trait_methods.values().flatten().map(|m| m.1))
        .collect();
    let trait_method_set: HashSet<SymId> = facts
        .trait_methods
        .values()
        .flatten()
        .map(|m| m.1)
        .collect();
    let implements: HashMap<SymId, SymId> = facts
        .dispatch
        .iter()
        .flat_map(|(tr, impls)| impls.iter().map(|i| (*i, *tr)))
        .collect();
    let fn_lines: HashMap<&str, Vec<Option<SymId>>> = facts
        .fn_spans
        .iter()
        .map(|(path, spans)| (path.as_str(), super::facts::paint_lines(spans)))
        .collect();
    let fn_at = |path: &str, line: u32| {
        fn_lines
            .get(path)
            .and_then(|l| l.get(line as usize).copied().flatten())
    };

    // Spawn sites, and the nodes whose code maps shared memory.
    let mut sites: Vec<Site> = Vec::new();
    let mut maps: BTreeSet<NodeId> = BTreeSet::new();
    let mut paths: Vec<&String> = index.documents.keys().collect();
    paths.sort();
    for path in &paths {
        let doc = &index.documents[*path];
        let mut wanted: Vec<(u32, u32, ContextKind, SymId)> = Vec::new();
        for occ in doc.occurrences.iter().filter(|o| !o.is_def) {
            let Target::Global(sym) = occ.target else {
                continue;
            };
            let symbol = &index.symbols[sym as usize];
            let kind = if facts.spawners.contains_key(&sym) {
                Some(ContextKind::Callback)
            } else if symbol.is_local_to_workspace() {
                None
            } else {
                let display = symbol.display_path();
                if maps_memory(&display)
                    && let Some(node) = fn_at(path, occ.line).and_then(resolve)
                {
                    maps.insert(node);
                }
                external_spawn(&display)
            };
            if let Some(kind) = kind {
                wanted.push((occ.line, occ.start, kind, sym));
            }
        }
        if wanted.is_empty() {
            continue;
        }
        let file = workspace_root.join(path);
        let source = std::fs::read_to_string(&file)
            .with_context(|| format!("failed to read {}", file.display()))?;
        let calls = calls(&source);
        for (line, col, kind, via) in wanted {
            let Some(call) = calls.get(&(line, col)) else {
                continue;
            };
            // Running a program by name is using a tool; running one from a path the code is given is
            // starting a part of the system.
            if kind == ContextKind::Process && call.literal_first {
                continue;
            }
            // Calls outside any documented function are in tests.
            let Some(caller) = fn_at(path, line) else {
                continue;
            };
            // A spawner's own body hands its closure on to whatever really runs it:
            // that is how its contexts start, not another context.
            if facts.spawners.contains_key(&caller)
                || implements
                    .get(&caller)
                    .is_some_and(|t| facts.spawners.contains_key(t))
            {
                continue;
            }
            let args = match (kind, facts.spawners.get(&via)) {
                (ContextKind::Process, _) => Vec::new(),
                // Only the closures a workspace spawner sends run elsewhere; its other arguments run here.
                (_, Some(spawner)) => {
                    let skip = usize::from(spawner.receiver && call.method);
                    spawner
                        .sent
                        .iter()
                        .filter_map(|i| i.checked_sub(skip))
                        .filter_map(|i| call.args.get(i).copied())
                        .collect()
                }
                (_, None) => call.args.clone(),
            };
            sites.push(Site {
                kind,
                via,
                file: path.to_string(),
                line,
                at: (line, col),
                caller,
                args,
            });
        }
    }

    // Calls, each attributed to the closure of a context it is inside, or else the enclosing function.
    let mut calls_from: HashMap<Caller, BTreeSet<SymId>> = HashMap::new();
    // Each function's calls and the contexts it starts, in source order, for the spines.
    let mut events: HashMap<SymId, Vec<(Pos, spine::Event)>> = HashMap::new();
    let mut called: HashSet<SymId> = HashSet::new();
    let mut ranges_by_file: HashMap<&str, Vec<(Range, u32)>> = HashMap::new();
    for (i, site) in sites.iter().enumerate() {
        for range in &site.args {
            ranges_by_file
                .entry(site.file.as_str())
                .or_default()
                .push((*range, i as u32 + 1));
        }
    }
    for path in &paths {
        let doc = &index.documents[*path];
        let ranges = ranges_by_file
            .get(path.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for occ in doc.occurrences.iter().filter(|o| !o.is_def) {
            let Target::Global(sym) = occ.target else {
                continue;
            };
            if !fn_set.contains(&sym) {
                continue;
            }
            let pos = (occ.line, occ.start);
            let inner = ranges
                .iter()
                .filter(|((start, end), _)| *start <= pos && pos < *end)
                .min_by_key(|((start, end), _)| (end.0 - start.0, end.1.wrapping_sub(start.1)));
            let caller = match inner {
                Some((_, ctx)) => Caller::Context(*ctx),
                None => match fn_at(path, occ.line) {
                    Some(f) if f != sym => Caller::Fn(f),
                    _ => continue,
                },
            };
            if let Caller::Fn(f) = caller {
                events
                    .entry(f)
                    .or_default()
                    .push((pos, spine::Event::Call(sym)));
            }
            calls_from.entry(caller).or_default().insert(sym);
            called.insert(sym);
        }
    }

    // Keep the contexts that run some workspace code, and processes. Context 0 is the caller's.
    let caller_name = overrides.contexts.get("caller").cloned();
    if caller_name.is_some() {
        used_names.push("caller".to_string());
    }
    let mut contexts = vec![Context {
        key: "caller".to_string(),
        name: caller_name.unwrap_or_else(|| "caller".to_string()),
        kind: ContextKind::Caller,
        via: None,
        spawner: None,
        file: None,
        line: 0,
        entries: Vec::new(),
        entry_nodes: Vec::new(),
        reach: 0,
    }];
    let mut roots: Vec<Vec<SymId>> = vec![Vec::new()];
    // Where each context is started: the function, the position, and the context.
    let mut started: Vec<(SymId, Pos, u32)> = Vec::new();
    for (i, site) in sites.iter().enumerate() {
        let entry_fns: Vec<SymId> = calls_from
            .get(&Caller::Context(i as u32 + 1))
            .into_iter()
            .flatten()
            .copied()
            .collect();
        if entry_fns.is_empty() && site.kind != ContextKind::Process {
            continue;
        }
        let entries: Vec<String> = entry_fns.iter().map(|f| short_path(index, *f)).collect();
        let entry_nodes: BTreeSet<NodeId> = entry_fns.iter().filter_map(|f| resolve(*f)).collect();
        let via = short_path(index, site.via);
        let spawner = resolve(site.caller);
        // A name from the overrides, by an entry or the function starting the context.
        let given = entry_fns.iter().chain([&site.caller]).find_map(|f| {
            let path = index.symbols[*f as usize].display_path();
            overrides
                .context_name(&path)
                .map(|name| (super::without_generics(&path), name))
        });
        let name = match (given, &entries[..]) {
            (Some((key, name)), _) => {
                used_names.push(key);
                name.to_string()
            }
            (None, [only]) => only.clone(),
            (None, _) => format!("{} in {}", site.kind.name(), short_path(index, site.caller)),
        };
        let mut key = format!(
            "{} {}",
            site.kind.name(),
            super::without_generics(&index.symbols[site.caller as usize].display_path())
        );
        // Several contexts started in one function are told apart by order.
        let same = contexts
            .iter()
            .filter(|c| c.key == key || c.key.starts_with(&format!("{key} #")))
            .count();
        if same > 0 {
            key = format!("{key} #{}", same + 1);
        }
        contexts.push(Context {
            key,
            name,
            kind: site.kind,
            via: Some(via),
            spawner,
            file: Some(site.file.clone()),
            line: site.line,
            entries,
            entry_nodes: entry_nodes.into_iter().collect(),
            reach: 0,
        });
        started.push((site.caller, site.at, contexts.len() as u32 - 1));
        roots.push(entry_fns);
    }
    // The caller's context starts at functions nothing in the workspace calls,
    // other than trait methods and their implementations, which are reached by dispatch.
    roots[0] = fn_set
        .iter()
        .filter(|f| {
            !called.contains(f) && !trait_method_set.contains(f) && !implements.contains_key(f)
        })
        .copied()
        .collect();
    roots[0].sort();

    // Follow calls from each context's roots, through trait methods to their implementations.
    // Nodes reached without passing through a trait method are reached directly.
    let mut node_contexts: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); nodes.len()];
    let mut direct_contexts: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); nodes.len()];
    let mut method_contexts: HashMap<SymId, BTreeSet<u32>> = HashMap::new();
    for (ctx, ctx_roots) in roots.iter().enumerate() {
        let mut seen: HashMap<SymId, bool> = ctx_roots.iter().map(|r| (*r, true)).collect();
        let mut queue: VecDeque<(SymId, bool)> = ctx_roots.iter().map(|r| (*r, true)).collect();
        let mut reached: BTreeSet<NodeId> = BTreeSet::new();
        while let Some((f, direct)) = queue.pop_front() {
            if let Some(node) = resolve(f) {
                reached.insert(node);
                // Calling a trait's method does not run the trait's code, but its implementations'.
                if direct && !trait_method_set.contains(&f) {
                    direct_contexts[node as usize].insert(ctx as u32);
                }
            }
            let callees = calls_from
                .get(&Caller::Fn(f))
                .into_iter()
                .flatten()
                .map(|c| (*c, direct));
            let impls = facts
                .dispatch
                .get(&f)
                .into_iter()
                .flatten()
                .map(|i| (*i, false));
            for (next, next_direct) in callees.chain(impls) {
                if trait_method_set.contains(&next) {
                    method_contexts.entry(next).or_default().insert(ctx as u32);
                }
                // Visit again if now reached directly where before only through a trait.
                match seen.get(&next) {
                    Some(true) => {}
                    Some(false) if !next_direct => {}
                    _ => {
                        seen.insert(next, next_direct);
                        queue.push_back((next, next_direct));
                    }
                }
            }
        }
        // A context's entries are trait methods only through its first calls.
        for f in ctx_roots.iter().filter(|f| trait_method_set.contains(f)) {
            method_contexts.entry(*f).or_default().insert(ctx as u32);
        }
        contexts[ctx].reach = reached.len() as u32;
        for node in reached {
            node_contexts[node as usize].insert(ctx as u32);
        }
    }

    // A node belongs to the one started context that calls its code directly:
    // the caller's context sets up much of what others run, like an engine it constructs.
    // Otherwise to the one context that runs its code at all, and code run by several is shared.
    let mut home: Vec<Option<u32>> = node_contexts
        .iter()
        .zip(&direct_contexts)
        .map(|(all, direct)| {
            let started_direct: Vec<u32> = direct.iter().copied().filter(|c| *c != 0).collect();
            match (&started_direct[..], all.len()) {
                ([one], _) => Some(*one),
                ([], 1) => all.first().copied(),
                _ => None,
            }
        })
        .collect();
    // Types without code of their own go where the types holding them are.
    loop {
        let mut changed = false;
        for id in 0..nodes.len() {
            if home[id].is_some() || !node_contexts[id].is_empty() {
                continue;
            }
            let owners: BTreeSet<Option<u32>> = edges
                .iter()
                .filter(|e| e.to == id as u32 && e.kind == EdgeKind::Owns)
                .map(|e| home[e.from as usize])
                .collect();
            if owners.len() == 1
                && let Some(Some(ctx)) = owners.first()
            {
                home[id] = Some(*ctx);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut channels = queues(&facts.endpoints, resolve);
    for region in maps {
        let holders: Vec<NodeId> = edges
            .iter()
            .filter(|e| e.to == region && e.kind == EdgeKind::Owns)
            .map(|e| e.from)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if holders.len() < 2 {
            continue;
        }
        // Code across shared memory from a process launcher, which nothing in the workspace calls,
        // is the code the process runs.
        for (ctx, context) in contexts
            .iter_mut()
            .enumerate()
            .filter(|(_, c)| c.kind == ContextKind::Process)
        {
            if !context.spawner.is_some_and(|s| holders.contains(&s)) {
                continue;
            }
            for h in &holders {
                if Some(*h) != context.spawner && node_contexts[*h as usize].iter().all(|c| *c == 0)
                {
                    home[*h as usize] = Some(ctx as u32);
                    node_contexts[*h as usize] = BTreeSet::from([ctx as u32]);
                    context.entries.push(nodes[*h as usize].name.clone());
                    context.entry_nodes.push(*h);
                    context.reach += 1;
                }
            }
        }
        channels.push(Channel {
            kind: ChannelKind::SharedMemory,
            family: "shared memory".to_string(),
            item: nodes[region as usize].name.clone(),
            item_node: Some(region),
            senders: holders,
            receivers: Vec::new(),
        });
    }

    let mut lifecycles = Vec::new();
    let mut traits: Vec<(&SymId, &TraitMethods)> = facts.trait_methods.iter().collect();
    traits.sort_by_key(|(t, _)| **t);
    for (tr, methods) in traits {
        let Some(trait_) = resolve(*tr) else { continue };
        let methods: Vec<LifecycleMethod> = methods
            .iter()
            .map(|(name, sym, receiver)| LifecycleMethod {
                name: name.clone(),
                receiver: *receiver,
                contexts: method_contexts
                    .get(sym)
                    .into_iter()
                    .flatten()
                    .copied()
                    .collect(),
            })
            .collect();
        // Traits of only associated functions, like math kernels, have no objects to have lifecycles.
        if methods.iter().any(|m| m.receiver && !m.contexts.is_empty()) {
            lifecycles.push(Lifecycle { trait_, methods });
        }
    }

    // Order contexts by reach, keeping the caller's first.
    let mut order: Vec<usize> = (1..contexts.len()).collect();
    order.sort_by_key(|i| std::cmp::Reverse(contexts[*i].reach));
    order.insert(0, 0);
    let mut new_ctx = vec![0u32; contexts.len()];
    for (new, old) in order.iter().enumerate() {
        new_ctx[*old] = new as u32;
    }
    let mut slots: Vec<Option<Context>> = contexts.into_iter().map(Some).collect();
    let contexts: Vec<Context> = order
        .iter()
        .map(|i| slots[*i].take().expect("each context once"))
        .collect();
    let node_contexts: Vec<Vec<u32>> = node_contexts
        .into_iter()
        .map(|set| {
            let mut v: Vec<u32> = set.into_iter().map(|c| new_ctx[c as usize]).collect();
            v.sort();
            v
        })
        .collect();
    let home: Vec<Option<u32>> = home
        .into_iter()
        .map(|h| h.map(|c| new_ctx[c as usize]))
        .collect();
    for l in &mut lifecycles {
        for m in &mut l.methods {
            for c in &mut m.contexts {
                *c = new_ctx[*c as usize];
            }
            m.contexts.sort();
        }
    }

    // Spines, from the binaries' `main`s, the entries the overrides name, and each started context.
    for (f, at, ctx) in started {
        events
            .entry(f)
            .or_default()
            .push((at, spine::Event::Spawn(new_ctx[ctx as usize])));
    }
    for list in events.values_mut() {
        list.sort();
        // A function called twice is one step, where it is first called;
        // a call to a workspace spawner is the context it starts.
        let mut first = HashSet::new();
        list.retain(|(_, e)| match e {
            spine::Event::Call(f) => !facts.spawners.contains_key(f) && first.insert(*f),
            spine::Event::Spawn(_) => true,
        });
    }
    // By the node's file: binaries of one package share a `main` symbol, whose definition can be any of theirs.
    let in_tests = |f: SymId| {
        let Some(node) = resolve(f) else { return true };
        nodes[node as usize]
            .file
            .split('/')
            .any(|dir| matches!(dir, "tests" | "benches" | "examples"))
    };
    let mut entries: Vec<(String, u32, Vec<SymId>)> = Vec::new();
    let mut mains: Vec<SymId> = roots[0]
        .iter()
        .copied()
        .filter(|f| index.symbols[*f as usize].name == "main" && !in_tests(*f))
        .collect();
    mains.sort_by_cached_key(|f| index.symbols[*f as usize].display_path());
    for f in mains {
        entries.push((spine::label(index, f), 0, vec![f]));
    }
    for entry in &overrides.spines.entries {
        let found = fn_set
            .iter()
            .copied()
            .filter(|f| {
                super::without_generics(&index.symbols[*f as usize].display_path()) == *entry
            })
            .min();
        if let Some(f) = found {
            used_names.push(entry.clone());
            // The context its node belongs to, or else the caller's.
            let ctx = resolve(f).and_then(|n| home[n as usize]).unwrap_or(0);
            entries.push((spine::label(index, f), ctx, vec![f]));
        }
    }
    for (old, ctx_roots) in roots.iter().enumerate().skip(1) {
        if !ctx_roots.is_empty() {
            let ctx = new_ctx[old];
            entries.push((contexts[ctx as usize].name.clone(), ctx, ctx_roots.clone()));
        }
    }
    entries.sort_by_key(|(_, ctx, _)| *ctx);
    entries.truncate(MAX_SPINES);
    let spawn_sites: Vec<(String, u32, String)> = contexts
        .iter()
        .map(|c| (c.file.clone().unwrap_or_default(), c.line, c.name.clone()))
        .collect();
    let lengths: HashMap<SymId, u32> = facts
        .fn_spans
        .values()
        .flatten()
        .map(|(first, last, f)| (*f, last - first + 1))
        .collect();
    // Trait methods that are not calls on objects: associated functions, and the methods of numeric traits.
    let associated: HashSet<SymId> = facts
        .trait_methods
        .iter()
        .flat_map(|(tr, methods)| methods.iter().map(move |m| (tr, m)))
        .filter(|(tr, (_, _, receiver))| !receiver || facts.value_traits.contains(tr))
        .map(|(_, (_, m, _))| *m)
        .collect();
    let spines = spine::build(
        &spine::Input {
            index,
            facts: &facts,
            resolve,
            events: &events,
            spawn_sites: &spawn_sites,
            lengths: &lengths,
            associated: &associated,
        },
        &entries,
    );

    Ok(Built {
        exec: Exec {
            contexts,
            channels,
            lifecycles,
            spines,
        },
        node_contexts,
        homes: home,
        used_names,
    })
}

/// Pair channel ends by family and item type.
fn queues(endpoints: &[Endpoint], resolve: &dyn Fn(SymId) -> Option<NodeId>) -> Vec<Channel> {
    // Items are told apart by node where they are workspace types, since paths are as written.
    type Ends = (String, BTreeSet<NodeId>, BTreeSet<NodeId>);
    let mut by_channel: BTreeMap<(&str, Result<NodeId, &str>), Ends> = BTreeMap::new();
    for e in endpoints {
        let Some(holder) = resolve(e.holder) else {
            continue;
        };
        let item = e.item_sym.and_then(resolve).ok_or(e.item.as_str());
        let entry = by_channel
            .entry((&e.family, item))
            .or_insert_with(|| (e.item.clone(), default(), default()));
        if e.item.len() < entry.0.len() {
            entry.0 = e.item.clone();
        }
        if e.send {
            entry.1.insert(holder);
        } else {
            entry.2.insert(holder);
        }
    }
    by_channel
        .into_iter()
        .map(
            |((family, item_node), (item, senders, receivers))| Channel {
                kind: ChannelKind::Queue,
                family: family.to_string(),
                item,
                item_node: item_node.ok(),
                senders: senders.into_iter().collect(),
                receivers: receivers.into_iter().collect(),
            },
        )
        .collect()
}

/// A function's name with its owner, like `RtParallelEngine::process`.
fn short_path(index: &Index, sym: SymId) -> String {
    let path = index.symbols[sym as usize].display_path();
    let mut parts = path.rsplit("::");
    match (parts.next(), parts.next()) {
        (Some(name), Some(owner)) if owner.starts_with(char::is_uppercase) => {
            format!("{owner}::{name}")
        }
        (Some(name), Some(module)) if module == "functions" || module == "thread" => {
            format!("thread::{name}")
        }
        (Some(name), _) => name.to_string(),
        _ => path,
    }
}

/// A call in a source file: where its arguments are,
/// whether the first is a string literal, and whether it is in method syntax.
struct Call {
    args: Vec<Range>,
    literal_first: bool,
    method: bool,
}

/// The calls in a file, keyed by the position of the called function's or method's name.
fn calls(source: &str) -> HashMap<Pos, Call> {
    let Ok(file) = syn::parse_file(source) else {
        return HashMap::new();
    };
    let lines: Vec<&str> = source.lines().collect();
    let mut v = CallVisitor {
        lines: &lines,
        calls: HashMap::new(),
    };
    v.visit_file(&file);
    v.calls
}

struct CallVisitor<'s> {
    lines: &'s [&'s str],
    calls: HashMap<Pos, Call>,
}

impl CallVisitor<'_> {
    /// A span position as a zero-based line and byte column, as SCIP gives them.
    fn pos(&self, at: proc_macro2::LineColumn) -> Pos {
        let line = at.line as u32 - 1;
        let text = self.lines.get(line as usize).copied().unwrap_or("");
        let byte = text
            .char_indices()
            .nth(at.column)
            .map(|(b, _)| b)
            .unwrap_or(text.len());
        (line, byte as u32)
    }

    fn record<'a>(
        &mut self,
        name: proc_macro2::Span,
        args: impl Iterator<Item = &'a syn::Expr>,
        method: bool,
    ) {
        let args: Vec<&syn::Expr> = args.collect();
        let literal_first = matches!(
            args.first(),
            Some(syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(_),
                ..
            }))
        );
        let args = args
            .iter()
            .map(|a| (self.pos(a.span().start()), self.pos(a.span().end())))
            .collect();
        self.calls.insert(
            self.pos(name.start()),
            Call {
                args,
                literal_first,
                method,
            },
        );
    }
}

impl<'ast> Visit<'ast> for CallVisitor<'_> {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = &*call.func
            && let Some(last) = p.path.segments.last()
        {
            self.record(last.ident.span(), call.args.iter(), false);
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.record(call.method.span(), call.args.iter(), true);
        syn::visit::visit_expr_method_call(self, call);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closure_arguments_are_located() {
        let source = "fn f() {\n    let h = std::thread::spawn(move || {\n        work();\n    });\n    Command::new(\"git\");\n}\n";
        let calls = calls(source);
        let spawn = &calls[&(1, 25)];
        assert_eq!(spawn.args, [((1, 31), (3, 5))]);
        assert!(!spawn.literal_first);
        assert!(calls[&(4, 13)].literal_first);
        assert!(calls[&(2, 8)].args.is_empty());
    }

    #[test]
    fn channel_ends_pair_by_item_node() {
        // The same item written two ways is one channel; a different item is another.
        let end = |holder, send, item: &str, item_sym| Endpoint {
            holder,
            family: "rtrb".to_string(),
            send,
            item: item.to_string(),
            item_sym,
        };
        let endpoints = [
            end(1, true, "crate::driver::Command", Some(10)),
            end(2, false, "Command", Some(10)),
            end(2, true, "Response", Some(11)),
        ];
        let channels = queues(&endpoints, &|sym| Some(sym));
        assert_eq!(channels.len(), 2);
        assert_eq!(channels[0].item, "Command");
        assert_eq!(
            (&channels[0].senders[..], &channels[0].receivers[..]),
            (&[1][..], &[2][..])
        );
        assert_eq!(
            (&channels[1].senders[..], channels[1].receivers.len()),
            (&[2][..], 0)
        );
    }

    #[test]
    fn external_spawners() {
        assert_eq!(
            external_spawn("std::thread::functions::spawn"),
            Some(ContextKind::Thread)
        );
        assert_eq!(
            external_spawn("std::thread::builder::Builder::spawn"),
            Some(ContextKind::Thread)
        );
        assert_eq!(
            external_spawn("tokio::task::spawn::spawn"),
            Some(ContextKind::Task)
        );
        assert_eq!(
            external_spawn("std::process::Command::new"),
            Some(ContextKind::Process)
        );
        assert_eq!(
            external_spawn("rayon::iter::ParallelIterator::for_each"),
            Some(ContextKind::Thread)
        );
        assert_eq!(
            external_spawn("rayon_core::join::join"),
            Some(ContextKind::Thread)
        );
        assert_eq!(
            external_spawn("core::iter::traits::iterator::Iterator::for_each"),
            None
        );
        assert_eq!(external_spawn("std::process::Command::spawn"), None);
        assert_eq!(external_spawn("std::vec::Vec::new"), None);
        assert!(maps_memory("nix::sys::mman::mmap"));
        assert!(!maps_memory("std::collections::HashMap::map"));
    }
}
