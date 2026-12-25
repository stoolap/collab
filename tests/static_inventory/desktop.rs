use std::collections::BTreeSet;
use syn::ext::IdentExt;
use syn::{Ident, UseTree};

const ALLOWED: &[(&str, &str)] = &[
    ("app::FailedMember", "unseen failure contents"),
    ("app::Outcome", "exit code of a group that asks to start again"),
    ("app::ProjectStatus", "project status record"),
    ("app::StatusEvent", "project status and task records"),
    ("app::UnreadMessage", "notification of a message or a failed turn"),
    ("app::WaitKind", "notification category"),
    ("app::Waiting", "notification contents"),
    ("harness::sign_in", "return of a remote group's sign-in"),
    ("platform::ipc::bind", "socket of the ssh password helper"),
    ("platform::ipc::desktop", "single desktop instance and launch forwarding"),
    ("platform::ipc::next", "questions of the ssh password helper"),
    ("platform::ipc::project", "worker pipe and records"),
    ("platform::ipc::wake", "end of the wait for those questions"),
    ("platform::package", "package use and installation exclusion"),
    ("platform::paths", "project paths and desktop data directories"),
    ("platform::proc", "worker supervision and Windows UI job"),
    ("platform::search_path", "desktop tool search and child PATH"),
    ("platform::terminal_command", "the terminal's link to the packaged CLI"),
    ("runtime::askpass", "password questions of the app's ssh"),
    ("runtime::worktree", "lock reason of a Docker group's worktrees"),
    ("text::plain", "text of a remote page or host"),
    ("text::window_name", "name of a project's window and rows"),
    ("update", "verified Linux CLI for a Docker image"),
    ("web::FileOperation", "file operation sent to the worker"),
    ("web::address", "address forms the Web server accepts"),
];

pub(super) fn record<'a>(parts: impl IntoIterator<Item = &'a Ident>, found: &mut BTreeSet<String>) {
    let mut parts = parts.into_iter().map(|part| part.unraw().to_string());
    if parts.next().as_deref() != Some("collab") {
        return;
    }
    let parts: Vec<_> = parts.collect();
    let depth = match parts.first().map(String::as_str) {
        Some("platform") if parts.get(1).is_some_and(|part| part == "ipc") => 3,
        _ => 2,
    };
    let path = parts[..parts.len().min(depth)].join("::");
    found.insert(path);
}

pub(super) fn imports(tree: &UseTree, prefix: &mut Vec<Ident>, found: &mut BTreeSet<String>) {
    match tree {
        UseTree::Group(group) => group.items.iter().for_each(|item| imports(item, prefix, found)),
        UseTree::Path(path) => {
            if prefix.is_empty() && path.ident != "collab" {
                return;
            }
            prefix.push(path.ident.clone());
            imports(&path.tree, prefix, found);
            prefix.pop();
        }
        UseTree::Name(name) => leaf(&name.ident, prefix, found),
        UseTree::Rename(name) => leaf(&name.ident, prefix, found),
        UseTree::Glob(_) => {
            if prefix.first().is_some_and(|part| part == "collab") {
                found.insert(format!("{}::*", prefix.iter().skip(1).map(ToString::to_string).collect::<Vec<_>>().join("::")));
            }
        }
    }
}

fn leaf(name: &Ident, prefix: &[Ident], found: &mut BTreeSet<String>) {
    record(prefix.iter().chain((name != "self").then_some(name)), found);
}

fn differences(found: &BTreeSet<String>, expected: &[(&str, &str)]) -> Vec<String> {
    let expected: BTreeSet<_> = expected
        .iter()
        .map(|&(path, reason)| {
            assert!(!reason.is_empty());
            path.to_owned()
        })
        .collect();
    found
        .difference(&expected)
        .map(|path| format!("Unlisted collab::{path}"))
        .chain(expected.difference(found).map(|path| format!("Unused collab::{path}")))
        .collect()
}

pub(super) fn check(found: &BTreeSet<String>) {
    let errors = differences(found, ALLOWED);
    assert!(errors.is_empty(), "Desktop dependencies:\n{}", errors.join("\n"));
}

#[test]
fn checks_desktop_paths_and_stale_permissions() {
    use std::path::{Path, PathBuf};

    let main = Path::new("desktop/src/main.rs");
    let code = r#"
        use ::{collab::{app::{StatusEvent, Instance as Old}, platform::{ipc::project::{self, Record}, paths::*}}};
        type Direct = ::collab::platform::run::Run;
        #[cfg(test)] type OnlyTest = collab::app::Prepared;
    "#;
    let files = [(PathBuf::from(main), syn::parse_file(code).unwrap())].into_iter().collect();
    let found = super::scan(&files, &Default::default(), &[main]);
    assert_eq!(
        differences(
            &found.desktop,
            &[("app::StatusEvent", "status"), ("platform::ipc::project", "pipe"), ("platform::run", "run"), ("web::FileOperation", "stale"),]
        ),
        ["Unlisted collab::app::Instance", "Unlisted collab::platform::paths::*", "Unused collab::web::FileOperation"]
    );
}
