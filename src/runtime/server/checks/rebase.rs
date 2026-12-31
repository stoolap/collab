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

//! collab's rebase of an approved branch, its end after a stop cut it, and
//! which members' unmerged work may conflict.

use super::*;
use crate::runtime::hub::{git_out_within, git_text_within};
use std::io::Write;

/// The most each git of collab's rebase of an approved branch may take.
const REBASE_TIME: Duration = Duration::from_secs(60);

/// The most a claim or a done waits for what the others' work changes, and
/// the most file names it reads of one member.
const OVERLAP_TIME: Duration = Duration::from_secs(10);
const OVERLAP_BYTES: u64 = 16 << 20;

#[cfg(test)]
thread_local! {
    /// Runs in rebase_approved while it moves the branch and its worktree's
    /// files: a test's commit or branch move meanwhile.
    pub(in crate::runtime::server)static MOVING: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// Rebases member `owner`'s approved branch, which main moved past, on the
/// main checkout's branch in a worktree of collab's own, so the owner need
/// not. Only the approved commit, with
/// nothing after it, and only a rebase with no conflict that keeps the
/// branch's own lines as approved; the branch then moves to it, in its
/// worktree with its uncommitted changes kept. The rebased commit, or None
/// when it is left to its owner as before. `stop`, the reviewer's /stop or
/// collab's, ends a git that runs a hook (worktree add, rebase).
pub(in crate::runtime::server) fn rebase_approved(hub: &Hub, root: &Path, data: &Path, owner: &str, stop: &dyn Fn() -> bool) -> Option<String> {
    let branch = worktree::branch(owner).to_string();
    let approved = hub.approved_at(owner)?;
    if git(root, &["rev-parse", "--verify", "--quiet", &branch])? != approved {
        return None;
    }
    let base = git(root, &["rev-parse", "HEAD"])?;
    // one main has not moved past has nothing to rebase
    if git(root, &["merge-base", "--is-ancestor", &base, &approved]).is_some() {
        return None;
    }
    let dir = data.join("rebase").join(owner);
    let d = dir.to_string_lossy().into_owned();
    // one a restart left in the way
    worktree::discard(root, &dir);
    // the two that run hooks (post-checkout, pre-rebase, post-rewrite) end
    // in REBASE_TIME or on a stop; a rebase cut or failed half way goes
    // with its worktree, so it needs no abort. The other git calls here run
    // no hook but update-ref's reference-transaction, and read only this
    // repository: they end on their own, and the move's two (read-tree,
    // update-ref) run whole, as one cut half way could not be finished
    let timed = |dir: &Path, args: &[&str]| git_out_within(dir, args, REBASE_TIME, stop);
    // after a move of the stack, only the branch's own commits go on it: a
    // plain rebase would take the old stack's with them
    let moved = fork_point(&|args: &[&str]| git(root, args), &approved).filter(|fork| fork.moved);
    let rebase = match &moved {
        Some(fork) => vec!["rebase", "--quiet", "--onto", &base, &fork.at],
        None => vec!["rebase", "--quiet", &base],
    };
    let rebased = timed(root, &[worktree::add(), &["--detach", "--force", &d, &approved]].concat())
        .and_then(|_| timed(&dir, &rebase))
        .and_then(|_| git(&dir, &["rev-parse", "HEAD"]));
    worktree::discard(root, &dir);
    let rebased = rebased.filter(|r| *r != base)?;
    // a line next to its own changed: reviewed again, as a member's rebase is
    let lines = own_lines(root, &approved);
    if lines.is_none() || lines != own_lines(root, &rebased) {
        return None;
    }
    // where the branch is checked out, its files follow; a commit made
    // since, or an uncommitted change to a file the rebase changes, leaves
    // it to its owner
    let trees = git(root, &["worktree", "list", "--porcelain"])?;
    let mut at = None;
    for block in trees.split("\n\n") {
        let mut path = None;
        for l in block.lines() {
            if let Some(p) = l.strip_prefix("worktree ") {
                path = Some(p);
            } else if l.strip_prefix("branch refs/heads/") == Some(&branch) {
                at = path.map(Path::new);
            }
        }
    }
    let r = format!("refs/heads/{branch}");
    let moved = match at {
        None => git(root, &["update-ref", &r, &rebased, &approved]).is_some(),
        Some(w) => move_checkout(data, owner, w, &r, &approved, &rebased),
    };
    moved.then_some(rebased)
}

/// What collab writes in a worktree's index.lock while it moves the branch
/// checked out there to `rebased`: a lock with it is collab's.
fn moving_token(rebased: &str) -> String {
    format!("collab moves this branch to {rebased}\n")
}

/// The index of worktree `w`, its lock and the index collab moves it in.
fn index_files(w: &Path) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let index = w.join(git(w, &["rev-parse", "--git-path", "index"])?);
    Some((index.with_extension("lock"), index.with_extension("collab"), index))
}

