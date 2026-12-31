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

//! The stack flow: approved work collects on the local main, and the stack
//! is the commits there that origin/main does not have. `build` makes pull
//! request branches of them, and `prs` follows their pull requests. When one
//! merges, `moves` puts the rest of the stack on the new origin/main, and
//! `history` knows what main was before. Nothing here pushes.

use super::*;
use crate::store::Carried;

pub(crate) mod build;
mod history;
pub(crate) mod moves;
pub(crate) mod prs;

pub(crate) use history::{Asked, fork_point, left_at, old_tips, on_main, own_commits, range_base, rebase_how};

const MAIN: &str = "refs/heads/main";
const ORIGIN: &str = "refs/remotes/origin/main";
/// The most the git calls of one record or one list may take together.
const STACK_TIME: Duration = Duration::from_secs(10);
/// The most output of one of them.
const STACK_BYTES: u64 = 4 << 20;

/// The stack as git has it.
struct Stack {
    /// The commit of origin/main it is compared with, short.
    origin: String,
    /// How many commits of origin/main the local main does not have.
    behind: usize,
    /// Oldest first: the full id and the title.
    commits: Vec<(String, String)>,
}

impl Stack {
    fn read(git: &dyn Fn(&[&str]) -> Option<String>) -> Result<Stack, &'static str> {
        const FAILED: &str = "Git could not compare main with origin/main.";
        git(&["rev-parse", "--verify", "--quiet", MAIN]).ok_or("There is no local branch main.")?;
        let origin = git(&["rev-parse", "--short", "--verify", "--quiet", ORIGIN])
            .ok_or("There is no origin/main to compare main with. Run `git fetch origin main`, then try again.")?;
        let behind = git(&["rev-list", "--count", &format!("{MAIN}..{ORIGIN}")]).and_then(|n| n.trim().parse().ok()).ok_or(FAILED)?;
        // the user's `log.showSignature` would add lines of its own
        let log = git(&["log", "--no-show-signature", "--reverse", "--topo-order", "--format=%H %s", &format!("{ORIGIN}..{MAIN}")]);
        let commits = log.and_then(|log| titled(&log)).ok_or(FAILED)?;
        Ok(Stack { origin: origin.trim().to_owned(), behind, commits })
    }

    fn shas(&self) -> Vec<&str> {
        self.commits.iter().map(|(sha, _)| sha.as_str()).collect()
    }
}

