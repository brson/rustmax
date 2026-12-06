# Architecture viewer (proposal)

A visual, top-down companion to `rustmax browse`. Where the code browser
shows the text of code, the architecture viewer shows the few abstractions
that carry the design and how they relate, in space (who owns, wraps,
implements, depends on whom) and in time (which thread runs what, what
crosses between threads, in what order things are called).

The MVP target is `brson/synth4`: 28 crates, roughly 200k lines, written
mostly by agents, with a hand-written `botdocs/design.md` to check against.

Status: phases 1 to 5 are implemented as `rustmax arch [WORKSPACE] [--scip
INDEX] [-o DIR] [--report [N]]`, in `crates/rustmax-codebrowser/src/arch/`.
It writes to `target/rmxarch`: `system.html` (system map), `index.html`
(concept map), `exec.html` (execution view), `own.html` (ownership trees),
`arch.md` (all of it as markdown, for agents and diffs), and `arch.json`
(the whole graph). `--md` prints `arch.md`; `--diff-from OLD/arch.json`
prints what changed since an earlier run; `--report` prints the ranked
text report used for tuning. `rmx-arch.toml` at the workspace root hides
items, names contexts, and names more entry points for call spines.
`spine.html` (call spines) is the fifth page. All phases are implemented.
`rustmax rmxdoc-browse` writes the same pages into `arch/`, linked to the
API docs and the source browser beside them (see `code-browser.md`).


## Implementation notes

- `arch/facts.rs` builds the graph. It reuses the code browser's SCIP
  index and its rustdoc-to-SCIP `Matcher`, and runs rustdoc through
  `rustdoc::for_each_crate`, which `--rustdoc` browsing shares. Relations
  are recorded between SCIP symbols and resolved to nodes at the end,
  because a crate's JSON refers to workspace crates not yet processed.
- Nodes are structs, enums, unions, traits, type aliases, and free
  functions. Methods, fields, variants, and associated items fold into
  their owner; a blanket impl's methods fold into its trait.
- `uses` edges come from SCIP references, attributed to the innermost
  rustdoc item span on the reference's line (`paint_lines`). References
  outside any item span (imports, `#[cfg(test)]` modules, `tests/`) count
  as `loose_refs` and do not rank.
- Derived impls are skipped, except that a derived `Copy` marks the type.
- `adapts` needs more than a bounded parameter in the self type, which made
  `Sample` "adapt" to every processor. The bound trait must not require
  `Copy` (that excludes numeric abstractions), the struct must hold the
  parameter in a field other than `PhantomData`, and the parameter must not
  have a default in the struct's declaration (that excludes knobs like
  `K: MathKernel = AudioMath`).
- Roles (`rank::assign_roles`): traits; components, found by fixpoint, are
  types that implement a non-`Copy` workspace trait or hold a trait or
  component; values are `Copy` types, fieldless enums, and structs with at
  most one field; the rest are data. The report ranks each role
  separately, which is what keeps vocabulary like `SampleRate` from
  crowding out the structure.
- Score: other crates relating to the node, other files relating to it,
  other crates mentioning it in signatures, fields, or bounds, cross-file
  reference count, PageRank, and for traits the spread of implementations.
  Components and data then gain a quarter of the scores of the three most
  important non-value things they hold or are held by. Without that,
  `ProcessNode`, used only inside `synth4-engine`, ranked 8; with it, it
  leads the components.
- On synth4: SCIP takes 82 s; the first rustdoc pass about 4 minutes,
  later passes about 30 s. 1,782 nodes, 10,133 edges.

- The concept map (`arch/view.rs`, `assets/arch.css`, `assets/arch.js`) is
  one self-contained page that works from `file://`. It shows the top 10
  traits, 14 components and 8 data types, leaving out `Copy` traits.
  Implementors of a shown trait that are not shown collapse into a family
  box when there are at least three. Edges: implements, adapts, owns,
  shares, supertraits, and a trait's signature types (bounds and
  signatures only from traits, and only where no owns, shares, implements,
  or adapts edge joins the pair). Uses edges are drawn but hidden by
  default.
- Layering puts owners above what they hold, implementors above their
  traits, a trait above the traits adapted to it, and a trait above its
  signature types. Cycles are broken by depth-first search in rank order,
  the edge closing a cycle left out of the layering. The layout is
  `graph::layered`, the crate graph's layout generalized to box widths,
  unlayered edges, and wrapping rows wider than 1400 px.
