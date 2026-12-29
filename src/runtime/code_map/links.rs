//! Follow name-level calls without keeping a worktree-wide graph.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashSet};

use super::files::Tree;
use super::reply::Rows;
use super::search::{Place, parts, plain_name, test_path};
use super::{Definition, Kind, Source, Use, UseKind, rust};

const RELATED: usize = 4;
const CANDIDATES: usize = 4;

#[derive(Clone, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct Scope {
    file: usize,
    first: usize,
    name: Box<str>,
    container: Option<Box<str>>,
    test: bool,
}

impl Scope {
    fn label(&self) -> String {
        self.container.as_ref().map_or_else(|| self.name.to_string(), |p| format!("{p}::{}", self.name))
    }
}

struct Link {
    file: usize,
    line: usize,
    scope: Option<Scope>,
    kind: UseKind,
}

impl Link {
    fn test(&self, paths: &[&str]) -> bool {
        self.scope.as_ref().map_or_else(|| test_path(paths[self.file]), |s| s.test)
    }

    fn write(&self, out: &mut Rows, paths: &[&str], label: &str) {
        let scope = self.scope.as_ref().map_or_else(String::new, |s| format!("  {}", s.label()));
        out.add(&format!("{label}: {}:{}{scope}", paths[self.file], self.line));
    }
}

fn scoped_uses<'s>(source: &Source<'s>, stopped: &dyn Fn() -> bool, mut visit: impl FnMut(&Use<'s>, Option<&Definition<'s>>)) -> Option<()> {
    // The scanner emits both lists in source order. Function spans nest or do not overlap.
    let mut definitions = source.definitions.iter().enumerate().peekable();
    let mut scopes: Vec<&Definition<'s>> = Vec::new();
    for (i, u) in source.uses.iter().enumerate() {
        if i % 256 == 0 && stopped() {
            return None;
        }
        while let Some((j, d)) = definitions.next_if(|(_, d)| d.span.start <= u.offset) {
            if j % 256 == 0 && stopped() {
                return None;
            }
            if d.kind == Kind::Function {
                while scopes.last().is_some_and(|s| s.span.end <= d.span.start) {
                    scopes.pop();
                }
                scopes.push(d);
            }
        }
        while scopes.last().is_some_and(|s| s.span.end <= u.offset) {
            scopes.pop();
        }
        visit(u, scopes.last().copied());
    }
    (!stopped()).then_some(())
}

fn trace(
    tree: &Tree<'_>,
    paths: &[&str],
    names: &HashSet<&str>,
    direct: bool,
    qualifies: impl Fn(&str, &str) -> bool,
    stopped: &dyn Fn() -> bool,
) -> Option<Vec<Link>> {
    let mut links = Vec::new();
    if names.is_empty() {
        return Some(links);
    }
    for (file, path) in paths.iter().enumerate().filter(|(_, p)| p.ends_with(".rs")) {
        if stopped() {
            return None;
        }
        let Some(text) = tree.text(path, stopped).filter(|s| qualifies(path, s) && names.iter().any(|name| s.contains(name))) else { continue };
        let source = rust::scan(&text, stopped)?;
        scoped_uses(&source, stopped, |u, def| {
            if !names.contains(plain_name(u.name)) || !direct && u.kind != UseKind::Call || u.kind == UseKind::Import {
                return;
            }
            let scope = def.map(|d| Scope {
                file,
                first: d.first,
                name: plain_name(d.name).into(),
                container: d.container.map(Into::into),
                test: d.test || test_path(path),
            });
            links.push(Link { file, line: u.line, scope, kind: u.kind });
        })?;
    }
    Some(links)
}

