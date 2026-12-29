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
use crate::runtime::hub::git_out_within;
pub(super) use crate::store::DeliveryCommands as Checks;
use crate::store::receipts::NO_PROJECT_CHECK;
use crate::store::{Receipt, ReceiptKind, ReceiptResult, ReceiptRows};
use std::io::{Read, Seek, SeekFrom, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::time::Instant;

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

#[derive(Default)]
pub(super) struct Evidence {
    shot: Option<i64>,
    metric: Option<i64>,
    /// The person's rules that it meets, where no accept line asks for it.
    shot_rule: Option<String>,
    metric_rule: Option<String>,
    /// The `$` lines of the person's rules that the member's own runs meet.
    pub(super) runs: Vec<String>,
    /// The rows of the rules that nothing met.
    rows: Vec<Receipt>,
}

impl Evidence {
    /// Whether task `id` has a shot, `given` now or before; else an approved
    /// part's counts.
    fn find_shot(&mut self, hub: &Hub, id: i64, given: bool) -> stoolap::Result<bool> {
        if given || hub.write(|s| s.shot_given(id))? {
            return Ok(true);
        }
        self.shot = hub.part_evidence(id, true)?;
        Ok(self.shot.is_some())
    }

    fn find_metric(&mut self, hub: &Hub, id: i64, owner: &str) -> stoolap::Result<bool> {
        if hub.write(|s| s.measured(id, owner))? {
            return Ok(true);
        }
        self.metric = hub.part_evidence(id, false)?;
        Ok(self.metric.is_some())
    }

    /// Adds what meets `needs`, the evidence that the person's rules ask for
    /// at commit `sha`, or says what is missing. `accept` has asked for its
    /// own before; the check runs its `$` lines.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn meet(
        &mut self,
        hub: &Hub,
        id: i64,
        owner: &str,
        shot: bool,
        sha: &str,
        note: &str,
        accept: &str,
        needs: Vec<evidence::Need>,
        bad: Vec<Receipt>,
    ) -> stoolap::Result<Result<(), String>> {
        use evidence::Item;
        self.rows = bad;
        let asked = |start: &str| accept.lines().any(|l| l.starts_with(start));
        let mut missing = Vec::new();
        for need in needs {
            let met = match &need.item {
                Item::Shot if asked("shot:") => true,
                Item::Metric if asked("metric:") => true,
                Item::Shot => {
                    let met = self.find_shot(hub, id, shot)?;
                    self.shot_rule = met.then(|| need.rule());
                    met
                }
                Item::Metric => {
                    let met = self.find_metric(hub, id, owner)?;
                    self.metric_rule = met.then(|| need.rule());
                    met
                }
                Item::Command(cmd) => {
                    let line = format!("$ {cmd}");
                    let in_check = accept.lines().filter_map(|l| l.strip_prefix("$ ")).any(|l| evidence::same_command(l, cmd));
                    let ran = !in_check && !hub.read(|s| s.passed_lines(id, sha, &line, crate::rules::command_words))?.is_empty();
                    if ran {
                        self.runs.push(line);
                    }
                    in_check || ran
                }
            };
            if met {
                continue;
            }
            match evidence::reason(note, &need.item) {
                Some(why) => self.rows.push(need.not_needed(why, owner)),
                None => missing.push(need),
            }
        }
        Ok(if missing.is_empty() { Ok(()) } else { Err(evidence::refusal(id, &missing)) })
    }

    pub(super) fn write_sources(&self, out: &mut String) {
        let _ = match (self.shot, self.metric) {
            (Some(shot), Some(metric)) => write!(out, "\nEvidence: shot from task {shot}, metric from task {metric}."),
            (Some(shot), None) => write!(out, "\nEvidence: shot from task {shot}."),
            (None, Some(metric)) => write!(out, "\nEvidence: metric from task {metric}."),
            (None, None) => Ok(()),
        };
    }

    /// The receipt rows of what the members gave with a delivery: `shot`,
    /// the png of this `done`, and the measurements at commit `sha`; for a
    /// criterion of `accept` or a rule that neither meets, where its evidence
    /// is from. The rules that nothing met come last.
    pub(super) fn receipt(&self, s: &Session, id: i64, owner: &str, shot: Option<&str>, sha: Option<&str>, accept: &str) -> stoolap::Result<Vec<Receipt>> {
        let criterion = |start: &str| accept.lines().find(|l| l.starts_with(start));
        let wants = (criterion("shot:").or(self.shot_rule.as_deref()), criterion("metric:").or(self.metric_rule.as_deref()));
        let mut rows = Vec::new();
        let named = |part: Option<i64>| Ok::<_, stoolap::Error>(s.last_shot(part.unwrap_or(id))?.unwrap_or_default());
        match (shot, self.shot, wants.0) {
            (Some(label), ..) => {
                let name = Path::new(label).file_name().map_or(label.into(), |n| n.to_string_lossy());
                rows.push(Receipt::given(ReceiptKind::Shot, name.into_owned(), None, owner, wants.0));
            }
            (None, part, Some(_)) => {
                let from = part.map_or("from an earlier done".to_owned(), |part| format!("from task {part}"));
                rows.push(Receipt::given(ReceiptKind::Shot, named(part)?, Some(from), owner, wants.0));
            }
            (None, _, None) => {}
        }
        let measured = s.metrics_at(id, owner, sha)?;
        if measured.is_empty() && wants.1.is_some() {
            let from = self.metric.map_or("measured before this delivery".to_owned(), |part| format!("from task {part}"));
            rows.push(Receipt::given(ReceiptKind::Metric, String::new(), Some(from), owner, wants.1));
        }
        rows.extend(measured.into_iter().map(|(member, what)| Receipt::given(ReceiptKind::Metric, what, None, &member, wants.1)));
        rows.extend(self.rows.iter().cloned());
        Ok(rows)
    }
}

