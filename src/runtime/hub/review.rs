use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, MutexGuard};
use std::time::Instant;

use super::{Change, Hub, State};
use crate::nextest::Progress;
use crate::store::{Receipt, ReceiptLine, Session};

pub(crate) struct Check {
    pub(crate) id: i64,
    pub(crate) commit: String,
    pub(crate) owner: String,
    at: Instant,
    pub(crate) ready: AtomicBool,
    pub(crate) cancelled: AtomicBool,
    /// How far its nextest run has got, while one runs.
    progress: std::sync::Mutex<Option<Progress>>,
}

impl Hub {
    /// Marks member `name`'s branch ready to merge at `commit`, replacing
    /// an earlier mark.
    pub fn set_ready(&self, name: &str, commit: &str) {
        let mut st = self.lock();
        st.ready.retain(|(n, _)| n != name);
        st.ready.push((name.to_owned(), commit.to_owned()));
    }

    /// The commit member `name` marked ready, if any.
    pub fn ready_at(&self, name: &str) -> Option<String> {
        self.lock().ready.iter().find(|(n, _)| n == name).map(|(_, c)| c.clone())
    }

    pub(crate) fn commit_is_ready(&self, commit: &str) -> bool {
        self.lock().ready.iter().any(|(_, c)| c == commit)
    }

    /// Drops a merge's ready mark without dropping a later mark.
    pub fn clear_ready(&self, name: &str, commit: Option<&str>) {
        if let Some(commit) = commit {
            self.lock().ready.retain(|(n, c)| n != name || c != commit);
        }
    }

    /// Records that member `name`'s branch was approved at `commit`.
    pub fn set_approved(&self, name: &str, commit: &str) -> stoolap::Result<()> {
        let mut st = self.lock();
        st.session.set_approved(name, commit)?;
        st.kept_approval(name, commit);
        Ok(())
    }

    /// Keeps a solo check's result and its branch approval together. A stop
    /// after the commit must not lose the approval or repeat the check.
    pub(crate) fn pass_delivery(&self, id: i64, number: i64, commit: &str, approve: Option<&str>) -> stoolap::Result<bool> {
        let mut st = self.lock();
        let passed = st.session.pass_delivery(id, number, commit, approve)?;
        if passed && let Some(name) = approve {
            st.kept_approval(name, commit);
        }
        Ok(passed)
    }

    /// The lines of task `id`'s newest receipt; empty when it has none.
    pub(crate) fn receipt(&self, id: i64) -> stoolap::Result<Arc<[ReceiptLine]>> {
        let mut st = self.lock();
        if let Some(rows) = st.receipts.get(&id) {
            return Ok(rows.clone());
        }
        let rows: Arc<[ReceiptLine]> = st.session.receipt(id)?.iter().map(Receipt::line).collect();
        st.receipts.insert(id, rows.clone());
        Ok(rows)
    }

    /// Writes to task `id`'s receipt with `f`, which says whether it changed
    /// a row. The receipt decides nothing, so a failed write only goes to
    /// the log.
    pub(crate) fn write_receipt(&self, id: i64, f: impl FnOnce(&Session) -> stoolap::Result<bool>) {
        let changed = f(&self.lock().session).unwrap_or_else(|e| {
            crate::log!("collab: could not write task {id}'s receipt: {e}");
            true
        });
        if changed {
            self.receipt_changed(id);
        }
    }

    /// Task `id`'s receipt has new rows: the screen reads it again.
    pub(crate) fn receipt_changed(&self, id: i64) {
        self.lock().receipts.remove(&id);
        self.redraw();
    }

    /// Records that task `id` was done with its owner's branch at `commit`.
    pub fn set_done_at(&self, id: i64, commit: &str) -> stoolap::Result<()> {
        let mut st = self.lock();
        st.session.set_done_at(id, commit)?;
        st.done_at.retain(|(t, _)| *t != id);
        st.done_at.push((id, commit.to_owned()));
        Ok(())
    }

    /// Task `id` was done at `commit`, which Session::done_as kept: its
    /// review reads it from here.
    pub(crate) fn kept_done_at(&self, id: i64, commit: &str) {
        let mut st = self.lock();
        st.done_at.retain(|(t, _)| *t != id);
        st.done_at.push((id, commit.to_owned()));
    }

    /// Task `id` was done with no commit (Session::done_as kept that): it
    /// has no done commit here either.
    pub fn forget_done_at(&self, id: i64) {
        self.lock().done_at.retain(|(t, _)| *t != id);
    }

    /// Keeps `diff`, task `id`'s change, and `cmd`, the git command that
    /// shows it, for `reviewer`: its read carries it once `due` (or
    /// `change_due` later), in place of an earlier one.
    pub fn set_change(&self, id: i64, reviewer: &str, diff: String, cmd: String, due: bool) {
        let mut st = self.lock();
        st.changes.retain(|c| c.0 != id);
        st.changes.push((id, reviewer.to_owned(), diff, cmd, due));
    }

    /// Task `id`'s `reviewer` is woken: its next read carries the change. A
    /// restart lost the diff: the read then carries the receipt alone.
    pub fn change_due(&self, id: i64, reviewer: &str) {
        let mut st = self.lock();
        if let Some(c) = st.changes.iter_mut().find(|c| c.0 == id) {
            c.4 = true;
        } else if st.session.task(id).is_ok_and(|t| t.is_some_and(|t| t.0 == "review")) {
            st.changes.push((id, reviewer.to_owned(), String::new(), String::new(), true));
        }
    }

