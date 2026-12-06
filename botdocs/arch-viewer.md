# Architecture viewer

A top-down companion to the code browser. Where the browser shows the text
of code, the architecture viewer infers the few abstractions that carry a
workspace's design and shows how they relate: in space (who implements,
adapts, owns, depends on whom) and in time (which thread runs what, what
crosses between threads, what happens in order from an entry point).

Code is a bad medium for structure: nothing in the text says which 30 of
4,000 definitions matter, and when agents write the code, the person
directing them never builds that model by typing it. So the tool's first job
is ranking, the second is projecting the ranked graph into a few fixed views.
A plain list of the right 30 names is already valuable; a graph of 4,000 is
not.

Developed against `brson/synth4` (28 crates, about 200k lines, an audio
engine with a real-time thread, a sandbox process, and a separate media
database) and checked on `brson/datalove` (47 crates, about 244k lines, a
salsa-based compiler with a REPL engine thread and a parallel compile).
Both have hand-written design docs to compare against.


## Use

```
rustmax arch [WORKSPACE] [--scip INDEX] [-o DIR] [--report [N]] [--md]
             [--diff-from OLD/arch.json | --since REV]
```

Needs the pinned nightly for rustdoc JSON with private items. Writes to
`target/rmxarch`:

- `system.html`: the system map.
- `index.html`: the concept map.
- `exec.html`: the execution view.
- `spine.html`: call spines.
- `own.html`: ownership trees.
- `arch.md`: all of it as markdown, for agents and diffs.
- `arch.json`: the whole graph; `Arch::load` reads it back.

`--md` prints `arch.md`, `--report` the ranked text report used for tuning,
and `--diff-from` or `--since` what changed (see Diff). Status goes to
stderr when markdown is printed. Pages link to source in `target/rmxbrowse`
if a browser site is there.

`rustmax rmxdoc-browse` also writes these pages, into `arch/` beside `api/`
and `src/`, linked both ways; see `code-browser.md`.

On synth4: SCIP about 80 s, the first rustdoc pass about 4 minutes, later
ones under 30 s (cargo treats an unchanged `cargo rustdoc` as fresh, about
0.5 s per target), about 1,500 nodes and 8,000 edges.


## Code map

All in `crates/rustmax-codebrowser/src/arch/`, with `assets/arch.css` and
`assets/arch.js`.

| File | What |
|---|---|
| `mod.rs` | `Arch`, nodes, edges, `Overrides`, `analyze`, `analyze_index`, `write_site`, `Links`, `node_pages` |
| `facts.rs` | `Builder`: nodes, edges, fields, and execution facts from rustdoc JSON and SCIP |
| `rank.rs` | roles, scores, ownership propagation, renumbering by rank |
| `exec.rs` | contexts, channels, homes, lifecycles, and the call events spines use |
| `spine.rs` | call spines and `spine.html` |
| `view.rs` | concept map, page shell, shared panel data, `Budget`, `key_nodes` |
| `lanes.rs` | execution view |
| `system.rs` | system map and subsystems |
| `own.rs` | ownership trees |
| `markdown.rs` | `arch.md` |
| `diff.rs` | architecture diff |
| `since.rs` | analysis of an earlier commit for `--since` |
| `report.rs` | text report, `shows_lifecycle` |

Inputs are the code browser's: its SCIP index from rust-analyzer, `cargo
metadata`, and rustdoc JSON with private items through
`rustdoc::for_each_crate` and its rustdoc-to-SCIP `Matcher`. `syn` (with
`proc-macro2`'s `span-locations`) parses files where neither rustdoc nor
SCIP has what is needed: closure argument spans at spawn sites, and the
extent of functions attribute macros rewrote. Layout is the browser's
`graph::layered`. No graphviz; pages are self-contained and work from
`file://`.


## The graph

**Nodes** are structs, enums, unions, traits, type aliases, and free
functions. Methods, fields, variants, and associated items fold into their
owner; a blanket impl's methods fold into its trait. Derived impls are
skipped, except that a derived `Copy` marks the type.

**Matching rustdoc to SCIP** is by position: the SCIP definition with the
item's name inside the item's span. rustdoc gives an item an attribute macro
rewrote (a `#[salsa::tracked]` function) the attribute's span alone, so the
matcher also looks up to `ATTRIBUTE_SLACK` lines below it, and the item's
extent comes from `syn` (`facts::fn_ends`). Before this, datalove's 168
salsa queries were missing. Items of other workspace crates are matched by
path.

