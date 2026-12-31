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

//! The pull requests of the stack's branches, as GitHub has them. The
//! `pr-poll` worker reads them, found by the branch name, and the board and
//! `collab stack` show them. They are kept in memory: a start reads them
//! again. Only a branch's release is stored.

use super::pr_flow::{self, PrCommit, Schedule};
use super::*;
use crate::store::{StackBranch, StackTask, StackWait};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::process::Command;

/// A pull request, by GitHub's names (`PullRequest` in its GraphQL schema).
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StackPr {
    number: i64,
    state: String,
    is_draft: bool,
    is_cross_repository: bool,
    /// When it closed or merged. UTC, as "2026-12-31T10:00:00Z".
    closed_at: Option<String>,
    head_ref_oid: String,
    merge_commit: Option<PrCommit>,
    status_check_rollup: Option<Rollup>,
}

#[derive(Clone, Deserialize)]
struct Rollup {
    state: String,
}

const FIELDS: &str = "number state isDraft isCrossRepository closedAt headRefOid mergeCommit{oid} statusCheckRollup{state}";

/// The newest pull requests of one branch name.
#[derive(Deserialize)]
struct Nodes {
    nodes: Vec<StackPr>,
}

/// The newest pull requests of each branch, or why they could not be read.
pub(super) type Found = Result<BTreeMap<String, Vec<StackPr>>, String>;

/// A pull request of the stack that merged.
#[derive(Clone)]
pub(super) struct MergedPr {
    pub branch: String,
    pub number: i64,
    /// The head of the branch that collab knows.
    pub known: String,
    /// The head that merged.
    pub head: String,
    /// The commit that the merge made on main.
    pub commit: String,
}

/// What collab knows of the pull requests.
#[derive(Default)]
pub(crate) struct StackPrs {
    /// By branch. None: not read since the start.
    prs: Option<BTreeMap<String, StackPr>>,
    /// Why they are not current.
    error: Option<String>,
    /// The board's lines: why the stack waits for its move, and one for each
    /// open pull request.
    pub(crate) board: String,
}

/// What tells which commits a branch does not have yet.
pub(super) struct Lack<'a> {
    pub stack: &'a [(String, String)],
    pub tasks: &'a HashMap<String, StackTask>,
    pub sets: &'a [Carried],
}

impl Lack<'_> {
    /// How many stack commits of `branch`'s tasks it does not carry: the
    /// fix of a review, for one. A task of the branch has a commit in its set.
    fn on(&self, branch: &str) -> usize {
        let set: HashSet<&str> = self.sets.iter().filter(|c| c.branch == branch).map(|c| c.sha.as_str()).collect();
        let task = |sha: &str| self.tasks.get(sha).map(|(id, _)| *id);
        let its: HashSet<i64> = set.iter().filter_map(|sha| task(sha)).collect();
        self.stack.iter().filter(|(sha, _)| !set.contains(sha.as_str()) && task(sha).is_some_and(|id| its.contains(&id))).count()
    }
}

impl StackPr {
    /// The line that shows it: "PR #12 (open, CI passed) fix at a1b2c3d".
    fn line(&self, branch: &StackBranch, lack: &Lack<'_>) -> String {
        let short = |sha: &str| sha.get(..7).unwrap_or(sha).to_owned();
        let state = match self.state.as_str() {
            "OPEN" => {
                let ci = match self.status_check_rollup.as_ref().map(|r| r.state.as_str()) {
                    Some("SUCCESS") => "CI passed",
                    Some("FAILURE" | "ERROR") => "CI failed",
                    Some(_) => "CI running",
                    None => "no CI",
                };
                format!("{}, {ci}", if self.is_draft { "draft" } else { "open" })
            }
            "MERGED" => self.merge_commit.as_ref().map_or_else(|| "merged".to_owned(), |c| format!("merged as {}", short(&c.oid))),
            _ => "closed without a merge".to_owned(),
        };
        let mut line = format!("PR #{} ({state}) {} at {}", self.number, branch.branch, short(&self.head_ref_oid));
        match lack.on(&branch.branch) {
            0 => {}
            n => _ = write!(line, " · {} of its tasks not on it", counted(n)),
        }
        // not pushed since a build, or another program moved it
        if self.head_ref_oid != branch.head {
            let _ = write!(line, " · collab knows head {}", short(&branch.head));
        }
        if branch.released {
            line.push_str(" · its commits do not count as on this branch");
        }
        line
    }
}

impl StackPrs {
    fn of(&self, branch: &str) -> Option<&StackPr> {
        self.prs.as_ref()?.get(branch)
    }

