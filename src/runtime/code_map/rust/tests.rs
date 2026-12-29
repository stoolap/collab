use std::path::{Path, PathBuf};
use std::process::Command;

use syn::spanned::Spanned;
use syn::visit::{self, Visit};

use super::*;

type Item = (Kind, String, usize, usize);

#[derive(Default)]
struct SynItems(Vec<Item>);

impl SynItems {
    fn keep(&mut self, kind: Kind, name: String, item: &impl Spanned) {
        let span = item.span();
        self.0.push((kind, name, span.start().line, span.end().line));
    }
}

macro_rules! visit_items {
    ($($visit:ident, $ty:ident, $kind:ident, $($field:ident).+;)*) => {
        $(fn $visit(&mut self, item: &'ast syn::$ty) {
            self.keep(Kind::$kind, item.$($field).+.to_string(), item);
            visit::$visit(self, item);
        })*
    };
}

impl<'ast> Visit<'ast> for SynItems {
    visit_items! {
        visit_item_fn, ItemFn, Function, sig.ident;
        visit_impl_item_fn, ImplItemFn, Function, sig.ident;
        visit_trait_item_fn, TraitItemFn, Function, sig.ident;
        visit_foreign_item_fn, ForeignItemFn, Function, sig.ident;
        visit_item_type, ItemType, Type, ident;
        visit_impl_item_type, ImplItemType, Type, ident;
        visit_trait_item_type, TraitItemType, Type, ident;
        visit_foreign_item_type, ForeignItemType, Type, ident;
        visit_item_struct, ItemStruct, Type, ident;
        visit_item_enum, ItemEnum, Type, ident;
        visit_item_union, ItemUnion, Type, ident;
        visit_item_trait, ItemTrait, Type, ident;
        visit_item_trait_alias, ItemTraitAlias, Type, ident;
        visit_item_mod, ItemMod, Module, ident;
        visit_item_const, ItemConst, Constant, ident;
        visit_impl_item_const, ImplItemConst, Constant, ident;
        visit_trait_item_const, TraitItemConst, Constant, ident;
        visit_item_static, ItemStatic, Static, ident;
        visit_foreign_item_static, ForeignItemStatic, Static, ident;
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        fn name(ty: &syn::Type) -> Option<String> {
            match ty {
                syn::Type::Path(path) => path.path.segments.last().map(|s| s.ident.to_string()),
                syn::Type::Reference(r) => name(&r.elem),
                _ => None,
            }
        }
        self.keep(Kind::Impl, name(&item.self_ty).unwrap_or_else(|| "impl".into()), item);
        visit::visit_item_impl(self, item);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if let Some(name) = &item.ident {
            self.keep(Kind::Macro, name.to_string(), item);
        }
        visit::visit_item_macro(self, item);
    }
}

fn syn_items(file: &syn::File) -> Vec<Item> {
    let mut all = SynItems::default();
    all.visit_file(file);
    all.0.sort_unstable();
    all.0
}

fn ours(source: &str) -> Vec<Item> {
    let mut all: Vec<_> = scan(source, &|| false).unwrap().definitions.into_iter().map(|d| (d.kind, d.name.to_owned(), d.first, d.last)).collect();
    all.sort_unstable();
    all
}

fn rust_sources(root: &Path) -> Vec<PathBuf> {
    if root.join(".git").exists() {
        let output = Command::new("git").current_dir(root).args(["ls-files", "-z", "--", "*.rs"]).output().unwrap();
        assert!(output.status.success());
        return output.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()).map(|p| PathBuf::from(std::str::from_utf8(p).unwrap())).collect();
    }

    // Remote checks unpack a Git archive, without the index or worktree metadata.
    let mut dirs = vec![PathBuf::new()];
    let mut paths = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(root.join(&dir)).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() && name != "target" {
                dirs.push(dir.join(name));
            } else if kind.is_file() && Path::new(&name).extension().is_some_and(|ext| ext == "rs") {
                paths.push(dir.join(name));
            }
        }
    }
    paths.sort_unstable();
    paths
}