- Selecting a box fades all but it and its neighbors and fills a side
  panel: path, crate, location, summary, why it ranked, and its relations
  by kind in both directions (up to 16 each), shown ones clickable on the
  map. A table of the top 150 ranked nodes sits under the map.
- Colors are the first three categorical slots of the dataviz skill's
  reference palette (trait blue, component orange, data aqua), validated
  in light and dark. Aqua is under 3:1 on the light surface, so every box
  also names its role in text. Edge kinds differ by line and marker, not
  color.
- Nodes link to `target/rmxbrowse` source pages if that site exists.
- To look at the page headless: Playwright's Chromium through `uv`
  (`uv run --with playwright python -m playwright install chromium`, then
  a short script that loads the page and screenshots it).


## Phase 1 results on synth4

What it gets right, with no synth4 configuration:

- Traits: `AudioDevice` first, then `Automatable`, `Source`, `Sample`,
  `MathKernel`, `SampleProcessor`. The `adapts` edges are exactly
  `Source -> AudioDevice`, `SampleProcessor -> AudioDevice`,
  `Voice -> AudioDevice` (through `PolySynth`), plus one test helper.
- Components: `ProcessNode` (holds `AudioDevice`), `GarbagePacket`,
  `PreparedUpdate`, `RtParallelEngine`, `EngineHandle`. Together with the
  adapters this is the processing model diagram of synth4's `design.md`.
- Data: `AudioConfig`, `ProcessContext`, `Event`, `GraphTopology`,
  `GraphPreset -> NodeConfig -> DeviceConfig`.
- Trait families collapse: `Source` is "41 in `synth4-dsp/src/osc`".

What is still off:

- `RecyclingCache`, `LibmMath`, and the `ControlMath`/`AudioMath` aliases
  rank high among components: ownership propagation is generous.
- Free functions are mostly math helpers (`fft`, `db_to_gain`). Ranking
  functions well probably needs entry points and call spines (phase 5).
- `RtParallelEngine` "holds" `PreparedUpdate` and `GarbagePacket`, which
  are really the ends of `rtrb` rings. Channels are phase 3.
- Test helpers inside `src/` that are not `#[cfg(test)]` (synth4-cli's
  `dsp_report/tests.rs`) count as code.


## The problem

Code is a bad medium for structure. Its relationships are spread over
hundreds of files, and nothing in the text says which 30 of its 4,000
definitions matter. When agents write the code, the person directing them
never builds that mental model by typing it, and the design docs they write
drift from the code.

So the tool has two jobs:

1. **Rank.** Infer the load-bearing abstractions and hide the rest.
2. **Project.** Show the relationships between them in a few fixed views,
   each answering one kind of question, each with drill-down.

Ranking matters more than rendering. A beautiful graph of 4,000 nodes is
useless; a plain list of the right 30 names is already valuable.


## Success criterion for synth4

Without any synth4-specific configuration, the tool should produce
something recognizably equivalent to the hand-drawn diagrams in
synth4's `design.md`:

```
Source / SampleProcessor<CHANNELS>   (synth4-dsp)
  | RunProcessor
AudioDevice                          (synth4-core)
  |
ProcessNode                          (synth4-engine)
  |
RtParallelEngine                     (synth4-engine)
```

and its crate map's one-line roles, and it should show what design.md only
says in prose: the control thread and RT thread, the `rtrb` rings between
them (`PreparedUpdate` in, `GarbagePacket` out), the sandbox child process
behind shared memory, and that `mediadb` is a separate system that happens
to share the workspace.


## Data: the architecture graph

Every view is a projection of one typed graph, `arch.json`, built from the
inputs the code browser already gathers (SCIP, rustdoc JSON with private
items, `cargo metadata`). No new external tools.

Nodes:

- **crate**, **module**
- **trait**, **type** (struct, enum, union, alias)
- **fn** (free functions and methods)
- **context**: a thread, process, or task, inferred (see below)
- **channel**: a ring buffer, mpsc, shared memory region, or `Arc` shared
  state, inferred from construction sites

Edges, with their sources:

| Edge | Meaning | Source |
|---|---|---|
| `implements` | type implements trait | rustdoc impls (already joined) |
| `adapts` | trait A is lifted to trait B, e.g. `impl<P: SampleProcessor> AudioDevice for W<P>` | rustdoc impl generics |
| `owns` | type has a field of type B (with multiplicity: one, `Option`, `Vec`, `Box<dyn>`) | rustdoc struct fields |
| `shares` | field through `Arc`, `Rc`, atomics, `Mutex` | rustdoc struct fields |
| `generic_over` | type or fn is parameterized by a trait bound | rustdoc generics |
| `signature` | fn takes or returns a type | rustdoc fn decls |
| `calls` | fn body references fn / trait method | SCIP occurrences inside rustdoc item spans |
| `constructs` | fn body constructs type | SCIP occurrences of the type or its `new` |
| `spawns` | fn starts a context | calls to `thread::spawn`, `Command::spawn`, `tokio::spawn`, etc. |
| `sends` / `receives` | context uses one end of a channel | channel endpoint types flowing to each context |
| `depends` | crate depends on crate, labeled with the items used | `cargo metadata` + SCIP cross-crate occurrences |

`calls` attributes a SCIP occurrence to the innermost rustdoc item whose span
encloses it. rust-analyzer does not fill SCIP's `enclosing_range`, so that
is the join. A method called through a generic bound resolves to the trait
method, which gives the "dispatches through trait" edges for free.


## Ranking: what counts as important

Scores are computed per node, then each view shows a budget (about 7 to 15
nodes per level) and collapses the rest.

Signals that raise a node:

- **Crossing boundaries.** References from other crates count far more
  than references from the same module. A type used only inside one module
  is internal to it, however often it is mentioned.
- **Vocabulary.** Appearing in the public signatures of other crates' items
  (`ProcessContext`, `Event`, `SampleRate`).
- **Extension points.** Traits with many implementors spread across many
  modules (`AudioDevice`: 48 impls, `Source`: 44, `SampleProcessor`: 22).
- **Adapters.** Anything that lifts one trait to another is a layer
  boundary and is always shown.
- **Hubs.** PageRank or betweenness on the type graph: things through
  which many paths pass (`RtParallelEngine`, `PolySynth`).
- **Roots.** Entry points: `main`, CLAP entry macros, `extern "C"` exports,
  spawned closures, types a binary constructs first.

Signals that lower a node:

- Error types, builders, newtypes over primitives, derive-only impls.
- Test, bench, and example code, and binaries that are tooling (synth4-cli's
  `dsp_report` alone is 20k lines and should not dominate anything).
- Leaf implementors: the 44 `Source` impls collapse into one node, "44
  Sources", grouped by module (`osc/` 30, `noise` 3, ...), expandable.

The score is a sum of these with tunable weights. Tuning happens against
synth4's design.md before any rendering work: the first deliverable is a
text dump of the top 50, compared by eye with the crate map and the trait
list.


## Execution contexts (the temporal part)

Static analysis can infer most of what a "which thread is this on" picture
needs:

1. Find context roots: `thread::spawn` closures, `main`, `Command::spawn`
   targets, and well-known callback entries (CLAP `process`, cpal stream
   callbacks, `AudioWorklet` exports).
2. Propagate along `calls` edges. Every fn reachable from a root is tagged
   with it; fns reachable from several roots are shared code and are drawn
   on the boundary.
3. Find channels: construction sites of `rtrb::RingBuffer`, `mpsc`,
   `crossbeam_channel`, shared-memory mappings, `Arc<Atomic*>`. Follow
   where each endpoint goes (field of which type, owned by which context).
   The channel's item type labels the edge.
4. Name contexts from their roots (`rt_parallel_engine::process`,
   `driver::run`), overridable in config.

Lifecycle order per extension trait: list its methods in declaration order
and, for each, which contexts call it and how often (`prepare` from control,
`process` from RT, `reset` from both). That shows the protocol
(`new -> prepare -> process* -> reset`) without needing to infer temporal
order from control flow.

What this misses: dynamic dispatch through `Box<dyn Fn>`, callbacks
registered at runtime, and macros that hide spawns. These get a
"reachable only by inference" style or need a config hint.


## Views

Each view is a static HTML page with an SVG and a little JS, in the code
browser's site, every node linked to its source page and API docs. All
views share three interactions: click to focus (show the node's
neighborhood, fade the rest), expand a collapsed group, toggle edge kinds.

