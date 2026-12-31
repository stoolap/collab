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

//! The move of the stack to a new origin/main, once pull requests of it
//! merged. Collab builds the new stack in a worktree of its own: origin/main
//! and the commits that no merged pull request brought. Main moves by itself
//! only to a tree that equals its own, so no file of the main checkout
//! changes. Only the user accepts another tree.
//!
//! The record of a move is written before main moves. After a stop, the next
//! start reads from git which side of the move main is on, and completes or
//! removes the record.

use super::build::{Caller, Fault, Pick, short, stored};
use super::history::{BEFORE, patch_ids, rebase_command};
use super::prs::MergedPr;
use super::*;
use crate::store::{Moved, Shown, StackBranch, StackMove, StackWait, WaitKind};
use std::collections::{HashMap, HashSet};

/// The most each git call of a move may take, as one of a build.
const MOVE_TIME: Duration = build::GIT_TIME;
/// How many files or commits a line names.
const NAMED: usize = 5;
/// How often one call begins again because main changed meanwhile.
const AGAIN: usize = 3;

/// Who asks for a move.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum By {
    /// The worker, after a pull request merged.
    Poll,
    Member,
    User,
}

/// How an attempt ended.
#[derive(Debug, PartialEq)]
pub(super) enum Ended {
    /// There is nothing to move.
    Current,
    Moved(StackMove),
    Waits(StackWait),
    /// Main or origin/main changed meanwhile.
    Again,
    Stopped,
}

/// Where a test stops a move, as a crash of collab does.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Cut {
    Written,
    Kept,
    Moved,
}

#[cfg(test)]
thread_local! {
    pub(super) static CUT: std::cell::Cell<Option<Cut>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn cut(at: Cut) -> Result<(), String> {
    if CUT.get() == Some(at) { Err("cut".into()) } else { Ok(()) }
}

/// The names of at most `NAMED` of `all`, and how many more there are.
fn named<S: AsRef<str>>(all: &[S]) -> String {
    let mut out = all.iter().take(NAMED).map(AsRef::as_ref).collect::<Vec<_>>().join(", ");
    if all.len() > NAMED {
        let _ = write!(out, " and {} more", all.len() - NAMED);
    }
    out
}

/// "PR #7", "PR #7 and #9", "PR #7, #9 and #11". Empty for none.
fn numbers(prs: &[i64]) -> String {
    let all: Vec<String> = prs.iter().map(|n| format!("#{n}")).collect();
    match &all[..] {
        [] => String::new(),
        [one] => format!("PR {one}"),
        [first @ .., last] => format!("PR {} and {last}", first.join(", ")),
    }
}

/// What happens next with a stack that waits because of `kind`.
fn next(kind: WaitKind) -> &'static str {
    match kind {
        WaitKind::Ready | WaitKind::Checkout => "The stack moves after that.",
        WaitKind::Conflict | WaitKind::Failed => "Collab tries again when the next pull request of the stack merges, and at `collab stack sync`.",
        WaitKind::Differs => "Main does not move until the user accepts this with `collab stack sync`.",
    }
}

/// The line that shows a stack that waits for its move.
pub(super) fn write_wait(wait: &StackWait, out: &mut String) {
    let _ = writeln!(out, "The stack waits to move to the new origin/main: {} {}", wait.why, next(wait.kind));
}

/// The new stack as it was built.
struct Built {
    new: String,
    tree: String,
    moved: Vec<Moved>,
}

/// The worktree of a build, gone at its end.
struct Side<'a> {
    root: &'a Path,
    dir: PathBuf,
}

impl Drop for Side<'_> {
    fn drop(&mut self) {
        worktree::discard(self.root, &self.dir);
    }
}

