//! Extraction of nodes and edges from rustdoc JSON and the SCIP index.
//!
//! Relations are first recorded between SCIP symbols,
//! because a crate's JSON can refer to items of a workspace crate
//! that has not been processed yet.
//! [`Builder::finish`] resolves symbols to nodes,
//! mapping members (methods, fields, variants) to the item that owns them.

use super::exec::{self, Endpoint};
use super::{
    Arch, CrateDep, CrateInfo, Edge, EdgeKind, Field, Node, NodeId, NodeKind, Overrides, Role,
    first_sentence,
};
use crate::index::{Index, SymId, Target};
use crate::metadata::Metadata;
use crate::rustdoc::Matcher;
use crate::summary::Owners;
use rmx::prelude::*;
use rustmax_rustdoc::rustdoc_types::{
    Attribute, Crate, Function, GenericArg, GenericArgs, GenericBound, GenericParamDefKind,
    Generics, Id, ItemEnum, Path as RdPath, Struct, StructKind, Type, VariantKind, Visibility,
    WherePredicate,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A field before its targets resolve to nodes: name, as `variant.field` for enums,
/// type as written, and the workspace items it mentions, with whether each is shared.
type RawField = (String, String, Vec<(SymId, bool)>);

/// Bounds on generic parameters in scope: parameter name to bounding traits.
type Bounds = HashMap<String, Vec<SymId>>;

pub struct Builder<'a> {
    index: &'a Index,
    owners: Owners,
    nodes: Vec<Node>,
    by_sym: HashMap<SymId, NodeId>,
    /// Methods, fields, variants and associated items, to the symbol of their owner.
    member_owner: HashMap<SymId, SymId>,
    /// Item spans per file, as zero-based `(first line, last line, owner symbol)`.
    spans: HashMap<String, Vec<(u32, u32, SymId)>>,
    /// Structural relations between symbols. Recorded as a set: crates can repeat items.
    relations: HashSet<(SymId, SymId, EdgeKind)>,
    /// What the JSON says about each package, by name.
    crates: BTreeMap<String, CrateFacts>,
    /// Types implementing `Copy`.
    copy_types: HashSet<SymId>,
    /// Traits with `Copy` as a supertrait, like numeric abstractions.
    value_traits: HashSet<SymId>,
    /// Number of fields of each struct, union, and enum, over all variants.
    field_counts: HashMap<SymId, u32>,
    workspace_root: std::path::PathBuf,
    exec: exec::Facts,
    /// Each type's fields.
    field_details: HashMap<SymId, Vec<RawField>>,
    overrides: Overrides,
    /// The hidden paths and context names that matched something, to warn of those that did not.
    used_overrides: HashSet<String>,
    /// For files with functions an attribute macro rewrote: the last line of each function, by the line of its name.
    fn_ends: HashMap<String, HashMap<u32, u32>>,
}

