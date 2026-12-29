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

//! A session's task, plan and review queries: the board, claims, dones,
//! reviews and the commits and checks kept for them.

use super::*;
use crate::text::local_time;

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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PlanStep {
    Review,
    User,
    Member,
    Back,
    Approved,
    Replaced(i64),
    Cancelled,
    Unknown,
}

pub(crate) struct PlanState {
    pub author: String,
    pub step: PlanStep,
    pub raw: String,
    pub reviewer: Option<String>,
}

impl PlanStep {
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "plan.review" => Self::Review,
            "plan.user" => Self::User,
            PLAN_MEMBER => Self::Member,
            "plan.back" => Self::Back,
            "plan.approved" => Self::Approved,
            "plan.cancelled" => Self::Cancelled,
            _ => s.strip_prefix("plan.replaced:").and_then(|id| id.parse().ok()).map_or(Self::Unknown, Self::Replaced),
        }
    }

    pub(crate) fn active(self) -> bool {
        matches!(self, Self::Review | Self::User | Self::Member | Self::Back)
    }

    pub(crate) fn can_cancel(self) -> bool {
        matches!(self, Self::Review | Self::User | Self::Back)
    }

    pub(crate) fn closed_message(self) -> Option<String> {
        match self {
            Self::Replaced(id) => Some(format!("Replaced by plan #{id}.")),
            Self::Cancelled => Some("Plan cancelled. No work will start.".into()),
            _ => None,
        }
    }
}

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
pub(crate) const QUICK_TAKEN: &str = "task.quick.taken";
pub(crate) const DROP_QUICK: &str = "drop.quick";
const QUICK_QUEUE: &str = "status = 'open' AND owner IS NULL AND quick = TRUE";

/// The commands (or the preparation error) saved with a delivery.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum DeliveryCommands {
    Commands { project: Option<String>, accept: String },
    Unreadable(String),
}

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
    fn fields(self) -> (Option<i64>, Option<i64>, bool) {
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

const SET_WAIT: &str = "INSERT INTO task_waits (task, target_task, question, hold_after_reply) VALUES ($1, $2, $3, $4) \
                        ON CONFLICT (task) DO UPDATE SET target_task = $2, question = $3, hold_after_reply = $4, reply = NULL";
const CLEAR_PR_OBSERVATION: &str = "DELETE FROM pr_task_observations WHERE task = $1";

pub(crate) struct TaskNotice<'a> {
    pub task: i64,
    pub step: &'a str,
    pub sha: &'a str,
    pub body: &'a str,
    pub title: &'a str,
    pub owner: &'a str,
}

const TASK_NOTICES: &str = "SELECT m.task, m.step, m.sha, \
    CASE WHEN m.step IN ('review.approve', 'check.alone') THEN m.body END, t.title, \
    COALESCE(CASE WHEN m.step IN ('review.approve', 'review.back') THEN m.whom ELSE m.actor END, t.owner, t.author) \
    FROM messages m JOIN tasks t ON t.id = m.task \
    WHERE m.id BETWEEN $1 AND $2 AND m.author = 'collab' AND \
    m.step IN ('merge.ok', 'review.back', 'check.back', 'review.approve', 'done.alone', 'check.alone', 'drop.drop', 'drop.quick') ORDER BY m.id DESC";

pub(crate) struct TapeNotice {
    pub task: i64,
    pub at: i64,
    pub kind: String,
    pub step: String,
    pub body: String,
    pub actor: String,
    pub title: String,
    pub parent: Option<i64>,
    pub has_parts: bool,
    pub no_commit: bool,
    pub reviewer: String,
}

const TAPE_NOTICES: &str = "SELECT m.task, m.at, m.kind, m.step, \
    CASE WHEN m.step IN ('review.back', 'check.back', 'check.fail') OR (m.kind = 'claim' AND m.actor IS NULL) THEN m.body END, m.actor, t.title, t.parent, \
    EXISTS (SELECT 1 FROM tasks part WHERE part.parent = t.id), t.no_commit, m.whom \
    FROM messages m JOIN tasks t ON t.id = m.task WHERE m.author = 'collab' AND \
    (m.kind IN ('claim', 'done', 'check', 'review', 'merge', 'drop') OR \
    (m.kind = 'task' AND (m.step IS NULL OR m.step IN ('task.rename', 'task.edit'))))";

fn append_criterion(list: &mut String, line: &str) {
    if !list.lines().any(|l| l == line) {
        if !list.is_empty() {
            list.push('\n');
        }
        list.push_str(line);
    }
}

/// A task as `collab scratch` asks of it: whether its directory can go.
#[derive(Debug, PartialEq)]
pub struct TaskState {
    pub id: i64,
    pub status: String,
    pub no_commit: bool,
    pub done_at: Option<String>,
}

