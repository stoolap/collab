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

//! A done's checks: the project's check and the task's "$ cmd" lines, run
//! one at a time in a worktree of their own.

use super::*;
pub(super) use crate::store::DeliveryCommands as Checks;
use crate::store::receipts::NO_PROJECT_CHECK;
use crate::store::{Receipt, ReceiptKind, ReceiptResult, ReceiptRows};
use std::process::Command;
use std::time::Instant;

mod given;
mod rebase;
mod resume;
mod run;

pub(super) use given::*;
#[cfg(all(test, unix))]
pub(super) use rebase::MOVING;
pub use rebase::finish_rebases;
pub(crate) use rebase::leave_old_main;
pub(super) use rebase::{BranchMove, finish_move, in_the_way, move_branch, overlap, own_lines, rebase_approved};
pub use resume::resume_checks;
pub(super) use run::*;

/// The project's check: the shell line in `check` in its data, if any.
fn check_command(data: &Path) -> Option<String> {
    let path = data.join("check");
    if !std::fs::metadata(&path).ok()?.is_file() {
        return None;
    }
    let line = std::fs::read_to_string(path).ok()?;
    let line = line.trim();
    line.lines().map(str::trim_start).any(|l| !l.is_empty() && !l.starts_with('#')).then(|| line.to_owned())
}

impl Checks {
    pub(super) fn new(data: &Path, project: bool, accept: String) -> Option<Self> {
        let project = if project { check_command(data) } else { None };
        let accept = accept.lines().filter(|l| l.starts_with("$ ")).collect::<Vec<_>>().join("\n");
        (project.is_some() || !accept.is_empty()).then_some(Self::Commands { project, accept })
    }

    pub(super) fn record(&self, carry: bool) -> Result<String, String> {
        let record = serde_json::to_string(&(self, carry)).map_err(|e| e.to_string())?;
        if record.len() > 64 * 1024 {
            return Err("Check commands exceed 64 KiB. Shorten them, then call done again.".into());
        }
        Ok(record)
    }

    /// The commands in the order that they run: the project's check, then
    /// the task's.
    fn commands(&self) -> impl Iterator<Item = &str> {
        let (project, accept) = match self {
            Self::Commands { project, accept } => (project.as_deref(), accept.as_str()),
            Self::Unreadable(_) => (None, ""),
        };
        project.into_iter().chain(accept.lines().filter_map(|l| l.strip_prefix("$ ")))
    }

    /// What ran and passed, as the check's notice says it: a check that ran
    /// no project check does not read as one.
    fn passed(&self, took: &str) -> String {
        let project = matches!(self, Self::Commands { project: Some(_), .. });
        let n = self.commands().count() - usize::from(project);
        let commands = format!("{n} command{}", if n == 1 { "" } else { "s" });
        match (project, n) {
            (true, 0) => format!("project check passed in {took}"),
            (true, _) => format!("project check and {commands} passed in {took}"),
            (false, _) => format!("{commands} passed in {took}; {NO_PROJECT_CHECK}"),
        }
    }
}

/// The receipt rows of what a delivery's check is to run, in that order,
/// after the project check's own when none runs. `none`: the delivery made
/// no commit.
pub(super) fn check_receipt(checks: Option<&Checks>, none: bool) -> Vec<Receipt> {
    let project = match checks {
        Some(Checks::Commands { project: Some(cmd), .. }) => Receipt::waiting(ReceiptKind::Check, cmd, None),
        Some(Checks::Unreadable(_)) => Receipt::waiting(ReceiptKind::Check, "the saved commands", None),
        _ => Receipt::no_check(if none { "the task made no commit" } else { "none is set" }),
    };
    let accept = checks.into_iter().flat_map(Checks::commands).skip(usize::from(project.place.is_some()));
    let accept = accept.map(|cmd| Receipt::waiting(ReceiptKind::Command, cmd, Some(format!("$ {cmd}"))));
    std::iter::once(project).chain(accept).collect()
}