impl Caller<'_> {
    fn sha(&self, of: &str) -> Option<String> {
        self.read(&["rev-parse", "--verify", "--quiet", of]).map(|sha| sha.trim().to_owned())
    }

    /// Why the main checkout cannot follow a move now. It costs two git
    /// calls and reads no commit.
    fn holds(&self) -> Result<Option<(WaitKind, String)>, String> {
        if let Some((who, _)) = self.hub.ready().first() {
            let branch = worktree::branch(who);
            return Ok(Some((WaitKind::Ready, format!("{branch} is marked ready and merges first. If its merge was stopped, run /merge @{who}."))));
        }
        // no answer: HEAD is detached
        if self.read(&["symbolic-ref", "--quiet", "HEAD"]).unwrap_or_default().trim() != MAIN {
            return Ok(Some((WaitKind::Checkout, "The main checkout is not on main. Check out main there.".into())));
        }
        let args = ["--no-optional-locks", "-c", "core.quotePath=false", "status", "--porcelain", "--untracked-files=no"];
        let changed = self.read(&args).ok_or("Git could not read the main checkout.")?;
        let files: Vec<&str> = changed.lines().filter_map(|l| l.get(3..)).collect();
        let why = || format!("The main checkout has uncommitted changes in {}. Commit or restore them.", named(&files));
        Ok((!files.is_empty()).then(|| (WaitKind::Checkout, why())))
    }

    /// The files that are not tracked in the main checkout, ignored ones too,
    /// where a move from `old` to `new` adds a file or a folder. Git would
    /// replace an ignored one.
    fn in_the_way(&self, old: &str, new: &str) -> Result<Vec<String>, String> {
        const FAILED: &str = "Git could not compare the files of main.";
        let added = self.read(&["diff-tree", "-r", "-z", "--no-renames", "--name-only", "--diff-filter=A", old, new]).ok_or(FAILED)?;
        let mut there: Vec<String> = Vec::new();
        for path in added.split('\0').filter(|p| !p.is_empty()) {
            // the first part of the path that is there and is no folder, or
            // the path itself
            let parts = path.match_indices('/').map(|(i, _)| &path[..i]);
            let taken = parts
                .filter(|part| std::fs::symlink_metadata(self.root.join(part)).is_ok_and(|m| !m.is_dir()))
                .chain(Some(path).filter(|path| std::fs::symlink_metadata(self.root.join(path)).is_ok()))
                .next();
            if let Some(taken) = taken.filter(|taken| !there.iter().any(|t| t == taken)) {
                there.push(taken.to_owned());
            }
        }
        if there.is_empty() {
            return Ok(there);
        }
        let paths: Vec<String> = there.iter().map(|path| format!(":(top,literal){path}")).collect();
        let args: Vec<&str> = ["ls-files", "-z", "--others", "--"].into_iter().chain(paths.iter().map(String::as_str)).collect();
        let others = self.read(&args).ok_or(FAILED)?;
        Ok(others.split('\0').filter(|p| !p.is_empty()).map(str::to_owned).collect())
    }

    /// Keeps why the stack waits, and tells the group a new cause once.
    fn waits(&self, wait: StackWait, merged: &[MergedPr]) -> Result<Ended, String> {
        let before = stored(self.hub.read(|s| s.stack_wait()))?;
        if before.as_ref() == Some(&wait) {
            return Ok(Ended::Waits(wait));
        }
        // a merge ends soon: what waited before it is what the board shows
        if wait.kind == WaitKind::Ready && before.is_some() {
            return Ok(Ended::Waits(wait));
        }
        // the files that the user changes are not a new cause each time
        let new = before.is_none_or(|b| b.kind != wait.kind || wait.kind != WaitKind::Checkout && (b.why != wait.why || b.shown != wait.shown));
        let notice = (new && wait.kind != WaitKind::Ready).then(|| {
            let mut text = String::new();
            if wait.kind == WaitKind::Differs
                && let Some(person) = self.hub.person()
            {
                let _ = write!(text, "@{person} ");
            }
            if !merged.is_empty() {
                let _ = write!(text, "{} merged. ", numbers(&merged.iter().map(|pr| pr.number).collect::<Vec<_>>()));
            }
            write_wait(&wait, &mut text);
            text.truncate(text.trim_end().len());
            text
        });
        stored(self.hub.keep_stack_wait(&wait, notice.as_deref()))?;
        Ok(Ended::Waits(wait))
    }

    /// Builds the stack again on `origin`: each commit of `stack`, with its
    /// parents, that is not in `dropped`. The inner error is why it waits.
    fn build(&self, origin: &str, stack: &[(String, bool)], dropped: &HashMap<String, i64>) -> Result<Result<Built, (WaitKind, String)>, Fault> {
        let failed = |why: &str| Fault::Failed(why.to_owned());
        let shas: Vec<&str> = stack.iter().map(|(sha, _)| sha.as_str()).collect();
        let patches = patch_ids(self.root, &shas, self.limit, self.stop).ok_or_else(|| failed("Git could not read the patches of the stack."))?;
        let all = self.data.join("stack");
        std::fs::create_dir_all(&all).map_err(|e| Fault::Failed(e.to_string()))?;
        let side = Side { root: self.root, dir: all.join("move") };
        let dir = side.dir.to_string_lossy();
        // one that a stop left in the way
        worktree::discard(self.root, &side.dir);
        self.run(self.root, &[worktree::add(), &["--quiet", "--detach", "--force", &dir, origin]].concat())?;
        // git rebase keeps such commits too
        let pick = |sha: &str| self.pick(&side.dir, sha, &["--allow-empty", "--allow-empty-message"]);
        let mut moved = Vec::new();
        for (sha, merge) in stack {
            let pr = dropped.get(sha).copied();
            let mut new = None;
            // the commits that a merge brought are in the stack themselves
            if pr.is_none() && !merge {
                new = match pick(sha)? {
                    Pick::Made(new) => Some(new),
                    Pick::Empty => None,
                    Pick::Conflict(files) => match self.stored_pick(&side.dir, sha, &pick)? {
                        Some(new) => new,
                        None => return Ok(Err((WaitKind::Conflict, format!("{} conflicts in {}.", self.shown(sha), named(&files))))),
                    },
                };
            }
            moved.push(Moved { sha: sha.clone(), patch: patches.get(sha).cloned(), new, pr });
        }
        let head = |of: &str| git(&side.dir, &["rev-parse", of]).ok_or_else(|| failed("Git could not read the new stack."));
        Ok(Ok(Built { new: head("HEAD")?, tree: head("HEAD^{tree}")?, moved }))
    }

    /// Picks a branch commit that is known to have the change of `sha`,
    /// which conflicts itself: its author can have resolved the conflict
    /// there. The check of the tree still decides about the move. The outer
    /// None: no such commit goes on without a conflict.
    fn stored_pick(&self, dir: &Path, sha: &str, pick: &dyn Fn(&str) -> Result<Pick, Fault>) -> Result<Option<Option<String>>, Fault> {
        let reset = || git(dir, &["reset", "--quiet", "--hard"]).ok_or_else(|| Fault::Failed("Git could not end the pick.".into()));
        reset()?;
        for picked in self.hub.read(|s| s.stack_picks_of(sha)).unwrap_or_default() {
            match pick(&picked) {
                Ok(Pick::Made(new)) => return Ok(Some(Some(new))),
                Ok(Pick::Empty) => return Ok(Some(None)),
                Ok(Pick::Conflict(_)) => _ = reset()?,
                // the commit can be gone from this repository
                Err(Fault::Failed(_)) => {}
                Err(fault) => return Err(fault),
            }
        }
        Ok(None)
    }

    /// Why main's files would differ, for the user.
    fn differs(&self, old: &str, origin: &str, tree: &str, merged: &[MergedPr]) -> String {
        let files = self.read(&["diff-tree", "-r", "-z", "--no-renames", "--name-only", old, tree]).unwrap_or_default();
        let files: Vec<&str> = files.split('\0').filter(|f| !f.is_empty()).collect();
        let mut out = format!("On {} the files of main would differ in {}.", short(origin), named(&files));
        // the commits on the remote that no pull request here brought
        let range = format!("{old}...{origin}");
        let not: Vec<String> = merged.iter().filter(|pr| self.sha(&format!("{}^{{commit}}", pr.head)).is_some()).map(|pr| format!("^{}", pr.head)).collect();
        let args = ["log", "--no-show-signature", "--right-only", "--cherry-pick", "--no-merges", "--format=%H %s", &range];
        let args: Vec<&str> = args.into_iter().chain(not.iter().map(String::as_str)).collect();
        let foreign = self.read(&args).and_then(|log| titled(&log)).unwrap_or_default();
        let foreign: Vec<String> =
            foreign.iter().filter(|(sha, _)| !merged.iter().any(|pr| pr.commit == *sha)).map(|(sha, title)| format!("{} {title}", short(sha))).collect();
        if !foreign.is_empty() {
            let _ = write!(out, " origin/main has commits that no pull request of the stack brought: {}.", named(&foreign));
        }
        let changed: Vec<&MergedPr> = merged.iter().filter(|pr| pr.head != pr.known).collect();
        for pr in &changed {
            let _ = write!(out, " PR #{} merged at head {}, and collab knew {}.", pr.number, short(&pr.head), short(&pr.known));
        }
        if foreign.is_empty() && changed.is_empty() {
            let who = if merged.is_empty() { "origin/main".to_owned() } else { numbers(&merged.iter().map(|pr| pr.number).collect::<Vec<_>>()) };
            let _ = write!(out, " {who} has changes that the commits of the stack do not have.");
        }
        let _ = write!(out, " See `git diff {} {}`.", short(old), short(tree));
        out
    }

    /// Moves the stack to origin/main, if it can now. The caller holds the
    /// turn of `collab stack`. `merged`: the pull requests of the known
    /// branches that merged.
    pub(super) fn move_stack(&self, mut merged: Vec<MergedPr>, by: By) -> Result<Ended, String> {
        let hub = self.hub;
        // a merge that has no record yet would lose its task
        stored(record_merges(hub, self.root, self.stop))?;
        let result = self.try_move(&mut merged, by);
        if (self.stop)() && !matches!(result, Ok(Ended::Moved(_))) {
            return Ok(Ended::Stopped);
        }
        result
    }

    fn try_move(&self, merged: &mut Vec<MergedPr>, by: By) -> Result<Ended, String> {
        const FAILED: &str = "Git could not compare main with origin/main.";
        let hub = self.hub;
        let old = self.sha(MAIN).ok_or("There is no local branch main.")?;
        let origin = self.sha(ORIGIN).ok_or("There is no origin/main.")?;
        // only what origin/main holds: GitHub can say it before a fetch does
        merged.retain(|pr| self.read(&["merge-base", "--is-ancestor", &pr.commit, &origin]).is_some());
        let before = stored(hub.read(|s| s.stack_wait()))?;
        let key = merged.iter().map(|pr| pr.number.to_string()).collect::<Vec<_>>().join(",");
        if by == By::Poll
            && match &before {
                None => merged.is_empty(),
                Some(wait) => !wait.kind.passes() && wait.prs == key,
            }
        {
            return Ok(before.map_or(Ended::Current, Ended::Waits));
        }
        let log = self.read(&["rev-list", "--reverse", "--topo-order", "--parents", &format!("{origin}..{old}")]).ok_or(FAILED)?;
        let stack: Vec<(String, bool)> = log.lines().filter_map(|l| l.split_once(' ')).map(|(sha, parents)| (sha.to_owned(), parents.contains(' '))).collect();
        let behind = self.read(&["rev-list", "--count", &format!("{old}..{origin}")]).ok_or(FAILED)?;
        let mut dropped = HashMap::new();
        for pr in merged.iter() {
            let set = stored(hub.read(|s| s.stack_set(&pr.branch)))?;
            dropped.extend(set.into_iter().map(|c| (c.sha, pr.number)));
        }
        if behind.trim() == "0" && !stack.iter().any(|(sha, _)| dropped.contains_key(sha)) {
            if !merged.is_empty() || before.is_some() {
                let ended: Vec<&str> = merged.iter().map(|pr| pr.branch.as_str()).collect();
                stored(hub.write(|s| s.end_stack_branches(&ended)))?;
            }
            return Ok(Ended::Current);
        }
        // what the user accepted stays so while the move waits for the
        // main checkout
        let accepted = before.filter(|wait| wait.kind.passes() || wait.kind == WaitKind::Differs && by == By::User).and_then(|wait| wait.shown);
        let wait = |kind: WaitKind, why: String| {
            let shown = accepted.clone().filter(|_| kind.passes());
            self.waits(StackWait { kind, prs: key.clone(), why, shown }, merged)
        };
        if let Some((kind, why)) = self.holds()? {
            return wait(kind, why);
        }
        let built = match self.build(&origin, &stack, &dropped) {
            Ok(Ok(built)) => built,
            Ok(Err((kind, why))) => return wait(kind, why),
            Err(Fault::Stopped) => return Ok(Ended::Stopped),
            Err(Fault::Late) => {
                let why = format!("Git did not end in {} s. If git signs commits, its signing program can wait for a password.", self.limit.as_secs());
                return wait(WaitKind::Failed, why);
            }
            Err(Fault::Failed(said)) => return wait(WaitKind::Failed, format!("Git failed: {}.", said.trim().trim_end_matches('.').replace('\n', "; "))),
        };
        if self.sha(&format!("{old}^{{tree}}")).ok_or(FAILED)? != built.tree {
            let shown = Shown { origin: origin.clone(), old: old.clone(), tree: built.tree.clone() };
            if accepted.as_ref() != Some(&shown) {
                let why = self.differs(&old, &origin, &built.tree, merged);
                return self.waits(StackWait { kind: WaitKind::Differs, prs: key, why, shown: Some(shown) }, merged);
            }
        }

        // no merge runs from here on. The build, and what the user accepted,
        // are for these two tips only: a commit or a fetch can have changed
        // one meanwhile
        let Some(_main) = hub.lock_main(self.stop) else { return Ok(Ended::Stopped) };
        if !self.read(&["rev-parse", MAIN, ORIGIN]).ok_or(FAILED)?.lines().eq([&old, &origin]) {
            return Ok(Ended::Again);
        }
        if let Some((kind, why)) = self.holds()? {
            return wait(kind, why);
        }
        let in_the_way = self.in_the_way(&old, &built.new)?;
        if !in_the_way.is_empty() {
            let why = format!("The new main adds files where the main checkout has untracked ones: {}. Move them away.", named(&in_the_way));
            return wait(WaitKind::Checkout, why);
        }
        self.carry_out(StackMove { id: self.next_number()?, old, new: built.new, origin }, &built.moved, &wait)
    }

    /// The number of the next move: after each ref and each record.
    fn next_number(&self) -> Result<i64, String> {
        let kept = self.read(&["for-each-ref", "--format=%(refname:lstrip=3)", BEFORE]).ok_or("Git could not list the earlier tips of main.")?;
        let last = stored(self.hub.read(|s| s.last_stack_move()))?;
        Ok(kept.lines().filter_map(|n| n.parse().ok()).fold(last, i64::max) + 1)
    }

    /// Moves main. From its record on, no stop ends it: only a crash cuts
    /// it, and then `finish_moves` ends it.
    fn carry_out(&self, step: StackMove, moved: &[Moved], wait: &dyn Fn(WaitKind, String) -> Result<Ended, String>) -> Result<Ended, String> {
        let (hub, root) = (self.hub, self.root);
        stored(hub.write(|s| s.write_stack_move(&step, moved)))?;
        #[cfg(test)]
        cut(Cut::Written)?;
        // no old value: there must be no such ref
        let kept = format!("{BEFORE}{}", step.id);
        if git(root, &["update-ref", &kept, &step.old, ""]).is_none() {
            stored(hub.write(|s| s.drop_stack_move(step.id)))?;
            return wait(WaitKind::Failed, format!("Git could not keep the old main as {kept}."));
        }
        #[cfg(test)]
        cut(Cut::Kept)?;
        let end = move_branch(root, MAIN, &step.old, &step.new);
        #[cfg(test)]
        cut(Cut::Moved)?;
        match end {
            BranchMove::Done => {
                stored(hub.write(|s| s.apply_stack_move(step.id)))?;
                Ok(Ended::Moved(step))
            }
            // the worker's next round ends it
            BranchMove::Half => Err("The index of the main checkout could not follow the move of main. Collab tries again.".into()),
            BranchMove::Not => {
                self.forget(&step)?;
                if self.sha(MAIN).as_ref() != Some(&step.old) {
                    return Ok(Ended::Again);
                }
                wait(WaitKind::Checkout, "Another git uses the main checkout, or its files could not follow.".into())
            }
        }
    }

    /// Removes the record of a move that did not happen.
    fn forget(&self, step: &StackMove) -> Result<(), String> {
        let _ = git(self.root, &["update-ref", "-d", &format!("{BEFORE}{}", step.id), &step.old]);
        stored(self.hub.write(|s| s.drop_stack_move(step.id)))
    }

    /// `move_stack` until main and origin/main stand still, then once more, so
    /// that the records of the merged branches end.
    fn settle(&self, merged: &[MergedPr], by: By) -> Result<Ended, String> {
        let mut ended = Ended::Again;
        for _ in 0..AGAIN {
            ended = self.move_stack(merged.to_vec(), by)?;
            if ended != Ended::Again {
                break;
            }
        }
        if let Ended::Moved(_) = &ended {
            self.move_stack(merged.to_vec(), by)?;
        }
        Ok(ended)
    }

    /// `collab stack sync`: moves the stack now, or says why not. `read`
    /// gives the pull requests of the branches.
    pub(super) fn sync(&self, read: impl FnOnce(&[StackBranch]) -> prs::Found) -> Result<String, String> {
        let by = if self.member { By::Member } else { By::User };
        pr_flow::fetch_main(self.root, self.stop)?;
        let branches = stored(self.hub.read(|s| s.stack_branches()))?;
        if !branches.is_empty() {
            stored(prs::take(self.hub, &branches, read, self.stop))??;
        }
        let merged = self.hub.stack_prs(|prs| prs.merged(&branches)).unwrap_or_default();
        let ended = self.settle(&merged, by);
        // the worker tells the group, and writes the board
        self.hub.pr_poll.wake(false);
        let mut out = String::new();
        match ended? {
            Ended::Current => out.push_str("There is nothing to move: main has every commit of origin/main.\n"),
            Ended::Moved(step) => {
                let _ = writeln!(
                    out,
                    "main moved from {} to {}, on origin/main ({}). The old main is {BEFORE}{}. Collab's notice gives each member the command for their branch.",
                    short(&step.old),
                    short(&step.new),
                    short(&step.origin),
                    step.id
                );
            }
            Ended::Waits(wait) => {
                write_wait(&wait, &mut out);
                if wait.kind == WaitKind::Differs {
                    out.push_str(if by == By::User { "To accept it, run `collab stack sync` again.\n" } else { "Only the user can accept it.\n" });
                }
            }
            Ended::Again => return Err("Main or origin/main changed each time that collab built the new stack. Try again.".into()),
            Ended::Stopped => return Err("It was stopped. Main did not move.".into()),
        }
        Ok(out)
    }
}