pub(super) fn render(tree: &Tree<'_>, paths: &[&str], defs: &[&Place], out: &mut Rows, stopped: &dyn Fn() -> bool) -> Option<String> {
    let p = *defs.first()?;
    let name = &*p.name;
    let is_target = |s: &Scope| defs.iter().any(|d| d.file == s.file && d.first == s.first && d.name == s.name);
    let mut callers = BTreeSet::new();
    let mut tests = Vec::new();
    let mut exports = BTreeSet::new();
    for link in trace(tree, paths, &HashSet::from([name]), true, |_, _| true, stopped)? {
        match link.kind {
            UseKind::Reexport => {
                exports.insert((link.file, link.line));
            }
            _ if link.test(paths) => tests.push(link),
            UseKind::Call if !link.scope.as_ref().is_some_and(is_target) => {
                link.write(out, paths, "Callers");
                callers.extend(link.scope);
            }
            _ => {}
        }
    }

    // Only the first hop is shown as a caller. The next two use the same
    // file filter to find tests such as those that use a command dispatcher.
    let mut frontier: HashSet<_> = callers.iter().map(|s| s.name.clone()).collect();
    let mut seen_names = HashSet::from([Box::<str>::from(name)]);
    let tested: HashSet<_> = tests.iter().filter_map(|t| t.scope.as_ref()).collect();
    let mut candidates = BTreeSet::new();
    let words: HashSet<_> = parts(name).collect();
    let mut cues = words.clone();
    cues.extend(callers.iter().flat_map(|s| parts(&s.name)).filter(|p| p.len() >= 4));
    for depth in 1..=3 {
        frontier.retain(|s| seen_names.insert(s.clone()));
        if frontier.is_empty() || defs.len() > 1 && depth > 1 {
            break;
        }
        let wanted = frontier.iter().map(|s| s.as_ref()).collect();
        let mut next = HashSet::new();
        // The last hop contributes only tests that share a word with the target.
        let qualifies = |path: &str, text: &str| {
            depth < 3 || (test_path(path) || text.contains("test")) && words.iter().any(|word| path.contains(word) || text.contains(word))
        };
        for link in trace(tree, paths, &wanted, false, qualifies, stopped)? {
            let Some(ref scope) = link.scope else { continue };
            if is_target(scope) || callers.contains(scope) {
                continue;
            }
            if scope.test {
                let names = || parts(&scope.name).chain(parts(paths[scope.file]));
                let overlap = names().filter(|w| cues.contains(w)).collect::<HashSet<_>>().len();
                if !tested.contains(scope) && (depth == 1 || overlap >= 2 && names().any(|w| words.contains(w))) {
                    candidates.insert((Reverse(overlap), depth, scope.clone()));
                }
            } else {
                if depth == 1 {
                    link.write(out, paths, "Next caller");
                }
                if depth < 3 {
                    next.insert(scope.name.clone());
                }
            }
        }
        frontier = next;
    }
    if defs.len() == 1 {
        let local = callers.iter().filter(|s| s.file == p.file).map(|s| s.first).collect::<BTreeSet<_>>();
        if !local.is_empty() {
            let path = paths[p.file];
            let text = tree.text(path, stopped)?;
            related(&rust::scan(&text, stopped)?, path, p.first, local, out, stopped)?;
        }
    }
    for link in tests {
        link.write(out, paths, "Tests");
    }
    let mut shown = HashSet::new();
    for (_, _, s) in &candidates {
        if !shown.insert(s) {
            continue;
        }
        if shown.len() <= CANDIDATES {
            out.add(&format!("Test candidate: {}:{}  {}", paths[s.file], s.first, s.label()));
        } else {
            out.omitted += 1;
        }
    }
    Some(export_line(out, paths, exports))
}

fn related(source: &Source<'_>, path: &str, target: usize, mut frontier: BTreeSet<usize>, out: &mut Rows, stopped: &dyn Fn() -> bool) -> Option<()> {
    // Follow up to two outgoing calls from callers in the definition's file.
    let mut seen = frontier.clone();
    seen.insert(target);
    let mut count = 0;
    for _ in 0..2 {
        if frontier.is_empty() {
            break;
        }
        let mut names = HashSet::new();
        scoped_uses(source, stopped, |u, scope| {
            if u.kind == UseKind::Call && scope.is_some_and(|d| frontier.contains(&d.first)) {
                names.insert(plain_name(u.name));
            }
        })?;
        let mut next = BTreeSet::new();
        for (i, d) in source.definitions.iter().enumerate() {
            if i % 256 == 0 && stopped() {
                return None;
            }
            if d.kind != Kind::Function || !names.contains(plain_name(d.name)) || !seen.insert(d.first) {
                continue;
            }
            next.insert(d.first);
            if count < RELATED {
                let name = d.container.map_or_else(|| d.name.to_owned(), |p| format!("{p}::{}", d.name));
                out.add(&format!("Related: {path}:{}-{}  {name}", d.first, d.last));
            } else {
                out.omitted += 1;
            }
            count += 1;
        }
        frontier = next;
    }
    Some(())
}

fn export_line(out: &mut Rows, paths: &[&str], sites: BTreeSet<(usize, usize)>) -> String {
    let mut tail = String::new();
    for (file, line) in sites {
        let label = if tail.is_empty() { "Re-export: " } else { "; " };
        let piece = format!("{label}{}:{line}", paths[file]);
        if tail.len() + piece.len() <= 360 {
            tail.push_str(&piece);
        } else {
            out.omitted += 1;
        }
    }
    tail
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fmt::Write;

    use super::*;

    #[test]
    fn code_map_stops_during_related_calls() {
        let mut text = String::from("fn target() {}\nfn parent() { target(); peer(); }\nfn peer() {}\n");
        for i in 0..2_000 {
            writeln!(text, "const VALUE_{i}: bool = init();").unwrap();
        }
        let source = rust::scan(&text, &|| false).unwrap();
        let polls = Cell::new(0);
        let stop = || {
            polls.set(polls.get() + 1);
            polls.get() >= 4
        };
        assert!(related(&source, "tree.rs", 1, BTreeSet::from([2]), &mut Rows::default(), &stop).is_none());
        assert_eq!(polls.get(), 4);
    }
}