impl<'a> Builder<'a> {
    pub fn new(
        metadata: &Metadata,
        index: &'a Index,
        overrides: Overrides,
    ) -> AnyResult<Builder<'a>> {
        let members = metadata.members();
        let mut dirs = Vec::new();
        for package in &members {
            dirs.push((
                package.rel_dir(&metadata.workspace_root)?,
                package.name.clone(),
            ));
        }
        let owners = Owners::new(dirs.iter().map(|(d, n)| (d.as_str(), n.as_str())));
        let crates = members
            .iter()
            .filter(|p| !overrides.hide.crates.contains(&p.name))
            .map(|p| (p.name.clone(), CrateFacts::default()))
            .collect();
        Ok(Builder {
            index,
            owners,
            nodes: Vec::new(),
            by_sym: HashMap::new(),
            member_owner: HashMap::new(),
            spans: HashMap::new(),
            relations: HashSet::new(),
            crates,
            copy_types: HashSet::new(),
            value_traits: HashSet::new(),
            field_counts: HashMap::new(),
            workspace_root: metadata.workspace_root.clone(),
            fn_ends: HashMap::new(),
            exec: default(),
            field_details: HashMap::new(),
            overrides,
            used_overrides: HashSet::new(),
        })
    }

    /// Whether an item is hidden by the overrides, by its symbol and the file it is in.
    fn hidden(&mut self, sym: SymId, file: &str) -> bool {
        if self
            .owners
            .owner(file)
            .is_some_and(|c| !self.crates.contains_key(c))
        {
            return true;
        }
        let path = self.index.symbols[sym as usize].display_path();
        match self.overrides.hiding(&path) {
            Some(prefix) => {
                self.used_overrides.insert(prefix.to_string());
                true
            }
            None => false,
        }
    }

    pub fn add_crate(&mut self, krate: &Crate, is_lib: bool) {
        let m = Matcher::new(self.index, krate);
        let mut x = Extractor {
            b: self,
            m: &m,
            krate,
            is_lib,
        };
        x.run();
    }

    pub fn finish(mut self, target_directory: std::path::PathBuf) -> AnyResult<Arch> {
        let resolve = |sym: SymId| -> Option<NodeId> {
            let owner = self.member_owner.get(&sym).copied().unwrap_or(sym);
            self.by_sym.get(&owner).copied()
        };

        let mut edges: HashMap<(NodeId, NodeId, EdgeKind), u32> = HashMap::new();
        for (from, to, kind) in &self.relations {
            if *kind == EdgeKind::Adapts && self.value_traits.contains(from) {
                continue;
            }
            if let (Some(from), Some(to)) = (resolve(*from), resolve(*to))
                && from != to
            {
                edges.insert((from, to, *kind), 1);
            }
        }

        // Uses, from SCIP references, attributed to the innermost enclosing item.
        let mut loose: HashMap<NodeId, u32> = HashMap::new();
        // Crate dependencies by where code is written, which for an impl in another crate
        // is not the crate of the type it is for.
        let mut crate_deps: BTreeMap<(String, String), BTreeSet<NodeId>> = BTreeMap::new();
        for (path, doc) in &self.index.documents {
            let owner_by_line = paint_lines(self.spans.get(path).map(Vec::as_slice).unwrap_or(&[]));
            let file_crate = self.owners.owner(path).unwrap_or("");
            for occ in doc.occurrences.iter().filter(|o| !o.is_def) {
                let Target::Global(sym) = occ.target else {
                    continue;
                };
                let Some(to) = resolve(sym) else { continue };
                let user = owner_by_line
                    .get(occ.line as usize)
                    .copied()
                    .flatten()
                    .and_then(resolve);
                let to_crate = &self.nodes[to as usize].krate;
                if user.is_some() && self.crates.contains_key(file_crate) && file_crate != to_crate
                {
                    crate_deps
                        .entry((file_crate.to_string(), to_crate.clone()))
                        .or_default()
                        .insert(to);
                }
                match user {
                    Some(from) if from != to => {
                        *edges.entry((from, to, EdgeKind::Uses)).or_default() += 1
                    }
                    Some(_) => {}
                    None => *loose.entry(to).or_default() += 1,
                }
            }
        }
        for (id, count) in loose {
            self.nodes[id as usize].loose_refs = count;
        }
        for (owner, fields) in &self.field_details {
            let Some(id) = resolve(*owner) else { continue };
            self.nodes[id as usize].holds = fields
                .iter()
                .map(|(name, ty, targets)| {
                    let mut nodes: Vec<NodeId> =
                        targets.iter().filter_map(|(t, _)| resolve(*t)).collect();
                    nodes.dedup();
                    Field {
                        name: name.clone(),
                        ty: ty.clone(),
                        targets: nodes,
                        shared: targets.iter().any(|(_, shared)| *shared),
                    }
                })
                .collect();
        }
        for (sym, id) in &self.by_sym {
            let node = &mut self.nodes[*id as usize];
            node.copy = self.copy_types.contains(sym) || self.value_traits.contains(sym);
            node.fields = self.field_counts.get(sym).copied().unwrap_or(0);
        }

        let mut edges: Vec<Edge> = edges
            .into_iter()
            .map(|((from, to, kind), count)| Edge {
                from,
                to,
                kind,
                count,
            })
            .collect();
        edges.sort_by_key(|e| (e.from, e.to, e.kind));

        self.exec.value_traits = self.value_traits.clone();
        let exec::Built {
            exec,
            node_contexts,
            homes,
            used_names,
        } = exec::build(exec::Input {
            facts: std::mem::take(&mut self.exec),
            index: self.index,
            workspace_root: &self.workspace_root,
            nodes: &self.nodes,
            edges: &edges,
            resolve: &resolve,
            overrides: &self.overrides,
        })?;
        self.used_overrides.extend(used_names);
        for prefix in &self.overrides.hide.paths {
            if !self.used_overrides.contains(prefix) {
                eprintln!(
                    "warning: {}: no item under hidden path `{prefix}`",
                    Overrides::FILE
                );
            }
        }
        for name in self.overrides.contexts.keys() {
            if !self.used_overrides.contains(name) {
                eprintln!(
                    "warning: {}: no context enters or is started by `{name}`",
                    Overrides::FILE
                );
            }
        }
        for entry in &self.overrides.spines.entries {
            if !self.used_overrides.contains(entry) {
                eprintln!(
                    "warning: {}: no function `{entry}` to draw a spine from",
                    Overrides::FILE
                );
            }
        }
        for ((node, contexts), home) in self.nodes.iter_mut().zip(node_contexts).zip(homes) {
            node.contexts = contexts;
            node.context = home;
        }
        let crates = self
            .crates
            .into_iter()
            .map(|(name, c)| CrateInfo {
                name,
                summary: c.summary,
                lib: c.lib,
            })
            .collect();
        let crate_deps = crate_deps
            .into_iter()
            .map(|((from, to), items)| CrateDep {
                from,
                to,
                items: items.into_iter().collect(),
            })
            .collect();
        Ok(Arch {
            target_directory,
            crates,
            crate_deps,
            nodes: self.nodes,
            edges,
            exec,
        })
    }
}

/// The zero-based last line of each function in a source file, by the line of its name.
fn fn_ends(source: &str) -> HashMap<u32, u32> {
    struct Ends(HashMap<u32, u32>);
    impl Ends {
        fn add(&mut self, ident: &syn::Ident, body: &syn::Block) {
            use syn::spanned::Spanned;
            self.0.insert(
                ident.span().start().line as u32 - 1,
                body.span().end().line as u32 - 1,
            );
        }
    }
    impl<'ast> syn::visit::Visit<'ast> for Ends {
        fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
            self.add(&f.sig.ident, &f.block);
            syn::visit::visit_item_fn(self, f);
        }
        fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
            self.add(&f.sig.ident, &f.block);
            syn::visit::visit_impl_item_fn(self, f);
        }
    }
    let Ok(file) = syn::parse_file(source) else {
        return HashMap::new();
    };
    let mut ends = Ends(HashMap::new());
    syn::visit::Visit::visit_file(&mut ends, &file);
    ends.0
}