/// Runs git in worktree `w` on the index `index`, not its own.
fn git_on(w: &Path, index: &Path, args: &[&str]) -> Option<()> {
    let o = Command::new("git").arg("-C").arg(w).args(args).env("GIT_INDEX_FILE", index).env("GIT_TERMINAL_PROMPT", "0").output().ok()?;
    o.status.success().then_some(())
}

/// Moves `owner`'s branch `r` as `move_branch` does. Whether it moved. A
/// marker, written before the lock and kept until the move ends, lets the
/// next start finish a move a stop cut (finish_rebases).
fn move_checkout(data: &Path, owner: &str, w: &Path, r: &str, approved: &str, rebased: &str) -> bool {
    let marker = data.join("rebase").join(format!("{owner}.moving"));
    let part = marker.with_extension("part");
    let marked = std::fs::create_dir_all(data.join("rebase"))
        .and_then(|()| std::fs::write(&part, format!("{approved}\n{rebased}\n{}\n", w.display())))
        .and_then(|()| std::fs::rename(&part, &marker));
    if marked.is_err() {
        return false;
    }
    let moved = move_branch(w, r, approved, rebased);
    // the next start finishes a half one from its marker
    if moved != BranchMove::Half {
        let _ = std::fs::remove_file(&marker);
    }
    moved != BranchMove::Not
}

/// Moves `owner`'s branch `r`, which has no commit of its own and is checked
/// out in the clean worktree `w`, from `old`, a commit of main before a move
/// of the stack, to `main`, which does not have it: no fast-forward. `git`
/// reads in `w`, within the caller's limit and stop. The move itself runs
/// whole, as `rebase_approved`'s does.
pub(crate) fn leave_old_main(
    data: &Path,
    owner: &str,
    w: &Path,
    r: &str,
    old: &str,
    main: &str,
    git: &dyn Fn(&[&str]) -> Option<String>,
) -> Result<(), &'static str> {
    if !in_the_way(w, git, old, main).ok_or("cannot compare the files of the member worktree")?.is_empty() {
        return Err("untracked or ignored files are in the way");
    }
    if move_checkout(data, owner, w, r, old, main) { Ok(()) } else { Err("another Git uses the member worktree, or its files could not follow") }
}

/// The files that are not tracked in worktree `w`, ignored ones too, where a
/// move from `old` to `new` adds a file or a folder. Git would replace an
/// ignored one. `git` reads in `w`; None when it gives no answer.
pub(in crate::runtime::server) fn in_the_way(w: &Path, git: &dyn Fn(&[&str]) -> Option<String>, old: &str, new: &str) -> Option<Vec<String>> {
    let added = git(&["diff-tree", "-r", "-z", "--no-renames", "--name-only", "--diff-filter=A", old, new])?;
    let mut there: Vec<String> = Vec::new();
    for path in added.split('\0').filter(|p| !p.is_empty()) {
        // the first part of the path that is there and is no folder, or
        // the path itself
        let parts = path.match_indices('/').map(|(i, _)| &path[..i]);
        let taken = parts
            .filter(|part| std::fs::symlink_metadata(w.join(part)).is_ok_and(|m| !m.is_dir()))
            .chain(Some(path).filter(|path| std::fs::symlink_metadata(w.join(path)).is_ok()))
            .next();
        if let Some(taken) = taken.filter(|taken| !there.iter().any(|t| t == taken)) {
            there.push(taken.to_owned());
        }
    }
    if there.is_empty() {
        return Some(there);
    }
    let paths: Vec<String> = there.iter().map(|path| format!(":(top,literal){path}")).collect();
    let args: Vec<&str> = ["ls-files", "-z", "--others", "--"].into_iter().chain(paths.iter().map(String::as_str)).collect();
    Some(git(&args)?.split('\0').filter(|p| !p.is_empty()).map(str::to_owned).collect())
}