**Edges:**

| Edge | Meaning |
|---|---|
| `implements` | a type implements a trait |
| `adapts` | `impl<P: A> B for W<P>`: trait A is lifted to B |
| `owns` | a field holds the type |
| `shares` | a field holds it through `Arc`, `Rc`, or a lock |
| `bound` | a generic bound names the trait |
| `signature` | a trait's methods take or return the type |
| `uses` | SCIP references from inside the item's span |

`uses` references are attributed to the innermost rustdoc item span on the
line (`paint_lines`); references outside any span (imports, tests) count as
`loose_refs` and do not rank. `adapts` needs the bound trait not to require
`Copy` (that excludes numeric abstractions), the parameter to be held in a
field other than `PhantomData`, and no default for it (that excludes knobs
like `K: MathKernel = AudioMath`); otherwise `Sample` "adapted" to every
processor.

**Roles** (`rank::assign_roles`): traits; components, found by fixpoint, are
types implementing a seam or holding a trait or component; values are `Copy`
types, fieldless enums, and structs of at most one field; the rest are data.
A seam is a non-`Copy` workspace trait something is written against: held,
bounded by, or in a signature. An extension trait that only adds methods is
not one; when it was, datalove's `IrTypeExt` made every IR enum a component.
Each role ranks separately, which keeps vocabulary like `SampleRate` from
crowding out structure.

**Score:** crates and files relating to the node, crates using it as
vocabulary (signatures, fields, bounds), cross-file references, PageRank,
and for traits the spread of implementations; adapters gain a bonus, error
types lose most. Components and data then gain a quarter of the scores of
the three most important non-values they hold or are held by; without it
synth4's `ProcessNode`, used only inside its crate, ranked 8th instead of
first. Ties break by path, then line, so output is deterministic.

**Binaries:** other crates cannot refer to items of a crate with no lib
target, so its items get no credit from other crates (an edge from one is an
impl the binary writes for another crate's type, which the graph credits to
the type), and the system map lists no exports for it. Before this, a
private trait synth4's `dsp-report` implements for `synth4-dsp`'s
oscillators ranked as a key trait and an export of `synth4-cli`.

**Crate dependencies** come from SCIP references inside documented items,
credited to the crate of the file they are in. (Crediting an impl's code to
its self type made `synth4-dsp` look like it depended on the CLI that held
an impl for one of its types.)


## Execution

**Contexts start** at:

- calls to external spawners: `std::thread` spawns, rayon's `spawn`,
  `join`, `scope`, and the closure-taking `ParallelIterator` methods,
  tokio and futures `spawn*`, cpal `build_*_stream`;
- calls to workspace spawners, functions with a parameter whose type is a
  closure bounded `Send` or `Sync` (`exec::Spawner` records which
  parameters, since only those arguments run elsewhere: datalove's
  `warm(db, mode, items, query)` runs `items` in the caller);
- `std::process::Command::new` with a non-literal argument: a configured
  path is part of the system, a literal name is a tool.