/// The tasks of `ids`, one read by primary key; a task not in the table
/// is not in the answer.
pub fn task_states(db: &Database, ids: &[i64]) -> Result<Vec<TaskState>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
    let sql = format!("SELECT id, status, no_commit, done_at FROM tasks WHERE id IN ({list})");
    db.query(&sql, ())?
        .map(|row| {
            let row = row?;
            Ok(TaskState { id: row.get(0)?, status: row.get(1)?, no_commit: row.get::<Option<bool>>(2)?.unwrap_or(false), done_at: row.get(3)? })
        })
        .collect()
}

pub(crate) struct DeliveryCheck {
    pub sha: String,
    pub commands: String,
    pub passed: bool,
}

/// A quick task to save ([`Session::save_quick`]).
pub(crate) struct NewQuick<'a> {
    pub title: &'a str,
    pub parent: Option<i64>,
    pub follows: Option<i64>,
    pub accept: &'a str,
    pub source: Option<&'a str>,
}

/// The task that a task follows: [`follows_line`] reads its row.
pub(super) const FOLLOWED: &str = "SELECT f.id, f.title FROM tasks t JOIN tasks f ON f.id = t.follows WHERE t.id = $1";

/// What the member that takes a task reads about the task it follows.
pub(super) fn follows_line(row: &Row) -> String {
    let (id, title) = (int(row, 0), text(row, 1));
    format!("This task follows task {id}: {title}. `query` shows the note and the messages of task {id}.")
}

pub(crate) struct QuickRequest {
    pub title: String,
    pub accept: Option<String>,
    pub source: Option<String>,
}

/// The number of the delivery that an UPDATE of tasks makes. A reopened task
/// has none, but its receipts keep the earlier numbers.
pub(super) const NEXT_DELIVERY: &str = "COALESCE(delivery, (SELECT MAX(r.delivery) FROM receipts r WHERE r.task = tasks.id), 0) + 1";
pub(super) const PASS_DELIVERY: &str =
    "UPDATE tasks SET check_passed = true WHERE id = $1 AND delivery = $2 AND check_sha = $3 AND status IN ('review', 'done')";