/// Whether main made the move `step`, also when it has commits on top since.
/// None: git gave no answer.
fn has_moved(root: &Path, step: &StackMove) -> Option<bool> {
    let has = |of: &str, commit: &str| git(root, &["merge-base", commit, of]).map(|base| base == commit);
    if !has(MAIN, &step.new)? {
        return Some(false);
    }
    // the old main has the new tip too when the user merged origin/main, and
    // origin/main has the whole stack: main moved only if it left the old tip
    Some(!has(&step.old, &step.new)? || !has(MAIN, &step.old)?)
}

/// Ends each move that a stop cut: main is at its new tip and the records
/// follow, or main did not move and the record goes. Run at start, before a
/// member works, and by the worker.
pub(crate) fn finish_moves(hub: &Hub, root: &Path) -> stoolap::Result<()> {
    for step in hub.read(|s| s.unfinished_stack_moves())? {
        match finish_move(root, root, MAIN, &step.old, &step.new) {
            None => {
                crate::log!("collab: the index of the main checkout could not follow the move of main; collab tries again");
                continue;
            }
            Some(false) => crate::log!("collab: main changed after a cut move from {} to {}; its files stay as they are", step.old, step.new),
            Some(true) => {}
        }
        // no answer: the next call asks again
        match has_moved(root, &step) {
            Some(true) => hub.write(|s| s.apply_stack_move(step.id))?,
            Some(false) => {
                let _ = git(root, &["update-ref", "-d", &format!("{BEFORE}{}", step.id), &step.old]);
                hub.write(|s| s.drop_stack_move(step.id))?;
            }
            None => {}
        }
    }
    Ok(())
}