### 1. System map

The existing crate graph, upgraded: crates grouped into connected
subsystems (synth4 vs mediadb), laid out in layers, each crate showing its
one to three top-ranked exported abstractions, and each edge labeled with
*what* crosses it ("`AudioDevice`, `Event`, `Param`" rather than just an
arrow). Answers: what are the parts, and what passes between them.

### 2. Concept map

Traits and core types only, layered by abstraction level, with
`implements`, `adapts`, `owns`, and `generic_over` edges. Implementor sets
collapse to counted groups. Answers: what are the key abstractions and how
do they stack. For synth4, the hoped-for core:

```
 [Sample]  [MathKernel]                       synth4-core
     \        /
  [SampleProcessor<N>] [Source<N>] [RunProcessor<N>]    synth4-dsp
     |  (22 impls)       (44 impls)
     |  adapts
  [AudioDevice] ----owns---- [Params / Automatable]
     |  (48 impls)       \__ implemented by [PolySynth] -- owns --> [Voice]
     |  owned by
  [ProcessNode]
     |  owns many
  [RtParallelEngine] <--rtrb PreparedUpdate-- [EngineHandle]
     ^                                            ^
  [Graph] (topology only)                   [AudioBackend]
```

### 3. Execution view

Swimlanes, one per context (control thread, RT audio thread, sandbox child
process, GUI thread), with the top-ranked fns and types inside each lane and
channels as labeled arrows between lanes. The lifecycle table for each
extension trait hangs off it. Answers: what runs where, and what crosses
threads. This is the view nothing else gives, and probably the biggest win
for synth4, whose hardest invariants (zero allocation on the RT thread,
garbage returned to control) are about time and threads.

### 4. Ownership tree

Pick a root type (`RtParallelEngine`, `PolySynth`, `LiveDocument`) and
show its `owns` closure as a collapsible tree with multiplicities
(`Vec<ProcessNode>`, `[Slot; N]`, `Box<dyn AudioDevice>`) and sharing
(`Arc`) marked. Primitive and private-helper fields are folded. Answers:
what does this thing hold, at runtime, in memory.

### 5. Call spine

From an entry point, the call tree with only calls that cross a module or
crate boundary or dispatch through a ranked trait. A 40-deep stack becomes
six lines. Answers: what happens, in order, when X runs.

### Later: architecture diff

The same graph from two commits, rendered as a diff: new and removed
abstractions, new crate edges, a type that started crossing threads, a
trait that gained its first implementor outside its crate. For someone
directing agents rather than writing code, "what changed in the shape of the
system this week" may be the most useful view of all, and it is cheap once
`arch.json` exists.


## Agent-readable output

`arch.json` plus a markdown rendering (`arch.md`: ranked abstractions,
one-line roles from doc comments, contexts and channels) is also useful for
agents. It is a compact, current map to hand a new session, and it can be
diffed against the hand-written design docs to find drift.


## Configuration

Inference first, override second. An optional `rmx-arch.toml` at the
workspace root:

```toml
[contexts]
"synth4_engine::rt_parallel_engine::RtParallelEngine::process" = "RT audio"

[pin]       # Always shown.
types = ["synth4_core::TimeInfo"]

[hide]      # Never shown.
crates = ["synth4-ratetest", "synth4-integration-tests"]
```

The goal is that synth4 needs none of it, and that whatever it does need
tells us which heuristic to fix.


## Fit in rustmax

- New module or crate `rustmax-arch` that takes the code browser's prepared
  index (`rustmax_codebrowser::prepare` output, which already joins SCIP
  and rustdoc JSON) and builds `arch.json`. Requires `--rustdoc`; private
  items are essential.
- Views render into the code browser's site under `_rmx/arch/`, plus
  `rustmax arch [WORKSPACE] --format json|md` for the data alone.
- Layout: extend the in-house layered layout from `graph.rs` (Sugiyama-style
  with crossing reduction) for the system and concept maps; swimlanes and
  trees are simple enough to lay out directly. No graphviz.
- Client JS stays small and works from `file://`, like the browser's.


## Phases