pub(super) const SET_APPROVED: &str = "INSERT INTO agents (name, approved) VALUES ($1, $2) ON CONFLICT (name) DO UPDATE SET approved = $2";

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

    fn task_blocked(&self, id: i64) -> Result<bool> {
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

    /// Task notices in a catch-up's older page, newest first. The message gives
    /// the owner at that point; the task row supplies its title.
    pub(crate) fn task_notices(&self, first: i64, last: i64, mut each: impl FnMut(TaskNotice<'_>)) -> Result<()> {
        let mut rows = self.db.query(TASK_NOTICES, (first, last))?;
        while rows.advance() {
            let r = rows.current_row();
            each(TaskNotice { task: int(r, 0), step: text(r, 1), sha: text(r, 2), body: text(r, 3), title: text(r, 4), owner: text(r, 5) });
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// On opening a day, include earlier stages for tasks that moved in the day or are still held.
    /// Later reads use the last message ID rather than rebuilding the day.
    pub(crate) fn tape_notices(&self, start: chrono::DateTime<chrono::Utc>, after: Option<i64>, through: i64, mut each: impl FnMut(TapeNotice)) -> Result<()> {
        let mut rows = if let Some(id) = after {
            self.db.query(&format!("{TAPE_NOTICES} AND m.id > $1 AND m.id <= $2 ORDER BY m.id"), (id, through))?
        } else {
            self.db.query(
                &format!(
                    "{TAPE_NOTICES} AND m.id <= $2 AND t.id IN (\
                     SELECT task FROM messages WHERE at >= $1 AND author = 'collab' AND task IS NOT NULL \
                     UNION SELECT id FROM tasks WHERE status IN ('claimed', 'review') \
                     UNION SELECT a.task FROM messages a JOIN tasks approved ON approved.id = a.task \
                     WHERE a.at < $1 AND a.step IN ('review.approve', 'done.alone', 'check.alone') \
                     AND approved.status = 'done' AND approved.no_commit IS NOT TRUE \
                     AND a.id > COALESCE((SELECT MAX(merged.id) FROM messages merged \
                     WHERE merged.at < $1 AND merged.step = 'merge.ok' AND merged.actor = approved.owner), 0)) ORDER BY m.id"
                ),
                (Value::Timestamp(start), through),
            )?
        };
        while rows.advance() {
            let r = rows.current_row();
            let Some(at) = r.get(1).and_then(Value::as_timestamp) else { continue };
            let flag = |column| r.get(column).and_then(Value::as_boolean).unwrap_or(false);
            each(TapeNotice {
                task: int(r, 0),
                at: at.timestamp_millis(),
                kind: text(r, 2).to_owned(),
                step: text(r, 3).to_owned(),
                body: text(r, 4).to_owned(),
                actor: text(r, 5).to_owned(),
                title: text(r, 6).to_owned(),
                parent: r.get(7).and_then(Value::as_int64),
                has_parts: flag(8),
                no_commit: flag(9),
                reviewer: text(r, 10).to_owned(),
            });
        }
        rows.error().map_or(Ok(()), Err)
    }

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

    /// Appends the open and claimed tasks to `out`; returns how many.
    pub fn board(&self, out: &mut String) -> Result<usize> {
        self.board_for_person(out, "the user", |_| false, &PrWaits::new())
    }

    pub(crate) fn board_for_person(&self, out: &mut String, person: &str, member: impl Fn(&str) -> bool, pr_waits: &PrWaits) -> Result<usize> {
        Self::write_board(self.board.query(())?, out, person, member, pr_waits)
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

    /// Appends the stopped group's board without initializing a session.
    pub(crate) fn offline_board(db: &Database, out: &mut String) -> Result<()> {
        // A join on a missing table need not return TableNotFound.
        if !db.table_exists("task_waits")? {
            return Err(stoolap::Error::TableNotFound("task_waits".into()));
        }
        let mut board = String::new();
        let pr_waits = PrWaits::new();
        // a store from before a column takes the next older query
        let mut older = [BOARD_BEFORE_FOLLOWS, BOARD_LEGACY].into_iter();
        let mut sql = BOARD;
        loop {
            match db.query(sql, ()).and_then(|rows| Self::write_board(rows, &mut board, "the user", |_| false, &pr_waits)) {
                Err(e @ stoolap::Error::ColumnNotFound(_)) => sql = older.next().ok_or(e)?,
                result => {
                    result?;
                    break;
                }
            }
            board.clear();
        }
        let mut polls = db.query("SELECT id, question FROM polls WHERE status = 'open' ORDER BY id", ())?;
        while polls.advance() {
            let row = polls.current_row();
            // No voter is configured on the stopped group's board.
            let _ = writeln!(board, "poll {} (open, 0 of 0 voted) {}", int(row, 0), text(row, 1));
        }
        if let Some(e) = polls.error() {
            return Err(e);
        }
        if board.is_empty() {
            board.push_str("(none)\n");
        }
        out.push_str(&board);
        Ok(())
    }

    fn write_board(mut rows: Rows, out: &mut String, person: &str, member: impl Fn(&str) -> bool, pr_waits: &PrWaits) -> Result<usize> {
        let mut n = 0;
        while rows.advance() {
            let r = rows.current_row();
            n += 1;
            let _ = write!(out, "task {} ", int(r, 0));
            let status = text(r, 1);
            match (status, r.get(2).and_then(Value::as_str)) {
                ("scheduled", owner) => {
                    let at = r.get(7).and_then(Value::as_int64).map(local_time).unwrap_or_default();
                    let _ = write!(out, "(scheduled for {at}");
                    if let Some(owner) = owner {
                        let _ = write!(out, ", @{owner}");
                    }
                    out.push(')');
                }
                ("review", Some(owner)) => {
                    let _ = write!(out, "(@{owner}, in review");
                    if let Some(rv) = r.get(4).and_then(Value::as_str) {
                        let _ = write!(out, " by @{rv}");
                    }
                    out.push(')');
                }
                (_, Some(owner)) => {
                    let _ = write!(out, "(@{owner})");
                }
                (_, None) => out.push_str("(open)"),
            }
            if let Some(p) = r.get(5).and_then(Value::as_int64) {
                let _ = write!(out, " [part of {p}]");
            }
            if let Some(f) = r.get(12).and_then(Value::as_int64) {
                let _ = write!(out, " [follows {f}]");
            }
            if status == "scheduled" {
                let _ = writeln!(out, " {}", text(r, 3));
                continue;
            }
            if let Some(n) = r.get(6).and_then(Value::as_int64) {
                let _ = write!(out, " [PR #{n}]");
            }
            let _ = write!(out, " {}", text(r, 3));
            if let Some(pr) = pr_waits.get(&int(r, 0)) {
                let _ = write!(out, " · {}", pr.label);
            } else if let Some(reply) = r.get(10).and_then(Value::as_int64) {
                let author = text(r, 11);
                let _ = if member(author) {
                    write!(out, " · Reply #{reply} received; waits for @{author} to release")
                } else {
                    write!(out, " · Reply #{reply} received; waits for the user to release")
                };
            } else if let Some(wait) = wait_from(r.get(8).and_then(Value::as_int64), r.get(9).and_then(Value::as_int64), None, None) {
                let _ = write!(out, " · {}", wait.reason(person));
            }
            out.push('\n');
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        Ok(n)
    }

    pub fn add_task(&self, id: i64, title: &str, author: &str, parent: Option<i64>, accept: Option<&str>) -> Result<()> {
        self.add_task_due(id, title, author, parent, accept, None, None)
    }

    pub(crate) fn next_quick(&self) -> Result<Option<(i64, String, String)>> {
        let rows = self.db.query(&format!("SELECT id, title, accept FROM tasks WHERE {QUICK_QUEUE} ORDER BY id"), ())?;
        for row in rows {
            let row = row?;
            let id = row.get(0)?;
            if !self.task_blocked(id)? {
                return Ok(Some((id, row.get(1)?, row.get::<Option<String>>(2)?.unwrap_or_default())));
            }
        }
        Ok(None)
    }

    pub(crate) fn has_queued_quick(&self) -> Result<bool> {
        Ok(self.db.query(&format!("SELECT id FROM tasks WHERE {QUICK_QUEUE} LIMIT 1"), ())?.next().transpose()?.is_some())
    }

    pub(crate) fn is_queued_quick(&self, id: i64) -> Result<bool> {
        Ok(self.db.query(&format!("SELECT id FROM tasks WHERE id = $1 AND {QUICK_QUEUE}"), (id,))?.next().transpose()?.is_some())
    }

    /// Save a new task or claim a queued one in the same transaction as its notice and wake.
    pub(crate) fn save_quick(&self, msg: i64, about: &About, body: &str, task: Option<NewQuick<'_>>) -> Result<()> {
        let owner = about.whom.as_deref();
        let kind = if task.is_none() && owner.is_some() { "claim" } else { "task" };
        let status = if owner.is_some() { "claimed" } else { "open" };
        let mut tx = self.db.begin()?;
        if let Some(NewQuick { title, parent, follows, accept, source }) = task {
            tx.execute(
                "INSERT INTO tasks (id, title, author, parent, accept, review_accept, quick, status, owner, quick_source, follows) \
                 VALUES ($1, $2, $3, $4, $5, '', TRUE, $6, $7, $8, $9)",
                (about.task, title, about.actor.as_deref(), parent, accept, status, owner, source, follows),
            )?;
        } else {
            tx.execute("UPDATE tasks SET status = $1, owner = $2, quick = $3 WHERE id = $4", (status, owner, owner.map(|_| true), about.task))?;
        }
        tx.execute(INSERT_MESSAGE, (msg, SYSTEM, kind, body, about.actor.as_deref(), about.task, None::<&str>, about.step.as_deref(), owner))?;
        if owner.is_some() {
            tx.execute("INSERT INTO ask_delivery (answer_id) VALUES ($1)", (msg,))?;
        }
        tx.commit()
    }

    pub(crate) fn quick_request(&self, task: i64, owner: &str) -> Result<Option<QuickRequest>> {
        self.quick_request_for(task, Some(owner), None)
    }

    pub(crate) fn quick_review_request(&self, task: i64, reviewer: &str) -> Result<Option<QuickRequest>> {
        self.quick_request_for(task, None, Some(reviewer))
    }

    fn quick_request_for(&self, task: i64, owner: Option<&str>, reviewer: Option<&str>) -> Result<Option<QuickRequest>> {
        self.db
            .query(
                "SELECT title, accept, quick_source FROM tasks WHERE id = $1 AND quick = TRUE \
                 AND ((status = 'claimed' AND owner = $2) OR (status = 'review' AND reviewer = $3))",
                (task, owner, reviewer),
            )?
            .next()
            .map(|row| row.and_then(|r| Ok(QuickRequest { title: r.get(0)?, accept: r.get(1)?, source: r.get(2)? })))
            .transpose()
    }

    /// `false` marks a quick task that now needs ordinary review. Collab
    /// still reports its result. An ordinary task has no mark.
    pub(crate) fn quick_kind(&self, id: i64) -> Result<Option<bool>> {
        Ok(self.db.query_opt::<Option<bool>, _>("SELECT quick FROM tasks WHERE id = $1", (id,))?.flatten())
    }

    /// A scheduled task starts off the board, held for its owner if given.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_task_due(
        &self,
        id: i64,
        title: &str,
        author: &str,
        parent: Option<i64>,
        accept: Option<&str>,
        due: Option<(i64, Option<&str>)>,
        follows: Option<i64>,
    ) -> Result<()> {
        let (status, at, owner) = due.map_or(("open", None, None), |(at, owner)| ("scheduled", Some(at), owner));
        self.task_add.execute((id, title, author, parent, accept, status, at, owner, follows))?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_waiting_task(
        &self,
        id: i64,
        title: &str,
        author: &str,
        parent: Option<i64>,
        accept: Option<&str>,
        wait: TaskWait,
        follows: Option<i64>,
    ) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute(
            "INSERT INTO tasks (id, title, author, parent, accept, review_accept, follows) VALUES ($1, $2, $3, $4, $5, '', $6)",
            (id, title, author, parent, accept, follows),
        )?;
        let (target, question, hold) = wait.fields();
        tx.execute(SET_WAIT, (id, target, question, hold))?;
        tx.commit()
    }

    /// The line that names the task that task `id` follows; empty without one.
    pub(crate) fn follows_line(&self, id: i64) -> Result<String> {
        let mut rows = self.db.query(FOLLOWED, (id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        Ok(follows_line(rows.current_row()))
    }

    /// Task `id`'s acceptance criteria, one per line; empty without any.
    pub fn accept(&self, id: i64) -> Result<String> {
        let mut rows = self.task_accept.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        Ok(text(rows.current_row(), 0).to_owned())
    }

    /// Who added task `id`; empty without it.
    pub fn author(&self, id: i64) -> Result<String> {
        let mut rows = self.task_author.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        Ok(text(rows.current_row(), 0).to_owned())
    }

    /// The pull request task `id` was done as, if any.
    pub fn pr(&self, id: i64) -> Result<Option<i64>> {
        let mut rows = self.task_pr.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_int64))
    }

    /// `owner`'s last task done as a pull request: its id and the PR's.
    pub fn last_pr(&self, owner: &str) -> Result<Option<(i64, i64)>> {
        let mut rows = self.last_pr.query((owner,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((int(r, 0), int(r, 1))))
    }

    /// Commands from review. For a legacy task sent back before we kept their
    /// origin, keep all its existing commands rather than guessing which are the author's.
    pub(crate) fn review_accept(&self, id: i64, accept: &str) -> Result<String> {
        let mut rows = self.db.query("SELECT review_accept FROM tasks WHERE id = $1", (id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        if let Some(known) = rows.current_row().get(0).and_then(Value::as_str) {
            return Ok(known.to_owned());
        }
        drop(rows);
        let cmds: Vec<_> = accept.lines().filter(|l| l.starts_with("$ ")).collect();
        if cmds.is_empty() {
            return Ok(String::new());
        }
        let mut back = self.db.query("SELECT id FROM messages WHERE task = $1 AND step = 'review.back' LIMIT 1", (id,))?;
        if back.advance() { Ok(cmds.join("\n")) } else { back.error().map_or(Ok(String::new()), Err) }
    }

    /// Records a review command even when the author had already included it.
    pub fn add_accept(&self, id: i64, line: &str) -> Result<()> {
        let line = line.lines().next().unwrap_or_default();
        let mut accept = self.accept(id)?;
        let mut required = self.review_accept(id, &accept)?;
        append_criterion(&mut accept, line);
        append_criterion(&mut required, line);
        self.set_accept.execute((id, accept, required))?;
        Ok(())
    }

    /// Stores the effective criteria and their notice in one transaction. The
    /// hub holds its writer lock from the authorization read through this commit.
    pub(crate) fn post_task_accept(&self, id: i64, accept: &str, required: &str, msg: i64, body: &str, about: &About) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute(SET_TASK_ACCEPT, (id, accept, required))?;
        tx.execute(INSERT_MESSAGE, (msg, SYSTEM, "task", body, about.actor.as_deref(), Some(id), None::<&str>, about.step.as_deref(), about.whom.as_deref()))?;
        tx.commit()
    }

    pub(crate) fn post_task_rename(&self, id: i64, title: &str, msg: i64, body: &str, about: &About) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute("UPDATE tasks SET title = $2 WHERE id = $1", (id, title))?;
        tx.execute(INSERT_MESSAGE, (msg, SYSTEM, "task", body, about.actor.as_deref(), Some(id), None::<&str>, about.step.as_deref(), about.whom.as_deref()))?;
        tx.commit()
    }

    pub(crate) fn post_task_edit(&self, title: &str, accept: &str, required: &str, msg: i64, body: &str, about: &About) -> Result<()> {
        let id = about.task;
        let mut tx = self.db.begin()?;
        tx.execute("UPDATE tasks SET title = $2, accept = $3, review_accept = $4 WHERE id = $1", (id, title, accept, required))?;
        tx.execute(INSERT_MESSAGE, (msg, SYSTEM, "task", body, about.actor.as_deref(), id, None::<&str>, about.step.as_deref(), about.whom.as_deref()))?;
        tx.commit()
    }

    pub(crate) fn post_task_close_or_reopen(&self, reopen: bool, reason: &str, msg: i64, body: &str, about: &About) -> Result<()> {
        let id = about.task;
        let mut tx = self.db.begin()?;
        if let Some(id) = id {
            cancel_quick_delivery(&mut tx, id)?;
        }
        if reopen {
            tx.execute(
                "UPDATE tasks SET status = 'open', owner = NULL, reviewer = NULL, handoff = $2, note = NULL, done_at = NULL, report_seq = NULL, pr = NULL, \
                 no_commit = NULL, delivery = NULL, check_sha = NULL, check_commands = NULL, check_passed = NULL, idle_wake = NULL, due = NULL, quick = NULL WHERE id = $1",
                (id, reason),
            )?;
        } else {
            tx.execute(
                "UPDATE tasks SET status = 'dropped', note = $2, plan_delegate_through = NULL, \
                 report_seq = (SELECT COALESCE(MAX(report_seq), 0) + 1 FROM tasks) WHERE id = $1",
                (id, reason),
            )?;
        }
        tx.execute(CLEAR_PR_OBSERVATION, (id,))?;
        tx.execute("DELETE FROM pr_task_observations WHERE task IN (SELECT task FROM task_waits WHERE target_task = $1)", (id,))?;
        tx.execute("DELETE FROM task_waits WHERE task = $1", (id,))?;
        tx.execute(INSERT_MESSAGE, (msg, SYSTEM, "drop", body, about.actor.as_deref(), id, None::<&str>, about.step.as_deref(), about.whom.as_deref()))?;
        tx.commit()
    }

    /// What task `id`'s last owner left for the next one; empty without it.
    pub fn handoff(&self, id: i64) -> Result<String> {
        let mut rows = self.task_handoff.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        Ok(text(rows.current_row(), 0).to_owned())
    }

    /// Takes an open task. The UPDATE's own condition decides between
    /// concurrent claimers: exactly one of them changes the row.
    pub fn claim(&self, id: i64, owner: &str, title: &mut String) -> Result<Option<Refusal>> {
        let changed = self.claim.execute((owner, id))?;
        self.describe(id, title, changed == 1)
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
        self.done_delivery(id, owner, note, reviewer, no_commit, at, None, None, false, false, title)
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
            delivery.map_or(Ok(()), |(_, receipt)| receipts::open(tx, id, receipt))
        })
    }

    /// Task `id`'s subtasks still on the board, appended to `out`.
    pub fn parts(&self, id: i64, out: &mut Vec<i64>) -> Result<()> {
        let mut rows = self.parts.query((id,))?;
        while rows.advance() {
            out.push(int(rows.current_row(), 0));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Task `id`'s subtasks off the board (done, dropped, closed), appended
    /// to `out`: id, status, title.
    pub fn settled_parts(&self, id: i64, out: &mut Vec<(i64, String, String)>) -> Result<()> {
        let mut rows = self.settled_parts.query((id,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), text(r, 2).to_owned()));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Task `id`'s subtasks, appended to `out` in id order.
    pub fn all_parts(&self, id: i64, out: &mut Vec<Part>) -> Result<()> {
        let mut rows = self.all_parts.query((id,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push(Part {
                id: int(r, 0),
                status: text(r, 1).to_owned(),
                title: text(r, 2).to_owned(),
                note: text(r, 3).to_owned(),
                accept: text(r, 4).to_owned(),
                no_commit: r.get(5).and_then(Value::as_boolean).unwrap_or(false),
            });
        }
        rows.error().map_or(Ok(()), Err)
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

    /// The last `n` tasks done that are no task's part, newest first,
    /// appended to `out`: id, title, owner.
    pub fn finished(&self, n: usize, out: &mut Vec<(i64, String, Option<String>)>) -> Result<()> {
        let mut rows = self.finished.query((n as i64,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned)));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// The scheduled tasks due by `now` (unix seconds), appended to `out`:
    /// id, title, owner, author.
    pub fn due_tasks(&self, now: i64, out: &mut Vec<(i64, String, Option<String>, String)>) -> Result<()> {
        let mut rows = self.due_tasks.query((now,))?;
        while rows.advance() {
            let r = rows.current_row();
            out.push((int(r, 0), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned), text(r, 3).to_owned()));
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Gives done task `id` back to its owner, held as a sent-back one is:
    /// a rebase of it whose check failed. False when it was not done.
    pub fn undone(&self, id: i64) -> Result<bool> {
        Ok(self.undone.execute((id,))? == 1)
    }

    /// Brings scheduled task `id` on the board: claimed with an owner,
    /// else open. False when it was not scheduled.
    pub fn open_due(&self, id: i64, owned: bool) -> Result<bool> {
        Ok(self.open_due.execute((if owned { "claimed" } else { "open" }, id))? == 1)
    }

    /// The members scheduled tasks wait for, appended to `out`, once each.
    pub fn scheduled_for(&self, out: &mut Vec<String>) -> Result<()> {
        let mut rows = self.scheduled_for.query(())?;
        while rows.advance() {
            let o = text(rows.current_row(), 0);
            if !out.iter().any(|n| n == o) {
                out.push(o.to_owned());
            }
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// The tasks being worked on or reviewed.
    pub fn held(&self, out: &mut Vec<Held>) -> Result<()> {
        let mut rows = self.held.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            out.push(Held {
                id: int(r, 0),
                review: text(r, 1) == "review",
                owner: text(r, 2).to_owned(),
                reviewer: r.get(3).and_then(Value::as_str).map(str::to_owned),
                title: text(r, 4).to_owned(),
                no_commit: r.get(5).and_then(Value::as_boolean).unwrap_or(false),
            });
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Adds to `load[i]` how many tasks `names[i]` has in hand: claimed, or
    /// to review. Reads the rows in place.
    pub fn load(&self, names: &[String], load: &mut [usize]) -> Result<()> {
        let mut rows = self.held.query(())?;
        while rows.advance() {
            let r = rows.current_row();
            let who = match text(r, 1) {
                "review" => r.get(3).and_then(Value::as_str),
                _ => r.get(2).and_then(Value::as_str),
            };
            if let Some(i) = who.and_then(|w| names.iter().position(|n| n == w)) {
                load[i] += 1;
            }
        }
        rows.error().map_or(Ok(()), Err)
    }

    /// Drops task `id`: `who` holds it, or wrote it and no one took it.
    pub fn drop_task(&self, id: i64, who: &str, reason: &str, title: &mut String) -> Result<Option<Refusal>> {
        self.task_change_without_wait(&self.drop_task, (reason, id, who), id, title, |_| Ok(()))
    }

    /// Close the quick task and save the advisor's wake together. The return
    /// is not a task outcome for a second advisor report.
    pub(crate) fn return_quick(&self, id: i64, msg: i64, reason: &str, body: &str, about: &About) -> Result<bool> {
        let mut tx = self.db.begin()?;
        cancel_quick_delivery(&mut tx, id)?;
        if tx.execute(
            "UPDATE tasks SET status = 'dropped', note = $1, plan_delegate_through = NULL, quick = NULL, report_seq = NULL \
             WHERE id = $2 AND status = 'claimed' AND owner = $3 AND quick = TRUE",
            (reason, id, about.actor.as_deref()),
        )? != 1
        {
            return Ok(false);
        }
        clear_task_wait(&mut tx, id)?;
        tx.execute(INSERT_MESSAGE, (msg, SYSTEM, "drop", body, about.actor.as_deref(), Some(id), None::<&str>, Some(DROP_QUICK), about.whom.as_deref()))?;
        tx.execute("INSERT INTO ask_delivery (answer_id) VALUES ($1)", (msg,))?;
        tx.commit()?;
        Ok(true)
    }

    /// Gives task `id`, which `who` holds, back to the board with `note`
    /// for whoever claims it next.
    pub fn hand_off(&self, id: i64, who: &str, note: &str, title: &mut String) -> Result<Option<Refusal>> {
        self.task_change_without_wait(&self.hand_off, (note, id, who), id, title, |tx| {
            tx.execute("UPDATE tasks SET quick = NULL WHERE id = $1 AND quick IS NOT NULL", (id,)).map(drop)
        })
    }

    fn task_change_without_wait(
        &self,
        statement: &Statement,
        args: impl stoolap::Params,
        id: i64,
        title: &mut String,
        // what else goes in the same transaction
        and: impl FnOnce(&mut stoolap::ApiTransaction) -> Result<()>,
    ) -> Result<Option<Refusal>> {
        let mut tx = self.db.begin()?;
        let changed = statement.execute_in(&mut tx, args)? == 1;
        if changed {
            cancel_quick_delivery(&mut tx, id)?;
            clear_task_wait(&mut tx, id)?;
            and(&mut tx)?;
        }
        tx.commit()?;
        self.describe(id, title, changed)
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

    /// Plan `id` from plan mode: its author, step (plan.review, plan.user,
    /// plan.back, plan.approved) and reviewer. None for any other message.
    /// An open plan its author's later plan follows reads as replaced by
    /// it: a plan from before a new plan closed the old one waits no more.
    pub fn plan(&self, id: i64) -> Result<Option<(String, String, Option<String>)>> {
        let Some((author, mut step, whom)) = self.stored_plan(id)? else { return Ok(None) };
        if PlanStep::parse(&step).active()
            && let Some(next) = self.plan_next.query_opt::<Option<i64>, _>((id, author.as_str()))?.flatten()
        {
            step = format!("plan.replaced:{next}");
        }
        Ok(Some((author, step, whom)))
    }

    /// Plan `id` as its row holds it: author, step and reviewer.
    fn stored_plan(&self, id: i64) -> Result<Option<(String, String, Option<String>)>> {
        let mut rows = self.plan_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), text(r, 1).to_owned(), r.get(2).and_then(Value::as_str).map(str::to_owned))))
    }

    /// The step plan `id`'s row holds.
    #[cfg(test)]
    pub fn stored_plan_step(&self, id: i64) -> Result<Option<String>> {
        Ok(self.stored_plan(id)?.map(|(_, step, _)| step))
    }

    pub(crate) fn plan_step(&self, id: i64) -> Result<Option<PlanStep>> {
        Ok(self.plan(id)?.map(|(_, raw, _)| PlanStep::parse(&raw)))
    }

    pub(crate) fn parsed_plan(&self, id: i64) -> Result<Option<PlanState>> {
        Ok(self.plan(id)?.map(|(author, raw, reviewer)| PlanState { author, step: PlanStep::parse(&raw), raw, reviewer }))
    }

    pub fn transition_plan(&self, id: i64, from: &str, to: &str) -> Result<bool> {
        Ok(self.plan_set.execute((id, to, from))? == 1)
    }

    /// Sets the step plan `id`'s row holds, whatever it was.
    #[cfg(test)]
    pub fn set_plan(&self, id: i64, step: &str) -> Result<()> {
        if let Some(from) = self.stored_plan_step(id)? {
            assert!(self.transition_plan(id, &from, step)?, "plan #{id} stays {from}");
        }
        Ok(())
    }

    pub(crate) fn replaced_plans(&self, id: i64) -> Result<Vec<i64>> {
        self.db.query("SELECT id FROM messages WHERE step = $1", (format!("plan.replaced:{id}"),))?.map(|r| r?.get(0)).collect()
    }

    /// Whether `author` waits in plan mode: its last plan from plan mode is
    /// not approved yet.
    pub fn planning(&self, author: &str) -> Result<bool> {
        Ok(self.plan_last.query_opt::<String, _>((author,))?.is_some_and(|s| PlanStep::parse(&s).active()))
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

    /// The highest numbered task the member currently holds.
    pub(crate) fn latest_claim(&self, owner: &str) -> Result<Option<i64>> {
        let mut rows = self.db.query("SELECT id FROM tasks WHERE owner = ? AND status = 'claimed' ORDER BY id DESC LIMIT 1", (owner,))?;
        if rows.advance() { Ok(Some(int(rows.current_row(), 0))) } else { rows.error().map_or(Ok(None), Err) }
    }

    /// Task `id`'s status, owner, title and the task it is part of, if it exists.
    pub fn task(&self, id: i64) -> Result<Option<TaskRow>> {
        let mut rows = self.task_get.query((id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), r.get(1).and_then(Value::as_str).map(str::to_owned), text(r, 2).to_owned(), r.get(4).and_then(Value::as_int64))))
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

    /// Puts the title of task `id` in `title`; when `ok` is false, also says
    /// why the change was refused.
    pub(super) fn describe(&self, id: i64, title: &mut String, ok: bool) -> Result<Option<Refusal>> {
        let mut rows = self.task_get.query((id,))?;
        if !rows.advance() {
            return Ok(Some(Refusal::NoSuchTask));
        }
        let r = rows.current_row();
        title.push_str(text(r, 2));
        if ok {
            return Ok(None);
        }
        let status = text(r, 0).to_owned();
        let why = r.get(5).and_then(Value::as_str).filter(|_| status == "dropped").map(str::to_owned);
        Ok(Some(Refusal::Held { status, owner: r.get(1).and_then(Value::as_str).map(str::to_owned), why }))
    }

    /// Drops every task not started or half done (open, claimed or
    /// scheduled) with `note`; appends their ids to `ids`. The rows stay;
    /// one in review is finished work and stays on the board.
    pub fn drop_unfinished(&self, note: &str, ids: &mut Vec<i64>) -> Result<()> {
        let mut tx = self.db.begin()?;
        let changed = changed_tasks(self.drop_unfinished.query_in(&mut tx, (note,))?)?;
        for &id in &changed {
            cancel_quick_delivery(&mut tx, id)?;
        }
        tx.execute("DELETE FROM task_waits WHERE task IN (SELECT id FROM tasks WHERE status = 'dropped')", ())?;
        tx.execute("DELETE FROM pr_task_observations WHERE task NOT IN (SELECT task FROM task_waits)", ())?;
        tx.commit()?;
        ids.extend(changed);
        Ok(())
    }

    /// Reopens every task `owner` holds; appends their ids to `ids`. One
    /// scheduled for it is no one's: it comes on open when due.
    pub fn release(&self, owner: &str, ids: &mut Vec<i64>) -> Result<()> {
        let mut tx = self.db.begin()?;
        self.release_scheduled.execute_in(&mut tx, (owner,))?;
        let changed = changed_tasks(self.release.query_in(&mut tx, (owner,))?)?;
        for &id in &changed {
            cancel_quick_delivery(&mut tx, id)?;
            tx.execute(CLEAR_PR_OBSERVATION, (id,))?;
            tx.execute("DELETE FROM task_waits WHERE task = $1 AND COALESCE(hold_after_reply, FALSE) = FALSE", (id,))?;
        }
        tx.commit()?;
        ids.extend(changed);
        Ok(())
    }
}

fn clear_task_wait(tx: &mut stoolap::ApiTransaction, id: i64) -> Result<()> {
    tx.execute(CLEAR_PR_OBSERVATION, (id,))?;
    tx.execute("DELETE FROM pr_task_observations WHERE task IN (SELECT task FROM task_waits WHERE target_task = $1)", (id,))?;
    // Giving work back changes the owner, not a hold set for the author.
    tx.execute(
        "DELETE FROM task_waits WHERE task = $1 AND (COALESCE(hold_after_reply, FALSE) = FALSE OR NOT EXISTS (SELECT 1 FROM tasks WHERE id = $1 AND status = 'open'))",
        (id,),
    )?;
    Ok(())
}

fn cancel_quick_delivery(tx: &mut stoolap::ApiTransaction, id: i64) -> Result<()> {
    // A store without a hub can manage ordinary tasks before it has a delivery ledger.
    if tx.query("SELECT id FROM tasks WHERE id = $1 AND quick IS NOT NULL", (id,))?.next().transpose()?.is_some() {
        tx.execute(
            "DELETE FROM ask_delivery WHERE writing = FALSE AND answer_id IN (SELECT id FROM messages WHERE task = $1 AND step = $2)",
            (id, QUICK_TAKEN),
        )?;
    }
    Ok(())
}

fn wait_from(target: Option<i64>, question: Option<i64>, hold: Option<bool>, reply: Option<i64>) -> Option<TaskWait> {
    target
        .map(TaskWait::Task)
        .or_else(|| question.map(|question| if hold == Some(true) { TaskWait::HeldReply { question, reply } } else { TaskWait::Reply(question) }))
}

fn changed_tasks(mut rows: Rows) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    while rows.advance() {
        ids.push(int(rows.current_row(), 0));
    }
    rows.error().map_or(Ok(ids), Err)
}