/// The id of `commit`'s tree.
pub(super) fn tree_of(root: &Path, commit: &str) -> Option<String> {
    git(root, &["rev-parse", "--verify", "--quiet", &format!("{commit}^{{tree}}")])
}

pub(super) fn task_checks(hub: &Hub, data: &Path, id: i64, project: bool) -> Option<Checks> {
    match hub.write(|s| s.accept(id)) {
        Ok(accept) => Checks::new(data, project, accept),
        Err(e) => Some(Checks::Unreadable(format!("Could not read acceptance criteria for task {id}: {e}"))),
    }
}

pub(super) fn check_allows_review(s: &Session, data: &Path, id: i64, sha: Option<&str>, no_commit: bool) -> stoolap::Result<bool> {
    let accept = s.accept(id).map_err(|e| stoolap::Error::internal(format!("Could not read acceptance criteria for task {id}: {e}")))?;
    if let Some((_, check)) = s.delivery(id)? {
        return Ok(check.is_none_or(|c| c.passed && (no_commit || sha == Some(c.sha.as_str()))));
    }
    if Checks::new(data, !no_commit, accept).is_none() {
        return Ok(true);
    }
    if no_commit {
        return s.passed_since_done(id);
    }
    sha.map_or(Ok(false), |sha| s.passed(id, sha))
}

/// Records the check of a delivery that no `done` made, with its receipt,
/// before its worker starts. Returns the delivery's number.
pub(super) fn arm_check(hub: &Hub, root: &Path, id: i64, commit: &str, cmd: &Checks, record: &str, rebased: bool) -> stoolap::Result<i64> {
    let tree = tree_of(root, commit);
    let number = hub.write(|s| {
        let rows = check_receipt(Some(cmd), s.no_commit(id)?);
        s.arm_check(id, commit, record, rebased, &ReceiptRows { sha: Some(commit), tree: tree.as_deref(), rows: &rows })
    })?;
    hub.receipt_changed(id);
    Ok(number)
}

/// How many of a failed check's last lines go back with the task.
const CHECK_TAIL: usize = 15;
/// How much of an output's end has them.
pub(crate) const TAIL_BYTES: usize = 64 * 1024;

/// The last lines of an output that ends with `end`.
pub(crate) fn last_lines(end: &[u8]) -> String {
    let text = String::from_utf8_lossy(&end[end.len().saturating_sub(TAIL_BYTES)..]);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(CHECK_TAIL)..].join("\n")
}

/// Runs the `project`'s check, if it has one, on task `id`'s `commit` in a
/// worktree of its own, then the task's "$ cmd" accept lines, one check at
/// a time, and
/// says how it went: a pass wakes the
/// reviewer, a failure sends the task back to `owner` with the output's
/// last lines. With no reviewer, a member alone or `carry` (a rebase of an
/// approved change with none of its own lines changed), a pass approves
/// `commit` and wakes the owner instead.
/// A check a later done made stale says nothing.
#[cfg(all(test, unix))]
#[allow(clippy::too_many_arguments)]
pub(super) fn run_check(
    hub: Arc<Hub>,
    root: Arc<Path>,
    data: Arc<Path>,
    id: i64,
    commit: String,
    commands: Checks,
    owner: String,
    reviewer: Option<String>,
    carry: bool,
) {
    PendingCheck::new(hub, id, commit, owner, None).start(root, data, commands, reviewer, carry);
}

/// Reserves a place before the done notice. If delivery fails before the
/// worker starts, the reservation must not block the check queue.
pub(super) struct PendingCheck {
    hub: Arc<Hub>,
    check: Arc<hub::Check>,
    delivery: Option<i64>,
}

impl Drop for PendingCheck {
    fn drop(&mut self) {
        self.hub.finish_check(&self.check);
        // no row stays open for a check that no longer runs; one that
        // collab's own stop ended runs again at the next start
        if !self.hub.is_stopping() {
            self.close_receipt(ReceiptResult::Stopped, ReceiptResult::NotRun, "collab dropped this check");
        }
    }
}

