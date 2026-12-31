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

//! What main was before the stack moved. A move gives the commits of the
//! stack new ids, so git alone does not see that main has an earlier commit,
//! or where a branch left it. All that asks one of the two asks here.
//! Before the first move each answer is git's.

use super::*;
use crate::store::Fate;

/// Where a move keeps the tip of main before it, by the move's number.
pub(super) const BEFORE: &str = "refs/collab/main-before/";

/// What of a commit must be on main.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Asked {
    /// The commit itself.
    Itself,
    /// Its change: also as the same patch in a commit that a rebase made.
    Change,
}

/// Whether main has commit `sha`: now, or before the stack moved and not
/// taken out since. None: git did not answer within `limit` or was stopped.
/// Only for `Change`, as `hub::in_head` says it.
pub(crate) fn on_main(hub: &Hub, root: &Path, sha: &str, asked: Asked, limit: Duration, stop: &dyn Fn() -> bool) -> Option<bool> {
    let end = Instant::now() + limit;
    let left = || end.saturating_duration_since(Instant::now());
    let git = |args: &[&str]| hub::git_text_within(root, args, STACK_BYTES, left(), stop);
    let has = |sha: &str| hub::git_out_within(root, &["merge-base", "--is-ancestor", sha, "HEAD"], left(), stop).is_some();
    let now = |sha: &str| match asked {
        Asked::Itself => Some(has(sha)),
        Asked::Change => hub::in_head(root, sha, left(), stop),
    };
    let said = now(sha);
    if said != Some(false) {
        return said;
    }
    let landed = |fate: Fate| match fate {
        Fate::Now(sha) => now(&sha),
        Fate::Landed { origin, .. } => Some(has(&origin)),
    };
    // a store that cannot be read leaves git's answer
    let read = |s: &Session| Ok::<_, stoolap::Error>((s.stack_fate(sha)?, asked == Asked::Change && s.stack_has_moved()?));
    let Some(Ok((fate, moved))) = hub.read_until(stop, read) else { return said };
    if fate != Fate::Now(sha.to_owned()) {
        return landed(fate);
    }
    if !moved {
        return said;
    }
    // no move had the commit, as its owner rebased the branch after the
    // approval: each of its patches is on main now, or was before a move.
    // What the moves recorded holds in each flow, and so does where it began
    let fork = fork_point(&git, sha, MainFlow::Stack)?;
    let own = git(&["cherry", "HEAD", sha, &fork.at])?;
    let own: Vec<&str> = own.lines().filter_map(|l| l.strip_prefix("+ ")).collect();
    let patches = patch_ids(root, &own, left(), stop)?;
    Some(own.iter().all(|sha| {
        let fate = patches.get(*sha).and_then(|patch| hub.read_until(stop, |s| s.stack_patch_fate(patch))?.ok()?);
        fate.and_then(landed) == Some(true)
    }))
}

/// The commit where a branch left main.
pub(crate) struct Fork {
    pub at: String,
    /// Main had it before a move, and not now: from the merge base that git
    /// finds with main, the branch has commits of the old stack too.
    pub moved: bool,
}

/// Where `commit` left the main checkout's branch, as that is now or, in the
/// stack flow, was before a move: the newest such commit. `git` runs in the
/// repository. The old tips are refs, so this needs no store.
pub(crate) fn fork_point(git: &dyn Fn(&[&str]) -> Option<String>, commit: &str, flow: MainFlow) -> Option<Fork> {
    let now = git(&["merge-base", "HEAD", commit])?.trim().to_owned();
    // main has all of it: no old tip gives a newer commit
    if now == commit {
        return Some(Fork { at: now, moved: false });
    }
    let tips = old_tips(git, flow)?;
    if tips.is_empty() {
        return Some(Fork { at: now, moved: false });
    }
    let at = left_at(git, commit, &tips)?;
    Some(Fork { moved: at != now, at })
}

/// The tips of main before each move, a line each; empty before the first.
/// Empty too outside the stack flow: the refs of the moves stay when the
/// flow changes, only to recover an old main from.
pub(crate) fn old_tips(git: &dyn Fn(&[&str]) -> Option<String>, flow: MainFlow) -> Option<String> {
    if flow != MainFlow::Stack {
        return Some(String::new());
    }
    Some(git(&["for-each-ref", "--format=%(objectname)", BEFORE])?.trim().to_owned())
}

/// `fork_point`'s commit, for a caller that has the `old_tips`.
pub(crate) fn left_at(git: &dyn Fn(&[&str]) -> Option<String>, commit: &str, tips: &str) -> Option<String> {
    // the merge base of `commit` and a merge of all the others
    let args: Vec<&str> = ["merge-base", commit, "HEAD"].into_iter().chain(tips.lines()).collect();
    Some(git(&args)?.trim().to_owned())
}

/// The commits of `branch` that main does not have, newest first, short. In
/// the stack flow, also without those that main had before a move: right too
/// for a branch that merged the new main into the old one, where no single
/// commit is its base. The refs of the moves stay when the flow changes.
pub(crate) fn own_commits(git: &dyn Fn(&[&str]) -> Option<String>, branch: &str, flow: MainFlow) -> Option<String> {
    let before = format!("--glob={BEFORE}*");
    let args = ["rev-list", "--abbrev-commit", branch, "--not", "HEAD", &before];
    git(if flow == MainFlow::Stack { &args } else { &args[..5] })
}

/// The left end of a range that shows what `commit` has past main: `main`,
/// or the commit where the branch left it if a move took that away.
pub(crate) fn range_base(root: &Path, main: &str, commit: &str, flow: MainFlow) -> String {
    match fork_point(&|args: &[&str]| git(root, args), commit, flow) {
        Some(fork) if fork.moved => fork.at[..fork.at.len().min(12)].to_owned(),
        _ => main.to_owned(),
    }
}

/// The command that puts `branch` on `main` after a move. None: `git rebase
/// MAIN` is right. After a move, that would also take the commits of the old
/// stack with it.
pub(crate) fn rebase_command(root: &Path, main: &str, branch: &str, flow: MainFlow) -> Option<String> {
    let fork = fork_point(&|args: &[&str]| git(root, args), branch, flow).filter(|fork| fork.moved)?;
    Some(format!("git rebase --onto {main} {} {branch}", &fork.at[..fork.at.len().min(12)]))
}

/// How a refusal tells the owner of `branch` to put it on `main`.
pub(crate) fn rebase_how(root: &Path, main: &str, branch: &str, flow: MainFlow) -> String {
    match rebase_command(root, main, branch, flow) {
        Some(command) => format!("the stack moved, so run `{command}`"),
        None => format!("rebase it on {main}"),
    }
}

/// The patch id of each of `shas` that changes a file.
pub(super) fn patch_ids(root: &Path, shas: &[&str], limit: Duration, stop: &dyn Fn() -> bool) -> Option<std::collections::HashMap<String, String>> {
    if shas.is_empty() {
        return Some(Default::default());
    }
    let mut list = tempfile::tempfile().ok()?;
    shas.iter().try_for_each(|sha| writeln!(list, "{sha}")).ok()?;
    let piped = |args: &[&str], input| hub::git_piped(root, args, input, limit, stop);
    let mut text = String::new();
    piped(&["patch-id", "--stable"], piped(&["diff-tree", "--stdin", "--root", "-r", "-p"], list)?)?.read_to_string(&mut text).ok()?;
    Some(text.lines().filter_map(|l| l.split_once(' ')).map(|(patch, sha)| (sha.to_owned(), patch.to_owned())).collect())
}