/// One round of the worker, after it read the pull requests. Whether a move
/// waits for something that can end at any time.
pub(in crate::runtime::server) fn round(hub: &Arc<Hub>, paths: &Paths, stop: &dyn Fn() -> bool) -> Result<bool, String> {
    let read = |s: &Session| Ok((s.unfinished_stack_moves()?, s.untold_stack_moves()?, s.stack_wait()?, s.stack_branches()?));
    let Some(found) = hub.read_until(stop, read) else { return Ok(false) };
    let (unfinished, untold, before, branches) = stored(found)?;
    let caller = Caller { hub, root: &paths.root, data: &paths.data, name: "", member: false, limit: MOVE_TIME, stop };
    if !unfinished.is_empty() {
        let _turn = caller.turn()?;
        let Some(_main) = hub.lock_main(stop) else { return Ok(false) };
        stored(finish_moves(hub, &paths.root))?;
    }
    for step in untold {
        tell(hub, paths, &step, stop)?;
    }
    // before the first read, a move would not know what the merges brought
    let Some(merged) = hub.stack_prs(|prs| prs.merged(&branches)) else { return Ok(false) };
    if merged.is_empty() && before.is_none() {
        return Ok(false);
    }
    let ended = {
        let _turn = caller.turn()?;
        caller.settle(&merged, By::Poll)?
    };
    if let Ended::Moved(step) = &ended {
        tell(hub, paths, step, stop)?;
    }
    let after = stored(hub.read(|s| Ok((s.stack_wait()?, s.stack_branches()?.len()))))?;
    if ended == Ended::Again || after.0 != before || after.1 != branches.len() {
        stored(prs::show(hub, &paths.root, stop))?;
    }
    Ok(ended == Ended::Again || after.0.is_some_and(|wait| wait.kind.passes()))
}