The call's sent arguments are the context's body; their spans come from
`syn`. Dropped: spawns in a spawner's own body (its mechanism, not a new
context), spawns outside any documented function (tests), and contexts whose
arguments call no workspace function. Contexts have a stable `key` (kind and
the starting function's path, `#n` for several in one function) for diffs.

**The caller's context** starts at functions nothing in the workspace calls,
other than trait methods and their implementations.

**Propagation** follows calls (SCIP references from a function's span, or a
context's argument range, to a workspace function) and dispatches trait
methods to every implementation, tracking reach with and without passing
through a trait method ("direct").

**Home:** a node belongs to the one started context that reaches it
directly; else to the one context that reaches it at all; else it is shared.
The caller does not compete with started contexts, since it constructs much
of what they run (synth4's control thread builds the devices the audio
thread runs; letting the caller compete empties the audio lane). Types with
no code of their own inherit the home of the types owning them, if those
agree.

**Channels:** fields and parameters whose type's canonical path ends in
`Sender`, `Receiver`, `Producer`, `Consumer` (and sync and unbounded
variants), outside the workspace, with a non-generic item; ends pair by
family and item node. Shared memory: types whose code calls `mmap`,
`memfd_create`, `shm_open`, or `memmap2`; holders across shared memory from a
process launcher that nothing calls are put in that process's context.

**Lifecycles:** for each trait with `self` methods, which contexts call each
method. Shown only for non-`Copy` traits with implementors that more than
one context calls.


## Views

Every map page shares the shell (`view::shell`): navigation, zoom, a side
panel filled from per-box `ITEMS` data (path, crate, source and docs links,
why it ranked, contexts it runs in, relations by kind), and selection from
the URL hash `#node-N`. Colors are the first three categorical slots of the
dataviz skill's reference palette (trait blue, component orange, data aqua),
validated in light and dark; aqua is under 3:1 on light, so boxes also name
their role. Edge kinds differ by line and marker, not color.

**System map** (`system.rs`): subsystems are connected components of crate
dependencies, named by the first word most member crates share (else the
shortest name), with unconnected crates under "standalone". Each subsystem
is layered on its own, dependents above dependencies, without row wrapping
(wrapping garbled the layers). Dependencies implied through others are not
drawn (the panel lists them). Edge labels name the two best-ranked items
used, shown for the selected crate or all with a toggle.

**Concept map** (`view.rs`): the key nodes (`Arch::key_nodes`: 10 traits,
14 components, 8 data, no `Copy` traits). Implementors of a shown trait
collapse into a family box when there are at least three. Edges: implements,
adapts, owns, shares, supertraits, and a trait's signature types; uses edges
are hidden by default. Layering puts owners above what they hold,
implementors above traits, a trait above what is adapted to it; cycles are
broken by depth-first search in rank order.

**Execution view** (`lanes.rs`): one lane per context, up to 6, ranked by
channels to other contexts, then by their leading nodes' scores; callbacks
one workspace function runs share a lane ("12 callbacks via warm"), and a
lane whose contexts own nothing shows their entry points. A shared lane sits
beside the started context it has most channels with. One wire per channel,
labels stacked in the gaps between lanes, wires that skip lanes routed along
gutters. Below: the lifecycle table, and all contexts in the footer.

**Call spines** (`spine.rs`): from each entry point, the calls in source
order, keeping only calls into another file (a step, expanded beneath),
calls through a trait method with several implementations (up to four
beneath), and contexts started. Same-file calls are walked through in
place, so private helpers vanish but their calls show. Left out: trait
methods without `self` and methods of `Copy`-supertrait traits, calls to
workspace spawners (the "starts" step stands for them), and functions under
15 lines that show nothing beneath them. A repeated call shows "(above)"
only if its first expansion had three or more steps. Entries: binaries'
`main`s (not under `tests/`, `benches/`, `examples/`, judged by the node's
file, since a package's binaries share one SCIP `main` symbol), the
overrides' `[spines] entries` (in their node's home context), and each
started context's entries; at most 16. Each spine is rebuilt at depth 1, 2,
... and the deepest under 300 steps is kept, so its top levels are whole and
cut steps say "(calls on)".

**Ownership trees** (`own.rs`): for the 30 best-ranked components and data
that hold a workspace type, each field with its type as written (which gives
the multiplicity), marked if shared or a queue end (a leaf, since the items
pass through). Fields of values, functions, and outside types fold into one
line; traits, types with their own tree, and types already expanded are
leaves.


## `arch.md`

`markdown.rs`. Subsystems with their crates (dependents first, with
summary, leading exports, direct dependencies), the key traits, components
and data (location, summary, implementors or adapters, fields, holders,
contexts), contexts, channels between contexts, lifecycles, and the first 8
call spines, each to the depth whose steps fit 30 lines (one level more,
cut, if that says too little). No scores, deterministic order: two runs on
the same code give the same file. About 300 lines for synth4.


## Diff

`diff.rs`. `--diff-from OLD/arch.json` reads the old graph before this run
can overwrite it; `--since REV` analyzes the revision (`since.rs`). Items
match by path, crates by name, contexts by key, so rank shifts and renames
are not changes. Reported: crates and dependencies; items entering or
leaving the key set; implementors and adapters of key traits, and crates a
key trait newly reaches; fields of key types added, removed, or retyped;
contexts added, removed, or renamed (once, not again per type); the contexts
key types run in and belong to; channels; lifecycle callers. Spines are not
diffed.

`--since` checks the revision out in a detached worktree under
`target/rmxarch-since`, removed afterward, and analyzes it with the current
`rmx-arch.toml` so hiding and naming match. Its SCIP index is kept as
`<commit>.scip` (the first run for a commit indexes it, about 5 minutes in all
on synth4; later runs take under a minute). rustdoc runs in the current target
directory, so compiled dependencies are shared. On synth4, `--since
8709393` gives the same diff as analyzing a separate clone by hand.
`arch.json` written before contexts had keys does not load.


## Overrides: `rmx-arch.toml`

At the workspace root (`Overrides` in `mod.rs`). Prefixes and names that
match nothing are warned about. The goal is needing none; whatever is
needed points at a heuristic to fix.

```toml
[hide]
# Items whose path begins with one (generic arguments ignored), their members,
# and the contexts they start.
paths = ["synth4_cli::dsp_report::tests", "synth4_sandbox::device::spawn_threaded"]
crates = ["synth4-integration-tests"]

[contexts]
# A context's name, by the path of a function it enters or of the one starting it.
"synth4_backend::driver::DriverCallback::process" = "audio thread"
caller = "control thread"

[spines]
# More entry points for call spines.
entries = ["synth4_engine::rt_parallel_engine::RtParallelEngine::render"]
```


## What it finds

**synth4**, unconfigured: traits `AudioDevice`, `Automatable`, `Source`,
`SampleProcessor`, with `Source` and `SampleProcessor` adapted to
`AudioDevice`; components `ProcessNode`, `RtParallelEngine`, `EngineHandle`,
`GarbagePacket`, `PreparedUpdate`, which with the adapters is the processing
model in synth4's `design.md`. The control and audio-callback contexts with
five `rtrb` queues between them (`PreparedUpdate`, `GarbagePacket`,
`DriverCommand`, `DriverResponse`, `EventMessage`), the sandbox process
behind `SharedRegion` shared memory, mediadb as its own subsystem, and the
audio thread's spine `DriverCallback::process` -> `RtParallelEngine::render`
-> `ProcessNode::process` -> `AudioDevice::process`. The diff over 18
commits found `synth4-sim`, the typed `Event::ParamChange`, the removed
`EngineRunner` thread, and the new `ReadyPool` helpers.

**datalove**, unconfigured: the compiler pipeline top-down on the system
map; key traits `Fs`, `CallDispatcher`, `CtfeEvaluator`, `DbClone`,
`ReplExecutor`; components `ScriptCompiler`, `IrInterpreter`, `Database`,
`ModuleCompiler`, `Engine`, `JitEngine`; the REPL worker thread and its
`WorkerRequest`/`WorkerResponse` queues; the parallel compile's eleven
`warm` prefetches, each with its phase's query; the worker's spine
`start_engine` -> `ModuleCompiler::compile`, `worker_thread` ->
`Engine::eval` -> `ScriptCompiler::compile_source`. Getting there fixed:
skipping targets with non-default `required-features`, seams for components,
salsa query matching, rayon contexts, sent-closure parameters, grouped
callback lanes, and titles named after the crate most others are named for.


## Known weak spots

- **Contexts that mirror the caller.** datalove's REPL worker runs the
  engine the CLI's caller also runs, so the IR types' home is the worker and
  lifecycle rows show the same dots twice. The share of reach the caller
  also has is 1.0 for both this worker and synth4's audio thread, so it does
  not tell them apart. Overrides can name contexts but not move homes.
- **Runtime dispatch.** mediadb starts services through `Arc<dyn Fn>`
  launchers, and synth4's `ReadyPool` helpers find work through runtime
  state; neither is followed. CLAP host callbacks look like caller code.
- **Spines** follow source order, not execution order, so error paths sit
  beside the main path; a dispatcher like datalove's `Cli::run` fills one
  level; closures passed to non-spawners count as the caller's.
- **Classification:** math kernels still rank among components; an
  extension trait with a blanket impl (`TokenStreamExt`) shows as an
  adapter; test-harness parallelism in library crates is a context; a facade
  crate whose only content is `pub use` is standalone.
- **Layout:** system map edges cross freely in large subsystems, and a wide
  bottom layer can overflow the canvas.
- **Not linked:** API docs have no links into the architecture.
