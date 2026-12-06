//! Call spines: from an entry point, what happens, in order, with the minutia left out.
//!
//! A spine is the call tree from an entry, keeping only the calls that leave the file the caller is
//! in, the calls through traits with several implementations, and the contexts started on the way.
//! Calls to functions in the same file are walked through in place, so their own calls show where
//! they happen. Each function is expanded once per spine. Calls to short functions that call nothing
//! else in the workspace, like accessors, are left out.

use super::exec::{Facts, Pos};
use super::view::{self, Page, PageKind};
use super::{Arch, Links, NodeId, without_generics};
use crate::highlight::escape;
use crate::index::{Index, SymId};
use rmx::prelude::*;
use rmx::serde_json::json;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;

/// The deepest step expanded.
const MAX_DEPTH: usize = 10;
/// Steps in one spine: it goes as deep as it can without passing this.
const BUDGET: usize = 300;
/// Implementations listed under a call through a trait.
const MAX_IMPLS: usize = 4;
/// Functions this long or longer do something even when they call nothing in the workspace.
const SHORT_FN_LINES: u32 = 15;
/// Steps beneath a function's first appearance for a later one to point back to it.
const WORTH_REPEATING: usize = 3;

#[derive(Debug, Serialize, Deserialize)]
pub struct Spine {
    /// What it starts from: a function, or a context's name.
    pub title: String,
    /// The context its code runs in.
    pub context: u32,
    pub steps: Vec<Step>,
    /// Whether steps were cut for length.
    pub truncated: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Step {
    pub kind: StepKind,
    /// The function called, the trait method dispatched through, or the context started.
    pub label: String,
    /// The function's node: the function, or the type or trait whose method it is.
    pub node: Option<NodeId>,
    /// The context a spawn starts.
    pub context: Option<u32>,
    /// Where the function is defined, or for a spawn, where it happens.
    pub file: String,
    /// Zero-based.
    pub line: u32,
    pub note: Option<Note>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Call,
    /// A call through a trait method with several implementations, which are its steps.
    Dispatch,
    Spawn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Note {
    /// Expanded earlier in the spine.
    Above,
    /// Calls on below the depth shown.
    Deeper,
    /// Implementations not listed.
    More(u32),
}

/// What happens in a function body that a spine shows, by position.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Event {
    Call(SymId),
    /// A context started, by its id.
    Spawn(u32),
}

pub(super) struct Input<'a> {
    pub index: &'a Index,
    pub facts: &'a Facts,
    pub resolve: &'a dyn Fn(SymId) -> Option<NodeId>,
    /// Each function's calls and spawns, in source order.
    pub events: &'a HashMap<SymId, Vec<(Pos, Event)>>,
    /// Where each context is started, and its name.
    pub spawn_sites: &'a [(String, u32, String)],
    /// The number of lines of each function.
    pub lengths: &'a HashMap<SymId, u32>,
    /// Trait methods without `self`.
    pub associated: &'a HashSet<SymId>,
}

/// Build the spine from each entry: a function, or a context's entry functions.
///
/// Each spine is as deep as fits the budget, so its top levels are always whole.
pub(super) fn build(input: &Input, entries: &[(String, u32, Vec<SymId>)]) -> Vec<Spine> {
    let walk = |fns: &[SymId], max_depth: usize| {
        let mut w = Walker {
            input,
            max_depth,
            seen: HashSet::new(),
            expanded: HashMap::new(),
            stack: Vec::new(),
            count: 0,
            truncated: false,
        };
        let steps: Vec<Step> = fns
            .iter()
            .map(|f| w.call(*f, 0).unwrap_or_else(|| w.step(StepKind::Call, *f)))
            .collect();
        (steps, w.count, w.truncated)
    };
    entries
        .iter()
        .map(|(title, context, fns)| {
            let (mut steps, mut count, mut truncated) = walk(fns, 1);
            for depth in 2..=MAX_DEPTH {
                let deeper = walk(fns, depth);
                if deeper.2 || deeper.1 == count {
                    break;
                }
                (steps, count, truncated) = deeper;
            }
            Spine {
                title: title.clone(),
                context: *context,
                steps,
                truncated,
            }
        })
        .collect()
}

/// A function's label: its owner and name, like `Engine::step` or `compile::parse_phase`.
pub(super) fn label(index: &Index, sym: SymId) -> String {
    let path = without_generics(&index.symbols[sym as usize].display_path());
    let mut parts = path.rsplit("::");
    match (parts.next(), parts.next()) {
        (Some(name), Some(owner)) => format!("{owner}::{name}"),
        _ => path.clone(),
    }
}

