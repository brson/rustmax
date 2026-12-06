//! Links to API docs generated alongside the browser, by `rustmax rmxdoc-browse`.

use crate::symbol::{Descriptor, ScipSymbol, Suffix};
use rustmax_rustdoc::GlobalItemIndex;
use rustmax_rustdoc::rustdoc_types::ItemKind;

/// API docs to link symbols to.
pub struct Docs<'a> {
    /// The docs' item index, from `rustmax_rustdoc::RustDocSet::build_global_index`.
    pub index: &'a GlobalItemIndex,
    /// The docs root, relative to the browser root, like `../api/`.
    pub base_url: String,
}

impl Docs<'_> {
    /// The URL of a symbol's docs, relative to the browser root, if the docs have it.
    ///
    /// SCIP names items by their definition paths, which the docs index has
    /// even where they go through private modules.
    /// Members are linked to their anchor on their type's or trait's page, if it documents them.
    /// Members of impls are looked up by the impl's self type in the impl's module,
    /// then by its trait there, which misses impls in other modules than their type.
    pub fn url(&self, symbol: &ScipSymbol) -> Option<String> {
        let url = self.page_url(symbol)?;
        Some(format!("{}{url}", self.base_url))
    }

    /// The URL of the docs of the crate `crate_ident`, relative to the browser root.
    pub fn crate_url(&self, crate_ident: &str) -> Option<String> {
        let (url, _) = self.index.page_url(crate_ident)?;
        Some(format!("{}{url}", self.base_url))
    }

    fn page_url(&self, symbol: &ScipSymbol) -> Option<String> {
        let crate_ident = symbol.crate_ident();
        let descriptors: Vec<&Descriptor> = symbol
            .path_descriptors()
            .iter()
            .filter(|d| d.suffix != Suffix::Parameter)
            .collect();
        let Some((last, rest)) = descriptors.split_last() else {
            return self.index.page_url(&crate_ident).map(|(url, _)| url);
        };

        let mut modules = vec![crate_ident.clone()];
        let mut rest = rest.iter().peekable();
        while let Some(d) = rest.next_if(|d| d.suffix == Suffix::Namespace) {
            modules.push(d.name.clone());
        }
        let parents: Vec<&Descriptor> = rest.copied().collect();

        match parents.as_slice() {
            [] if last.suffix == Suffix::Macro => {
                // Exported `macro_rules!` macros live at the crate root, not where they are defined.
                self.item_url(&join(&modules, &last.name))
                    .or_else(|| self.item_url(&format!("{crate_ident}::{}", last.name)))
            }
            [] => self.item_url(&join(&modules, &last.name)),
            [impl_, params @ ..] if impl_.suffix == Suffix::Type && impl_.name == "impl" => {
                // Impls are usually in their type's or trait's module,
                // but can be anywhere in the crate.
                let names: Vec<&str> = params
                    .iter()
                    .chain(Some(last))
                    .filter(|d| d.suffix == Suffix::TypeParameter)
                    .filter_map(|d| type_name(&d.name))
                    .collect();
                let owners: Vec<String> = names
                    .iter()
                    .map(|name| join(&modules, name))
                    .chain(
                        names
                            .iter()
                            .filter_map(|name| self.only_type_named(&crate_ident, name)),
                    )
                    .collect();
                if last.suffix == Suffix::TypeParameter {
                    // The impl block itself, `impl#[SelfType][Trait]`, is documented on its type's page.
                    owners.iter().find_map(|owner| self.item_url(owner))
                } else {
                    // A member, `impl#[SelfType][Trait]member`.
                    self.member_url(&owners, last, true)
                }
            }
            [owner] if owner.suffix == Suffix::Type => {
                self.member_url(&[join(&modules, &owner.name)], last, false)
            }
            _ => None,
        }
    }

    /// The path of the one type or trait in the crate named `name`, if there is just one.
    fn only_type_named(&self, crate_ident: &str, name: &str) -> Option<String> {
        let prefix = format!("{crate_ident}::");
        let mut found: Option<(String, String)> = None;
        for path in self.index.paths_named(name) {
            if !path.starts_with(&prefix) {
                continue;
            }
            let Some((url, kind)) = self.index.page_url(path) else {
                continue;
            };
            if !matches!(
                kind,
                ItemKind::Struct
                    | ItemKind::Enum
                    | ItemKind::Union
                    | ItemKind::Trait
                    | ItemKind::TypeAlias
            ) {
                continue;
            }
            match &found {
                // Several paths, re-exports and the definition, lead to one page.
                Some((_, found_url)) if *found_url == url => {}
                Some(_) => return None,
                None => found = Some((path.clone(), url)),
            }
        }
        found.map(|(path, _)| path)
    }

    fn item_url(&self, path: &str) -> Option<String> {
        self.index.page_url(path).map(|(url, _)| url)
    }

    /// The URL of a member's anchor, on the page of the first of `owners` that documents it.
    ///
    /// Members of impls are all listed under `method.` anchors on their type's page.
    /// Members the docs leave out, like private fields and methods, have no URL.
    fn member_url(&self, owners: &[String], member: &Descriptor, in_impl: bool) -> Option<String> {
        owners.iter().find_map(|owner| {
            // Variants have entries of their own, leading to their anchor.
            if let Some((url, ItemKind::Variant)) =
                self.index.page_url(&format!("{owner}::{}", member.name))
            {
                return Some(url);
            }
            let (url, kind) = self.index.page_url(owner)?;
            let anchor = match (kind, member.suffix) {
                (ItemKind::Trait, Suffix::Type) => "associatedtype",
                (ItemKind::Trait, Suffix::Term) => "associatedconstant",
                (ItemKind::Struct | ItemKind::Union, Suffix::Term) if !in_impl => "structfield",
                _ => "method",
            };
            let anchor = format!("{anchor}.{}", member.name);
            self.index
                .has_anchor(&url, &anchor)
                .then(|| format!("{url}#{anchor}"))
        })
    }
}

