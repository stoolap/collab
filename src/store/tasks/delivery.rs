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

//! A task's deliveries and reviews: its dones, their commits, checks and
//! evidence, and each review's verdict.

use super::*;

pub(crate) const NO_COMMIT_END: &str = "\nIt is done; it made no commit, so nothing of it merges.";
pub(crate) const NO_COMMIT_CHECK_END: &str = "it made no commit, so nothing of it merges";
pub(crate) const PR_APPROVAL_START: &str = "\nIt is done; PR #";
pub(crate) const PR_APPROVAL_END: &str = " merges on GitHub, not with ready.";

/// Detect a no-commit finish from its notice, not the task's current state.
pub(crate) fn finished_without_commit(step: &str, sha: &str, body: &str) -> bool {
    match step {
        "review.approve" => sha.is_empty() && body.ends_with(NO_COMMIT_END),
        "check.alone" => body.ends_with(NO_COMMIT_CHECK_END),
        "done.alone" => sha.is_empty(),
        _ => false,
    }
}

/// The commands (or the preparation error) saved with a delivery.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum DeliveryCommands {
    Commands { project: Option<String>, accept: String },
    Unreadable(String),
}

pub(crate) struct DeliveryCheck {
    pub sha: String,
    pub commands: String,
    pub passed: bool,
}

#[derive(Debug)]
pub(crate) struct PrDelivery {
    pub branch: String,
    pub base: String,
    pub head: String,
    pub stat: String,
}

impl PrDelivery {
    pub(crate) fn range(&self) -> String {
        format!("{}...{}", self.base, self.head)
    }
}

/// The number of the delivery that an UPDATE of tasks makes. A reopened task
/// has none, but its receipts keep the earlier numbers.
pub(in crate::store) const NEXT_DELIVERY: &str = "COALESCE(delivery, (SELECT MAX(r.delivery) FROM receipts r WHERE r.task = tasks.id), 0) + 1";
pub(in crate::store) const PASS_DELIVERY: &str =
    "UPDATE tasks SET check_passed = true WHERE id = $1 AND delivery = $2 AND check_sha = $3 AND status IN ('review', 'done')";
pub(in crate::store) const SET_APPROVED: &str = "INSERT INTO agents (name, approved) VALUES ($1, $2) ON CONFLICT (name) DO UPDATE SET approved = $2";

impl Session {
    pub fn set_done_at(&self, id: i64, commit: &str) -> Result<()> {
        self.set_done_at.execute((commit, id))?;
        Ok(())
    }