1. **Facts and ranking, no pictures.** Build `arch.json` for synth4; print
   the top 50 abstractions with scores and reasons. Tune weights until the
   list matches design.md's crate map and trait list. This is where most of
   the judgment lives, so it goes first and iterates fast.
2. **Concept map.** Adapter detection and implementor collapsing. Done when
   the processing-model diagram appears unprompted.
3. **Execution view.** Context roots, propagation, channels. Done when the
   control/RT split, the two `rtrb` rings, and the sandbox process appear.
4. **System map** with labeled edges and subsystem grouping, and the
   **ownership tree**.
5. Call spine, `arch.md`, architecture diff, config overrides.


## Risks and open questions

- **Ranking may be wrong for reasons that are hard to tune.** Mitigation:
  phase 1 is text-only and cheap, and every ranked node shows *why* it
  ranked (e.g. "used by 9 crates, 48 implementors").
- **rustdoc JSON for 28 crates on nightly is slow.** The code browser's
  run took about 90 s on rustmax; synth4 is bigger. Caching per crate keyed
  on source hash may be needed.
- **Context propagation through closures and trait objects.** Closures
  passed to `thread::spawn` are inside the spawning fn's span, so their
  calls get attributed to the spawner. Closure spans need separating, and
  SCIP's locals may help.
- **Macros.** CLAP entry points and `#[derive]` impls come from macros;
  spans point at the invocation. Fine for ranking, odd for call spines.
- **Generic code reaches everything.** `Oversample<P: SampleProcessor>`
  links to every processor. Edges through generic parameters should
  attach to the trait, not to every possible instantiation.
- **Whether an LLM belongs in the loop.** Naming clusters and writing
  one-line captions for contexts is something a model does well and
  heuristics do badly. Keep the extraction and ranking deterministic, and
  consider an optional captioning pass later, cached in the output.


## Phase 2 results on synth4

The map reads top-down as the processing model: `RtParallelEngine` and
`EngineHandle` over `GarbagePacket` and `PreparedUpdate`, over
`ProcessNode`, over `AudioDevice` with "25 more implementors" beside it,
with `SampleProcessor` and `Source` adapted to it below, and
`AudioConfig` and `ProcessContext` under it as its signature types.

Still off:

- Row ordering. Barycenter sweeps run before rows wrap, so adapter edges
  (`SampleProcessor`, `Source` to `AudioDevice`) cross much of the map.
- The math-kernel components (`ControlMath`, `AudioMath`, `LibmMath`) and
  `RecyclingCache` take room the map could give to the device layer.
- No crate grouping on the map; crates appear only in box subtitles.


## Phase 3: how contexts and channels are found

Implemented in `arch/exec.rs` (analysis) and `arch/lanes.rs` (page).

- **Context starts.** A call to a known external spawner (`std::thread`
  spawns, rayon, tokio/futures `spawn*`, cpal `build_*_stream`), or to a
  workspace function with a type parameter bounded by `Fn*` and `Send`
  (like `AudioBackend::start`). The call's arguments are the context's
  body. Their spans come from parsing the file with `syn`, since neither
  rustdoc nor SCIP records closure spans. Spawns in a spawner's own body
  (the cpal closure inside `CpalBackend::start`) are its mechanism, not new
  contexts, and are dropped, as are spawns outside any rustdoc item (tests)
  and contexts whose arguments call no workspace function.
- **Processes.** `std::process::Command::new` with an argument that is not a
  string literal: a configured path is part of the system, a literal name
  is a tool.
- **Caller's context.** Roots are functions nothing in the workspace calls,
  other than trait methods and their implementations.