struct Walker<'a, 'b> {
    input: &'b Input<'a>,
    max_depth: usize,
    /// Functions expanded or walked through so far.
    seen: HashSet<SymId>,
    /// The number of steps directly beneath each function where it was expanded.
    expanded: HashMap<SymId, usize>,
    /// The functions being walked, to stop at recursion.
    stack: Vec<SymId>,
    count: usize,
    truncated: bool,
}

impl Walker<'_, '_> {
    fn file(&self, sym: SymId) -> &str {
        self.input.index.symbols[sym as usize]
            .def
            .as_ref()
            .map(|d| d.path.as_str())
            .unwrap_or("")
    }

    fn has_events(&self, sym: SymId) -> bool {
        self.input.events.get(&sym).is_some_and(|e| !e.is_empty())
    }

    fn step(&mut self, kind: StepKind, sym: SymId) -> Step {
        self.count += 1;
        let def = self.input.index.symbols[sym as usize].def.as_ref();
        Step {
            kind,
            label: label(self.input.index, sym),
            node: (self.input.resolve)(sym),
            context: None,
            file: def.map(|d| d.path.clone()).unwrap_or_default(),
            line: def.map(|d| d.line).unwrap_or(0),
            note: None,
            steps: Vec::new(),
        }
    }

    /// A step for a call to `f`, with what it does beneath, unless it is too small to show.
    fn call(&mut self, f: SymId, depth: usize) -> Option<Step> {
        let short = self
            .input
            .lengths
            .get(&f)
            .is_none_or(|n| *n < SHORT_FN_LINES);
        // A function that showed little beneath it before is a leaf again.
        let small_before =
            self.seen.contains(&f) && self.expanded.get(&f).is_none_or(|n| *n < WORTH_REPEATING);
        if !self.has_events(f) || small_before {
            return (!short).then(|| self.step(StepKind::Call, f));
        }
        let mut step = self.step(StepKind::Call, f);
        if !self.seen.insert(f) {
            step.note = Some(Note::Above);
        } else if depth >= self.max_depth {
            step.note = Some(Note::Deeper);
        } else {
            let file = self.file(f).to_string();
            self.stack.push(f);
            step.steps = self.body(f, &file, depth + 1, &mut HashSet::new());
            self.stack.pop();
            self.expanded.insert(f, step.steps.len());
            if step.steps.is_empty() && short {
                self.count -= 1;
                return None;
            }
        }
        Some(step)
    }

    /// The steps for what `f` does, shown under a step in `file` beside the functions in `shown`.
    fn body(
        &mut self,
        f: SymId,
        file: &str,
        depth: usize,
        shown: &mut HashSet<SymId>,
    ) -> Vec<Step> {
        let mut out: Vec<Step> = Vec::new();
        let events = self.input.events.get(&f).cloned().unwrap_or_default();
        for (_, event) in events {
            if self.count >= BUDGET {
                self.truncated = true;
                break;
            }
            match event {
                Event::Spawn(ctx) => {
                    let (site_file, line, name) = &self.input.spawn_sites[ctx as usize];
                    self.count += 1;
                    out.push(Step {
                        kind: StepKind::Spawn,
                        label: name.clone(),
                        node: None,
                        context: Some(ctx),
                        file: site_file.clone(),
                        line: *line,
                        note: None,
                        steps: Vec::new(),
                    });
                }
                Event::Call(callee) => {
                    // Associated functions of traits, like a numeric type's conversions, are not calls on objects.
                    if self.stack.contains(&callee) || self.input.associated.contains(&callee) {
                        continue;
                    }
                    let impls = self
                        .input
                        .facts
                        .dispatch
                        .get(&callee)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    // A trait method one type implements is a call to that type's method.
                    let callee = match impls {
                        [only] => *only,
                        _ => callee,
                    };
                    if impls.len() > 1 {
                        if shown.insert(callee) {
                            out.extend(self.dispatch(callee, impls, depth));
                        }
                    } else if self.file(callee) != file {
                        if shown.insert(callee) {
                            out.extend(self.call(callee, depth));
                        }
                    } else if self.seen.insert(callee) {
                        self.stack.push(callee);
                        out.extend(self.body(callee, file, depth, shown));
                        self.stack.pop();
                    }
                }
            }
        }
        out
    }