/// Whether `text` is a full commit id, sha1 or sha256.
fn full_sha(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The commits of a log, a full id and a title on each line. None if a line
/// is anything else: a list without it would hide a commit.
fn titled(log: &str) -> Option<Vec<(String, String)>> {
    log.lines().map(|l| l.split_once(' ').filter(|(sha, _)| full_sha(sha)).map(|(sha, title)| (sha.to_owned(), title.to_owned()))).collect()
}

/// The base commit, short, that a merge notice names: "(BASE..HEAD)".
fn merge_base(body: &str) -> Option<&str> {
    let base = body.split_once("..")?.0.rsplit_once('(')?.1;
    (base.len() >= 4 && base.bytes().all(|b| b.is_ascii_hexdigit())).then_some(base)
}

/// In the stack flow, records the commits of each merge in the stack that
/// has no record yet: the merge just made, one that a stop cut before its
/// record, and those from before the project used this flow. A merge whose
/// base git does not know stays without one.
pub(super) fn record(hub: &Hub, root: &Path, stop: &dyn Fn() -> bool) -> stoolap::Result<()> {
    if hub.main_flow == MainFlow::Stack {
        record_merges(hub, root, stop)?;
        hub.pr_poll.wake(false);
    }
    Ok(())
}

fn record_merges(hub: &Hub, root: &Path, stop: &dyn Fn() -> bool) -> stoolap::Result<()> {
    let end = Instant::now() + STACK_TIME;
    let git = |args: &[&str]| hub::git_text_within(root, args, STACK_BYTES, end.saturating_duration_since(Instant::now()), stop);
    let Ok(stack) = Stack::read(&git) else { return Ok(()) };
    for merge in hub.read(|s| s.unrecorded_merges(&stack.shas()))? {
        let Some(base) = merge_base(&merge.body) else { continue };
        let Some(brought) = git(&["rev-list", &format!("{base}..{}", merge.sha), &format!("^{ORIGIN}")]) else { continue };
        let brought: Vec<&str> = brought.lines().collect();
        if brought.iter().all(|sha| full_sha(sha)) {
            hub.write(|s| s.record_merge(&merge, &brought))?;
        }
    }
    Ok(())
}

/// Refuses in a project that does not use the stack flow.
fn in_use(hub: &Hub) -> Result<(), String> {
    match hub.main_flow {
        MainFlow::Stack => Ok(()),
        _ => Err("This project does not use the stack flow. The user can set it with `collab main-flow stack`.".into()),
    }
}

fn counted(commits: usize) -> String {
    format!("{commits} commit{}", if commits == 1 { "" } else { "s" })
}

/// The branches in `sets` that carry one of `shas`: "in A, 2 in B", with a
/// number where a branch does not carry them all. Empty for none.
fn carriers(shas: &[&str], sets: &[Carried]) -> String {
    let mut on: Vec<(&str, usize)> = Vec::new();
    for carried in sets.iter().filter(|c| shas.contains(&c.sha.as_str())) {
        match on.iter_mut().find(|(branch, _)| *branch == carried.branch) {
            Some((_, n)) => *n += 1,
            None => on.push((&carried.branch, 1)),
        }
    }
    let on: Vec<String> = on.into_iter().map(|(branch, n)| if n == shas.len() { format!("in {branch}") } else { format!("{n} in {branch}") }).collect();
    on.join(", ")
}

/// `collab stack`: the stack by task, each at its first commit's place, and
/// the commits that no merge of a task brought, with the pull request
/// branches that carry them; then the builds that have not ended. Before
/// them, each branch with its pull request.
pub(super) fn list(hub: &Hub, root: &Path, out: &mut String) -> Result<(), String> {
    in_use(hub)?;
    let end = Instant::now() + STACK_TIME;
    let stop = || hub.is_stopping();
    let git = |args: &[&str]| hub::git_text_within(root, args, STACK_BYTES, end.saturating_duration_since(Instant::now()), &stop);
    let stack =
        Stack::read(&git).map_err(|why| if Instant::now() >= end { format!("Git did not end in {} s.", STACK_TIME.as_secs()) } else { why.to_owned() })?;
    let read = |s: &Session| Ok((s.stack_tasks(&stack.shas())?, s.stack_sets()?, s.stack_builds()?, s.stack_branches()?, s.stack_wait()?));
    let (tasks, sets, builds, branches, wait) = hub.read(read).map_err(|e: stoolap::Error| e.to_string())?;
    let _ = match stack.commits.len() {
        0 => writeln!(out, "Stack: empty. origin/main ({}) has every commit on main.", stack.origin),
        n => writeln!(out, "Stack: {} on main that origin/main ({}) does not have", counted(n), stack.origin),
    };
    if stack.behind > 0 {
        let _ = writeln!(out, "origin/main has {} that main does not have", counted(stack.behind));
    }
    if let Some(wait) = &wait {
        moves::write_wait(wait, out);
    }
    hub.stack_prs(|prs| prs.list(&branches, &prs::Lack { stack: &stack.commits, tasks: &tasks, sets: &sets }, out));
    // a line for each task and for each commit of none, in the stack's order
    let mut commits: std::collections::HashMap<i64, Vec<&str>> = Default::default();
    for (sha, _) in &stack.commits {
        if let Some((id, _)) = tasks.get(sha) {
            commits.entry(*id).or_default().push(sha);
        }
    }
    for (sha, title) in &stack.commits {
        if let Some((id, title)) = tasks.get(sha) {
            if let Some(shas) = commits.remove(id) {
                let on = Some(carriers(&shas, &sets)).filter(|on| !on.is_empty());
                let _ = writeln!(out, "task {id}: {}, {} · {title}", counted(shas.len()), on.as_deref().unwrap_or("no PR branch"));
            }
        } else {
            let on = Some(carriers(&[sha], &sets)).filter(|on| !on.is_empty()).map_or_else(String::new, |on| format!(" · {on}"));
            let _ = writeln!(out, "no task: {} {title}{on}", &sha[..7]);
        }
    }
    for build in builds {
        let state = if build.conflict { format!("has a conflict to resolve in {}", build.dir) } else { "did not end".to_owned() };
        let _ = writeln!(out, "PR branch {}: the build of @{} {state}", build.branch, build.member);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