#[test]
fn the_rust_scanner_matches_syn_on_tracked_sources() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut errors = Vec::new();
    let mut not_parsed = Vec::new();
    let mut checked = 0;
    let mut names = std::collections::HashMap::<String, usize>::new();
    for path in rust_sources(root) {
        let source = std::fs::read_to_string(root.join(&path)).unwrap();
        let Ok(tree) = syn::parse_file(&source) else {
            not_parsed.push(path.display().to_string());
            continue;
        };
        checked += 1;
        let (expected, actual) = (syn_items(&tree), ours(&source));
        for (kind, name, ..) in &actual {
            if *kind != Kind::Impl {
                *names.entry(name.clone()).or_default() += 1;
            }
        }
        if expected != actual {
            let missing: Vec<_> = expected.iter().filter(|i| !actual.contains(i)).collect();
            let extra: Vec<_> = actual.iter().filter(|i| !expected.contains(i)).collect();
            errors.push(format!("{}: missing {missing:?}, extra {extra:?}", path.display()));
        }
    }
    println!("Compared {checked} Rust files with syn. Syn could not parse {}: {}.", not_parsed.len(), not_parsed.join(", "));
    let mut counts = [0; 5];
    for &count in names.values() {
        counts[count.min(5) - 1] += 1;
    }
    println!("Distinct names with 1/2/3/4/5+ definitions: {counts:?}. new={}, run={}", names.get("new").unwrap_or(&0), names.get("run").unwrap_or(&0));
    assert!(checked > 100);
    assert!(errors.is_empty(), "{} files differ:\n{}", errors.len(), errors.join("\n"));
}

#[test]
fn the_rust_scanner_keeps_names_and_scopes_but_not_macro_or_string_items() {
    let source = r####"
    #![allow(dead_code)]
    /// Main entry.
    pub fn r#run() {
        let _ = br###"fake fn wrong() { }"###;
        let _ = b'\x41';
        let _ = "fn not_code() {}";
        /* fake fn wrong() { /* nested */ } */
        fn nested() { endpoint::<u8>(); }
        nested();
    }
    pub use inner::{one, endpoint};
    #[cfg(test)]
    mod tests {
        #[test]
        fn time() { r#run(); }
    }
    macro_rules! not_expanded { () => { mod ignored { fn hidden() {} } }; }
    const LIMIT: usize = {
        static DEFAULT: usize = 3;
        DEFAULT
    };
    "####;
    let scanned = scan(source, &|| false).unwrap();
    assert_eq!(ours(source), syn_items(&syn::parse_file(source).unwrap()));
    let run = scanned.definitions.iter().find(|d| d.name == "r#run").unwrap();
    assert_eq!(&source[run.signature.clone()].trim(), &"pub fn r#run()");
    assert!(source[run.docs.clone().unwrap()].contains("Main entry."));
    assert!(scanned.definitions.iter().any(|d| d.name == "nested" && d.container == Some("r#run")));
    assert!(scanned.definitions.iter().any(|d| d.name == "DEFAULT" && d.container == Some("LIMIT")));
    assert!(scanned.definitions.iter().any(|d| d.name == "time" && d.container == Some("tests") && d.test));
    assert!(scanned.uses.iter().any(|u| u.kind == UseKind::Call && u.name == "endpoint"));
    assert!(scanned.uses.iter().any(|u| u.kind == UseKind::Reexport && u.name == "endpoint"));
    assert!(!scanned.uses.iter().any(|u| matches!(u.name, "wrong" | "not_code")));
}

#[test]
fn the_rust_scanner_keeps_complete_items_and_can_stop_inside_a_comment() {
    use std::cell::Cell;
    let half = "fn ready() {}\nfn incomplete() { let s = \"there is no end";
    let got = scan(half, &|| false).unwrap();
    assert_eq!(got.definitions.iter().map(|d| d.name).collect::<Vec<_>>(), ["ready"]);
    assert!(scan(half, &|| true).is_none());
    for body in ["c".repeat(32 << 10), "/*".repeat(16 << 10)] {
        let text = format!("/* {body} */");
        let checks = Cell::new(0);
        assert!(
            scan(&text, &|| {
                checks.set(checks.get() + 1);
                checks.get() > 2
            })
            .is_none()
        );
    }
}

#[test]
fn the_rust_scanner_can_stop_between_groups_in_a_long_signature() {
    let source = format!("fn long<{}>() {{}}", "[u8; 1], ".repeat(1024));
    let tokens = lex::scan(&source, &|| false).unwrap();
    assert!(angle(&tokens, &source, 2, &|| true).is_none());
}