    /// A step for a call through a trait method, with the implementations beneath,
    /// unless every implementation is too small to show.
    fn dispatch(&mut self, method: SymId, impls: &[SymId], depth: usize) -> Option<Step> {
        if !self.seen.insert(method) {
            if self
                .expanded
                .get(&method)
                .is_none_or(|n| *n < WORTH_REPEATING)
            {
                return None;
            }
            let mut step = self.step(StepKind::Dispatch, method);
            step.note = Some(Note::Above);
            return Some(step);
        }
        let mut step = self.step(StepKind::Dispatch, method);
        if depth >= self.max_depth {
            step.note = Some(Note::Deeper);
            return Some(step);
        }
        let mut impls: Vec<SymId> = impls.to_vec();
        impls.sort_by_cached_key(|i| label(self.input.index, *i));
        self.stack.push(method);
        let mut listed = 0;
        for i in &impls {
            if listed == MAX_IMPLS {
                break;
            }
            listed += 1;
            step.steps.extend(self.call(*i, depth + 1));
        }
        self.stack.pop();
        self.expanded.insert(method, step.steps.len());
        if step.steps.is_empty() {
            self.count -= 1;
            return None;
        }
        if impls.len() > listed {
            step.note = Some(Note::More((impls.len() - listed) as u32));
        }
        Some(step)
    }
}

/// Levels of a spine open when the page loads.
const OPEN_DEPTH: usize = 3;

/// Write the call spines to `dir/spine.html`.
pub fn write(arch: &Arch, dir: &Path, links: &Links) -> AnyResult<()> {
    let html = page(arch, links);
    let path = dir.join("spine.html");
    std::fs::write(&path, html).with_context(|| format!("failed to write {}", path.display()))
}