- **Propagation.** Calls are SCIP references from inside a function's
  rustdoc span (or a context's argument range) to a workspace function.
  Trait methods dispatch to every implementing method. Reach is tracked
  both with and without passing through a trait method ("direct").
- **Home context.** A node belongs to the one started context that reaches
  it directly; else to the one context that reaches it at all; else it is
  shared. The caller's context does not compete with started ones, since
  it constructs much of what they run. Types without code of their own
  inherit the home of the types owning them, if those agree.
- **Channels.** Fields and parameters whose type's canonical path ends in
  `Sender`, `Receiver`, `Producer`, `Consumer` (and sync/unbounded
  variants), outside the workspace, with a non-generic item type. Ends
  pair by family and item node. Shared memory: types whose code calls
  `mmap`, `memfd_create`, `shm_open`, or `memmap2`; their holders share it.
  Holders across shared memory from a process launcher, that nothing in
  the workspace calls, are put in that process's context.
- **Lifecycles.** For each trait, the contexts that call each method.
  Traits with no `self` methods (math kernels) are left out.

## Phase 3 results on synth4

The view shows, unprompted:

- caller: `EngineHandle`, `AudioDriverService`;
- audio callback (`DriverCallback::process` via `AudioBackend::start`):
  `RtParallelEngine`, `DriverCallback`, `render_inline`, `ProcessNode`;
- rtrb queues `PreparedUpdate` and `DriverCommand`/`EventMessage` into the
  callback, `GarbagePacket` and `DriverResponse` back;
- the sandbox child process (started in `SandboxedDevice::spawn`), running
  `SandboxRunner`, across `SharedRegion` shared memory from
  `SandboxedDevice`;
- lifecycles: `AudioDevice::prepare` and `reset` from the caller,
  `process` from the callback (and the caller, for offline rendering).

Also found: `render_inline` applies `EventMessage::Config` on the audio
thread through `DeviceConfig::apply_to`, so concrete synths' `set_params`
(and `Lfo`, `TubeStage`) are called directly from the callback.

Misses and rough edges:

- `ReadyPool`'s helper threads reach almost nothing: they find work
  through runtime state, not calls.
- mediadb starts its services through `Arc<dyn Fn>` launchers, so its
  actors all land in the caller's context; its queues show up, but within
  one lane they are not drawn.
- No `SandboxRunner` binary exists in the workspace; the process's code is
  inferred only from the shared memory.
- The test helper `spawn_threaded` is a context like any other, and makes
  most DSP "shared".
- CLAP host callbacks (`ClapDevice::start_processing` and friends) are
  called by the host, so they look like caller code.
- One wire per channel is drawn, between its leading holders.
- `syn` is now a dependency of the code browser, with `proc-macro2`'s
  `span-locations` feature.


## Phase 4: system map and ownership trees

`arch/system.rs` and `arch/own.rs`.

- **Crate dependencies** come from SCIP references inside documented items,
  credited to the crate of the file they are in. The graph's edges credit
  an impl block's code to its self type, so a trait impl written in
  `synth4-cli` for a `synth4-dsp` type made `synth4-dsp` look like it
  depended on the CLI; the system map does not use those edges.
- **Subsystems** are connected components of the dependencies, named by
  the first word most of their crates' names share, else the shortest
  name. Crates with no dependencies either way share a "standalone" group.
- Each subsystem is laid out on its own, dependents above dependencies.
  Dependencies implied through other crates are not drawn (the panel lists
  them all). Labels name the two best-ranked items used, and show for the
  selected crate, or all at once with a toggle.
- **Ownership trees** for the 30 best-ranked components and data that hold
  a workspace type. Each field shows its type as written (the
  multiplicity), marked if shared or if it is a queue end, which is a leaf
  rather than ownership. Fields of values, functions and outside types fold
  into one line. Traits, types with their own tree, and types already
  expanded are leaves.

On synth4 the system map separates synth4 (24 crates), mediadb (2), and
standalone `synth4` and `synth4-integration-tests` (no code references, as
a facade crate and a tests-only crate). Layers run from the apps
(`synth4-cli`, `synth4-sim`) through backend, presets and CLAP, down to
`synth4-core`, `synth4-wt-io` and `synth4-graph`.

Rough edges:

- The ownership page lists many single devices (`Lfo`, `Chorus`,
  `Flanger`) since they rank high; trees for engine types come first.
- System map edges cross freely within the synth4 subsystem; 24 crates
  with many dependencies do not lay out cleanly in layers.
- `megaspace-loudness` and `megaspace-reverb` are drawn as part of synth4,
  which by dependency they are.


## `arch.md`

`arch/markdown.rs`. Subsystems with their crates (those building on others
first, each with its summary, leading exports and direct dependencies),
the leading traits, components and data (location, summary, implementors
or adapters, fields with their types, holders, contexts), contexts with
where they start, channels between contexts, and trait lifecycles. About
200 lines and 17 KB for synth4.

It has no scores, and node order breaks score ties by path, so two runs on
the same code give the same file and a diff between commits shows only
changes in the architecture.


## Architecture diff

`arch/diff.rs`, `rustmax arch --diff-from OLD/arch.json`. Reads the old
graph (before this run overwrites it), analyzes, and prints markdown.
Items match by path, crates by name, contexts by `key` (kind and the
function starting it), so rank shifts, renumbering and renames are not
changes. Reported: crates and crate dependencies; items entering or
leaving the key set (new, now key, removed, no longer key); implementors
and adapters of key traits, and crates a key trait newly reaches; fields
of key types added, removed or retyped; contexts added, removed or
renamed; contexts key types run in; channels; and lifecycle callers of
key traits. Contexts added or removed wholesale are reported once, not
again on every type that runs in them.

To diff against an earlier commit, analyze it in a separate checkout (it
needs its own SCIP index and rustdoc run) and pass its `arch.json`.
`arch.json` written before contexts had keys does not load.

## Overrides: `rmx-arch.toml`

`Overrides` in `arch/mod.rs`. `[hide] paths` drops items whose path
begins with a prefix (generic arguments ignored), with their members and
the contexts they start; `[hide] crates` drops packages. `[contexts]`
names a context by the path of a function it enters or of the one that
starts it; `caller` names the caller's context. Prefixes and names that
match nothing are warned about. For synth4:

```toml
[hide]
paths = ["synth4_cli::dsp_report::tests", "synth4_sandbox::device::spawn_threaded"]

[contexts]
"synth4_backend::driver::DriverCallback::process" = "audio thread"
caller = "control thread"
```

This removes `SyncedByReset` and the sandbox test thread, so DSP types no
longer show a third context.


## Second workspace: brson/datalove

datalove is a compiler: 47 crates, about 244k lines, salsa-based, with a
REPL whose UI talks to an engine thread, and a parallel compile on rayon.
Its `botdocs/compiler-guide.md` and `repl-architecture.md` are the ground
truth. SCIP takes about 2 minutes, the first rustdoc pass about 1 minute.
No `rmx-arch.toml` was used.

What it got right without changes: the subsystem map shows the compiler
pipeline top-down (compiler, then tycheck, ownership and lower, then
resolve and sema, then parser, ast and ir, then datalit); the key traits
are the guide's extension points (`Fs`, `CallDispatcher`, `CtfeEvaluator`,
`DbClone`, `ReplExecutor`, `NativeResolver`); and the REPL's worker thread
with its `WorkerRequest`/`WorkerResponse` mpsc queues was found exactly.