    /// Those of `branches` that merged, in the order of their numbers. None:
    /// the pull requests are not read since the start.
    pub(super) fn merged(&self, branches: &[StackBranch]) -> Option<Vec<MergedPr>> {
        if self.prs.is_none() && !branches.is_empty() {
            return None;
        }
        let one = |branch: &StackBranch| {
            let pr = self.of(&branch.branch).filter(|pr| pr.state == "MERGED")?;
            let (known, head, commit) = (branch.head.clone(), pr.head_ref_oid.clone(), pr.merge_commit.as_ref()?.oid.clone());
            Some(MergedPr { branch: branch.branch.clone(), number: pr.number, known, head, commit })
        };
        let mut merged: Vec<MergedPr> = branches.iter().filter_map(one).collect();
        merged.sort_by_key(|pr| pr.number);
        Some(merged)
    }

    fn write_error(&self, out: &mut String) {
        if let Some(why) = &self.error {
            let _ = writeln!(out, "The PR lines are not current: {why}");
        }
    }

    fn write_board(&mut self, branches: &[StackBranch], lack: &Lack<'_>, wait: Option<&StackWait>) {
        let mut board = String::new();
        if let Some(wait) = wait {
            moves::write_wait(wait, &mut board);
        }
        for branch in branches {
            if let Some(pr) = self.of(&branch.branch).filter(|pr| pr.state == "OPEN") {
                let _ = writeln!(board, "{}", pr.line(branch, lack));
            }
        }
        if !branches.is_empty() {
            self.write_error(&mut board);
        }
        self.board = board;
    }

    /// Each of `branches`, with its pull request in any state.
    pub(super) fn list(&self, branches: &[StackBranch], lack: &Lack<'_>, out: &mut String) {
        for branch in branches {
            let _ = match self.of(&branch.branch) {
                Some(pr) => writeln!(out, "{}", pr.line(branch, lack)),
                None if self.prs.is_none() => writeln!(out, "PR branch {}: its pull request is not read yet", branch.branch),
                None => writeln!(out, "PR branch {}: no pull request", branch.branch),
            };
        }
        if !branches.is_empty() {
            self.write_error(out);
        }
    }
}

/// The pull request of `branch` among `found`, newest first: the open one,
/// or else the newest that ended while collab knew the branch. An older one
/// was of another branch with this name, except that a merge of the known
/// head is a merge of this branch: it can be adopted after it merged.
fn current(branch: &StackBranch, found: Vec<StackPr>) -> Option<StackPr> {
    let mut own: Vec<StackPr> = found.into_iter().filter(|pr| !pr.is_cross_repository).collect();
    let ended = |pr: &StackPr| pr.closed_at.as_deref().is_some_and(|at| at > branch.since.as_str()) || pr.state == "MERGED" && pr.head_ref_oid == branch.head;
    let at = own.iter().position(|pr| pr.state == "OPEN").or_else(|| own.iter().position(ended))?;
    Some(own.swap_remove(at))
}

/// Reads the newest pull requests into main of each of `branches`, all in
/// one call of gh.
pub(in crate::runtime::server) fn read(root: &Path, branches: &[StackBranch], stop: &dyn Fn() -> bool) -> Result<BTreeMap<String, Vec<StackPr>>, String> {
    let (owner, repo) = pr_flow::github_origin(root, stop)?;
    request(Command::new("gh").current_dir(root), &owner, &repo, branches, stop)
}

fn request(cmd: &mut Command, owner: &str, repo: &str, branches: &[StackBranch], stop: &dyn Fn() -> bool) -> Result<BTreeMap<String, Vec<StackPr>>, String> {
    let mut query = String::from("query($owner:String!,$repo:String!");
    for b in branches {
        let _ = write!(query, ",$b{}:String!", b.id);
    }
    query.push_str("){repository(owner:$owner,name:$repo){");
    for b in branches {
        let _ = write!(
            query,
            "b{0}:pullRequests(baseRefName:\"main\",headRefName:$b{0},first:10,orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{{{FIELDS}}}}}",
            b.id
        );
    }
    query.push_str("}}");
    let names: Vec<_> = branches.iter().map(|b| (format!("b{}", b.id), b.branch.as_str())).collect();
    let mut got: BTreeMap<String, Nodes> = pr_flow::graphql(cmd, &query, owner, repo, &names, stop)?;
    Ok(names.into_iter().filter_map(|(id, branch)| Some((branch.to_owned(), got.remove(&id)?.nodes))).collect())
}