/// Check all evidence before a copy, check or review. Use an approved part
/// only for evidence the task does not have itself.
pub(super) fn done_evidence(hub: &Hub, id: i64, owner: &str, shot: bool, accept: &str) -> stoolap::Result<Result<Evidence, String>> {
    let mut sources = Evidence::default();
    let mut missing_shot = accept.lines().find(|l| l.starts_with("shot:"));
    let mut missing_metric = accept.lines().find(|l| l.starts_with("metric:"));
    if missing_shot.is_some() && sources.find_shot(hub, id, shot)? {
        missing_shot = None;
    }
    if missing_metric.is_some() && sources.find_metric(hub, id, owner)? {
        missing_metric = None;
    }
    let mut why = match (missing_shot, missing_metric) {
        (Some(shot), Some(metric)) => format!(
            "task {id}'s accept asks for a shot (\"{shot}\") and a measurement (\"{metric}\"). \
             Record it with metric on task {id}, then call done again with shot, a png in your worktree."
        ),
        (Some(l), None) => format!("task {id}'s accept asks for a shot (\"{l}\"). Call done again with shot, a png in your worktree."),
        (None, Some(l)) => format!("task {id}'s accept asks for a measurement (\"{l}\"). Record it with metric on task {id}, then call done again."),
        (None, None) => return Ok(Ok(sources)),
    };
    sources.write_sources(&mut why);
    Ok(Err(why))
}

/// Runs the checks that a restart cut short, at the delivered commit. A
/// reviewer that did not read its wake before the restart gets the receipt
/// with it now.
pub fn resume_checks(hub: &Arc<Hub>, root: &Arc<Path>, data: &Arc<Path>) {
    match hub.read(Session::unread_reviews) {
        Ok(unread) => unread.iter().for_each(|(id, reviewer)| hub.change_due(*id, reviewer)),
        Err(e) => crate::log!("collab: could not read the reviews that wait: {e}"),
    }
    if let Err(e) = resume_deliveries(hub, root, data) {
        crate::log!("collab: the checks to run again: {e}");
    }
    if let Err(e) = hub.read(Session::close_lost_receipts) {
        crate::log!("collab: could not end the receipts of checks that do not run again: {e}");
    }
}