    /// Task `id` is reviewed or dropped: its change is read by no one.
    pub fn forget_change(&self, id: i64) {
        self.lock().changes.retain(|c| c.0 != id);
    }

    /// The changes due for the member in `slot`, taken.
    pub fn take_changes(&self, slot: usize) -> Vec<Change> {
        let mut st = self.lock();
        let name = st.agents[slot].name.clone();
        let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut st.changes).into_iter().partition(|c| c.4 && c.1 == name);
        st.changes = rest;
        due
    }

    /// The commit of its owner's branch when task `id` was last done.
    pub fn done_at(&self, id: i64) -> Option<String> {
        self.lock().done_at.iter().find(|(t, _)| *t == id).map(|(_, c)| c.clone())
    }

    #[cfg(test)]
    pub fn check_start(&self, id: i64, commit: &str) {
        self.queue_check(id, commit.to_owned(), String::new());
    }

    /// A new check replaces an earlier check of the same task.
    pub(crate) fn queue_check(&self, id: i64, commit: String, owner: String) -> Arc<Check> {
        let mut st = self.lock();
        st.forget_check(id);
        let check = Arc::new(Check {
            id,
            commit,
            owner,
            at: Instant::now(),
            ready: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            progress: Default::default(),
        });
        st.checking.push(check.clone());
        check
    }

    pub(crate) fn first_check(&self, check: &Arc<Check>) -> bool {
        self.lock().checking.iter().find(|c| c.ready.load(Ordering::Acquire)).is_some_and(|first| Arc::ptr_eq(first, check))
    }

    pub(crate) fn lock_check_result(&self, stop: impl Fn() -> bool) -> Option<MutexGuard<'_, ()>> {
        self.lock_until(&self.check_result, stop)
    }

    pub(crate) fn finish_check(&self, check: &Arc<Check>) -> bool {
        let mut st = self.lock();
        let at = st.checking.iter().position(|c| Arc::ptr_eq(c, check));
        at.map(|i| st.checking.remove(i)).is_some()
    }

    #[cfg(test)]
    pub fn check_end(&self, id: i64, commit: &str) -> bool {
        let mut st = self.lock();
        let at = st.checking.iter().position(|c| c.id == id && c.commit == commit);
        at.map(|i| st.checking.remove(i)).is_some()
    }

    /// Task `id` was dropped or redelivered. Stop its old check silently.
    pub fn forget_check(&self, id: i64) {
        self.lock().forget_check(id);
    }

    /// The person's /stop, not an internal interrupt of a member's turn.
    /// It also ends a member's own `collab verify` or `collab code`.
    pub(crate) fn stop_checks(&self, names: &[String]) {
        self.verifies.stop(names);
        self.code_questions.stop(names);
        let all = names.iter().any(|n| n == "all");
        for c in &self.lock().checking {
            if all || names.contains(&c.owner) {
                c.cancelled.store(true, Ordering::Release);
            }
        }
    }

    /// Whether task `id`'s check still runs.
    pub fn checking(&self, id: i64) -> bool {
        self.lock().checking.iter().any(|c| c.id == id)
    }

    pub(crate) fn part_evidence(&self, parent: i64, shot: bool) -> stoolap::Result<Option<i64>> {
        let st = self.lock();
        // A delivery without a reviewer can be done before its check passes.
        st.session.part_evidence(parent, shot, |id| !st.checking.iter().any(|c| c.id == id))
    }

    /// A running or queued check of the commit cannot be skipped by ready.
    pub(crate) fn checking_commit(&self, commit: &str) -> Option<i64> {
        self.lock().checking.iter().find(|c| c.commit == commit).map(|c| c.id)
    }

    /// The checks running now: each task, since when and how far its
    /// nextest run has got.
    pub fn checks(&self) -> Vec<(i64, std::time::Instant, Option<Progress>)> {
        self.lock().checking.iter().map(|c| (c.id, c.at, *c.progress.lock().unwrap_or_else(|e| e.into_inner()))).collect()
    }

    /// Task `id`'s check of `commit` got this far; the screen is drawn again.
    pub(crate) fn check_progress(&self, id: i64, commit: &str, progress: Option<Progress>) {
        if let Some(c) = self.lock().checking.iter().find(|c| c.id == id && c.commit == commit) {
            *c.progress.lock().unwrap_or_else(|e| e.into_inner()) = progress;
        }
        self.redraw();
    }

    /// The commit of member `name`'s branch last approved, if any.
    pub fn approved_at(&self, name: &str) -> Option<String> {
        self.lock().approved.iter().find(|(n, _)| n == name).map(|(_, c)| c.clone())
    }

    /// The branches marked ready, in the order they were marked.
    pub fn ready(&self) -> Vec<(String, String)> {
        self.lock().ready.clone()
    }
}

impl State {
    fn kept_approval(&mut self, name: &str, commit: &str) {
        self.approved.retain(|(n, _)| n != name);
        self.approved.push((name.to_owned(), commit.to_owned()));
    }

    fn forget_check(&mut self, id: i64) {
        self.checking.retain(|c| {
            if c.id == id {
                c.cancelled.store(true, Ordering::Release);
            }
            c.id != id
        });
    }
}
