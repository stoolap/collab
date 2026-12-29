use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use syn::visit::{self, Visit};

#[path = "static_inventory/layers.rs"]
mod layers;
#[path = "static_inventory/sizes.rs"]
mod sizes;

#[derive(Default)]
struct Statics(Vec<String>);

impl<'ast> Visit<'ast> for Statics {
    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        self.0.push(item.ident.to_string());
        visit::visit_item_static(self, item);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac.path.segments.last().is_some_and(|part| part.ident == "thread_local") {
            let mut locals = Self::default();
            locals.visit_file(&syn::parse2(mac.tokens.clone()).expect("parse thread_local declarations"));
            self.0.extend(locals.0);
        }
    }
}

fn collect(root: &Path, dir: &Path, found: &mut Vec<String>, files: &mut BTreeMap<PathBuf, syn::File>, lines: &mut BTreeMap<String, usize>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(root, &path, found, files, lines);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let (relative, file, count) = collect_file(root, &path, found);
            if relative.starts_with("src") || relative.starts_with("desktop/src") {
                lines.insert(relative.to_str().unwrap().replace('\\', "/"), count);
                files.insert(relative, file);
            }
        }
    }
}

/// The file's path in the project, its syntax and its line count.
fn collect_file(root: &Path, path: &Path, found: &mut Vec<String>) -> (PathBuf, syn::File, usize) {
    let source = std::fs::read_to_string(path).unwrap();
    let file = syn::parse_file(&source).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut items = Statics::default();
    items.visit_file(&file);
    let relative = path.strip_prefix(root).unwrap();
    let label = relative.to_str().unwrap().replace('\\', "/");
    found.extend(items.0.into_iter().map(|name| format!("{label}:{name}")));
    (relative.to_owned(), file, source.lines().count())
}

#[test]
fn project_source_matches_its_inventories() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    let mut files = BTreeMap::new();
    let mut lines = BTreeMap::new();
    for dir in ["src", "desktop/src", "examples"] {
        collect(root, &root.join(dir), &mut found, &mut files, &mut lines);
    }
    for script in ["build.rs", "desktop/build.rs"] {
        collect_file(root, &root.join(script), &mut found);
    }
    let mut classified = Vec::new();
    for line in include_str!("static-inventory.txt").lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let (class, declaration) = line.split_once(' ').unwrap();
        assert!(matches!(class, "app" | "resource" | "thread" | "shared" | "test" | "example"), "unknown class: {line}");
        classified.push(declaration.to_owned());
    }
    found.sort_unstable();
    classified.sort_unstable();
    let unclassified: Vec<_> = found.iter().filter(|name| !classified.contains(name)).collect();
    let removed: Vec<_> = classified.iter().filter(|name| !found.contains(name)).collect();
    assert_eq!(found, classified, "unclassified: {unclassified:?}; removed: {removed:?}");
    layers::check(&files);
    sizes::check(&lines);
}

#[test]
fn inventory_reads_nested_and_platform_only_items() {
    let file = syn::parse_file("#[cfg(windows)] fn worker() { static F: bool = false; thread_local! { static T: bool = false; } }").unwrap();
    let mut items = Statics::default();
    items.visit_file(&file);
    assert_eq!(items.0, ["F", "T"]);
}
