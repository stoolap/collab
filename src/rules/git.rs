// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! What a git call does: whether it only reads, the repository and the
//! branch it names, and whether it moves main or the shared stash.

use std::path::Path;

use super::command::short_has;
use super::paths::{self, under};
use super::writes::literal_scratch_path;
use crate::platform::git::{branch, branch_member};

/// Whether git's `args` push onto main (or master) what is not main
/// (collab/bob:main, :main) or push main by force (--force, -f, +main).
pub(super) fn pushes_main(args: &[&str]) -> bool {
    let mut it = args.iter().copied();
    loop {
        match it.next() {
            Some("-C" | "-c") => {
                it.next();
            }
            Some(a) if a.starts_with('-') => {}
            Some("push") => break,
            _ => return false,
        }
    }
    let rest: Vec<&str> = it.collect();
    let force = rest.iter().any(|a| a.starts_with("--force") || (a.starts_with('-') && !a.starts_with("--") && a.contains('f')));
    let base = |r: &str| matches!(r.strip_prefix("refs/heads/").unwrap_or(r), "main" | "master");
    // the remote first, then the refspecs
    rest.iter().filter(|a| !a.starts_with('-')).skip(1).any(|r| {
        let plus = r.starts_with('+');
        let r = r.trim_start_matches('+');
        let (src, dst) = r.split_once(':').unwrap_or((r, r));
        base(dst) && (plus || force || src.strip_prefix("refs/heads/").unwrap_or(src) != dst.strip_prefix("refs/heads/").unwrap_or(dst))
    })
}

/// Whether git's `args` pop the stash, past git's own options (-C dir), or
/// apply or drop it naming no entry, which is its top: someone else's, it
/// may be.
pub(super) fn stash_popped(args: &[&str]) -> bool {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "-C" | "-c" => {
                it.next();
            }
            a if a.starts_with('-') => {}
            "stash" => {
                let mut sub = it.filter(|a| !a.starts_with('-'));
                return match sub.next() {
                    Some(&"pop") => true,
                    Some(&"apply" | &"drop") => sub.next().is_none(),
                    _ => false,
                };
            }
            _ => return false,
        }
    }
    false
}

pub(super) fn git_flag(flag: &str, option: &str) -> bool {
    flag.len() > 2 && flag.starts_with("--") && option.starts_with(flag)
}

/// Git's subcommand and args, after known read-safe global options.
pub(super) fn git_parts<'a>(mut args: &'a [&'a str]) -> Result<(&'a str, &'a [&'a str]), &'a str> {
    while let Some((&a, rest)) = args.split_first() {
        args = match a {
            "-C" => rest.get(1..).ok_or(a)?,
            "--no-pager" | "-P" | "--no-optional-locks" | "--literal-pathspecs" => rest,
            _ if a.starts_with('-') => return Err(a.split_once('=').map_or(a, |(key, _)| key)),
            _ => return Ok((a, rest)),
        };
    }
    Ok(("", &[]))
}

/// The directories that git's `args` name with -C, each from the one before,
/// and where its subcommand is: past options `git_parts` does not take too.
pub(super) fn git_start<'a>(args: &[&'a str]) -> (Vec<&'a str>, usize) {
    let (mut dirs, mut at) = (Vec::new(), 0);
    while let Some(a) = args.get(at).filter(|a| a.starts_with('-')) {
        at += 1;
        if matches!(*a, "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env") {
            dirs.extend(args.get(at).filter(|_| *a == "-C"));
            at += 1;
        }
    }
    (dirs, at)
}

/// The one repository git's `args` name with -C or --git-dir, and git's
/// subcommand; None for none, two, or another option not known.
pub(super) fn git_one_dir<'a>(args: &[&'a str]) -> Option<(&'a str, &'a str)> {
    let mut dir = None;
    let mut words = args.iter().copied();
    loop {
        let named = match words.next()? {
            "-C" | "--git-dir" => words.next()?,
            "--no-pager" | "-P" | "--no-optional-locks" | "--literal-pathspecs" => continue,
            a if a.starts_with("--git-dir=") => &a["--git-dir=".len()..],
            a if a.starts_with('-') => return None,
            sub => return dir.map(|dir| (dir, sub)),
        };
        if dir.replace(named).is_some() {
            return None;
        }
    }
}