/// For each line of a file, the owner of the innermost span covering it.
pub(super) fn paint_lines(spans: &[(u32, u32, SymId)]) -> Vec<Option<SymId>> {
    let Some(last) = spans.iter().map(|s| s.1).max() else {
        return Vec::new();
    };
    let mut lines = vec![None; last as usize + 1];
    let mut sorted: Vec<_> = spans.to_vec();
    sorted.sort_by_key(|(first, last, _)| std::cmp::Reverse(last - first));
    for (first, last, owner) in sorted {
        for line in &mut lines[first as usize..=last as usize] {
            *line = Some(owner);
        }
    }
    lines
}

/// What the rustdoc JSON says about a package.
#[derive(Default)]
struct CrateFacts {
    summary: Option<String>,
    /// Whether the summary came from the lib, which takes precedence over a bin's.
    summary_from_lib: bool,
    /// Whether it has a lib target.
    lib: bool,
}

struct Extractor<'b, 'a, 'm> {
    b: &'b mut Builder<'a>,
    m: &'m Matcher<'m>,
    krate: &'m Crate,
    is_lib: bool,
}

impl Extractor<'_, '_, '_> {
    fn run(&mut self) {
        let krate = self.krate;
        if let Some(root) = krate.index.get(&krate.root)
            && let Some(loc) = self.m.location(&krate.root)
            && let Some(package) = self.b.owners.owner(&loc.path)
            && let Some(facts) = self.b.crates.get_mut(package)
        {
            facts.lib |= self.is_lib;
            // A package's lib describes it, or failing that the bin named after it.
            if !facts.summary_from_lib
                && (self.is_lib || root.name.as_deref() == Some(&package.replace('-', "_")))
            {
                facts.summary = root.docs.as_deref().and_then(first_sentence);
                facts.summary_from_lib = self.is_lib;
            }
        }

        // Members first, so free functions can be told from methods.
        let mut is_member: HashSet<&Id> = HashSet::new();
        for item in krate.index.values() {
            match &item.inner {
                ItemEnum::Impl(imp) => is_member.extend(&imp.items),
                ItemEnum::Trait(tr) => is_member.extend(&tr.items),
                _ => {}
            }
        }

        for (id, item) in &krate.index {
            let Some(loc) = self.m.location(id) else {
                continue;
            };
            // Impls are judged by their self type, in `impl_block`.
            if let Some(sym) = self.m.symbol(id)
                && self.b.hidden(sym, &loc.path)
            {
                continue;
            }
            if let ItemEnum::Function(f) = &item.inner
                && let Some(sym) = self.m.symbol(id)
            {
                self.function(id, sym, f);
            }
            let kind = match &item.inner {
                ItemEnum::Struct(_) => NodeKind::Struct,
                ItemEnum::Enum(_) => NodeKind::Enum,
                ItemEnum::Union(_) => NodeKind::Union,
                ItemEnum::Trait(_) => NodeKind::Trait,
                ItemEnum::TypeAlias(_) => NodeKind::TypeAlias,
                ItemEnum::Function(_) if !is_member.contains(id) => NodeKind::Function,
                ItemEnum::Impl(_) => {
                    self.impl_block(id);
                    continue;
                }
                _ => continue,
            };
            let Some(sym) = self.m.symbol(id) else {
                continue;
            };
            self.node(id, sym, kind);
            self.span(id, sym);
            self.item_relations(id, sym);
        }
    }

    fn node(&mut self, id: &Id, sym: SymId, kind: NodeKind) {
        if self.b.by_sym.contains_key(&sym) {
            return;
        }
        let item = &self.krate.index[id];
        let symbol = &self.b.index.symbols[sym as usize];
        let loc = self.m.location(id).expect("checked by caller");
        let krate = self.b.owners.owner(&loc.path).unwrap_or("").to_string();
        let node = Node {
            path: symbol.display_path(),
            name: item.name.clone().unwrap_or_default(),
            kind,
            krate,
            file: loc.path,
            line: loc.line,
            public: matches!(item.visibility, Visibility::Public),
            summary: item.docs.as_deref().and_then(first_sentence),
            loose_refs: 0,
            copy: false,
            fields: 0,
            role: Role::Value,
            score: 0.0,
            metrics: default(),
            contexts: Vec::new(),
            context: None,
            holds: Vec::new(),
        };
        self.b.by_sym.insert(sym, self.b.nodes.len() as NodeId);
        self.b.nodes.push(node);
    }

    fn span(&mut self, id: &Id, owner: SymId) {
        let Some((path, first, last)) = self.lines(id, owner) else {
            return;
        };
        self.b
            .spans
            .entry(path)
            .or_default()
            .push((first, last, owner));
    }

    /// The file and zero-based first and last lines of an item.
    ///
    /// rustdoc gives an item an attribute macro rewrote, like a `#[salsa::tracked]` function,
    /// the attribute's span alone; then the function's own extent comes from the source.
    fn lines(&mut self, id: &Id, sym: SymId) -> Option<(String, u32, u32)> {
        let span = self.krate.index.get(id)?.span.as_ref()?;
        let loc = self.m.location(id)?;
        let (first, mut last) = (span.begin.0 as u32 - 1, span.end.0 as u32 - 1);
        if let Some(def) = &self.b.index.symbols[sym as usize].def
            && def.path == loc.path
            && def.line > last
        {
            if !self.b.fn_ends.contains_key(&loc.path) {
                let file = self.b.workspace_root.join(&loc.path);
                // SCIP indexed this file, so it is there to read.
                let source = std::fs::read_to_string(&file)
                    .unwrap_or_else(|e| panic!("failed to read {}: {e}", file.display()));
                self.b.fn_ends.insert(loc.path.clone(), fn_ends(&source));
            }
            if let Some(end) = self.b.fn_ends[&loc.path].get(&def.line) {
                last = *end;
            }
        }
        Some((loc.path, first, last))
    }

    fn relate(&mut self, from: SymId, to: SymId, kind: EdgeKind) {
        self.b.relations.insert((from, to, kind));
    }

    fn member(&mut self, id: &Id, owner: SymId) {
        if let Some(sym) = self.m.symbol(id) {
            self.b.member_owner.insert(sym, owner);
        }
    }

    /// Relations of a struct, enum, union, trait, type alias, or free function.
    fn item_relations(&mut self, id: &Id, sym: SymId) {
        let krate = self.krate;
        let item = &krate.index[id];
        match &item.inner {
            ItemEnum::Struct(s) => {
                let bounds = self.bounds(&s.generics, &Bounds::new());
                self.generic_bounds(sym, &bounds);
                let fields: Vec<&Id> = match &s.kind {
                    StructKind::Unit => Vec::new(),
                    StructKind::Tuple(fields) => fields.iter().flatten().collect(),
                    StructKind::Plain { fields, .. } => fields.iter().collect(),
                };
                self.b.field_counts.insert(sym, fields.len() as u32);
                self.fields(sym, None, &fields, &bounds);
            }
            ItemEnum::Union(u) => {
                let bounds = self.bounds(&u.generics, &Bounds::new());
                self.generic_bounds(sym, &bounds);
                self.b.field_counts.insert(sym, u.fields.len() as u32);
                self.fields(sym, None, &u.fields.iter().collect::<Vec<_>>(), &bounds);
            }
            ItemEnum::Enum(e) => {
                let bounds = self.bounds(&e.generics, &Bounds::new());
                self.generic_bounds(sym, &bounds);
                let mut count = 0;
                for variant_id in &e.variants {
                    self.member(variant_id, sym);
                    let Some(ItemEnum::Variant(v)) = krate.index.get(variant_id).map(|i| &i.inner)
                    else {
                        continue;
                    };
                    let fields: Vec<&Id> = match &v.kind {
                        VariantKind::Plain => Vec::new(),
                        VariantKind::Tuple(fields) => fields.iter().flatten().collect(),
                        VariantKind::Struct { fields, .. } => fields.iter().collect(),
                    };
                    count += fields.len() as u32;
                    let variant = krate.index[variant_id].name.clone().unwrap_or_default();
                    self.fields(sym, Some(&variant), &fields, &bounds);
                }
                self.b.field_counts.insert(sym, count);
            }
            ItemEnum::Trait(tr) => {
                let mut bounds = self.bounds(&tr.generics, &Bounds::new());
                if tr.bounds.iter().any(|b| matches!(b, GenericBound::TraitBound { trait_, .. } if last_segment(&trait_.path) == "Copy")) {
                    self.b.value_traits.insert(sym);
                }
                for sup in self.trait_bounds(&tr.bounds) {
                    self.relate(sym, sup, EdgeKind::Bound);
                }
                self.generic_bounds(sym, &bounds);
                bounds.insert("Self".to_string(), vec![sym]);
                for member_id in &tr.items {
                    if let Some(ItemEnum::Function(f)) =
                        krate.index.get(member_id).map(|i| &i.inner)
                        && let (Some(name), Some(method)) =
                            (&krate.index[member_id].name, self.m.symbol(member_id))
                    {
                        let receiver = f.sig.inputs.first().is_some_and(|(n, _)| n == "self");
                        self.b.exec.trait_methods.entry(sym).or_default().push((
                            name.clone(),
                            method,
                            receiver,
                        ));
                    }
                    self.member(member_id, sym);
                    self.function_relations(member_id, sym, &bounds);
                }
            }
            ItemEnum::TypeAlias(alias) => {
                let bounds = self.bounds(&alias.generics, &Bounds::new());
                for (to, _) in self.types(&alias.type_, &bounds) {
                    self.relate(sym, to, EdgeKind::Owns);
                }
            }
            ItemEnum::Function(_) => self.function_relations(id, sym, &Bounds::new()),
            _ => {}
        }
    }

    /// Relations of a type's fields, or of one enum variant's.
    fn fields(&mut self, owner: SymId, variant: Option<&str>, fields: &[&Id], bounds: &Bounds) {
        let krate = self.krate;
        // A variant's fields add to those of the variants before it.
        let fresh = variant.is_some() || !self.b.field_details.contains_key(&owner);
        for field_id in fields {
            self.member(field_id, owner);
            let Some(item) = krate.index.get(*field_id) else {
                continue;
            };
            let ItemEnum::StructField(ty) = &item.inner else {
                continue;
            };
            self.endpoints(owner, ty);
            let targets = self.types(ty, bounds);
            for (to, shared) in &targets {
                self.relate(
                    owner,
                    *to,
                    if *shared {
                        EdgeKind::Shares
                    } else {
                        EdgeKind::Owns
                    },
                );
            }
            if fresh {
                let field = item.name.clone().unwrap_or_default();
                let name = match variant {
                    Some(v) => format!("{v}.{field}"),
                    None => field,
                };
                self.b.field_details.entry(owner).or_default().push((
                    name,
                    render_type(ty),
                    targets,
                ));
            }
        }
    }

    /// Signature and bound relations of a function or method, attributed to `owner`.
    fn function_relations(&mut self, id: &Id, owner: SymId, outer: &Bounds) {
        let krate = self.krate;
        let Some(ItemEnum::Function(f)) = krate.index.get(id).map(|i| &i.inner) else {
            return;
        };
        let bounds = self.bounds(&f.generics, outer);
        self.generic_bounds(owner, &bounds);
        let types = f
            .sig
            .inputs
            .iter()
            .map(|(_, t)| t)
            .chain(f.sig.output.as_ref());
        let mut targets = Vec::new();
        for ty in types {
            targets.extend(self.types(ty, &bounds));
        }
        for (to, _) in targets {
            self.relate(owner, to, EdgeKind::Signature);
        }
    }

    /// Record a function's or method's span, the ends of channels it takes,
    /// and whether it runs a closure in another context.
    fn function(&mut self, id: &Id, sym: SymId, f: &Function) {
        let Some((path, first, last)) = self.lines(id, sym) else {
            return;
        };
        self.b
            .exec
            .fn_spans
            .entry(path)
            .or_default()
            .push((first, last, sym));
        for (_, ty) in &f.sig.inputs {
            self.endpoints(sym, ty);
        }
        // The parameters taking a closure another thread runs, by type parameter or `impl Trait`.
        let mut sent_generics: HashSet<&str> = f
            .generics
            .params
            .iter()
            .filter(|p| matches!(&p.kind, GenericParamDefKind::Type { bounds, .. } if is_sent_closure(bounds)))
            .map(|p| p.name.as_str())
            .collect();
        for pred in &f.generics.where_predicates {
            if let WherePredicate::BoundPredicate {
                type_: Type::Generic(name),
                bounds,
                ..
            } = pred
                && is_sent_closure(bounds)
            {
                sent_generics.insert(name);
            }
        }
        let sent: Vec<usize> = f
            .sig
            .inputs
            .iter()
            .enumerate()
            .filter(|(_, (_, ty))| match ty {
                Type::ImplTrait(bounds) => is_sent_closure(bounds),
                Type::Generic(name) => sent_generics.contains(name.as_str()),
                _ => false,
            })
            .map(|(i, _)| i)
            .collect();
        if !sent.is_empty() {
            let receiver = f.sig.inputs.first().is_some_and(|(name, _)| name == "self");
            self.b
                .exec
                .spawners
                .insert(sym, exec::Spawner { sent, receiver });
        }
    }

    /// Record the channel ends a type holds, for the item `holder`.
    fn endpoints(&mut self, holder: SymId, ty: &Type) {
        match ty {
            Type::ResolvedPath(p) => {
                let canonical = self
                    .krate
                    .paths
                    .get(&p.id)
                    .filter(|s| s.crate_id != 0)
                    .map(|s| s.path.join("::"));
                let item = match p.args.as_deref() {
                    Some(GenericArgs::AngleBracketed { args, .. }) => {
                        args.iter().find_map(|a| match a {
                            GenericArg::Type(t) => Some(t),
                            _ => None,
                        })
                    }
                    _ => None,
                };
                // A channel of a generic parameter is a building block, not a channel of the design.
                if let (Some(canonical), Some(item)) = (canonical, item)
                    && !matches!(item, Type::Generic(_))
                    && let Some((family, end)) = canonical.rsplit_once("::")
                    && let Some(send) = channel_end(end)
                {
                    let item_sym = match item {
                        Type::ResolvedPath(ip) => self.m.symbol(&ip.id),
                        _ => None,
                    };
                    self.b.exec.endpoints.push(Endpoint {
                        holder,
                        family: family.to_string(),
                        send,
                        item: type_name(item),
                        item_sym,
                    });
                    return;
                }
                if let Some(GenericArgs::AngleBracketed { args, .. }) = p.args.as_deref() {
                    for arg in args {
                        if let GenericArg::Type(t) = arg {
                            self.endpoints(holder, t);
                        }
                    }
                }
            }
            Type::Tuple(types) => types.iter().for_each(|t| self.endpoints(holder, t)),
            Type::Slice(t) | Type::Array { type_: t, .. } | Type::BorrowedRef { type_: t, .. } => {
                self.endpoints(holder, t)
            }
            _ => {}
        }
    }

    fn generic_bounds(&mut self, owner: SymId, bounds: &Bounds) {
        for traits in bounds.values() {
            for tr in traits {
                self.relate(owner, *tr, EdgeKind::Bound);
            }
        }
    }

    fn impl_block(&mut self, id: &Id) {
        let krate = self.krate;
        let item = &krate.index[id];
        let ItemEnum::Impl(imp) = &item.inner else {
            return;
        };
        if imp.is_synthetic || imp.blanket_impl.is_some() || imp.is_negative {
            return;
        }
        let derived = item
            .attrs
            .iter()
            .any(|a| matches!(a, Attribute::AutomaticallyDerived));
        if let (Some(trait_), Type::ResolvedPath(p)) = (&imp.trait_, &imp.for_)
            && last_segment(&trait_.path) == "Copy"
            && let Some(ty) = self.m.symbol(&p.id)
        {
            self.b.copy_types.insert(ty);
        }
        let trait_sym = imp.trait_.as_ref().and_then(|p| self.m.symbol(&p.id));
        let self_sym = match &imp.for_ {
            Type::ResolvedPath(p) => self.m.symbol(&p.id),
            _ => None,
        };
        // A blanket impl over a workspace trait belongs to the trait.
        let Some(owner) = self_sym.or(trait_sym) else {
            return;
        };
        if let Some(loc) = self.m.location(id)
            && self.b.hidden(owner, &loc.path)
        {
            return;
        }
        if derived {
            return;
        }
        self.span(id, owner);
        let bounds = self.bounds(&imp.generics, &Bounds::new());

        if let Some(tr) = trait_sym {
            if let Some(ty) = self_sym {
                self.relate(ty, tr, EdgeKind::Implements);
            }
            // A bounded parameter that the self type holds whole, or is, is adapted to the trait.
            let params = match &imp.for_ {
                Type::Generic(name) => vec![name.clone()],
                Type::ResolvedPath(p) => self.adapted_params(p),
                _ => Vec::new(),
            };
            for param in params {
                for from in bounds.get(&param).into_iter().flatten() {
                    self.relate(*from, tr, EdgeKind::Adapts);
                }
            }
        }
        self.generic_bounds(owner, &bounds);

        let mut bounds = bounds;
        bounds.insert("Self".to_string(), self_sym.into_iter().collect());
        let trait_display = trait_sym.map(|t| self.b.index.symbols[t as usize].display_path());
        for member_id in &imp.items {
            if let Some(trait_display) = &trait_display
                && let Some(member) = krate.index.get(member_id)
                && let (ItemEnum::Function(_), Some(name)) = (&member.inner, &member.name)
                && let Some(method) = self.m.symbol(member_id)
                && let Some(trait_method) = self.m.by_path(&format!("{trait_display}::{name}"))
            {
                self.b
                    .exec
                    .dispatch
                    .entry(trait_method)
                    .or_default()
                    .push(method);
            }
            self.member(member_id, owner);
            self.function_relations(member_id, owner, &bounds);
        }
    }

    /// The generic parameters of an impl that its self type, a local struct, holds in a field.
    ///
    /// Parameters in the place of one with a default in the struct's declaration are left out:
    /// they are knobs, like a math kernel, rather than the thing the struct wraps.
    fn adapted_params(&self, self_ty: &RdPath) -> Vec<String> {
        let Some(ItemEnum::Struct(s)) = self.krate.index.get(&self_ty.id).map(|i| &i.inner) else {
            return Vec::new();
        };
        let Some(GenericArgs::AngleBracketed { args, .. }) = self_ty.args.as_deref() else {
            return Vec::new();
        };
        args.iter()
            .zip(&s.generics.params)
            .filter_map(|(arg, param)| match (arg, &param.kind) {
                (
                    GenericArg::Type(Type::Generic(name)),
                    GenericParamDefKind::Type { default: None, .. },
                ) => Some((name, &param.name)),
                _ => None,
            })
            .filter(|(_, declared)| self.holds_param(s, declared))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Whether a struct has a field whose type mentions the generic parameter `name`,
    /// other than as a `PhantomData` marker.
    fn holds_param(&self, s: &Struct, name: &str) -> bool {
        let fields: Vec<&Id> = match &s.kind {
            StructKind::Unit => Vec::new(),
            StructKind::Tuple(fields) => fields.iter().flatten().collect(),
            StructKind::Plain { fields, .. } => fields.iter().collect(),
        };
        fields
            .iter()
            .any(|f| match self.krate.index.get(*f).map(|i| &i.inner) {
                Some(ItemEnum::StructField(Type::ResolvedPath(p)))
                    if last_segment(&p.path) == "PhantomData" =>
                {
                    false
                }
                Some(ItemEnum::StructField(ty)) => {
                    let mut names = Vec::new();
                    generic_names(ty, &mut names);
                    names.iter().any(|n| n == name)
                }
                _ => false,
            })
    }

    /// The workspace traits bounding each type parameter, added to `outer`.
    fn bounds(&self, generics: &Generics, outer: &Bounds) -> Bounds {
        let mut bounds = outer.clone();
        for param in &generics.params {
            if let GenericParamDefKind::Type { bounds: b, .. } = &param.kind {
                bounds
                    .entry(param.name.clone())
                    .or_default()
                    .extend(self.trait_bounds(b));
            }
        }
        for pred in &generics.where_predicates {
            if let WherePredicate::BoundPredicate {
                type_: Type::Generic(name),
                bounds: b,
                ..
            } = pred
            {
                bounds
                    .entry(name.clone())
                    .or_default()
                    .extend(self.trait_bounds(b));
            }
        }
        bounds
    }

    fn trait_bounds(&self, bounds: &[GenericBound]) -> Vec<SymId> {
        bounds
            .iter()
            .filter_map(|b| match b {
                GenericBound::TraitBound { trait_, .. } => self.m.symbol(&trait_.id),
                _ => None,
            })
            .collect()
    }

    /// The workspace items a type mentions, and whether each is behind shared ownership.
    fn types(&self, ty: &Type, bounds: &Bounds) -> Vec<(SymId, bool)> {
        let mut out = Vec::new();
        self.walk(ty, bounds, false, &mut out);
        out
    }

    fn walk(&self, ty: &Type, bounds: &Bounds, shared: bool, out: &mut Vec<(SymId, bool)>) {
        match ty {
            Type::ResolvedPath(p) => {
                if let Some(sym) = self.m.symbol(&p.id) {
                    out.push((sym, shared));
                }
                let shared = shared || is_shared(&p.path);
                if let Some(args) = &p.args {
                    self.walk_args(args, bounds, shared, out);
                }
            }
            Type::DynTrait(d) => {
                for poly in &d.traits {
                    if let Some(sym) = self.m.symbol(&poly.trait_.id) {
                        out.push((sym, shared));
                    }
                    if let Some(args) = &poly.trait_.args {
                        self.walk_args(args, bounds, shared, out);
                    }
                }
            }
            Type::Generic(name) => {
                out.extend(bounds.get(name).into_iter().flatten().map(|t| (*t, shared)));
            }
            Type::ImplTrait(b) => out.extend(self.trait_bounds(b).into_iter().map(|t| (t, shared))),
            Type::Tuple(types) => types.iter().for_each(|t| self.walk(t, bounds, shared, out)),
            Type::Slice(t)
            | Type::Array { type_: t, .. }
            | Type::Pat { type_: t, .. }
            | Type::RawPointer { type_: t, .. }
            | Type::BorrowedRef { type_: t, .. } => self.walk(t, bounds, shared, out),
            Type::FunctionPointer(f) => {
                for t in f
                    .sig
                    .inputs
                    .iter()
                    .map(|(_, t)| t)
                    .chain(f.sig.output.as_ref())
                {
                    self.walk(t, bounds, shared, out);
                }
            }
            Type::QualifiedPath { self_type, .. } => self.walk(self_type, bounds, shared, out),
            Type::Primitive(_) | Type::Infer => {}
        }
    }

    fn walk_args(
        &self,
        args: &GenericArgs,
        bounds: &Bounds,
        shared: bool,
        out: &mut Vec<(SymId, bool)>,
    ) {
        match args {
            GenericArgs::AngleBracketed { args, .. } => {
                for arg in args {
                    if let GenericArg::Type(t) = arg {
                        self.walk(t, bounds, shared, out);
                    }
                }
            }
            GenericArgs::Parenthesized { inputs, output } => {
                for t in inputs.iter().chain(output.as_ref()) {
                    self.walk(t, bounds, shared, out);
                }
            }
            GenericArgs::ReturnTypeNotation => {}
        }
    }
}

