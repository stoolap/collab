use std::path::Path;
use syn::ext::IdentExt;
use syn::{Ident, UseTree};

pub(super) fn forbidden(file: &Path, root: &Ident, next: Option<&Ident>) -> Option<&'static str> {
    let root = root.unraw();
    if file.starts_with("desktop/src") && root == "collab" && next.is_some_and(|name| name.unraw() == "tui") {
        return Some("collab::tui");
    }
    if ["src/tui", "src/tui.rs", "src/main.rs", "src/text", "src/text.rs"].into_iter().any(|allowed| file.starts_with(allowed)) {
        return None;
    }
    if root == "ratatui" {
        Some("ratatui")
    } else if root == "crossterm" {
        Some("crossterm")
    } else {
        None
    }
}

pub(super) fn imports(tree: &UseTree, root: Option<&Ident>, record: &mut impl FnMut(&Ident, Option<&Ident>)) {
    match tree {
        UseTree::Group(group) => group.items.iter().for_each(|item| imports(item, root, record)),
        UseTree::Path(path) => match root {
            Some(root) => record(root, Some(&path.ident)),
            None => {
                record(&path.ident, None);
                imports(&path.tree, Some(&path.ident), record);
            }
        },
        UseTree::Name(name) => prefix(root, &name.ident, record),
        UseTree::Rename(name) => prefix(root, &name.ident, record),
        UseTree::Glob(_) => {}
    }
}

fn prefix(root: Option<&Ident>, name: &Ident, record: &mut impl FnMut(&Ident, Option<&Ident>)) {
    if let Some(root) = root { record(root, Some(name)) } else { record(name, None) }
}

#[test]
fn checks_terminal_dependencies_in_production_modules() {
    use std::path::PathBuf;

    let files = [
        ("src/lib.rs", "mod app; mod text; mod tui;"),
        ("src/app.rs", "mod web; mod uses; mod crates; #[cfg(test)] mod tests; mod clean { use collab::app; }"),
        ("src/app/web.rs", "fn render() -> ::ratatui::layout::Rect { todo!() }"),
        ("src/app/uses.rs", "use ::{r#ratatui as rt, crossterm::{event as keys, terminal}};"),
        ("src/app/crates.rs", "extern crate crossterm as term; example!(ratatui::Widget);"),
        ("src/app/tests.rs", "use ratatui::Widget;"),
        ("src/text.rs", "mod md;"),
        ("src/text/md.rs", "use ratatui::text::Text;"),
        ("src/tui.rs", "use ratatui::Widget; mod keys;"),
        ("src/tui/keys.rs", "use crossterm::event;"),
        ("src/main.rs", "fn main() { crossterm::event::read(); }"),
        ("desktop/src/main.rs", "mod grouped; mod direct; mod macro_call; mod clean;"),
        ("desktop/src/grouped.rs", "use ::{collab::{app, tui as terminal}};"),
        ("desktop/src/direct.rs", "type Legacy = ::collab::tui::App;"),
        ("desktop/src/macro_call.rs", "example!(use collab::{app, tui::App});"),
        (
            "desktop/src/clean.rs",
            r#"
            use collab::app::Instance;
            #[cfg(test)] use collab::tui::App;
            #[cfg(all(unix, test))] fn tests() { collab::tui::start(); }
            #[test] fn test_only() { ratatui::run(); }
            fn run() {
                #[cfg(test)] { crossterm::event::read(); }
                #[cfg(test)] let old = collab::tui::App::offline();
            }
            const DOC: &str = "collab::tui";
            example!("ratatui::Widget");
            "#,
        ),
    ]
    .into_iter()
    .map(|(file, code)| (PathBuf::from(file), syn::parse_file(code).unwrap()))
    .collect();
    let found = super::scan(&files, &Default::default(), &[Path::new("src/lib.rs"), Path::new("src/main.rs"), Path::new("desktop/src/main.rs")]);
    assert_eq!(
        found.terminal,
        [
            ("desktop/src/direct.rs", "collab::tui"),
            ("desktop/src/grouped.rs", "collab::tui"),
            ("desktop/src/macro_call.rs", "collab::tui"),
            ("src/app/crates.rs", "crossterm"),
            ("src/app/crates.rs", "ratatui"),
            ("src/app/uses.rs", "crossterm"),
            ("src/app/uses.rs", "ratatui"),
            ("src/app/web.rs", "ratatui"),
        ]
        .into_iter()
        .map(|(file, dependency)| (file.to_owned(), dependency))
        .collect()
    );
    assert!(found.differences(&Default::default()).iter().any(|error| error.contains("desktop/src/direct.rs: terminal dependency collab::tui")));
}