impl PendingCheck {
    /// Ends the rows that the check left open: the one that ran as
    /// `started`, the ones after it as `rest`.
    fn close_receipt(&self, started: ReceiptResult, rest: ReceiptResult, reason: &str) {
        let Some(number) = self.delivery else { return };
        self.hub.write_receipt(self.check.id, |s| s.close_receipt(self.check.id, number, started, rest, reason));
    }

    pub(super) fn new(hub: Arc<Hub>, id: i64, commit: String, owner: String, delivery: Option<i64>) -> Self {
        let check = hub.queue_check(id, commit, owner);
        Self { hub, check, delivery }
    }

    pub(super) fn start(self, root: Arc<Path>, data: Arc<Path>, commands: Checks, reviewer: Option<String>, carry: bool) {
        self.check.ready.store(true, Ordering::Release);
        thread::spawn(crate::platform::log::inherit(move || self.run(&root, &data, &commands, reviewer, carry)));
    }

    fn run(&self, root: &Path, data: &Path, commands: &Checks, reviewer: Option<String>, carry: bool) {
        let Self { hub, check, delivery } = self;
        let hub::Check { id, owner, commit, .. } = check.as_ref();
        let id = *id;
        let Some(_work) = hub.admit() else { return };
        let cancelled = || check.cancelled.load(Ordering::Acquire);
        let stop = || cancelled() || hub.is_stopping();
        // Wait in submission order, without pinning a stopped worker to the queue.
        let mut one = loop {
            if stop() {
                break None;
            }
            if hub.first_check(check) {
                match hub.check_worker.try_lock() {
                    Ok(one) => break Some(one),
                    Err(std::sync::TryLockError::Poisoned(e)) => break Some(e.into_inner()),
                    Err(std::sync::TryLockError::WouldBlock) => {}
                }
            }
            if !hub.work_delay(Duration::from_millis(100)) {
                return;
            }
        };
        let short = &commit[..commit.len().min(7)];
        let start = Instant::now();
        let rows = CommandRows::of(hub, id, *delivery);
        let result = if one.is_some() && !stop() { check_work(hub, root, data, id, commit, commands, &rows, &stop) } else { Ok(Outcome::Pass) };
        let ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
        let ready = if !hub.pr_main_flow() && matches!(result, Ok(Outcome::Pass)) && carry && !stop() {
            // The check still accepts /stop and can be superseded, but no
            // longer uses the workspace or blocks the next check.
            check.ready.store(false, Ordering::Release);
            drop(one.take());
            carried_ready(root, owner, commit, &stop)
        } else {
            None
        };
        // Order publication against an accepted redelivery, including one
        // that has no new check. Git's readiness reads are above this lock.
        let Some(_result) = hub.lock_check_result(|| false) else { return };
        // collab stopping killed it: it runs again when collab starts
        if hub.is_stopping() || !hub.finish_check(check) {
            return;
        }
        // A reassigned review can have no reviewer. Its pass must not
        // approve the owner's branch as if it were a solo delivery.
        let (solo, none, pr) = match hub.write(|s| -> stoolap::Result<_> {
            let solo = reviewer.is_none() && s.task(id)?.is_some_and(|(status, ..)| status == "done");
            Ok((solo, s.no_commit(id)?, s.pr(id)?))
        }) {
            Ok(target) => target,
            Err(e) => {
                crate::log!("collab: could not read task {id}'s check target: {e}");
                return;
            }
        };
        // before the notice, so its reader finds each row at its end
        match &result {
            _ if cancelled() => self.close_receipt(ReceiptResult::Stopped, ReceiptResult::NotRun, "/stop"),
            Err(why) => self.close_receipt(ReceiptResult::CollabError, ReceiptResult::CollabError, why),
            Ok(_) => self.close_receipt(ReceiptResult::Stopped, ReceiptResult::NotRun, "an earlier command did not pass"),
        }
        let took = format!("{}m{:02}s", ms / 60_000, ms / 1000 % 60);
        let passed = format!("✓ task {id} at {short}: {}", commands.passed(&store::receipts::took(ms)));
        let (failed, note) = match result {
            _ if cancelled() => (Some("Call done again to run the check.".into()), format!("its check was stopped at {short} by /stop")),
            Ok(Outcome::Pass) => (None, String::new()),
            Ok(Outcome::Failed(why)) => (Some(why), format!("its check failed at {short} in {took}")),
            Ok(Outcome::Late(why)) => (Some(why), format!("its check timed out at {short} in {took}")),
            Ok(Outcome::Signal(why)) => (Some(why), format!("its check was killed at {short} in {took}")),
            Err(why) => (Some(why), format!("its check could not run at {short}, which is collab's, not the change's: call done again to run it")),
        };
        if failed.is_none()
            && let Some(number) = delivery
        {
            let approve = (!hub.pr_main_flow() && solo && !none && pr.is_none()).then_some(owner.as_str());
            match hub.pass_delivery(id, *number, commit, approve) {
                Ok(true) => {}
                Ok(false) => return,
                Err(e) => {
                    crate::log!("collab: could not save task {id}'s check result: {e}");
                    return;
                }
            }
        }
        // its member is the task's owner
        let about = |step: &str| About { sha: Some(commit.clone()), whom: reviewer.clone(), ..About::of(owner, Some(id), Some(step)) };
        // one done with no commit checked the main branch: no approval to keep
        let result = match failed {
            None if solo && none && !carry => {
                let text = format!("{passed}: approved, as no member reviews it; {}", store::NO_COMMIT_CHECK_END);
                hub.notice_to("check", &text, Some(owner), about("check.alone"))
            }
            None if solo && hub.pr_main_flow() && pr.is_none() => {
                let text = format!("{passed}. {PR_MAIN_FLOW}");
                hub.notice_to("check", &text, Some(owner), about("check.alone"))
            }
            None if solo => (if !hub.pr_main_flow() && delivery.is_none() && pr.is_none() { hub.set_approved(owner, commit) } else { Ok(()) }).and_then(|()| {
                let what = if carry { "its approval carries over the rebase" } else { "approved, as no member reviews it" };
                let merged = if let Some((base, count, head)) = ready
                    && pr.is_none()
                    && hub.checking_commit(commit).is_none()
                    && hub.write(|s| s.pending_branch_check(owner, commit))?.is_none()
                    && !carried_ready_blocked(hub, owner)?
                {
                    Conn::mark_ready(hub, owner, commit, &base, &count, &head, &mut String::new())?;
                    true
                } else {
                    false
                };
                let next = match pr {
                    Some(n) => format!("PR #{n} merges on GitHub"),
                    None if merged => format!("collab merges @{owner}'s branch now"),
                    None => format!("@{owner} can call ready"),
                };
                let text = format!("{passed}: {what}, {next}");
                hub.notice_to("check", &text, Some(owner), about(if carry { "check.carry" } else { "check.alone" }))
            }),
            // the reviewer's one wake: its done note is in the done notice
            None => {
                // its read, which the wake carries, has the change
                if let Some(r) = &reviewer {
                    hub.change_due(id, r);
                }
                let to = reviewer.as_deref().map_or(String::new(), |r| format!(": {}", reviews(hub, r, id)));
                hub.notice_to("check", &format!("{passed}{to}"), reviewer.as_deref(), about("check.pass"))
            }
            Some(why) => {
                // sent back as a review would, so the reviewer is done with it
                let mut out = String::new();
                // a rebase's: the task is done, so no review sends it back;
                // held by its owner again, ready refuses it
                if solo {
                    let text = if carry {
                        format!(
                            "✗ task {id}: {note}, on collab's rebase of {}, so it is not merged: fix it and call done again: {why}",
                            worktree::branch(owner)
                        )
                    } else {
                        format!("✗ task {id}: {note}, so it is not approved: {why}")
                    };
                    if let Err(e) = rebase_failed(hub, id, owner, &text, about) {
                        crate::log!("collab: task {id}'s check: {e}");
                    }
                    return;
                }
                match review(hub, root, data, SYSTEM, id, false, &note, &[why.as_str()], &[], &[], None, &mut out) {
                    Ok(true) => Ok(0),
                    _ => hub.notice_to("check", &format!("✗ task {id}: {note}, so it is not approved: {why}"), Some(owner), about("check.fail")),
                }
            }
        };
        if let Err(e) = result {
            crate::log!("collab: task {id}'s check: {e}");
        } else if solo && let Err(e) = super::task_waits::task_wait_closed(hub, id) {
            crate::log!("collab: could not update waits for task {id}: {e}");
        }
    }
}