What was wrong, and is fixed:

- The run aborted: `cargo rustdoc` fails on `datalove-fuzz`'s binaries,
  which need a feature off by default. Targets whose `required-features`
  are not all default are now skipped, with a note.
- Every IR enum (`IrType`, `Instruction`, `ConstValue`, `IrBlock`) was a
  component, leading the list, because `IrType` implements `IrTypeExt`, an
  extension trait, and component status spread to everything holding an
  `IrType`. Implementing a trait now makes a type a component only if the
  trait is a seam: something holds it, bounds by it, or takes or returns it.
  The components are now `ScriptCompiler`, `IrInterpreter`, `Database`,
  `ModuleCompiler`, `Engine`, `ReplApp`, `JitEngine`, which is the guide's
  list; the IR types are data. synth4 is unchanged.
- The title was "bcts architecture": the shortest crate name. Now it is the
  crate most others are named after.
- `#[salsa::tracked]` functions were not nodes at all (168 tracked items):
  rustdoc gives an item an attribute macro rewrote the attribute's span
  alone, which does not contain the name. The matcher now looks up to
  `ATTRIBUTE_SLACK` lines below the span, and the item's extent comes from
  `syn` (`facts::fn_ends`) when its definition lies below its span, so the
  calls and references in query bodies count.
- The parallel compile was missing. Parallel iterator combinators
  (`for_each`, `map`, ...) and `rayon::join`/`scope` now start contexts,
  and a closure parameter bounded `Fn + Sync`, as `warm` takes, marks a
  workspace spawner, as `Fn + Send` did.
- A workspace spawner's every argument was taken to run in the new context;
  `warm(db, mode, items, query)` runs `items` in the caller. Spawners now
  record which parameters are the sent closures (`exec::Spawner`).