/// How the move of a branch that is checked out ended.
#[derive(PartialEq)]
pub(in crate::runtime::server) enum BranchMove {
    Done,
    /// The branch and the files are as they were.
    Not,
    /// The branch and the files moved, and the index could not follow: it
    /// stays locked until `finish_move` ends it.
    Half,
}

/// Moves branch ref `r`, checked out in worktree `w`, from `approved` to
/// `rebased`, its files and index with it as a checkout's do, its staged
/// and unstaged changes kept. The caller writes down first what
/// `finish_move` needs after a stop.
///
/// collab holds the worktree's index.lock throughout, so no commit or add
/// of the owner's runs in between: one would land on the rebased commit
/// with the approved tree's index and take out what the rebase brought in.
/// The files follow on a copy of the index; the branch moves only from the
/// approved commit; then the copy becomes the index.
pub(in crate::runtime::server) fn move_branch(w: &Path, r: &str, approved: &str, rebased: &str) -> BranchMove {
    let Some((lock, temp, index)) = index_files(w) else { return BranchMove::Not };
    // a git of the owner's that holds it now: left to the owner
    let made = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock);
    let locked = made.is_ok();
    if made.and_then(|mut f| f.write_all(moving_token(rebased).as_bytes())).is_err() {
        if locked {
            let _ = std::fs::remove_file(&lock);
        }
        return BranchMove::Not;
    }
    let files = std::fs::copy(&index, &temp).is_ok() && git_on(w, &temp, &["read-tree", "-m", "-u", approved, rebased]).is_some();
    #[cfg(test)]
    MOVING.with(|f| f.borrow().as_ref().map(|f| f()));
    let moved = files && git(w, &["update-ref", r, rebased, approved]).is_some();
    if files && !moved {
        // the branch did not move: its files back
        let _ = git_on(w, &temp, &["read-tree", "-m", "-u", rebased, approved]);
    }
    if moved && let Err(e) = std::fs::rename(&temp, &index) {
        // the lock and the moved index stay: the next start finishes the
        // move, and no commit of the owner's runs till then
        crate::log!("collab: the index of {} could not follow the move of {r}: {e}", w.display());
        return BranchMove::Half;
    }
    let _ = std::fs::remove_file(&temp);
    let _ = std::fs::remove_file(&lock);
    if moved { BranchMove::Done } else { BranchMove::Not }
}