/// One round of the worker. After each fetch of origin/main it reads the
/// pull requests, or hourly if every branch is released. Each round counts
/// again, because a merge, a build or an adoption wakes the worker.
#[allow(clippy::too_many_arguments)]
pub(in crate::runtime::server) fn update(
    hub: &Hub,
    root: &Path,
    now: Instant,
    refresh: bool,
    schedule: &mut Schedule,
    tip: &mut Option<String>,
    stop: &dyn Fn() -> bool,
    read: impl FnOnce(&[StackBranch]) -> Found,
) -> stoolap::Result<()> {
    let Some((branches, wait)) = hub.read_until(stop, |s| Ok::<_, stoolap::Error>((s.stack_branches()?, s.stack_wait()?))).transpose()? else { return Ok(()) };
    let ids: BTreeSet<i64> = branches.iter().map(|b| b.id).collect();
    if ids.is_empty() {
        schedule.numbers.clear();
        hub.change_stack_prs(stop, |prs| {
            *prs = StackPrs::default();
            prs.write_board(&[], &Lack { stack: &[], tasks: &HashMap::new(), sets: &[] }, wait.as_ref());
        });
        return Ok(());
    }
    let mut fetched = false;
    if schedule.fetch(now, refresh, true) && !stop() {
        schedule.fetch_at = Some(now);
        let got = pr_flow::fetch_main(root, stop);
        if stop() {
            return Ok(());
        }
        fetched = got.is_ok();
        let error = got.map(|head| *tip = Some(head)).err();
        hub.change_stack_prs(stop, |prs| prs.error = error);
    }
    // a merged branch counts: the stack still has its commits
    let live = branches.iter().any(|b| !b.released);
    if !stop() && (schedule.status(now, &ids, tip.as_deref()) || live && fetched) {
        schedule.status_at = Some(now);
        schedule.numbers = ids;
        schedule.tip.clone_from(tip);
        // the board has the reason of a read that failed
        let _ = take(hub, &branches, read, stop)?;
    }
    show(hub, root, stop)
}

/// Reads the pull requests of `branches` with `read`, and keeps them and
/// what their states change. The inner error is why they were not read. A
/// stop keeps nothing.
pub(super) fn take(
    hub: &Hub,
    branches: &[StackBranch],
    read: impl FnOnce(&[StackBranch]) -> Found,
    stop: &dyn Fn() -> bool,
) -> stoolap::Result<Result<(), String>> {
    let found = read(branches);
    if stop() {
        return Ok(Ok(()));
    }
    let mut found = match found {
        Ok(found) => found,
        Err(why) => {
            hub.change_stack_prs(stop, |prs| prs.error = Some(why.clone()));
            return Ok(Err(why));
        }
    };
    let mut prs = BTreeMap::new();
    for branch in branches {
        let Some(pr) = found.remove(&branch.branch).and_then(|found| current(branch, found)) else { continue };
        observe(hub, branch, &pr, stop)?;
        prs.insert(branch.branch.clone(), pr);
    }
    hub.change_stack_prs(stop, |known| known.prs = Some(prs));
    Ok(Ok(()))
}

/// Stores what the state of `pr` changes for `branch`: a close without a
/// merge releases its set, and an open or merged one takes it back. It can
/// open again and merge between two reads.
fn observe(hub: &Hub, branch: &StackBranch, pr: &StackPr, stop: &dyn Fn() -> bool) -> stoolap::Result<()> {
    match pr.state.as_str() {
        "OPEN" | "MERGED" if branch.released => hub.write_until(stop, |s| s.restore_stack_branch(branch)).transpose().map(drop),
        "CLOSED" if !branch.released => {
            let name = &branch.branch;
            let Some(set) = hub.read_until(stop, |s| s.stack_set(name)).transpose()? else { return Ok(()) };
            let body = format!(
                "PR #{} closed without a merge. Its branch {name} does not carry its {} of the stack now. `collab stack` shows what no branch carries. To use \
                 {name} again, run `collab stack adopt {name}`.",
                pr.number,
                counted(set.len())
            );
            hub.release_stack_branch(branch, &body, stop)
        }
        _ => Ok(()),
    }
}

/// Writes the board's lines again from what is stored and what git has.
pub(super) fn show(hub: &Hub, root: &Path, stop: &dyn Fn() -> bool) -> stoolap::Result<()> {
    let end = Instant::now() + STACK_TIME;
    let git = |args: &[&str]| hub::git_text_within(root, args, STACK_BYTES, end.saturating_duration_since(Instant::now()), stop);
    let stack = Stack::read(&git);
    let commits = stack.as_ref().map_or(&[][..], |stack| &stack.commits);
    let shas: Vec<&str> = commits.iter().map(|(sha, _)| sha.as_str()).collect();
    let read = |s: &Session| Ok::<_, stoolap::Error>((s.stack_branches()?, s.stack_tasks(&shas)?, s.stack_sets()?, s.stack_wait()?));
    let Some((branches, tasks, sets, wait)) = hub.read_until(stop, read).transpose()? else { return Ok(()) };
    hub.change_stack_prs(stop, |prs| {
        if let Err(why) = &stack {
            prs.error = Some((*why).to_owned());
        }
        prs.write_board(&branches, &Lack { stack: commits, tasks: &tasks, sets: &sets }, wait.as_ref());
    });
    Ok(())
}

#[cfg(all(test, unix))]
mod tests;
