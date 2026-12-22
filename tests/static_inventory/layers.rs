use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::buffer::{Cursor, TokenBuffer};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Item, Meta, Token, UseTree};

#[path = "desktop.rs"]
mod desktop;
#[path = "terminal.rs"]
mod terminal;

#[derive(Default)]
struct Inventory {
    upward: BTreeSet<(String, String)>,
    platform: BTreeMap<String, usize>,
    terminal: BTreeSet<(String, &'static str)>,
    desktop: BTreeSet<String>,
}

impl Inventory {
    fn differences(&self, expected: &Self) -> Vec<String> {
        let mut errors = Vec::new();
        for (file, module) in self.upward.difference(&expected.upward) {
            errors.push(format!("{file}: new upward import of {module}. Move the shared code to a lower layer or remove the import."));
        }
        for (file, module) in expected.upward.difference(&self.upward) {
            errors.push(format!("{file}: no upward import of {module}. Remove its exception from rust-layers.txt."));
        }
        for (file, dependency) in &self.terminal {
            errors.push(format!("{file}: terminal dependency {dependency}. Use the application interface instead."));
        }
        for file in self.platform.keys().chain(expected.platform.keys().filter(|file| !self.platform.contains_key(*file))) {
            let count = self.platform.get(file).copied().unwrap_or_default();
            let limit = expected.platform.get(file).copied().unwrap_or_default();
            match count.cmp(&limit) {
                std::cmp::Ordering::Greater => {
                    errors.push(format!(
                        "{file}: {count} platform conditions, expected {limit}. Move the platform code to src/platform or remove the condition."
                    ));
                }
                std::cmp::Ordering::Less => {
                    errors.push(format!("{file}: {count} platform conditions, expected {limit}. Lower or remove its count in rust-layers.txt."));
                }
                std::cmp::Ordering::Equal => {}
            }
        }
        errors
    }
}

pub(super) fn check(files: &BTreeMap<PathBuf, syn::File>) {
    let mut order = BTreeMap::new();
    let mut expected = Inventory::default();
    for line in include_str!("../rust-layers.txt").lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let (record, reason) = line.split_once('#').unwrap_or((line, ""));
        let parts: Vec<_> = record.split_whitespace().collect();
        match parts.as_slice() {
            ["order", modules @ ..] if order.is_empty() => {
                for &module in modules {
                    let rank = order.len();
                    assert!(order.insert(module.to_owned(), rank).is_none(), "duplicate layer: {module}");
                }
            }
            ["import", file, module] if !reason.trim().is_empty() => {
                assert!(expected.upward.insert(((*file).to_owned(), (*module).to_owned())), "duplicate exception: {line}");
            }
            ["cfg", file, count] if !reason.trim().is_empty() => {
                let count = count.parse().unwrap();
                assert!(count > 0 && expected.platform.insert((*file).to_owned(), count).is_none(), "invalid exception: {line}");
            }
            _ => panic!("invalid rust-layers.txt entry: {line}"),
        }
    }
    let lib = Path::new("src/lib.rs");
    let main = Path::new("src/main.rs");
    let modules: BTreeSet<_> = files[lib]
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Mod(module) if !test_only(&module.attrs) => Some(module.ident.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(modules, order.keys().cloned().collect(), "List each production module of src/lib.rs once in rust-layers.txt.");
    let mut found = scan(files, &order, &[lib, main]);
    // The desktop has no crate-layer order or platform exception list.
    let desktop = scan(files, &BTreeMap::new(), &[Path::new("desktop/src/main.rs")]);
    found.terminal.extend(desktop.terminal);
    desktop::check(&desktop.desktop);
    let errors = found.differences(&expected);
    assert!(errors.is_empty(), "Rust layer inventory:\n{}", errors.join("\n"));
}

fn scan(files: &BTreeMap<PathBuf, syn::File>, order: &BTreeMap<String, usize>, roots: &[&Path]) -> Inventory {
    let mut found = Inventory::default();
    for &root in roots {
        Scan { files, order, found: &mut found, file: root, dir: root.parent().unwrap().to_owned(), depth: 0, layer: None, inline: false }
            .visit_file(&files[root]);
    }
    found
}

struct Scan<'a> {
    files: &'a BTreeMap<PathBuf, syn::File>,
    order: &'a BTreeMap<String, usize>,
    found: &'a mut Inventory,
    file: &'a Path,
    dir: PathBuf,
    depth: usize,
    layer: Option<usize>,
    inline: bool,
}