/// What follows a move, before the group's notice of it: the kept copy of
/// main, the approved branches, which collab puts on the new main itself,
/// and the command for each other branch. A stop leaves it for the next
/// round.
fn tell(hub: &Arc<Hub>, paths: &Paths, step: &StackMove, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let root = &*paths.root;
    {
        let Some(_main) = hub.lock_main(stop) else { return Ok(()) };
        if let Some((mut cmd, dir, head)) = worktree::main_tree_git(paths) {
            match run_limited(&mut cmd, MERGE_TIME, stop) {
                Ok((End::Exit(status), _)) if status.success() => {}
                ended => crate::log!("collab: {} could not be put at {head}: {ended:?}", dir.display()),
            }
        }
    }
    let members = hub.members();
    let mut carried = String::new();
    for who in &members {
        let branch = worktree::branch(who);
        let Some(head) = git(root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]) else { continue };
        if hub.approved_at(who).as_ref() != Some(&head) || on_main(hub, root, &head, Asked::Itself, MOVE_TIME, stop) != Some(false) {
            continue;
        }
        // the task that was done at it, not the member's last one
        let (Some(id), _) = stored(hub.read(|s| s.done_with(who, &head)))? else { continue };
        if hub.done_at(id).as_ref() != Some(&head) {
            continue;
        }
        if let Some(carry) = stored(carry_approved(hub, root, &paths.data, who, id, stop))? {
            let then = if carry.checks { "It merges once its check passes" } else { "It merges now" };
            let _ = write!(carried, "\nCollab rebased the approved {branch} to {}, with its own lines as approved. {then}.", short(&carry.commit));
        }
    }
    let mut commands = String::new();
    for who in &members {
        // a member's work is what its worktree has checked out, and its own
        // branch can be an old one
        let at = git(&paths.data.join("worktrees").join(who), &["symbolic-ref", "--quiet", "--short", "HEAD"]);
        let branch = at.unwrap_or_else(|| worktree::branch(who).to_string());
        if let Some(command) = rebase_command(root, "main", &branch) {
            let _ = write!(commands, "\n@{who}: `{command}`");
        }
    }
    if stop() {
        return Ok(());
    }
    let moved = stored(hub.read(|s| s.stack_moved(step.id)))?;
    let mut prs: Vec<i64> = moved.iter().filter_map(|m| m.pr).collect::<HashSet<_>>().into_iter().collect();
    prs.sort_unstable();
    let gone = moved.iter().filter(|m| m.new.is_none()).count();
    let same = git(root, &["diff-tree", "--quiet", &step.old, &step.new]).is_some();
    let mut text = format!("The stack moved to the new origin/main ({}). main is at {}", short(&step.origin), short(&step.new));
    text.push_str(if same { ", with the same files." } else { ", with the changes that the user accepted." });
    let _ = write!(
        text,
        " {}origin/main has {} of the old stack, and {} stay in the stack.",
        if prs.is_empty() { String::new() } else { format!("{} merged: ", numbers(&prs)) },
        counted(gone),
        counted(moved.len() - gone)
    );
    let _ = write!(text, " The old main is {BEFORE}{}.{carried}", step.id);
    if !commands.is_empty() {
        let _ =
            write!(text, "\nEach branch below began on the old main. Do not use a plain `git rebase main` for it. Run its command in its worktree:{commands}");
    }
    stored(hub.tell_stack_move(step.id, &text))
}

#[cfg(all(test, unix))]
mod tests;
