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
//! is the commits there that origin/main does not have. Nothing here
//! fetches, pushes or changes a branch.

use super::*;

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
    behind: u64,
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
    if hub.main_flow != MainFlow::Stack {
        return Ok(());
    }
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

/// `collab stack`: the stack by task, each at its first commit's place, and
/// the commits that no merge of a task brought.
pub(super) fn list(hub: &Hub, root: &Path, out: &mut String) -> Result<(), String> {
    if hub.main_flow != MainFlow::Stack {
        return Err("This project does not use the stack flow. The user can set it with `collab main-flow stack`.".into());
    }
    let end = Instant::now() + STACK_TIME;
    let stop = || hub.is_stopping();
    let git = |args: &[&str]| hub::git_text_within(root, args, STACK_BYTES, end.saturating_duration_since(Instant::now()), &stop);
    let stack =
        Stack::read(&git).map_err(|why| if Instant::now() >= end { format!("Git did not end in {} s.", STACK_TIME.as_secs()) } else { why.to_owned() })?;
    let mut tasks = hub.read(|s| s.stack_tasks(&stack.shas())).map_err(|e| e.to_string())?;
    let commits = |n: u64| format!("{n} commit{}", if n == 1 { "" } else { "s" });
    let _ = match stack.commits.len() as u64 {
        0 => writeln!(out, "Stack: empty. origin/main ({}) has every commit on main.", stack.origin),
        n => writeln!(out, "Stack: {} on main that origin/main ({}) does not have", commits(n), stack.origin),
    };
    if stack.behind > 0 {
        let _ = writeln!(out, "origin/main has {} that main does not have", commits(stack.behind));
    }
    // a line for each task and for each commit of none, in the stack's order
    let mut counts: std::collections::HashMap<i64, u64> = Default::default();
    for (id, _) in tasks.values() {
        *counts.entry(*id).or_default() += 1;
    }
    for (sha, title) in &stack.commits {
        let _ = match tasks.remove(sha) {
            Some((id, title)) => match counts.remove(&id) {
                Some(n) => writeln!(out, "task {id}: {}, no PR branch · {title}", commits(n)),
                None => Ok(()),
            },
            None => writeln!(out, "no task: {} {title}", &sha[..7]),
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests;