/// Whether bounds describe a closure that can be sent to, or shared with, another thread.
fn is_sent_closure(bounds: &[GenericBound]) -> bool {
    let names: Vec<&str> = bounds
        .iter()
        .filter_map(|b| match b {
            GenericBound::TraitBound { trait_, .. } => Some(last_segment(&trait_.path)),
            _ => None,
        })
        .collect();
    names
        .iter()
        .any(|n| matches!(*n, "Fn" | "FnMut" | "FnOnce"))
        && names.iter().any(|n| matches!(*n, "Send" | "Sync"))
}

/// For a type named like one end of a channel, whether it is the sending end.
pub(super) fn channel_end(name: &str) -> Option<bool> {
    match name {
        "Sender" | "SyncSender" | "UnboundedSender" | "Producer" => Some(true),
        "Receiver" | "UnboundedReceiver" | "Consumer" => Some(false),
        _ => None,
    }
}

/// A type compactly, with paths cut to their last segment, like `Vec<Box<dyn AudioDevice>>`.
fn render_type(ty: &Type) -> String {
    let args = |args: &Option<Box<GenericArgs>>| match args.as_deref() {
        Some(GenericArgs::AngleBracketed { args, .. }) => {
            let rendered: Vec<String> = args
                .iter()
                .filter_map(|a| match a {
                    GenericArg::Type(t) => Some(render_type(t)),
                    GenericArg::Const(c) => Some(c.expr.clone()),
                    GenericArg::Lifetime(_) | GenericArg::Infer => None,
                })
                .collect();
            if rendered.is_empty() {
                String::new()
            } else {
                format!("<{}>", rendered.join(", "))
            }
        }
        Some(GenericArgs::Parenthesized { inputs, output }) => {
            let inputs: Vec<String> = inputs.iter().map(render_type).collect();
            let output = output
                .as_ref()
                .map(|o| format!(" -> {}", render_type(o)))
                .unwrap_or_default();
            format!("({}){output}", inputs.join(", "))
        }
        _ => String::new(),
    };
    match ty {
        Type::ResolvedPath(p) => format!("{}{}", last_segment(&p.path), args(&p.args)),
        Type::DynTrait(d) => {
            let traits: Vec<String> = d
                .traits
                .iter()
                .map(|t| format!("{}{}", last_segment(&t.trait_.path), args(&t.trait_.args)))
                .collect();
            format!("dyn {}", traits.join(" + "))
        }
        Type::Generic(name) | Type::Primitive(name) => name.clone(),
        Type::Tuple(types) => format!(
            "({})",
            types.iter().map(render_type).collect::<Vec<_>>().join(", ")
        ),
        Type::Slice(t) => format!("[{}]", render_type(t)),
        Type::Array { type_, len } => format!("[{}; {len}]", render_type(type_)),
        Type::Pat { type_, .. } => render_type(type_),
        Type::BorrowedRef {
            is_mutable, type_, ..
        } => {
            format!(
                "&{}{}",
                if *is_mutable { "mut " } else { "" },
                render_type(type_)
            )
        }
        Type::RawPointer { is_mutable, type_ } => {
            format!(
                "*{} {}",
                if *is_mutable { "mut" } else { "const" },
                render_type(type_)
            )
        }
        Type::ImplTrait(_) => "impl _".to_string(),
        Type::FunctionPointer(_) => "fn(..)".to_string(),
        Type::QualifiedPath { name, .. } => name.clone(),
        Type::Infer => "_".to_string(),
    }
}