impl Scan<'_> {
    fn label(&self) -> String {
        self.file.to_str().unwrap().replace('\\', "/")
    }

    fn import(&mut self, name: &syn::Ident) {
        let name = name.to_string();
        if self.layer.zip(self.order.get(&name)).is_some_and(|(from, to)| from < *to) {
            self.found.upward.insert((self.label(), name));
        }
    }

    fn platform(&mut self) {
        if !self.file.starts_with("src/platform") && self.file != Path::new("src/platform.rs") {
            *self.found.platform.entry(self.label()).or_default() += 1;
        }
    }

    fn terminal(&mut self, root: &syn::Ident, next: Option<&syn::Ident>) {
        if let Some(dependency) = terminal::forbidden(self.file, root, next) {
            self.found.terminal.insert((self.label(), dependency));
        }
    }

    // Some macro bodies contain Rust but do not parse as Rust items or expressions.
    // Read explicit crate paths and cfg! calls from their token trees, not strings.
    fn macro_tokens(&mut self, mut cursor: Cursor<'_>) {
        while !cursor.eof() {
            if let Some((ident, rest)) = cursor.ident() {
                if let Some((_, rest)) = rest.punct().filter(|(p, _)| p.as_char() == ':')
                    && let Some((_, rest)) = rest.punct().filter(|(p, _)| p.as_char() == ':')
                {
                    self.terminal(&ident, rest.ident().as_ref().map(|(name, _)| name));
                    if let Some((name, _)) = rest.ident() {
                        if ident == "crate" {
                            self.import(&name);
                        }
                    } else if let Some((group, end)) = rest.token_tree()
                        && let Ok(tree) = syn::parse2::<UseTree>(group.into())
                    {
                        if ident == "crate" {
                            self.use_tree(&tree, 0, false);
                            cursor = end;
                            continue;
                        }
                        terminal::imports(&tree, Some(&ident), &mut |root, next| self.terminal(root, next));
                    }
                } else if ident == "cfg"
                    && let Some((_, rest)) = rest.punct().filter(|(p, _)| p.as_char() == '!')
                    && let Some((args, _, _, _)) = rest.any_group()
                    && syn::parse2::<Meta>(args.token_stream()).is_ok_and(|meta| platform_meta(&meta))
                {
                    self.platform();
                }
                cursor = rest;
            } else if let Some((punct, rest)) = cursor.punct() {
                if punct.as_char() == '#' {
                    let rest = rest.punct().filter(|(p, _)| p.as_char() == '!').map_or(rest, |(_, rest)| rest);
                    if let Some((inside, _, _, end)) = rest.any_group()
                        && syn::parse2::<Meta>(inside.token_stream()).is_ok_and(|meta| platform_attribute(&meta))
                    {
                        self.platform();
                        cursor = end;
                        continue;
                    }
                }
                cursor = rest;
            } else if let Some((inside, _, _, rest)) = cursor.any_group() {
                self.macro_tokens(inside);
                cursor = rest;
            } else if let Some((_, rest)) = cursor.token_tree() {
                cursor = rest;
            } else {
                break;
            }
        }
    }

    fn use_tree(&mut self, tree: &UseTree, depth: usize, start: bool) {
        match tree {
            UseTree::Group(group) => group.items.iter().for_each(|item| self.use_tree(item, depth, start)),
            UseTree::Path(path) if start && path.ident == "crate" => self.use_tree(&path.tree, 0, false),
            UseTree::Path(path) if start && path.ident == "self" => self.use_tree(&path.tree, depth, false),
            UseTree::Path(path) if path.ident == "super" && depth > 0 => self.use_tree(&path.tree, depth - 1, false),
            UseTree::Path(path) if depth == 0 && !start => self.import(&path.ident),
            UseTree::Name(name) if depth == 0 && !start => self.import(&name.ident),
            UseTree::Rename(name) if depth == 0 && !start => self.import(&name.ident),
            _ => {}
        }
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    fn visit_file(&mut self, file: &'ast syn::File) {
        if !test_only(&file.attrs) {
            visit::visit_file(self, file);
        }
    }

    fn visit_item(&mut self, item: &'ast Item) {
        if !test_only(item_attrs(item)) {
            visit::visit_item(self, item);
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if !test_only(&item.attrs) {
            visit::visit_impl_item_fn(self, item);
        }
    }

    fn visit_expr_block(&mut self, expr: &'ast syn::ExprBlock) {
        if !test_only(&expr.attrs) {
            visit::visit_expr_block(self, expr);
        }
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if !test_only(&local.attrs) {
            visit::visit_local(self, local);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        for attr in &item.attrs {
            self.visit_attribute(attr);
        }
        let name = item.ident.to_string();
        let layer = if self.depth == 0 && self.file == Path::new("src/lib.rs") { self.order.get(&name).copied() } else { self.layer };
        let mut dir = self.dir.join(&name);
        let file = if let Some(attr) = item.attrs.iter().find(|attr| attr.path().is_ident("path")) {
            let Meta::NameValue(value) = &attr.meta else { panic!("invalid path for module {name}") };
            let syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(path), .. }) = &value.value else { panic!("invalid path for module {name}") };
            let base = if self.inline { &self.dir } else { self.file.parent().unwrap() };
            let path = base.join(path.value());
            dir = path.parent().unwrap().to_owned();
            path
        } else {
            let path = dir.with_extension("rs");
            if self.files.contains_key(&path) { path } else { dir.join("mod.rs") }
        };
        let mut nested = Scan {
            files: self.files,
            order: self.order,
            found: self.found,
            file: self.file,
            dir,
            depth: self.depth + 1,
            layer,
            inline: item.content.is_some(),
        };
        if let Some((_, items)) = &item.content {
            for item in items {
                nested.visit_item(item);
            }
        } else {
            nested.file = &file;
            let syntax = self.files.get(&file).unwrap_or_else(|| panic!("{}: cannot find source for module {name} ({})", self.file.display(), file.display()));
            nested.visit_file(syntax);
        }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if self.file.starts_with("desktop/src") {
            desktop::imports(&item.tree, &mut Vec::new(), &mut self.found.desktop);
        }
        terminal::imports(&item.tree, None, &mut |root, next| self.terminal(root, next));
        if item.leading_colon.is_none() {
            self.use_tree(&item.tree, self.depth, true);
        }
        visit::visit_item_use(self, item);
    }

    fn visit_item_extern_crate(&mut self, item: &'ast syn::ItemExternCrate) {
        self.terminal(&item.ident, None);
        visit::visit_item_extern_crate(self, item);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if self.file.starts_with("desktop/src") {
            desktop::record(path.segments.iter().map(|segment| &segment.ident), &mut self.found.desktop);
        }
        let mut parts = path.segments.iter().map(|segment| &segment.ident).peekable();
        if let Some(first) = parts.peek().copied()
            && let Some(second) = parts.clone().nth(1)
        {
            self.terminal(first, Some(second));
        }
        match parts.next() {
            Some(first) if first == "crate" || first == "self" && self.depth == 0 => {
                if let Some(name) = parts.next() {
                    self.import(name);
                }
            }
            Some(first) if first == "super" && self.depth > 0 => {
                let mut levels = 1;
                while parts.next_if(|part| *part == "super").is_some() {
                    levels += 1;
                }
                if levels == self.depth
                    && let Some(name) = parts.next()
                {
                    self.import(name);
                }
            }
            _ => {}
        }
        visit::visit_path(self, path);
    }

    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        if platform_attribute(&attr.meta) && !test_only(std::slice::from_ref(attr)) {
            self.platform();
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac.path.is_ident("cfg") && syn::parse2::<Meta>(mac.tokens.clone()).is_ok_and(|meta| platform_meta(&meta)) {
            self.platform();
        }
        self.macro_tokens(TokenBuffer::new2(mac.tokens.clone()).begin());
        visit::visit_macro(self, mac);
    }
}