fn join(modules: &[String], name: &str) -> String {
    format!("{}::{name}", modules.join("::"))
}

/// The name of a type written in an impl header, like `Result` for `Result<T, E>`,
/// or `None` for types without a name of their own, like `&str` or `[T]`.
fn type_name(ty: &str) -> Option<&str> {
    let name = ty.split('<').next().unwrap_or(ty).trim();
    let is_ident = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    is_ident.then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustmax_rustdoc::ItemLocation;

    fn index(items: &[(&str, ItemKind)]) -> GlobalItemIndex {
        let mut index = GlobalItemIndex::default();
        for (path, kind) in items {
            let path: Vec<String> = path.split("::").map(String::from).collect();
            index.items.insert(
                path.join("::"),
                ItemLocation {
                    crate_name: path[0].clone(),
                    path,
                    kind: *kind,
                },
            );
        }
        index
    }

    fn url(docs: &Docs, symbol: &str) -> Option<String> {
        docs.url(&ScipSymbol::parse(&format!("rust-analyzer cargo {symbol}")).unwrap())
    }

    #[test]
    fn items_impls_and_members() {
        let index = index(&[
            ("rtdt", ItemKind::Module),
            ("rtdt::Index", ItemKind::Struct),
            ("rtdt::imp::Index", ItemKind::Struct),
            ("rtdt::imp::helper", ItemKind::Function),
            ("rtdt::Kind", ItemKind::Enum),
            ("rtdt::Kind::A", ItemKind::Variant),
            ("rtdt::Trait", ItemKind::Trait),
        ]);
        let docs = Docs {
            index: &index,
            base_url: "../api/".to_string(),
        };

        assert_eq!(
            url(&docs, "rtdt 0.1.0 crate/").as_deref(),
            Some("../api/rtdt/index.html")
        );
        assert_eq!(
            url(&docs, "rtdt 0.1.0 Index#").as_deref(),
            Some("../api/rtdt/struct.Index.html")
        );
        assert_eq!(
            url(&docs, "rtdt 0.1.0 imp/helper().").as_deref(),
            Some("../api/rtdt/imp/fn.helper.html")
        );
        assert_eq!(
            url(&docs, "rtdt 0.1.0 Kind#A.").as_deref(),
            Some("../api/rtdt/enum.Kind.html#variant.A")
        );
        // Impl blocks, inherent and of traits, are documented on their type's page.
        assert_eq!(
            url(&docs, "rtdt 0.1.0 impl#[Index]").as_deref(),
            Some("../api/rtdt/struct.Index.html")
        );
        assert_eq!(
            url(&docs, "rtdt 0.1.0 impl#[Index][`Add<Self>`]").as_deref(),
            Some("../api/rtdt/struct.Index.html")
        );
        // An impl in another module than its type, which is the only one of its name.
        assert_eq!(
            url(&docs, "rtdt 0.1.0 other/impl#[`Kind<'a>`]").as_deref(),
            Some("../api/rtdt/enum.Kind.html")
        );
        // Unless the name is ambiguous.
        assert_eq!(url(&docs, "rtdt 0.1.0 other/impl#[Index]"), None);
        // Members link only if the page documents them.
        assert_eq!(url(&docs, "rtdt 0.1.0 impl#[Index]ZERO."), None);
        assert_eq!(url(&docs, "rtdt 0.1.0 Missing#"), None);
    }
}