/// A type as written, without generic arguments, like `msg::db::Msg`.
fn type_name(ty: &Type) -> String {
    match ty {
        Type::ResolvedPath(p) => p.path.clone(),
        Type::Primitive(name) | Type::Generic(name) => name.clone(),
        Type::Tuple(types) if types.is_empty() => "()".to_string(),
        Type::Tuple(types) => format!(
            "({})",
            types.iter().map(type_name).collect::<Vec<_>>().join(", ")
        ),
        Type::BorrowedRef { type_, .. } => format!("&{}", type_name(type_)),
        Type::Slice(t) => format!("[{}]", type_name(t)),
        _ => "_".to_string(),
    }
}

fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// Whether a path names a shared-ownership or locking wrapper.
fn is_shared(path: &str) -> bool {
    let last = last_segment(path);
    matches!(last, "Arc" | "Rc" | "Weak" | "Mutex" | "RwLock") || last.starts_with("Atomic")
}

/// The names of generic parameters a type mentions.
fn generic_names(ty: &Type, out: &mut Vec<String>) {
    match ty {
        Type::Generic(name) => out.push(name.clone()),
        Type::ResolvedPath(p) => {
            if let Some(GenericArgs::AngleBracketed { args, .. }) = p.args.as_deref() {
                for arg in args {
                    if let GenericArg::Type(t) = arg {
                        generic_names(t, out);
                    }
                }
            }
        }
        Type::Tuple(types) => types.iter().for_each(|t| generic_names(t, out)),
        Type::Slice(t)
        | Type::Array { type_: t, .. }
        | Type::RawPointer { type_: t, .. }
        | Type::BorrowedRef { type_: t, .. } => generic_names(t, out),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn innermost_span_wins() {
        // An impl block on lines 2..=10 holding a method on lines 4..=6.
        let lines = paint_lines(&[(2, 10, 1), (4, 6, 2)]);
        assert_eq!(lines[0], None);
        assert_eq!(lines[3], Some(1));
        assert_eq!(lines[5], Some(2));
        assert_eq!(lines[10], Some(1));
        assert_eq!(lines.len(), 11);
    }

    #[test]
    fn sent_closures_and_channel_ends() {
        let bound = |name: &str| GenericBound::TraitBound {
            trait_: RdPath {
                path: name.to_string(),
                id: Id(0),
                args: None,
            },
            generic_params: Vec::new(),
            modifier: rustmax_rustdoc::rustdoc_types::TraitBoundModifier::None,
        };
        assert!(is_sent_closure(&[bound("FnMut"), bound("Send")]));
        assert!(!is_sent_closure(&[bound("FnMut")]));
        assert!(!is_sent_closure(&[bound("Iterator"), bound("Send")]));
        assert_eq!(channel_end("Producer"), Some(true));
        assert_eq!(channel_end("UnboundedReceiver"), Some(false));
        assert_eq!(channel_end("Vec"), None);
    }

    #[test]
    fn shared_wrappers() {
        assert!(is_shared("Arc"));
        assert!(is_shared("std::sync::Mutex"));
        assert!(is_shared("AtomicU32"));
        assert!(!is_shared("Vec"));
        assert!(!is_shared("Box"));
    }

    #[test]
    fn generic_names_in_self_types() {
        let path = |name: &str, args: Vec<Type>| {
            Type::ResolvedPath(RdPath {
                path: name.to_string(),
                id: Id(0),
                args: Some(Box::new(GenericArgs::AngleBracketed {
                    args: args.into_iter().map(GenericArg::Type).collect(),
                    constraints: Vec::new(),
                })),
            })
        };
        let ty = path(
            "W",
            vec![
                Type::Generic("P".to_string()),
                path("Vec", vec![Type::Generic("Q".to_string())]),
            ],
        );
        let mut names = Vec::new();
        generic_names(&ty, &mut names);
        assert_eq!(names, ["P", "Q"]);
    }
}