- Eleven `warm` call sites made eleven lanes. Callbacks run by one
  workspace function now share a lane ("12 callbacks via warm"), and a
  lane whose contexts own no nodes shows their entry points
  (`Context::entry_nodes`), since `warm` runs what the sequential compile
  runs too.
- The lifecycle table listed traits only the caller calls (`Fs`,
  `TokenStream`). A trait needs more than one calling context now.
- `--diff-from` did not report a key type changing the context it belongs
  to when the set it runs in stayed the same. It does now.

Still wrong, not fixed:

- The REPL worker runs the same engine the CLI's caller runs, so the IR
  types' home is the worker thread, and every lifecycle row has the same
  dots in both columns. The home rule ignores the caller's direct calls on
  purpose (synth4's control thread constructs what the audio thread runs);
  making the caller's direct calls count empties synth4's audio lane, and
  the share of a context's reach the caller also reaches is 1.0 for both
  the datalove worker and the synth4 audio thread, so it cannot tell them
  apart. An `rmx-arch.toml` can name the contexts but not move homes.
- The compiler pipeline is a chain of functions (`parse_phase` to
  `lower_module_graph_with_evaluator`), which no view shows; the call spine
  would.
- `TokenStreamExt` shows as an adapter of `TokenStream`: it is an extension
  trait with a blanket impl, which is the adapter pattern's shape.
- The system map's bottom layer is wider than the canvas at the default
  zoom.
- Test-harness parallelism (`ExampleTestRunner` in `datalove-exampletest`)
  shows as a context; it is a library crate, so nothing marks it as tests.


## Call spines

`arch/spine.rs`, `spine.html`, and a section of `arch.md`. From each entry
point, the calls in source order, keeping only:

- calls into a function in another file (a step, expanded beneath);
- calls through a trait method with several implementations (a "through
  trait" step, with up to four implementations beneath, sorted by name);
- contexts started (a "starts" step, from the spawn sites `exec` found).

Calls to a function in the same file are walked through in place, so a
module's private helpers vanish and their calls show where they happen.
Left out: trait methods without `self` and the methods of `Copy`-supertrait
traits (numeric conversions, math kernels), calls to workspace spawners
(the context they start stands for them), and calls to functions under 15
lines that show nothing beneath them, like accessors. Each function is
expanded once per spine; a later call to it shows "(above)" only if its
first expansion had three or more steps, and is otherwise judged as a leaf.

Entry points: the binaries' `main`s (not under `tests/`, `benches/`, or
`examples/`, judged by the node's file since a package's binaries share one
SCIP `main` symbol), the functions `[spines] entries` names in
`rmx-arch.toml` (by path, running in their node's home context), and each
started context's entry functions. At most 16.

Depth is chosen per spine: it is rebuilt at depth 1, 2, ... and the deepest
that stays under 300 steps is kept, so the top levels are always whole and
cut steps say "(calls on)". `arch.md` shows the first 8 spines, each to the
depth whose steps fit in 30 lines, or one level more, cut, if that is too
little to say anything.

The data are `Exec::spines` in `arch.json`. Each function's calls come from
the same SCIP pass that builds contexts, recorded with their positions.

On synth4 the audio thread's spine is the design doc's processing path:
`DriverCallback::process` applies updates and parameters, advances the clip
player and transport, then `RtParallelEngine::render` -> `ProcessNode::process`
-> `AudioDevice::process` through the trait. mediadb's `main` shows the
engine's service threads and where each starts its own. On datalove the
REPL worker's spine is `start_engine` -> `Engine::with_local` ->
`ModuleCompiler::compile`, then `worker_thread` -> `Session::eval` ->
`Engine::eval` -> `ScriptCompiler::compile_source` and the executor, and each
`warm` context's spine is its phase's query.

Weak spots:

- A dispatcher function like datalove's `Cli::run`, one large match over
  subcommands, lists everything the program can do at one level and leaves
  room for little below it.
- Order is source order, not execution order: branches and loops are
  flattened, and what runs only on error sits beside the main path.
- Closures passed to functions that are not spawners (iterator adapters,
  callbacks) are attributed to the enclosing function, which is right for
  `map` and wrong for a callback registered for later.
- Spines are not in the architecture diff.
- The side navigation of `own.html` and `spine.html` was laid out as a row
  by the header's `nav` rule; `.roots` now overrides it.