/// Finishes each move of a branch to its rebase that a stop cut between
/// the branch and its worktree's files (rebase_approved's marker): the
/// files follow, or the owner is told what to check. Run at start, before
/// any member works; a marker it cannot read is dropped.
pub fn finish_rebases(hub: &Hub, root: &Path, data: &Path) {
    let Ok(dir) = std::fs::read_dir(data.join("rebase")) else { return };
    for entry in dir.flatten() {
        let path = entry.path();
        let Some(owner) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".moving")) else { continue };
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut lines = text.lines();
        // two commit ids (sha1 or sha256) and a worktree, nothing more
        let sha = |s: &str| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit());
        let (approved, rebased, w) = match (lines.next(), lines.next(), lines.next(), lines.next()) {
            (Some(a), Some(r), Some(w), None) if sha(a) && sha(r) => (a, r, w),
            _ => {
                crate::log!("collab: a rebase marker that cannot be read was dropped: {}", path.display());
                let _ = std::fs::remove_file(&path);
                continue;
            }
        };
        let branch = worktree::branch(owner).to_string();
        let Some(done) = finish_move(root, Path::new(w), &format!("refs/heads/{branch}"), approved, rebased) else {
            // the marker stays too
            crate::log!("collab: @{owner}'s worktree index could not follow its rebase; collab tries again at its next start");
            continue;
        };
        if !done {
            let short = &rebased[..rebased.len().min(7)];
            let text = format!(
                "@{owner} collab rebased {branch} to {short} and stopped before it updated your worktree's files. \
                 A commit from that worktree can remove changes from main. \
                 Run `git diff {short} {branch}`. Restore each line that you did not change."
            );
            if let Err(e) = hub.notice_to("merge", &text, Some(owner), About { sha: Some(rebased.to_owned()), ..About::of(owner, None, Some("rebase.left")) }) {
                crate::log!("collab: @{owner}'s rebase: {e}");
                continue;
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}

/// Ends a `move_branch` that a stop cut. Whether the files are at the branch,
/// at either end of the move; false when the branch went elsewhere since, or
/// they could not follow. None: the branch is at `rebased` and the index did
/// not follow. Its lock stays for the next start, so no commit runs on the
/// old index.
pub(in crate::runtime::server) fn finish_move(root: &Path, w: &Path, r: &str, approved: &str, rebased: &str) -> Option<bool> {
    let at = git(root, &["rev-parse", "--verify", "--quiet", r]);
    // the worktree's index.lock with collab's token: collab held it
    // when it stopped, so no commit of the owner's ran since
    let files = index_files(w);
    let ours = files.as_ref().is_some_and(|(lock, ..)| std::fs::read(lock).is_ok_and(|b| b == moving_token(rebased).as_bytes()));
    // the two-tree read leaves files that already followed as they are
    match &files {
        // cut while it held the index: the move goes on to its end, only
        // from where collab left the branch; its files stay as they are
        // when the branch went elsewhere
        Some((lock, temp, index)) if ours && temp.exists() => {
            let from = at.as_deref().filter(|&a| a == approved || a == rebased);
            let files = from.is_some() && git_on(w, temp, &["read-tree", "-m", "-u", approved, rebased]).is_some();
            let at_rebase = from == Some(rebased) || (files && git(root, &["update-ref", r, rebased, approved]).is_some());
            let moved = files && at_rebase && std::fs::rename(temp, index).is_ok();
            if !moved && at_rebase {
                return None;
            }
            // the branch did not move: its files back
            let back = from == Some(approved) && (moved || git_on(w, temp, &["read-tree", "-m", "-u", rebased, approved]).is_some());
            let _ = std::fs::remove_file(temp);
            let _ = std::fs::remove_file(lock);
            Some(moved || back)
        }
        _ => {
            if let Some((lock, temp, _)) = files.as_ref().filter(|_| ours) {
                let _ = std::fs::remove_file(temp);
                let _ = std::fs::remove_file(lock);
            }
            // the branch never moved, or its files follow now
            Some(at.as_deref() == Some(approved) || (at.as_deref() == Some(rebased) && git(w, &["read-tree", "-m", "-u", approved, rebased]).is_some()))
        }
    }
}

/// What `commit` changes since it left the main branch: file modes, paths,
/// and edited lines with their context, but without blob IDs or line
/// numbers. A rebase that only shifts lines keeps these the same.
pub(in crate::runtime::server) fn own_lines(root: &Path, commit: &str) -> Option<Vec<String>> {
    let base = fork_point(&|args: &[&str]| git(root, args), commit)?.at;
    // with the lines around each change, not its line numbers: a rebase moves
    // the numbers, but a commit that moves the lines themselves (to another
    // function, another branch) is a change to review
    let diff = git(root, &["diff", "-U1", "--no-color", &base, commit])?;
    // a file's +++ and --- head lines come before its first @@; a line taken
    // out that starts with "--" is not one of them
    let mut lines = Vec::new();
    let mut head = false;
    for l in diff.lines() {
        if l.starts_with("diff --git ") {
            head = true;
            lines.push(l.to_owned());
        } else if l.starts_with("@@") {
            head = false;
        } else if head {
            if l.starts_with("Binary files ") {
                // no lines to compare: a binary file's change is reviewed
                return None;
            }
            if !["index ", "--- ", "+++ ", "similarity index "].iter().any(|p| l.starts_with(p)) {
                lines.push(l.to_owned());
            }
        } else if l.starts_with(['+', '-', ' ']) {
            lines.push(l.to_owned());
        }
    }
    Some(lines)
}

/// The files that the HEAD of member `name`'s worktree changes since it left
/// the main branch, as that is now or was before a move (`tips`, the
/// `old_tips` in the stack flow, else empty), whatever branch it is on; None
/// with no worktree, or one `git` cannot read.
fn worktree_files(git: &dyn Fn(&[&str]) -> Option<String>, data: &Path, name: &str, tips: &str) -> Option<String> {
    // by its own .git: git would take a folder without one for a part of the
    // repository around it
    let dir = data.join("worktrees").join(name).join(".git");
    let head = git(&["--git-dir", &dir.to_string_lossy(), "rev-parse", "--verify", "--quiet", "HEAD"])?;
    let head = head.trim_end();
    let base = if tips.is_empty() { "HEAD".to_owned() } else { left_at(git, head, tips)? };
    git(&["diff", "--name-only", &format!("{base}...{head}")])
}

/// The files another member's unmerged work changes that `name`'s work
/// changes too, or all of them while `name`'s changes none (just claimed):
/// a rebase there may conflict. Each such member is a line in `out`, with
/// the tasks it holds (`held`). A member's work is its worktree's HEAD: its
/// `collab/` branch can be an old one that it does not work on. `stop`, the
/// caller's /stop or collab's, or OVERLAP_TIME for all of them ends the
/// reading; `out` then has the members read until then.
#[allow(clippy::too_many_arguments)]
pub(in crate::runtime::server) fn overlap(
    root: &Path,
    data: &Path,
    name: &str,
    flow: MainFlow,
    members: &[String],
    held: &[store::Held],
    stop: &dyn Fn() -> bool,
    out: &mut String,
) {
    let end = Instant::now() + OVERLAP_TIME;
    let git = |args: &[&str]| git_text_within(root, args, OVERLAP_BYTES, end.saturating_duration_since(Instant::now()), stop);
    // the refs of the moves stay when the flow changes
    let tips = if flow == MainFlow::Stack { old_tips(&git) } else { Some(String::new()) };
    let Some(tips) = tips else { return };
    let files = |member: &str| worktree_files(&git, data, member, &tips);
    let Some(mine) = files(name) else { return };
    let mine: Vec<&str> = mine.lines().collect();
    let mut others: Vec<&str> = members.iter().map(String::as_str).filter(|m| *m != name).collect();
    others.sort_unstable();
    let mut head = false;
    for other in others {
        let Some(theirs) = files(other) else { continue };
        let shared: Vec<&str> = theirs.lines().filter(|f| mine.is_empty() || mine.contains(f)).collect();
        if shared.is_empty() {
            continue;
        }
        if !head {
            out.push_str(if mine.is_empty() {
                "\nOthers' unmerged branches change these files; work there may conflict:"
            } else {
                "\nYour branch changes files others' unmerged branches change too; a rebase may conflict:"
            });
            head = true;
        }
        let _ = write!(out, "\n- @{other}:");
        for t in held.iter().filter(|h| h.owner == other) {
            let _ = write!(out, " task {},", t.id);
        }
        const MAX: usize = 8;
        let _ = write!(out, " {}", shared[..shared.len().min(MAX)].join(", "));
        if shared.len() > MAX {
            let _ = write!(out, " and {} more", shared.len() - MAX);
        }
    }
}