/// Auto-ready only the checked tip. If the branch moved, manual ready can
/// still apply its more general rules for an approved prefix.
fn carried_ready(root: &Path, owner: &str, commit: &str, stop: &dyn Fn() -> bool) -> Option<(String, String, String)> {
    let start = Instant::now();
    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(root).args(args).env("GIT_TERMINAL_PROMPT", "0");
        let (end, out) = run_limited(&mut cmd, WORKTREE_LIMIT.saturating_sub(start.elapsed()), stop).ok()?;
        matches!(end, End::Exit(s) if s.success()).then_some(out)
    };
    let branch = worktree::branch(owner).to_string();
    if git(&["rev-parse", "--verify", "--quiet", &branch])?.trim() != commit {
        return None;
    }
    git(&["merge-base", "--is-ancestor", "HEAD", commit])?;
    let base = git(&["rev-parse", "--abbrev-ref", "HEAD"]).filter(|b| !b.is_empty() && b != "HEAD")?;
    let count = git(&["rev-list", "--count", &format!("HEAD..{commit}")]).filter(|n| n.parse::<u64>().is_ok_and(|n| n > 0))?;
    let head = git(&["log", "-1", "--format=%h %s", commit])?;
    Some((base, count, head))
}

fn carried_ready_blocked(hub: &Hub, owner: &str) -> stoolap::Result<bool> {
    let mut held = Vec::new();
    hub.write(|s| s.held(&mut held))?;
    Ok(held.iter().any(|h| h.owner == owner && !h.no_commit && (h.review || hub.done_at(h.id).is_some())))
}

/// A rebase's failed check: done task `id` goes back to `owner`, said
/// check.back. One no longer done goes back to no one, said check.fail,
/// so no member's turn moves to it.
pub(super) fn rebase_failed(hub: &Hub, id: i64, owner: &str, text: &str, about: impl Fn(&str) -> About) -> stoolap::Result<()> {
    let back = hub.write(|s| s.undone(id))?;
    hub.notice_to("check", text, Some(owner), about(if back { "check.back" } else { "check.fail" }))?;
    Ok(())
}

#[cfg(test)]
#[test]
fn a_project_check_needs_a_line_that_is_not_a_comment() {
    let data = tempfile::tempdir().unwrap();
    let file = data.path().join("check");
    for body in ["", "  # no project check\n\n\t# another comment\n"] {
        std::fs::write(&file, body).unwrap();
        assert!(Checks::new(data.path(), true, String::new()).is_none());
        let commands = Checks::new(data.path(), true, "$ echo task check".into());
        assert!(matches!(commands, Some(Checks::Commands { project: None, accept }) if accept == "$ echo task check"));
    }
    let body = "# keep the shell text intact\necho check";
    std::fs::write(&file, body).unwrap();
    assert_eq!(check_command(data.path()).as_deref(), Some(body));
}