fn resume_deliveries(hub: &Arc<Hub>, root: &Arc<Path>, data: &Arc<Path>) -> stoolap::Result<()> {
    for (id, owner, reviewer) in hub.write(|s| s.pending_deliveries())? {
        if let Some((number, Some(check))) = hub.write(|s| s.delivery(id))? {
            if check.passed {
                continue;
            }
            let (cmd, carry) =
                serde_json::from_str(&check.commands).unwrap_or_else(|e| (Checks::Unreadable(format!("Could not read the delivered check: {e}")), false));
            let rows = check_receipt(Some(&cmd), hub.read(|s| s.no_commit(id))?);
            let tree = tree_of(root, &check.sha);
            let receipt = ReceiptRows { sha: Some(&check.sha), tree: tree.as_deref(), rows: &rows };
            hub.write_receipt(id, |s| s.rearm_receipt(id, number, &receipt).map(|()| true));
            PendingCheck::new(hub.clone(), id, check.sha, owner, Some(number)).start(root.clone(), data.clone(), cmd, reviewer, carry);
        }
    }
    let (mut held, mut approved, mut done_at) = (Vec::new(), Vec::new(), Vec::new());
    hub.write(|s| s.held(&mut held).and_then(|()| s.commits(&mut approved, &mut done_at)))?;
    for h in held {
        if !h.review || hub.write(|s| s.delivery(h.id))?.is_some() {
            continue;
        }
        // Old no-commit deliveries did not store the checkout SHA.
        let commit = match done_at.iter().find(|(id, _)| *id == h.id) {
            Some((_, c)) => c.clone(),
            None if h.no_commit => {
                let Some(c) = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]) else { continue };
                c
            }
            None => continue,
        };
        if hub.write(|s| s.passed(h.id, &commit))? {
            continue;
        }
        let Some(cmd) = task_checks(hub, data, h.id, !h.no_commit) else { continue };
        resume_legacy(hub, root, data, h.id, commit, cmd, h.owner, h.reviewer, false)?;
    }
    for (id, owner) in hub.write(|s| s.legacy_solo_checks())? {
        let Some(commit) = git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]) else { continue };
        let Some(cmd) = task_checks(hub, data, id, false) else { continue };
        resume_legacy(hub, root, data, id, commit, cmd, owner, None, false)?;
    }
    // and a rebase's whose approval waits on it: a done task its branch is
    // at, not yet approved there
    for (id, commit) in &done_at {
        let Ok(Some((status, Some(owner), ..))) = hub.write(|s| s.task(*id)) else { continue };
        if status != "done"
            || hub.write(|s| s.delivery(*id))?.is_some()
            || hub.approved_at(&owner).as_deref() == Some(commit)
            || git(root, &["rev-parse", "--verify", "--quiet", &worktree::branch(&owner).to_string()]).as_deref() != Some(commit)
            || hub.write(|s| s.passed(*id, commit))?
            // one merged already is past checking
            || git(root, &["merge-base", "--is-ancestor", commit, "HEAD"]).is_some()
        {
            continue;
        }
        let Some(cmd) = task_checks(hub, data, *id, true) else { continue };
        resume_legacy(hub, root, data, *id, commit.clone(), cmd, owner, None, true)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn resume_legacy(
    hub: &Arc<Hub>,
    root: &Arc<Path>,
    data: &Arc<Path>,
    id: i64,
    commit: String,
    mut cmd: Checks,
    owner: String,
    reviewer: Option<String>,
    carry: bool,
) -> stoolap::Result<()> {
    let record = cmd
        .record(carry)
        .or_else(|why| {
            cmd = Checks::Unreadable(why);
            cmd.record(carry)
        })
        .map_err(stoolap::Error::internal)?;
    let number = arm_check(hub, root, id, &commit, &cmd, &record, false)?;
    crate::log!("collab: rerun task {id}'s check: no pass matches the saved delivery");
    PendingCheck::new(hub.clone(), id, commit, owner, Some(number)).start(root.clone(), data.clone(), cmd, reviewer, carry);
    Ok(())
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
        let ready = if !hub.pr_main_flow && matches!(result, Ok(Outcome::Pass)) && carry && !stop() {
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
            let approve = (!hub.pr_main_flow && solo && !none && pr.is_none()).then_some(owner.as_str());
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
            None if solo && hub.pr_main_flow && pr.is_none() => {
                let text = format!("{passed}. {PR_MAIN_FLOW}");
                hub.notice_to("check", &text, Some(owner), about("check.alone"))
            }
            None if solo => (if !hub.pr_main_flow && delivery.is_none() && pr.is_none() { hub.set_approved(owner, commit) } else { Ok(()) }).and_then(|()| {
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
thread_local! {
    /// Runs in rebase_approved while it moves the branch and its worktree's
    /// files: a test's commit or branch move meanwhile.
    pub(super) static MOVING: std::cell::RefCell<Option<Box<dyn Fn()>>> = const { std::cell::RefCell::new(None) };
}

/// Rebases member `owner`'s approved branch, which main moved past, on the
/// main checkout's branch in a worktree of collab's own, so the owner need
/// not. Only the approved commit, with
/// nothing after it, and only a rebase with no conflict that keeps the
/// branch's own lines as approved; the branch then moves to it, in its
/// worktree with its uncommitted changes kept. The rebased commit, or None
/// when it is left to its owner as before. `stop`, the reviewer's /stop or
/// collab's, ends a git that runs a hook (worktree add, rebase).
pub(super) fn rebase_approved(hub: &Hub, root: &Path, data: &Path, owner: &str, stop: &dyn Fn() -> bool) -> Option<String> {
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
    let clear = || {
        let remove = || git(root, &[worktree::remove(), &[&d]].concat());
        // git leaves a folder it cannot read as a worktree: without the
        // folder it removes the record
        if remove().is_none() && std::fs::remove_dir_all(&dir).is_ok() {
            let _ = remove();
        }
    };
    clear();
    // the two that run hooks (post-checkout, pre-rebase, post-rewrite) end
    // in REBASE_TIME or on a stop; a rebase cut or failed half way goes
    // with its worktree, so it needs no abort. The other git calls here run
    // no hook but update-ref's reference-transaction, and read only this
    // repository: they end on their own, and the move's two (read-tree,
    // update-ref) run whole, as one cut half way could not be finished
    let timed = |dir: &Path, args: &[&str]| git_out_within(dir, args, REBASE_TIME, stop);
    let rebased = timed(root, &[worktree::add(), &["--detach", "--force", &d, &approved]].concat())
        .and_then(|_| timed(&dir, &["rebase", "--quiet", &base]))
        .and_then(|_| git(&dir, &["rev-parse", "HEAD"]));
    clear();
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

/// Moves branch ref `r`, checked out in worktree `w`, from `approved` to
/// `rebased`, its files and index with it as a checkout's do, its staged
/// and unstaged changes kept. Whether it moved.
///
/// collab holds the worktree's index.lock throughout, so no commit or add
/// of the owner's runs in between: one would land on the rebased commit
/// with the approved tree's index and take out what the rebase brought in.
/// The files follow on a copy of the index; the branch moves only from the
/// approved commit; then the copy becomes the index. A marker, written
/// before the lock and kept until the move ends, lets the next start
/// finish a move a stop cut (finish_rebases).
fn move_checkout(data: &Path, owner: &str, w: &Path, r: &str, approved: &str, rebased: &str) -> bool {
    let Some((lock, temp, index)) = index_files(w) else { return false };
    let marker = data.join("rebase").join(format!("{owner}.moving"));
    let part = marker.with_extension("part");
    let marked = std::fs::create_dir_all(data.join("rebase"))
        .and_then(|()| std::fs::write(&part, format!("{approved}\n{rebased}\n{}\n", w.display())))
        .and_then(|()| std::fs::rename(&part, &marker));
    if marked.is_err() {
        return false;
    }
    // a git of the owner's that holds it now: left to the owner
    let made = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock);
    let locked = made.is_ok();
    if made.and_then(|mut f| f.write_all(moving_token(rebased).as_bytes())).is_err() {
        if locked {
            let _ = std::fs::remove_file(&lock);
        }
        let _ = std::fs::remove_file(&marker);
        return false;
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
        // the lock, the moved index and the marker stay: the next start
        // finishes the move, and no commit of the owner's runs till then
        crate::log!("collab: @{owner}'s worktree index could not follow its rebase: {e}");
        return true;
    }
    let _ = std::fs::remove_file(&temp);
    let _ = std::fs::remove_file(&lock);
    let _ = std::fs::remove_file(&marker);
    moved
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
        let at = git(root, &["rev-parse", "--verify", "--quiet", &branch]);
        let w = Path::new(w);
        // the worktree's index.lock with collab's token: collab held it
        // when it stopped, so no commit of the owner's ran since
        let files = index_files(w);
        let ours = files.as_ref().is_some_and(|(lock, ..)| std::fs::read(lock).is_ok_and(|b| b == moving_token(rebased).as_bytes()));
        // the two-tree read leaves files that already followed as they are
        let done = match &files {
            // cut while it held the index: the move goes on to its end, only
            // from where collab left the branch; its files stay as they are
            // when the branch went elsewhere
            Some((lock, temp, index)) if ours && temp.exists() => {
                let from = at.as_deref().filter(|&a| a == approved || a == rebased);
                let files = from.is_some() && git_on(w, temp, &["read-tree", "-m", "-u", approved, rebased]).is_some();
                let at_rebase = from == Some(rebased) || (files && git(root, &["update-ref", &format!("refs/heads/{branch}"), rebased, approved]).is_some());
                let moved = files && at_rebase && std::fs::rename(temp, index).is_ok();
                if !moved && at_rebase {
                    // the branch is at its rebase and the index did not
                    // follow: the lock, the moved index and the marker stay
                    // for the next start, and no commit runs on the old index
                    crate::log!("collab: @{owner}'s worktree index could not follow its rebase; collab tries again at its next start");
                    continue;
                }
                // the branch did not move: its files back
                let back = from == Some(approved) && (moved || git_on(w, temp, &["read-tree", "-m", "-u", rebased, approved]).is_some());
                let _ = std::fs::remove_file(temp);
                let _ = std::fs::remove_file(lock);
                moved || back
            }
            _ => {
                if let Some((lock, temp, _)) = files.as_ref().filter(|_| ours) {
                    let _ = std::fs::remove_file(temp);
                    let _ = std::fs::remove_file(lock);
                }
                // the branch never moved, or its files follow now
                at.as_deref() == Some(approved) || (at.as_deref() == Some(rebased) && git(w, &["read-tree", "-m", "-u", approved, rebased]).is_some())
            }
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

/// What `commit` changes since it left the main branch: file modes, paths,
/// and edited lines with their context, but without blob IDs or line
/// numbers. A rebase that only shifts lines keeps these the same.
pub(super) fn own_lines(root: &Path, commit: &str) -> Option<Vec<String>> {
    let base = git(root, &["merge-base", "HEAD", commit])?;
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

/// The files another member's unmerged branch changes that `name`'s branch
/// changes too, or all of them while `name`'s changes none (just claimed):
/// a rebase there may conflict. Each such branch is a line in `out`, with
/// the tasks its member holds (`held`). Only the group's `members`: a branch
/// left by one gone is no one's work.
pub(super) fn overlap(root: &Path, name: &str, members: &[String], held: &[store::Held], out: &mut String) {
    let files = |b: &str| git(root, &["diff", "--name-only", &format!("HEAD...{b}")]).unwrap_or_default();
    let mine = files(&worktree::branch(name).to_string());
    let mine: Vec<&str> = mine.lines().collect();
    let branches = git(root, &["for-each-ref", "--format=%(refname:short)", &format!("refs/heads/{}", worktree::branches())]).unwrap_or_default();
    let mut head = false;
    for b in branches.lines() {
        let Some(other) = worktree::branch_member(b).filter(|o| *o != name && members.iter().any(|m| m == o)) else { continue };
        let theirs = files(b);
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

const CHECK_LIMIT: Duration = Duration::from_secs(600);
const WORKTREE_LIMIT: Duration = Duration::from_secs(15);
/// The most each git of collab's rebase of an approved branch may take.
const REBASE_TIME: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(20);

pub(super) fn check_limit(data: &Path) -> Duration {
    let path = data.join("check-timeout");
    match std::fs::read_to_string(&path) {
        Ok(line) => {
            if let Ok(seconds) = line.trim().parse::<u64>()
                && seconds != 0
            {
                return Duration::from_secs(seconds);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return CHECK_LIMIT,
        Err(_) => {}
    }
    crate::log!("collab: {} must contain a positive number of seconds; using {}", path.display(), CHECK_LIMIT.as_secs());
    CHECK_LIMIT
}

/// Free space under which a failed check says its build may have run
/// out of room.
const LOW_SPACE: u64 = 1 << 30;

/// The line a failed check adds when its build directory has little
/// room left: a memory disk fills sooner than a drive.
pub(super) fn space_note(target: &Path, free: Option<u64>) -> String {
    match free {
        Some(n) if n < LOW_SPACE => format!("\n{}", space_line(target, n)),
        _ => String::new(),
    }
}

/// How much room the build directory `target` has, `free` bytes, and what to do.
pub(super) fn space_line(target: &Path, free: u64) -> String {
    format!("The build directory {} has {} MB free. Free space there or change build-dir.", target.display(), free >> 20)
}

enum Outcome {
    Pass,
    Failed(String),
    Late(String),
    Signal(String),
}

/// The receipt rows of a check's commands, in their order; none for a check
/// with no recorded delivery.
struct CommandRows<'a> {
    hub: &'a Hub,
    task: i64,
    delivery: Option<i64>,
    ids: Vec<i64>,
}

impl<'a> CommandRows<'a> {
    fn of(hub: &'a Hub, task: i64, delivery: Option<i64>) -> Self {
        let ids = delivery.map_or(Ok(Vec::new()), |number| hub.read(|s| s.check_rows(task, number))).unwrap_or_else(|e| {
            crate::log!("collab: could not read task {task}'s receipt: {e}");
            Vec::new()
        });
        Self { hub, task, delivery, ids }
    }

    /// Writes the state of command `i`.
    fn set(&self, i: usize, result: ReceiptResult, reason: Option<&str>, took: Option<Duration>) {
        let Some(&row) = self.ids.get(i) else { return };
        let ms = took.map(|t| i64::try_from(t.as_millis()).unwrap_or(i64::MAX));
        self.hub.write_receipt(self.task, |s| s.set_receipt(row, result, reason, ms));
    }

    /// The commands run again from the first: what each said is no result.
    fn again(&self) {
        let Some(number) = self.delivery else { return };
        let none = ReceiptRows { sha: None, tree: None, rows: &[] };
        self.hub.write_receipt(self.task, |s| s.rearm_receipt(self.task, number, &none).map(|()| true));
    }
}

#[allow(clippy::too_many_arguments)]
fn check_work(
    hub: &Hub,
    root: &Path,
    data: &Path,
    id: i64,
    commit: &str,
    checks: &Checks,
    rows: &CommandRows,
    stop: &dyn Fn() -> bool,
) -> Result<Outcome, String> {
    if let Checks::Unreadable(why) = checks {
        return Err(why.clone());
    }
    let short = &commit[..commit.len().min(7)];
    let dir = data.join("checks").join(format!("{id}-{short}"));
    let d = dir.to_string_lossy();
    let remove = [worktree::remove(), &[&d]].concat();
    let git = |args: &[&str], stop: &dyn Fn() -> bool| {
        run_limited(Command::new("git").arg("-C").arg(root).args(args).env("GIT_TERMINAL_PROMPT", "0"), WORKTREE_LIMIT, stop)
    };
    let limit = check_limit(data);
    let target = crate::platform::scratch::check_build(data);
    let prepare = || {
        // also without its folder: git adds none over a locked record
        match git(&remove, stop).map_err(|e| format!("git worktree remove: {e}"))?.0 {
            End::Stopped => return Ok(false),
            End::Late => return Err("git worktree remove timed out".into()),
            _ => {}
        }
        let (end, tail) = git(&[worktree::add(), &["--detach", "--force", &d, commit]].concat(), stop).map_err(|e| format!("git worktree add: {e}"))?;
        match end {
            End::Exit(s) if s.success() => Ok(true),
            End::Stopped => Ok(false),
            End::Late => Err(format!("git worktree add timed out (limit: {} s)\n{tail}", WORKTREE_LIMIT.as_secs())),
            End::Exit(s) => Err(format!("git worktree add failed ({s})\n{tail}")),
        }
    };
    let commands = |budget: Duration, start: Instant| {
        for (i, cmd) in checks.commands().enumerate() {
            if stop() {
                return Ok(Outcome::Pass);
            }
            rows.set(i, ReceiptResult::Running, None, None);
            let began = Instant::now();
            let (end, tail) = run_counted(
                crate::platform::command_shell::command(cmd).current_dir(&dir).env("CARGO_TARGET_DIR", &target),
                budget.saturating_sub(start.elapsed()),
                stop,
                &|progress| hub.check_progress(id, commit, progress),
            )
            .map_err(|e| format!("could not run `{cmd}`: {e}"))?;
            let took = began.elapsed();
            let details = |why| format!("{why}{}\n```\n{tail}\n```", space_note(&target, crate::platform::scratch::free_bytes(&target)));
            let (row, reason, outcome) = match end {
                End::Exit(s) if s.success() => {
                    rows.set(i, ReceiptResult::Pass, None, Some(took));
                    continue;
                }
                End::Exit(s) => match crate::platform::proc::signal_of(s) {
                    Some(n) => {
                        let why = format!("`{cmd}` was killed by signal {n} from outside collab after {:.1} s", start.elapsed().as_secs_f64());
                        (ReceiptResult::Killed, format!("signal {n}"), Outcome::Signal(details(why)))
                    }
                    None => (ReceiptResult::Fail, s.to_string(), Outcome::Failed(details(format!("`{cmd}` failed ({s})")))),
                },
                End::Late => {
                    let limit = limit.as_secs();
                    let why = format!(
                        "The check timed out (limit: {limit} s) at `{cmd}`. To raise the limit, set `check-timeout` in the project data directory (seconds)."
                    );
                    // the check's, not this command's: the ones before used some of it
                    (ReceiptResult::TimedOut, format!("check limit: {limit} s"), Outcome::Late(details(why)))
                }
                // by /stop, or by collab's own stop, after which it runs again
                End::Stopped => return Ok(Outcome::Pass),
            };
            rows.set(i, row, Some(&reason), Some(took));
            return Ok(outcome);
        }
        Ok(Outcome::Pass)
    };
    // a memory disk that fills mid-build would fail it for no fault of its own
    super::builds::make_room(hub, data, &target, LOW_SPACE, stop)?;
    let mut budget = limit;
    let mut retried = false;
    loop {
        let prepared = prepare();
        let added = prepared == Ok(true);
        let start = Instant::now();
        let run = prepared.and_then(|ready| if ready { commands(budget, start) } else { Ok(Outcome::Pass) });
        budget = budget.saturating_sub(start.elapsed());
        // A stopped collab leaves its worktree for the next check to remove.
        // A command can remove the folder: its record goes all the same.
        if !hub.is_stopping() && (added || dir.exists()) {
            match git(&remove, &|| hub.is_stopping()) {
                Ok((End::Exit(s), _)) if s.success() => {}
                Ok((End::Stopped, _)) => {}
                _ => crate::log!("collab: could not remove check worktree {d}"),
            }
        }
        match run {
            Ok(Outcome::Signal(why)) if !retried && !stop() && !budget.is_zero() => {
                retried = true;
                rows.again();
                let text = format!("Task {id}'s check at {short} was interrupted. Retrying once within the same time limit.\n{why}");
                let about = About { task: Some(id), sha: Some(commit.to_owned()), step: Some("check.retry".into()), ..About::default() };
                hub.notice_to("check", &text, None, about).map_err(|e| e.to_string())?;
            }
            result => return result,
        }
    }
}

#[derive(Debug)]
pub(super) enum End {
    Exit(ExitStatus),
    Late,
    Stopped,
}

/// A file avoids a full output pipe blocking the child. Read only the end
/// so a noisy check cannot exhaust memory as it finishes.
pub(super) fn run_limited(cmd: &mut Command, limit: Duration, stop: &dyn Fn() -> bool) -> io::Result<(End, String)> {
    run_limited_with_clock(cmd, limit, stop, Instant::elapsed)
}

pub(super) fn run_limited_with_clock(
    cmd: &mut Command,
    limit: Duration,
    stop: &dyn Fn() -> bool,
    elapsed: impl FnMut(&Instant) -> Duration,
) -> io::Result<(End, String)> {
    run_watched(cmd, limit, stop, elapsed, None)
}

/// As `run_limited`, and `seen` gets each change of a nextest run's
/// progress in the output while it runs, then None once it ends.
pub(super) fn run_counted(
    cmd: &mut Command,
    limit: Duration,
    stop: &dyn Fn() -> bool,
    seen: &dyn Fn(Option<crate::nextest::Progress>),
) -> io::Result<(End, String)> {
    run_watched(cmd, limit, stop, Instant::elapsed, Some(seen))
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

/// How often a counted command's new output is read.
const COUNT_EVERY: Duration = Duration::from_millis(250);
/// The most output one read takes, so /stop and the limit wait no longer.
const COUNT_BYTES: u64 = 256 * 1024;

fn run_watched(
    cmd: &mut Command,
    limit: Duration,
    stop: &dyn Fn() -> bool,
    mut elapsed: impl FnMut(&Instant) -> Duration,
    seen: Option<&dyn Fn(Option<crate::nextest::Progress>)>,
) -> io::Result<(End, String)> {
    use crate::platform::proc;

    if stop() {
        return Ok((End::Stopped, String::new()));
    }
    if limit.is_zero() {
        return Ok((End::Late, String::new()));
    }
    // A second handle has its own offset: reading it does not move where
    // the command writes. Its path goes at once, so a crash leaves no file;
    // where an open file cannot lose its path, it goes at the end.
    let (mut out, mut count) = match seen {
        Some(seen) => {
            let named = tempfile::NamedTempFile::new()?;
            let reader = named.reopen()?;
            let (file, path) = named.into_parts();
            let path = match std::fs::remove_file(&path) {
                Ok(()) => {
                    let _ = path.keep();
                    None
                }
                Err(_) => Some(path),
            };
            (file, Some((seen, reader, path, crate::nextest::Nextest::default(), Vec::new(), Instant::now())))
        }
        None => (tempfile::tempfile()?, None),
    };
    cmd.stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out.try_clone()?);
    let start = Instant::now();
    let mut child = proc::spawn_tied(cmd)?;
    let pid = child.id();
    let end = loop {
        if stop() {
            break Ok(End::Stopped);
        }
        if let Some((seen, reader, _, run, buf, at)) = &mut count
            && at.elapsed() >= COUNT_EVERY
        {
            *at = Instant::now();
            buf.clear();
            if Read::take(&*reader, COUNT_BYTES).read_to_end(buf).is_ok() && run.feed(buf) {
                seen(run.progress());
            }
        }
        match child.try_wait() {
            Ok(Some(s)) => break Ok(End::Exit(s)),
            Ok(None) if elapsed(&start) < limit => thread::sleep(POLL),
            Ok(None) => break Ok(End::Late),
            Err(e) => break Err(e),
        }
    };
    let reaped = matches!(end, Ok(End::Exit(_)));
    // A shell can exit successfully without waiting for its background
    // jobs. End its group before another command starts.
    if !reaped || proc::group_left(pid) {
        if let Err(e) = proc::kill_group(pid) {
            if proc::group_left(pid) {
                crate::log!("collab: could not kill check process group {pid}: {e}");
            }
            if !reaped {
                let _ = child.kill();
            }
        }
        if !reaped {
            let reaping = Instant::now();
            while !matches!(child.try_wait(), Ok(Some(_))) && reaping.elapsed() < Duration::from_secs(1) {
                thread::sleep(POLL);
            }
        }
    }
    proc::ended(pid);
    if let Some((seen, _, _, run, ..)) = &count
        && run.progress().is_some()
    {
        seen(None);
    }
    let mut bytes = Vec::new();
    out.seek(SeekFrom::Start(out.metadata()?.len().saturating_sub(TAIL_BYTES as u64)))?;
    out.take(TAIL_BYTES as u64).read_to_end(&mut bytes)?;
    Ok((end?, last_lines(&bytes)))
}