    /// Whether task `id` was last done with no commit.
    pub fn no_commit(&self, id: i64) -> Result<bool> {
        let mut rows = self.no_commit.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(false), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_boolean).unwrap_or(false))
    }

    pub fn set_approved(&self, name: &str, commit: &str) -> Result<()> {
        self.set_approved.execute((name, commit))?;
        Ok(())
    }

    /// The commits kept across restarts: each member's last approved one
    /// and each task's done one.
    pub fn commits(&self, approved: &mut Vec<(String, String)>, done_at: &mut Vec<(i64, String)>) -> Result<()> {
        let mut rows = self.approved.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            approved.push((text(r, 0).to_owned(), text(r, 1).to_owned()));
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        let mut rows = self.done_ats.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            done_at.push((int(r, 0), text(r, 1).to_owned()));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Whether task `id`'s check passed since its last done: one done with
    /// no commit checks main, which a pass of an earlier done may name too.
    pub fn passed_since_done(&self, id: i64) -> Result<bool> {
        let mut rows = self.passed_since_done.query((id,))?;
        let any = rows.advance();
        rows.error().map_or(Ok(any), Err)
    }

    pub fn passed(&self, id: i64, sha: &str) -> Result<bool> {
        let mut rows = self.passed.query((id, sha))?;
        let any = rows.advance();
        rows.error().map_or(Ok(any), Err)
    }

    /// None means that the task predates delivery records.
    pub(crate) fn delivery(&self, id: i64) -> Result<Option<(i64, Option<DeliveryCheck>)>> {
        let mut rows = self.delivery.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        let Some(number) = r.get(0).and_then(Value::as_int64) else { return Ok(None) };
        let check = r.get(1).and_then(Value::as_str).map(|sha| DeliveryCheck {
            sha: sha.to_owned(),
            commands: text(r, 2).to_owned(),
            passed: r.get(3).and_then(Value::as_boolean).unwrap_or(false),
        });
        Ok(Some((number, check)))
    }

    /// Records a legacy or carried check before its worker can start.
    pub(crate) fn arm_check(&self, id: i64, sha: &str, commands: &str, rebased: bool, receipt: &ReceiptRows) -> Result<i64> {
        let mut tx = self.db.begin()?;
        tx.execute(
            &format!(
                "UPDATE tasks SET delivery = {NEXT_DELIVERY}, check_sha = $2, check_commands = $3, check_passed = false, \
                 done_at = CASE WHEN $4 THEN $2 ELSE done_at END WHERE id = $1"
            ),
            (id, sha, commands, rebased),
        )?;
        receipts::open(&mut tx, id, receipt)?;
        receipts::carry_given(&mut tx, id, sha, receipt.tree)?;
        tx.commit()?;
        self.delivery(id)?.map(|(number, _)| number).ok_or_else(|| stoolap::Error::internal(format!("No delivery for task {id}")))
    }

    pub(crate) fn pass_delivery(&self, id: i64, number: i64, sha: &str, approve: Option<&str>) -> Result<bool> {
        let Some(owner) = approve else { return Ok(self.pass_delivery.execute((id, number, sha))? == 1) };
        let mut tx = self.db.begin()?;
        if tx.execute(PASS_DELIVERY, (id, number, sha))? != 1 {
            tx.rollback()?;
            return Ok(false);
        }
        tx.execute(SET_APPROVED, (owner, sha))?;
        tx.commit()?;
        Ok(true)
    }

    /// A recorded check can be pending even when the task has no reviewer.
    pub(crate) fn pending_deliveries(&self) -> Result<Vec<(i64, String, Option<String>)>> {
        let mut rows = self.db.query(
            "SELECT id, owner, CASE WHEN status = 'review' THEN reviewer END FROM tasks \
             WHERE status IN ('review', 'done') AND delivery IS NOT NULL AND check_sha IS NOT NULL AND check_passed = false",
            (),
        )?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned)));
        }
        rows.error().map_or(Ok(out), Err)
    }

    pub(crate) fn pending_branch_check(&self, owner: &str, sha: &str) -> Result<Option<i64>> {
        let mut rows = self.db.query(
            "SELECT id FROM tasks WHERE owner = $1 AND check_sha = $2 AND no_commit = false AND check_passed = false AND status = 'done' LIMIT 1",
            (owner, sha),
        )?;
        if rows.advance() { Ok(Some(int(rows.current_row(), 0))) } else { rows.error().map_or(Ok(None), Err) }
    }

    pub(crate) fn legacy_solo_checks(&self) -> Result<Vec<(i64, String)>> {
        let mut rows = self.db.query(
            "SELECT t.id, t.owner FROM tasks t WHERE t.status = 'done' AND t.no_commit = true AND t.delivery IS NULL AND EXISTS \
             (SELECT 1 FROM messages d WHERE d.task = t.id AND d.kind = 'done' AND d.step = 'done.check' AND d.whom IS NULL \
             AND d.id = (SELECT MAX(id) FROM messages WHERE kind = 'done' AND task = t.id) \
             AND NOT EXISTS (SELECT 1 FROM messages p WHERE p.task = t.id AND p.step = 'check.alone' AND p.id > d.id))",
            (),
        )?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned()));
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Whether a done of task `id` gave a shot.
    pub fn shot_given(&self, id: i64) -> Result<bool> {
        let mut rows = self.shot_given.query((id, "%\nshot: %"))?;
        let any = rows.advance();
        rows.error().map_or(Ok(any), Err)
    }

    /// Whether `author` measured anything on task `id`.
    pub fn measured(&self, id: i64, author: &str) -> Result<bool> {
        let mut rows = self.measured.query((id, author))?;
        let any = rows.advance();
        rows.error().map_or(Ok(any), Err)
    }

    /// The first done child with the requested evidence that passes `eligible`.
    pub fn part_evidence(&self, parent: i64, shot: bool, eligible: impl Fn(i64) -> bool) -> Result<Option<i64>> {
        let mut rows = if shot { self.part_shots.query((parent, "%\nshot: %"))? } else { self.part_metrics.query((parent,))? };
        while rows.advance() {
            let id = int(rows.current_row(), 0);
            if eligible(id) {
                return Ok(Some(id));
            }
        }
        rows.error().map_or(Ok(None), Err)
    }

    /// Finishes a claimed task, or a done one again: it waits for
    /// `reviewer`'s review, or is done when there is no reviewer.
    pub fn done(&self, id: i64, owner: &str, note: Option<&str>, reviewer: Option<&str>, title: &mut String) -> Result<Option<Refusal>> {
        self.done_as(id, owner, note, reviewer, false, None, title)
    }

    /// [`Self::done`], with `no_commit`: the task made no commit, so it
    /// keeps no done commit; else `at`, its done commit, is kept in the
    /// same write, so no review opens without it.
    #[allow(clippy::too_many_arguments)]
    pub fn done_as(
        &self,
        id: i64,
        owner: &str,
        note: Option<&str>,
        reviewer: Option<&str>,
        no_commit: bool,
        at: Option<&str>,
        title: &mut String,
    ) -> Result<Option<Refusal>> {
        self.done_delivery(id, owner, note, reviewer, no_commit, at, None, None, None, false, false, title)
    }

    /// `delivery` is absent for callers that do not submit product checks;
    /// an accepted server delivery supplies it even when no check is needed:
    /// its check's commit and commands, if any, and its receipt.
    /// Save the PR target with the delivery, before a check can resume.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn done_delivery(
        &self,
        id: i64,
        owner: &str,
        note: Option<&str>,
        reviewer: Option<&str>,
        no_commit: bool,
        at: Option<&str>,
        delivery: Option<(Option<(&str, &str)>, &ReceiptRows)>,
        pr: Option<i64>,
        target: Option<&PrDelivery>,
        offer_check: bool,
        ordinary_review: bool,
        title: &mut String,
    ) -> Result<Option<Refusal>> {
        let status = if reviewer.is_some() { "review" } else { "done" };
        let (sha, commands) = delivery.and_then(|(check, _)| check).unzip();
        let args = (note, id, owner, status, reviewer, no_commit, at, delivery.is_some(), sha, commands, pr, ordinary_review);
        self.task_change_without_wait(&self.done, args, id, title, |tx| {
            if let Some(at) = at.filter(|_| offer_check) {
                tx.execute("INSERT INTO project_check_offer (id, state, sha) VALUES (1, 'pending', $1) ON CONFLICT (id) DO NOTHING", (at,))?;
            }
            if let Some(t) = target {
                tx.execute(
                    "INSERT INTO pr_deliveries (task, delivery, target, base, head, stat) \
                     SELECT id, delivery, $2, $3, $4, $5 FROM tasks WHERE id = $1",
                    (id, t.branch.as_str(), t.base.as_str(), t.head.as_str(), t.stat.as_str()),
                )?;
            }
            delivery.map_or(Ok(()), |(_, receipt)| receipts::open(tx, id, receipt))
        })
    }

    pub(crate) fn pr_delivery(&self, id: i64) -> Result<Option<PrDelivery>> {
        self.db
            .query(
                "SELECT p.target, p.base, p.head, p.stat FROM pr_deliveries p JOIN tasks t ON t.id = p.task AND t.delivery = p.delivery WHERE t.id = $1",
                (id,),
            )?
            .next()
            .transpose()?
            .map(|r| Ok(PrDelivery { branch: r.get(0)?, base: r.get(1)?, head: r.get(2)?, stat: r.get(3)? }))
            .transpose()
    }

    /// The body of task `id`'s newest approval; empty without one.
    pub fn approval(&self, id: i64) -> Result<String> {
        let mut rows = self.approval.query((id,))?;
        let mut newest = (0, String::new());
        while rows.advance() {
            let r = rows.current_row();
            if int(r, 0) > newest.0 {
                newest = (int(r, 0), text(r, 1).to_owned());
            }
        }
        rows.error().map_or(Ok(newest.1), Err)
    }

    /// The body of task `id`'s newest done notice and whom it woke.
    pub fn done_notice(&self, id: i64) -> Result<Option<(String, Option<String>)>> {
        let mut rows = self.done_notice.query((id,))?;
        let mut newest = (0, None);
        while rows.advance() {
            let r = rows.current_row();
            if int(r, 0) > newest.0 {
                newest = (int(r, 0), Some((text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned))));
            }
        }
        rows.error().map_or(Ok(newest.1), Err)
    }

    /// The tasks `reviewer` is to review: id, owner and the commit done, if any.
    pub fn reviews_of(&self, reviewer: &str, out: &mut Vec<(i64, String, Option<String>)>) -> Result<()> {
        let mut rows = self.reviews_of.query((reviewer,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned)));
        }
        rows.error().map_or(Ok(()), Err)
    }

    pub fn set_reviewer(&self, id: i64, reviewer: Option<&str>) -> Result<()> {
        self.set_reviewer.execute((reviewer, id))?;
        Ok(())
    }

    /// The task `owner` finished last, if any: its newest done one (done_at
    /// is a commit, no time to order by).
    pub fn last_done(&self, owner: &str) -> Result<Option<i64>> {
        let mut rows = self.last_done.query((owner,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_int64))
    }

    /// The task `owner` finished at commit `sha` (a full id), else the one
    /// it finished last: a merge names the task its commit is from. Say
    /// whether it is quick only when the commit matches the task exactly.
    pub(crate) fn done_with(&self, owner: &str, sha: &str) -> Result<(Option<i64>, bool)> {
        let mut rows = self.done_with.query((owner, sha))?;
        if rows.advance() {
            let row = rows.current_row();
            return Ok((row.get(0).and_then(Value::as_int64), row.get(1).and_then(Value::as_boolean).unwrap_or(false)));
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        self.last_done(owner).map(|id| (id, false))
    }

    /// Who sent task `id` back, when its last member's review did: that
    /// reviewer read its change, so a fix shows it only what changed since.
    /// With the commit it sent back and the review's message.
    pub fn sent_back_by(&self, id: i64) -> Result<Option<SentBack>> {
        let mut rows = self.last_review.query((id, SYSTEM))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        if text(r, 1) != "review.back" {
            return Ok(None);
        }
        let sha = r.get(2).and_then(Value::as_str).map(str::to_owned);
        Ok(Some(SentBack { by: text(r, 0).to_owned(), sha, msg: int(r, 3) }))
    }

    /// Ends the review of task `id`: approved it is done, else it goes back
    /// to its owner. False when it was not in review.
    pub fn review(&self, id: i64, approved: bool, note: &str) -> Result<bool> {
        let status = if approved { "done" } else { "claimed" };
        Ok(self.review.execute((status, note, id))? == 1)
    }

    /// Keep the reviewed delivery, not the last attempted delivery. A failed
    /// check may return the task again without a member looking at it.
    pub(crate) fn send_back(&self, id: i64, note: &str, reviewer: &str, sha: Option<&str>, criteria: &str) -> Result<()> {
        let delivery = self.delivery(id)?.map_or(0, |(n, _)| n);
        let mut tx = self.db.begin()?;
        tx.execute("UPDATE tasks SET status = 'claimed', note = $2 WHERE id = $1 AND status = 'review'", (id, note))?;
        tx.execute(
            "INSERT INTO review_bases (task, delivery, reviewer, sha, criteria) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (task) DO UPDATE SET delivery = $2, reviewer = $3, sha = $4, criteria = $5, next_sha = NULL, next_command = NULL, next_paths = NULL",
            (id, delivery, reviewer, sha, criteria),
        )?;
        tx.commit()
    }
}
