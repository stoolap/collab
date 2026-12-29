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

//! What a task waits for (another task, a pull request or an answer), and
//! the wakes for open tasks that no one took.

use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TaskWait {
    Task(i64),
    Reply(i64),
    HeldReply { question: i64, reply: Option<i64> },
}

pub(crate) const WAIT_RELEASE: &str = "task.wait.release";
pub(crate) const WAIT_REPLY: &str = "task.wait.reply";
pub(crate) const PR_WAIT_CHANGE: &str = "task.wait.pr";
pub(crate) const IDLE_TASK_WAKE: &str = "task.idle.wake";
pub(crate) const IDLE_TASK_ADVISOR: &str = "task.idle.advisor";

#[derive(Debug)]
pub(crate) struct WaitTarget {
    pub id: i64,
    pub status: String,
    pub no_commit: bool,
    pub pr: Option<i64>,
    pub sha: Option<String>,
    pub checking: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum PrObservation<'a> {
    Open,
    Closed,
    Different(&'a str),
    Error(&'a str),
}

pub(crate) struct PrWait {
    pub pr: i64,
    pub label: String,
    pub closed: bool,
    pub commits: Option<(String, String)>,
}

pub(crate) type PrWaits = std::collections::BTreeMap<i64, PrWait>;

impl TaskWait {
    pub(super) fn fields(self) -> (Option<i64>, Option<i64>, bool) {
        match self {
            Self::Task(id) => (Some(id), None, false),
            Self::Reply(id) => (None, Some(id), false),
            Self::HeldReply { question, .. } => (None, Some(question), true),
        }
    }

    pub(crate) fn reason(self, person: &str) -> String {
        match self {
            Self::Task(id) => format!("Waiting for task {id} to merge"),
            Self::Reply(id) | Self::HeldReply { question: id, reply: None } => format!("Waiting for {person}’s answer to #{id}"),
            Self::HeldReply { reply: Some(id), .. } => format!("Reply #{id} received; task stays held"),
        }
    }
}

pub(super) const SET_WAIT: &str = "INSERT INTO task_waits (task, target_task, question, hold_after_reply) VALUES ($1, $2, $3, $4) \
                        ON CONFLICT (task) DO UPDATE SET target_task = $2, question = $3, hold_after_reply = $4, reply = NULL";
pub(super) const CLEAR_PR_OBSERVATION: &str = "DELETE FROM pr_task_observations WHERE task = $1";

impl Session {
    pub(crate) fn task_wait(&self, id: i64) -> Result<Option<TaskWait>> {
        let mut rows = self.db.query("SELECT target_task, question, hold_after_reply, reply FROM task_waits WHERE task = $1", (id,))?;
        rows.next().transpose().and_then(|row| row.map(|r| Ok(wait_from(r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).transpose().map(Option::flatten))
    }

    pub(crate) fn set_task_wait(&self, id: i64, wait: TaskWait) -> Result<()> {
        let (target, question, hold) = wait.fields();
        let mut tx = self.db.begin()?;
        tx.execute(CLEAR_PR_OBSERVATION, (id,))?;
        tx.execute(SET_WAIT, (id, target, question, hold))?;
        tx.commit()
    }

    pub(crate) fn clear_task_wait(&self, id: i64) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute(CLEAR_PR_OBSERVATION, (id,))?;
        tx.execute("DELETE FROM task_waits WHERE task = $1", (id,))?;
        tx.commit()
    }

    /// A path from the proposed target back to the waiting task would deadlock it.
    pub(crate) fn wait_cycle(&self, id: i64, target: i64, new_parent: Option<i64>) -> Result<bool> {
        let mut next = vec![target];
        let mut seen = std::collections::HashSet::new();
        while let Some(n) = next.pop() {
            if n == id || Some(n) == new_parent {
                return Ok(true);
            }
            if seen.insert(n) {
                if let Some(TaskWait::Task(target)) = self.task_wait(n)? {
                    next.push(target);
                }
                self.parts(n, &mut next)?;
            }
        }
        Ok(false)
    }

    pub(crate) fn waited_tasks(&self) -> Result<Vec<WaitTarget>> {
        self.db.query("SELECT DISTINCT t.id, t.status, t.no_commit, t.pr, t.done_at, t.check_commands IS NOT NULL AND NOT t.check_passed FROM task_waits w JOIN tasks t ON t.id = w.target_task", ())?
            .map(|r| {
                let r = r?;
                Ok(WaitTarget { id: r.get(0)?, status: r.get(1)?, no_commit: r.get::<Option<bool>>(2)?.unwrap_or(false), pr: r.get(3)?, sha: r.get(4)?, checking: r.get::<Option<bool>>(5)?.unwrap_or(false) })
            }).collect()
    }

    pub(crate) fn wait_target(&self, id: i64) -> Result<Option<WaitTarget>> {
        self.db
            .query("SELECT status, no_commit, pr, done_at, check_commands IS NOT NULL AND NOT check_passed FROM tasks WHERE id = $1", (id,))?
            .next()
            .map(|r| {
                let r = r?;
                Ok(WaitTarget {
                    id,
                    status: r.get(0)?,
                    no_commit: r.get::<Option<bool>>(1)?.unwrap_or(false),
                    pr: r.get(2)?,
                    sha: r.get(3)?,
                    checking: r.get::<Option<bool>>(4)?.unwrap_or(false),
                })
            })
            .transpose()
    }

    pub(crate) fn message_at(&self, id: i64) -> Result<Option<(String, String, String)>> {
        self.db
            .query("SELECT author, kind, body FROM messages WHERE id = $1", (id,))?
            .next()
            .map(|r| {
                let r = r?;
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .transpose()
    }

    pub(crate) fn wait_replies(&self, after: i64, person: &str, mut find: impl FnMut(&str) -> bool) -> Result<Option<i64>> {
        for row in self.db.query("SELECT id, body FROM messages WHERE id > $1 AND author = $2 AND kind = 'say' ORDER BY id", (after, person))? {
            let row = row?;
            if find(&row.get::<String>(1)?) {
                return Ok(Some(row.get(0)?));
            }
        }
        Ok(None)
    }

    pub(crate) fn waiting_questions(&self) -> Result<Vec<i64>> {
        self.db
            .query("SELECT DISTINCT question FROM task_waits WHERE question IS NOT NULL AND reply IS NULL ORDER BY question", ())?
            .map(|r| r?.get(0))
            .collect()
    }

    pub(crate) fn waiting_holders(&self) -> Result<Vec<i64>> {
        self.db.query("SELECT w.task FROM task_waits w JOIN tasks t ON t.id = w.task WHERE t.status = 'claimed'", ())?.map(|r| r?.get(0)).collect()
    }

    pub(crate) fn waiting_on_task(&self, task: i64) -> Result<Vec<i64>> {
        self.db.query("SELECT task FROM task_waits WHERE target_task = $1 ORDER BY task", (task,))?.map(|r| r?.get(0)).collect()
    }

    pub(crate) fn waiting_on_reply(&self, question: i64) -> Result<Vec<(i64, bool)>> {
        self.db
            .query("SELECT task, hold_after_reply FROM task_waits WHERE question = $1 AND reply IS NULL ORDER BY task", (question,))?
            .map(|r| {
                let row = r?;
                Ok((row.get(0)?, row.get::<Option<bool>>(1)?.unwrap_or(false)))
            })
            .collect()
    }

    /// Save a changed observation and its durable wakes together. An OPEN
    /// observation removes the failure without creating a wake.
    pub(crate) fn save_pr_wait(&self, target: &WaitTarget, got: PrObservation<'_>, msg: i64, body: &str, about: &About) -> Result<(bool, bool)> {
        let (Some(task), Some(pr), Some(approved)) = (about.task, target.pr, target.sha.as_deref()) else { return Ok((false, false)) };
        let mut tx = self.db.begin()?;
        let previous = tx
            .query("SELECT state, head, error FROM pr_task_observations WHERE task = $1 AND pr = $2 AND approved = $3", (task, pr, approved))?
            .next()
            .map(|r| -> Result<_> {
                let r = r?;
                Ok((r.get::<String>(0)?, r.get::<Option<String>>(1)?, r.get::<Option<String>>(2)?))
            })
            .transpose()?;
        let old = previous.as_ref().map_or(("open", None, None), |(s, h, e)| (s.as_str(), h.as_deref(), e.as_deref()));
        let new = match got {
            PrObservation::Open => ("open", None, None),
            PrObservation::Closed => ("closed", None, None),
            PrObservation::Different(head) => ("different", Some(head), None),
            PrObservation::Error(why) => (old.0, old.1, Some(why)),
        };
        if new == old {
            return Ok((false, false));
        }
        if new == ("open", None, None) {
            tx.execute(CLEAR_PR_OBSERVATION, (task,))?;
        } else {
            tx.execute(
                "INSERT INTO pr_task_observations (task, pr, approved, state, head, error) VALUES ($1, $2, $3, $4, $5, $6) \
                 ON CONFLICT (task) DO UPDATE SET pr = $2, approved = $3, state = $4, head = $5, error = $6",
                (task, pr, approved, new.0, new.1, new.2),
            )?;
        }
        let notify = match got {
            PrObservation::Open => false,
            PrObservation::Error(_) => new.2 != old.2,
            _ => (new.0, new.1) != (old.0, old.1),
        };
        if notify {
            tx.execute(
                INSERT_MESSAGE,
                (msg, SYSTEM, "task", body, about.actor.as_deref(), about.task, None::<&str>, about.step.as_deref(), about.whom.as_deref()),
            )?;
            if about.whom.is_some() {
                tx.execute("INSERT INTO ask_delivery (answer_id) VALUES ($1)", (msg,))?;
            }
        }
        tx.commit()?;
        Ok((true, notify))
    }

    /// Clear one wait or mark its first held reply. Record the notices and deliveries in the same transaction.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn finish_task_wait(
        &self,
        task: i64,
        wait: TaskWait,
        answer: Option<i64>,
        msg: i64,
        body: &str,
        notices: &[About],
        reopen: bool,
    ) -> Result<bool> {
        let mut tx = self.db.begin()?;
        let changed = match (wait, answer) {
            (TaskWait::HeldReply { question, reply: None }, Some(reply)) => tx.execute(
                "UPDATE task_waits SET reply = $3 WHERE task = $1 AND question = $2 AND hold_after_reply = TRUE AND reply IS NULL",
                (task, question, reply),
            )?,
            (TaskWait::Task(n), None) => tx.execute("DELETE FROM task_waits WHERE task = $1 AND target_task = $2", (task, n))?,
            (TaskWait::Reply(n), None) => {
                tx.execute("DELETE FROM task_waits WHERE task = $1 AND question = $2 AND COALESCE(hold_after_reply, FALSE) = FALSE", (task, n))?
            }
            (TaskWait::HeldReply { question, .. }, None) => {
                tx.execute("DELETE FROM task_waits WHERE task = $1 AND question = $2 AND hold_after_reply = TRUE", (task, question))?
            }
            _ => return Ok(false),
        };
        if changed == 0 {
            return Ok(false);
        }
        tx.execute(CLEAR_PR_OBSERVATION, (task,))?;
        if reopen {
            tx.execute("UPDATE tasks SET idle_wake = NULL WHERE id = $1 AND idle_wake IS NOT NULL", (task,))?;
        }
        for (i, about) in notices.iter().enumerate() {
            let msg = msg + i as i64;
            tx.execute(
                INSERT_MESSAGE,
                (msg, SYSTEM, "task", body, about.actor.as_deref(), Some(task), None::<&str>, about.step.as_deref(), about.whom.as_deref()),
            )?;
            if about.whom.is_some() {
                tx.execute("INSERT INTO ask_delivery (answer_id) VALUES ($1)", (msg,))?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    /// Only tasks a member can take now. A completed part does not hold its parent.
    pub(crate) fn idle_tasks(&self, now: i64) -> Result<Vec<(i64, String, bool)>> {
        let mut tasks = Vec::new();
        let candidates = self.db.query(
            "SELECT id, title, idle_wake FROM tasks WHERE status = 'open' AND owner IS NULL AND (idle_wake IS NULL OR idle_wake < 0) \
             AND (quick IS NULL OR quick = FALSE) \
             AND (due IS NULL OR due <= $1) ORDER BY id",
            (now,),
        )?;
        // Do not run wait and part lookups for an empty candidate set.
        for row in candidates {
            let row = row?;
            let id = row.get::<i64>(0)?;
            if self.task_blocked(id)? {
                continue;
            }
            tasks.push((id, row.get(1)?, row.get::<Option<i64>>(2)?.is_some()));
        }
        Ok(tasks)
    }

    pub(super) fn task_blocked(&self, id: i64) -> Result<bool> {
        Ok(self.task_wait(id)?.is_some() || self.parts.query((id,))?.next().transpose()?.is_some())
    }

    /// The hub holds the task lock from selection through this transaction.
    pub(crate) fn save_idle_task_wakes(&self, tasks: &[(i64, String, bool)], msg: i64, body: &str, members: &[&str], step: &str) -> Result<()> {
        let mut tx = self.db.begin()?;
        for (id, _, _) in tasks {
            tx.execute("UPDATE tasks SET idle_wake = $1 WHERE id = $2", (msg, *id))?;
        }
        for (i, member) in members.iter().enumerate() {
            let msg = msg + i as i64;
            tx.execute(INSERT_MESSAGE, (msg, SYSTEM, "task", body, Some(SYSTEM), None::<i64>, None::<&str>, Some(step), Some(*member)))?;
            tx.execute("INSERT INTO ask_delivery (answer_id) VALUES ($1)", (msg,))?;
        }
        tx.commit()
    }

    pub(crate) fn retry_idle_task_wake(&self, batch: i64) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute("UPDATE tasks SET idle_wake = -idle_wake WHERE idle_wake = $1 AND status = 'open'", (batch,))?;
        tx.execute("DELETE FROM ask_delivery WHERE answer_id = $1 AND writing = FALSE", (batch,))?;
        tx.commit()
    }

    pub(crate) fn idle_wake_pending(&self, id: i64) -> Result<bool> {
        Ok(self.db.query_one::<i64, _>("SELECT COUNT(*) FROM ask_delivery WHERE answer_id = $1 AND writing = FALSE", (id,))? != 0)
    }

    pub(crate) fn cancel_pending_idle_wake(&self, id: i64, unsent_batch: Option<i64>) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute("DELETE FROM ask_delivery WHERE answer_id = $1 AND writing = FALSE", (id,))?;
        if let Some(batch) = unsent_batch {
            tx.execute("UPDATE tasks SET idle_wake = NULL WHERE idle_wake = $1 AND status = 'open'", (batch,))?;
        }
        tx.commit()
    }

    pub(crate) fn pending_idle_advisor(&self) -> Result<Option<(String, i64)>> {
        let mut rows = self.db.query(
            "SELECT m.whom, m.id FROM messages m JOIN ask_delivery d ON d.answer_id = m.id \
             WHERE m.step = $1 AND d.writing = FALSE AND EXISTS (SELECT 1 FROM tasks t WHERE t.idle_wake = m.id AND t.status = 'open') \
             ORDER BY m.id DESC LIMIT 1",
            (IDLE_TASK_ADVISOR,),
        )?;
        rows.next()
            .map(|row| {
                let row = row?;
                Ok((row.get(0)?, row.get(1)?))
            })
            .transpose()
    }

    pub(crate) fn pr_waits(&self) -> Result<PrWaits> {
        let mut rows = self.db.query(
            "SELECT w.task, target.pr, o.state, o.approved, o.head FROM task_waits w \
             JOIN tasks target ON target.id = w.target_task \
             LEFT JOIN pr_task_observations o ON o.task = w.task AND o.pr = target.pr AND o.approved = target.done_at \
             WHERE target.pr IS NOT NULL AND target.status IN ('review', 'done')",
            (),
        )?;
        let mut waits = PrWaits::new();
        while rows.advance() {
            let row = rows.current_row();
            let pr = int(row, 1);
            let closed = text(row, 2) == "closed";
            let commits = if text(row, 2) == "different" {
                let short = |i| text(row, i).chars().take(7).collect();
                Some((short(3), short(4)))
            } else {
                None
            };
            let label = if closed {
                format!("PR #{pr} closed without a merge")
            } else if commits.is_some() {
                format!("PR #{pr} merged a different commit")
            } else {
                format!("waits for PR #{pr} to merge")
            };
            waits.insert(int(row, 0), PrWait { pr, label, closed, commits });
        }
        if let Some(error) = rows.error() {
            return Err(error);
        }
        Ok(waits)
    }
}

pub(super) fn clear_task_wait(tx: &mut stoolap::ApiTransaction, id: i64) -> Result<()> {
    tx.execute(CLEAR_PR_OBSERVATION, (id,))?;
    tx.execute("DELETE FROM pr_task_observations WHERE task IN (SELECT task FROM task_waits WHERE target_task = $1)", (id,))?;
    // Giving work back changes the owner, not a hold set for the author.
    tx.execute(
        "DELETE FROM task_waits WHERE task = $1 AND (COALESCE(hold_after_reply, FALSE) = FALSE OR NOT EXISTS (SELECT 1 FROM tasks WHERE id = $1 AND status = 'open'))",
        (id,),
    )?;
    Ok(())
}

pub(super) fn wait_from(target: Option<i64>, question: Option<i64>, hold: Option<bool>, reply: Option<i64>) -> Option<TaskWait> {
    target
        .map(TaskWait::Task)
        .or_else(|| question.map(|question| if hold == Some(true) { TaskWait::HeldReply { question, reply } } else { TaskWait::Reply(question) }))
}