/// Whether `path` is a repository of its own under /tmp, with a .git or
/// bare: a directory, not a linked worktree's file, that git takes as a
/// repository (HEAD, objects, refs). One that borrows objects still has
/// its own branches.
pub(super) fn standalone_repo(path: &str) -> bool {
    if !literal_scratch_path(path) {
        return false;
    }
    let (Some(root), Some(repo)) = (paths::real(Path::new("/tmp"), 0), paths::real(Path::new(path), 0)) else { return false };
    // symlink_metadata of a path itself: a joined "" would add a slash
    // and follow a .git link
    let kind = |p: &Path, dir: bool| std::fs::symlink_metadata(p).is_ok_and(|m| if dir { m.is_dir() } else { m.is_file() });
    let git = Some(repo.join(".git")).filter(|git| std::fs::symlink_metadata(git).is_ok()).unwrap_or_else(|| repo.clone());
    repo != root
        && under(&repo, &root)
        && kind(&git, true)
        && kind(&git.join("HEAD"), false)
        && kind(&git.join("objects"), true)
        && kind(&git.join("refs"), true)
        && !git.join("commondir").exists()
}

/// Whether git's `args`, past its own options (-C dir), only read.
pub(super) fn git_reads(args: &[&str]) -> bool {
    let Ok((sub, rest)) = git_parts(args) else { return false };
    let mut it = rest.iter().copied();
    match sub {
        "" => true,
        "log" | "show" | "diff" | "status" | "blame" | "rev-parse" | "rev-list" | "ls-files" | "ls-tree" | "cat-file" | "grep" | "shortlog" | "describe"
        | "merge-base" => true,
        // reflog shows with no subcommand or `show`; expire, delete and drop
        // change it
        "reflog" => rest.first().is_none_or(|a| a.starts_with('-') || *a == "show"),
        // a listing: --list or a filter (--contains HEAD) makes each bare
        // word a pattern or the filter's commit, not a tag to make
        "tag" => {
            let filter =
                |a: &str| matches!(a.split_once('=').map_or(a, |(key, _)| key), "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at");
            rest.is_empty()
                || (rest.iter().any(|a| matches!(*a, "-l" | "--list") || filter(a))
                    && it.all(|a| !a.starts_with('-') || matches!(a, "-l" | "--list") || a.starts_with("--sort=") || filter(a)))
        }
        "ls-remote" => {
            for arg in it.by_ref() {
                if !arg.starts_with('-') {
                    return simple_remote(arg) && it.all(|pattern| !pattern.starts_with('-'));
                }
                if !matches!(arg, "--heads" | "--branches" | "--tags" | "--refs" | "--quiet" | "-q" | "--exit-code" | "--symref") {
                    return false;
                }
            }
            true
        }
        "remote" => matches!(rest, ["get-url", remote] | ["get-url", "--all" | "--push", remote] if simple_remote(remote)),
        // a listing: a bare name makes a branch, unless --list (or a
        // filter) makes it a pattern
        "branch" => {
            let rest: Vec<&str> = it.collect();
            let listed = rest.iter().any(|f| matches!(*f, "-l" | "--list" | "--contains" | "--no-contains" | "--merged" | "--no-merged" | "--points-at"));
            !rest.iter().any(|f| {
                ['d', 'D', 'm', 'M', 'c', 'C', 'f', 'u'].into_iter().any(|c| short_has(f, c))
                    || ["--delete", "--move", "--copy", "--force", "--set-upstream-to", "--unset-upstream"]
                        .into_iter()
                        .any(|option| git_flag(f.split_once('=').map_or(f, |(key, _)| key), option))
                    || (!listed && !f.starts_with('-'))
            })
        }
        // --check only tells whether the patch applies; other options
        // (--apply, --index, --3way, --directory=…) may write
        "apply" => {
            rest.contains(&"--check")
                && it.all(|a| !a.starts_with('-') || matches!(a, "--check" | "--stat" | "--numstat" | "--summary" | "-R" | "--reverse") || git_strip(a))
        }
        // to standard output; a file it writes is git_scratch_output's
        "archive" => git_archive(rest) == Some(None),
        "worktree" => it.next() == Some("list"),
        "stash" => matches!(it.next(), Some("list" | "show")),
        _ => false,
    }
}