fn item_attrs(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::ExternCrate(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::ForeignMod(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::TraitAlias(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Union(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

fn arguments(list: &syn::MetaList) -> Punctuated<Meta, Token![,]> {
    list.parse_args_with(Punctuated::parse_terminated).unwrap_or_default()
}

fn platform_meta(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("unix") || path.is_ident("windows"),
        Meta::NameValue(value) => value.path.is_ident("target_os"),
        Meta::List(list) if list.path.is_ident("cfg_attr") => {
            let args = arguments(list);
            let mut args = args.iter();
            args.next().is_some_and(|condition| without_tests(condition) != Some(false) && (platform_meta(condition) || args.any(platform_attribute)))
        }
        Meta::List(list) => arguments(list).iter().any(platform_meta),
    }
}

fn platform_attribute(meta: &Meta) -> bool {
    (meta.path().is_ident("cfg") || meta.path().is_ident("cfg_attr")) && platform_meta(meta)
}

fn test_only(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("test") || attr.path().is_ident("cfg") && attr.parse_args::<Meta>().ok().and_then(|meta| without_tests(&meta)) == Some(false)
    })
}

// Evaluate only `test`. A target or feature condition stays unknown.
fn without_tests(meta: &Meta) -> Option<bool> {
    match meta {
        Meta::Path(path) if path.is_ident("test") => Some(false),
        Meta::List(list) if list.path.is_ident("not") => list.parse_args::<Meta>().ok().and_then(|meta| without_tests(&meta)).map(|value| !value),
        Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => {
            let all = list.path.is_ident("all");
            let args = arguments(list);
            let mut result = Some(all);
            for value in args.iter().map(without_tests) {
                if value == Some(!all) {
                    return value;
                }
                if value.is_none() {
                    result = None;
                }
            }
            result
        }
        _ => None,
    }
}

#[test]
fn scans_rust_paths_and_platform_conditions_in_production_modules() {
    let files = [
        ("src/lib.rs", "mod low; mod middle {} mod high {} mod relative {} mod from_macro {} mod platform;"),
        ("src/platform.rs", "#[cfg(unix)] fn allowed() {}"),
        (
            "src/low.rs",
            r#"
            use crate::{high as other, middle::{Thing, Item}, low::same};
            mod nested { fn check() { super::super::relative::run(); } }
            #[cfg(test)] mod tests { use crate::test_dependency; #[cfg(unix)] fn ignored() {} }
            #[cfg(all(test, unix))] mod external_tests;
            #[cfg(any(test, windows))] fn windows_also_builds_this() {}
            #[cfg_attr(not(unix), allow(unused_mut))] fn attr() {}
            #[cfg_attr(feature = "package", cfg(target_os = "macos"))] fn nested_attr() {}
            fn condition() {
                assert!(cfg!(not(windows)));
                let _ = cfg!(unix);
                #[cfg(test)] { crate::test_dependency::run(); let _ = cfg!(windows); }
            }
            #[cfg_attr(test, cfg(unix))] fn test_attribute_does_not_change_production() {}
            macro_rules! example { () => { #[cfg(unix)] fn item() { $crate::from_macro::run(); } } }
            const STRING: &str = "cfg!(windows) crate::test_dependency";
            // #[cfg(windows)]
        "#,
        ),
        ("src/low/external_tests.rs", "use crate::test_dependency; #[cfg(unix)] fn ignored() {}"),
    ]
    .into_iter()
    .map(|(file, code)| (PathBuf::from(file), syn::parse_file(code).unwrap()))
    .collect();
    let order = [("low", 0), ("middle", 1), ("high", 2), ("relative", 3), ("from_macro", 4), ("test_dependency", 5), ("platform", 6)]
        .into_iter()
        .map(|(name, rank)| (name.to_owned(), rank))
        .collect();
    let inventory = scan(&files, &order, &[Path::new("src/lib.rs")]);
    assert_eq!(inventory.upward, ["high", "middle", "relative", "from_macro"].into_iter().map(|name| ("src/low.rs".into(), name.into())).collect());
    assert_eq!(inventory.platform, [("src/low.rs".into(), 6)].into());
}

#[test]
fn rejects_added_and_stale_exceptions() {
    let found = Inventory {
        upward: [("src/low.rs".into(), "high".into())].into(),
        platform: [("src/low.rs".into(), 2), ("src/count.rs".into(), 1)].into(),
        ..Inventory::default()
    };
    let expected = Inventory {
        upward: [("src/old.rs".into(), "high".into())].into(),
        platform: [("src/count.rs".into(), 2), ("src/removed.rs".into(), 1)].into(),
        ..Inventory::default()
    };
    let errors = found.differences(&expected);
    for fragment in [
        "src/low.rs: new upward import of high",
        "src/old.rs: no upward import of high",
        "src/low.rs: 2 platform conditions, expected 0",
        "src/count.rs: 1 platform conditions, expected 2",
        "src/removed.rs: 0 platform conditions, expected 1",
    ] {
        assert!(errors.iter().any(|error| error.contains(fragment)), "missing {fragment}: {errors:?}");
    }
    assert_eq!(errors.len(), 5);
    assert!(found.differences(&found).is_empty());
}