fn page(arch: &Arch, links: &Links) -> String {
    let source_base = links.source.as_deref();
    let mut index = String::new();
    let mut out = String::new();
    for (i, spine) in arch.exec.spines.iter().enumerate() {
        let context = &arch.exec.contexts[spine.context as usize].name;
        let runs_in = if *context == spine.title {
            String::new()
        } else {
            format!(r#" <span class="tm">{}</span>"#, escape(context))
        };
        write!(
            index,
            r##"<li><a href="#spine-{i}">{}</a>{runs_in}</li>"##,
            escape(&spine.title)
        )
        .unwrap();
        // A spine from one function is headed by it.
        let (title, steps) = match &spine.steps[..] {
            [only] if only.label == spine.title => {
                let krate = only
                    .node
                    .map(|n| arch.nodes[n as usize].krate.as_str())
                    .unwrap_or("");
                (
                    format!(
                        "{} <span class=\"tm\">{}</span>",
                        step_link(source_base, only, "tn"),
                        escape(krate)
                    ),
                    &only.steps[..],
                )
            }
            steps => (escape(&spine.title), steps),
        };
        write!(out, r#"<section class="tree" id="spine-{i}"><h2>{title} <span class="tm">runs in {}</span></h2><ul>"#, escape(context))
            .unwrap();
        for step in steps {
            render_step(arch, source_base, step, None, 0, &mut out);
        }
        out.push_str("</ul>");
        if spine.truncated {
            out.push_str(r#"<p class="note">Cut for length.</p>"#);
        }
        out.push_str("</section>");
    }
    let canvas = format!(
        r#"<div class="own"><nav class="roots"><h2>Entry points</h2><ul>{index}</ul></nav><div class="trees">{out}</div></div>"#
    );
    let footer = r#"  <div class="legend">
    <span class="key">Calls in order, keeping those that leave the caller's file; calls within a file are walked through in place.</span>
    <span class="key"><span class="badge">through trait</span> a call through a trait method, with its implementations beneath</span>
    <span class="key"><span class="badge">starts</span> a context started here</span>
    <span class="key">Short functions calling nothing else in the workspace are left out.</span>
  </div>"#;
    view::shell(
        arch,
        Page {
            kind: PageKind::Spines,
            controls: "",
            canvas: &canvas,
            footer,
            hint: "",
            items: &json!([]),
            home: links.home.as_deref(),
        },
    )
}

/// One step as a list item, with a collapsible list of its steps.
fn render_step(
    arch: &Arch,
    source_base: Option<&str>,
    step: &Step,
    parent_crate: Option<&str>,
    depth: usize,
    out: &mut String,
) {
    let node = step.node.map(|n| &arch.nodes[n as usize]);
    let class = format!("tn r-{}", node.map(|n| n.role.name()).unwrap_or("function"));
    let krate = node.map(|n| n.krate.as_str());
    let mut label = match step.kind {
        StepKind::Call => step_link(source_base, step, &class),
        StepKind::Dispatch => format!(
            r#"<span class="badge">through trait</span> {}"#,
            step_link(source_base, step, &class)
        ),
        StepKind::Spawn => format!(
            r#"<span class="badge">starts</span> {}"#,
            step_link(source_base, step, "tn")
        ),
    };
    // The crate, where the call crosses into another.
    if let Some(k) = krate
        && Some(k) != parent_crate
    {
        write!(label, r#" <span class="tm">{}</span>"#, escape(k)).unwrap();
    }
    match step.note {
        Some(Note::Above) => label.push_str(r#" <span class="tm">(shown above)</span>"#),
        Some(Note::Deeper) => label.push_str(r#" <span class="tm">(calls on)</span>"#),
        Some(Note::More(n)) => write!(
            label,
            r#" <span class="tm">(and {n} more implementations)</span>"#
        )
        .unwrap(),
        None => {}
    }
    if step.steps.is_empty() {
        write!(out, r#"<li class="leaf">{label}</li>"#).unwrap();
        return;
    }
    let open = if depth + 1 < OPEN_DEPTH { " open" } else { "" };
    write!(out, "<li><details{open}><summary>{label}</summary><ul>").unwrap();
    for s in &step.steps {
        render_step(arch, source_base, s, krate.or(parent_crate), depth + 1, out);
    }
    out.push_str("</ul></details></li>");
}

/// A step's label, linking to its source, or for a context started, to the execution view.
fn step_link(source_base: Option<&str>, step: &Step, class: &str) -> String {
    match (source_base, step.kind) {
        (_, StepKind::Spawn) => format!(
            r#"<a class="{class}" href="exec.html">{}</a>"#,
            escape(&step.label)
        ),
        (Some(base), _) => format!(
            r#"<a class="{class}" href="{}">{}</a>"#,
            escape(&format!("{base}{}.html#L{}", step.file, step.line + 1)),
            escape(&step.label)
        ),
        (None, _) => format!(r#"<span class="{class}">{}</span>"#, escape(&step.label)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{Location, Symbol};

    fn symbol(name: &str, file: &str) -> Symbol {
        Symbol {
            scip: None,
            name: name.to_string(),
            kind: None,
            signature: None,
            docs: None,
            def: Some(Location {
                path: file.to_string(),
                line: 0,
            }),
            refs: Vec::new(),
            impls: Vec::new(),
            implementations: Vec::new(),
            implements: None,
        }
    }

    fn shape(steps: &[Step]) -> Vec<String> {
        steps
            .iter()
            .map(|s| {
                let below = shape(&s.steps);
                if below.is_empty() {
                    s.label.clone()
                } else {
                    format!("{}[{}]", s.label, below.join(" "))
                }
            })
            .collect()
    }

    #[test]
    fn spines_keep_what_crosses_files_in_order() {
        // 0 main and 1 helper in a.rs; 2 far in b.rs; 3 tiny in b.rs;
        // 4 Run::run, implemented by 5 Big::run and 6 Small::run; 7 numeric, an associated function.
        let files = [
            "a.rs", "a.rs", "b.rs", "b.rs", "t.rs", "x.rs", "y.rs", "t.rs",
        ];
        let names = [
            "main", "helper", "far", "tiny", "run", "run", "run", "from_f64",
        ];
        let index = Index {
            symbols: names.iter().zip(files).map(|(n, f)| symbol(n, f)).collect(),
            documents: HashMap::new(),
        };
        let mut facts = Facts::default();
        facts.dispatch.insert(4, vec![5, 6]);
        let events: HashMap<SymId, Vec<(Pos, Event)>> = HashMap::from([
            (
                0,
                vec![
                    ((1, 0), Event::Call(1)),
                    ((2, 0), Event::Call(4)),
                    ((3, 0), Event::Call(7)),
                ],
            ),
            (
                1,
                vec![
                    ((5, 0), Event::Call(3)),
                    ((6, 0), Event::Spawn(0)),
                    ((7, 0), Event::Call(2)),
                ],
            ),
            (2, vec![((1, 0), Event::Call(3))]),
        ]);
        let lengths = HashMap::from([(5, 40), (6, 3), (3, 2), (2, 30)]);
        let associated = HashSet::from([7]);
        let spawn_sites = vec![("a.rs".to_string(), 6, "worker".to_string())];
        let input = Input {
            index: &index,
            facts: &facts,
            resolve: &|_| None,
            events: &events,
            spawn_sites: &spawn_sites,
            lengths: &lengths,
            associated: &associated,
        };
        let spines = build(&input, &[("main".to_string(), 0, vec![0])]);
        // `helper` is walked through in place; `tiny` and `Small::run` are too small to show,
        // and `far`, which calls only `tiny`, is long enough to stay.
        assert_eq!(shape(&spines[0].steps), ["main[worker far run[run]]"]);
        let main = &spines[0].steps[0];
        assert_eq!(main.steps[0].kind, StepKind::Spawn);
        assert_eq!(main.steps[2].kind, StepKind::Dispatch);
        assert!(!spines[0].truncated);
    }
}