/// git apply's -pN: how many leading path parts to remove.
fn git_strip(arg: &str) -> bool {
    arg.strip_prefix("-p").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn simple_remote(arg: &str) -> bool {
    !arg.is_empty() && !arg.starts_with('-') && arg.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// Git operations that write only an explicit scratch destination. They
/// still need write permission; they are not general read exceptions.
pub(super) fn git_scratch_output<'a>(args: &'a [&'a str]) -> Option<&'a str> {
    let (sub, rest) = git_parts(args).ok()?;
    match (sub, rest) {
        ("archive", _) => git_archive(rest)?.filter(|dest| dest.ends_with(".tar") || dest.ends_with(".zip")),
        ("clone", ["--no-hardlinks", "--no-checkout", source, dest] | ["--no-checkout", "--no-hardlinks", source, dest])
            if !source.starts_with('-') && !source.contains(':') && (source.starts_with('/') || source.starts_with('.')) =>
        {
            Some(dest)
        }
        _ => None,
    }
}

/// A local git archive of a tree and its paths, in tar or zip (other
/// formats may run a configured filter program): Some(None) when it goes
/// to standard output, Some(Some(file)) for its -o or --output file. None
/// for --remote, --exec or any other option.
fn git_archive<'a>(rest: &[&'a str]) -> Option<Option<&'a str>> {
    let mut dest = None;
    let mut tree = false;
    let mut it = rest.iter().copied();
    while let Some(a) = it.next() {
        match a {
            "--format=tar" | "--format=zip" => {}
            "-o" | "--output" if dest.is_none() => dest = Some(it.next()?),
            _ if a.starts_with("--output=") && dest.is_none() => dest = a.strip_prefix("--output="),
            _ if a.starts_with('-') => return None,
            _ => tree = true,
        }
    }
    (tree && !dest.is_some_and(|d: &str| d.is_empty() || d.starts_with('-'))).then_some(dest)
}

/// The other member's branch (collab/alice) git's `args` name, when they
/// make, move, delete or push one: `git branch -D collab/alice`,
/// `git checkout -B collab/alice`; a member's own tree `own` names its own.
/// Main (or master) made, moved or deleted counts too (`git branch -f main`,
/// `git update-ref refs/heads/main HEAD`); its push is `pushes_main`'s.
pub(super) fn others_branch<'a>(own: Option<&Path>, args: &[&'a str]) -> Option<&'a str> {
    let mine = own.and_then(Path::file_name).and_then(|n| n.to_str());
    let sub = args.iter().position(|a| matches!(*a, "branch" | "update-ref" | "push" | "checkout" | "switch"))?;
    let rest = &args[sub + 1..];
    let name = |a: &str| -> String {
        let r = a.trim_start_matches(['+', ':']);
        let r = r.rsplit_once(':').map_or(r, |(_, dst)| dst);
        r.strip_prefix("refs/heads/").unwrap_or(r).to_owned()
    };
    // the other side's group (a container's, the computer's) has its own
    let mine = mine.map(|n| branch(n).to_string());
    let others = |a: &&str| Some(name(a)).filter(|n| branch_member(n).is_some()).is_some_and(|n| Some(n) != mine);
    let main = |a: &&str| matches!(name(a).as_str(), "main" | "master");
    let words: Vec<&str> = rest.iter().copied().filter(|a| !a.starts_with('-')).collect();
    match args[sub] {
        // a checkout or switch moves a branch only when it makes one (-B, -c)
        "checkout" | "switch" => {
            let made = rest.iter().position(|a| matches!(*a, "-b" | "-B" | "-c" | "-C" | "--create" | "--force-create"))?;
            rest.get(made + 1).copied().filter(|a| others(a) || main(a))
        }
        "push" => rest.iter().copied().find(others),
        // the branch it makes, moves or deletes comes first (a rename's or
        // copy's second too); a start point named after it is only read
        _ => {
            let renamed = rest.iter().any(|a| matches!(*a, "-m" | "-M" | "-c" | "-C" | "--move" | "--copy"));
            let moved = &words[..words.len().min(if renamed { 2 } else { 1 })];
            rest.iter().copied().find(others).or_else(|| moved.iter().copied().find(main))
        }
    }
}
