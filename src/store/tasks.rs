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

//! A session's task queries: a task's row, its criteria, parts and notices,
//! claims, drops and quick tasks. The submodules hold the rest.

use super::*;

mod board;
mod delivery;
pub(crate) use delivery::PrDelivery;
mod plans;
mod waits;

pub(crate) use delivery::{DeliveryCommands, NO_COMMIT_CHECK_END, NO_COMMIT_END, PR_APPROVAL_END, PR_APPROVAL_START, finished_without_commit};
pub(super) use delivery::{NEXT_DELIVERY, PASS_DELIVERY, SET_APPROVED};
pub(crate) use plans::{PlanState, PlanStep};
use waits::{CLEAR_PR_OBSERVATION, SET_WAIT, clear_task_wait, wait_from};
pub(crate) use waits::{IDLE_TASK_ADVISOR, IDLE_TASK_WAKE, PR_WAIT_CHANGE, PrObservation, PrWaits, TaskWait, WAIT_RELEASE, WAIT_REPLY, WaitTarget};

pub(crate) const QUICK_TAKEN: &str = "task.quick.taken";
pub(crate) const DROP_QUICK: &str = "drop.quick";
const QUICK_QUEUE: &str = "status = 'open' AND owner IS NULL AND quick = TRUE";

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
    /// The commit it was done at, or the one that has its change after a
    /// move of the stack.
    pub done_at: Option<String>,
}

/// The tasks of `ids`, one read by primary key; a task not in the table
/// is not in the answer.
pub fn task_states(db: &Database, ids: &[i64]) -> Result<Vec<TaskState>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
    // a store that only an older collab opened has no moves
    let moves = db.table_exists("stack_moved")?;
    let sql = format!("SELECT id, status, no_commit, done_at FROM tasks WHERE id IN ({list})");
    db.query(&sql, ())?
        .map(|row| {
            let row = row?;
            // a move of the stack can have put the change in another commit
            let done_at = match row.get::<Option<String>>(3)? {
                Some(sha) if moves => match super::stack::fate(db, &sha)? {
                    super::stack::Fate::Now(sha) | super::stack::Fate::Landed { origin: sha, .. } => Some(sha),
                },
                done_at => done_at,
            };
            Ok(TaskState { id: row.get(0)?, status: row.get(1)?, no_commit: row.get::<Option<bool>>(2)?.unwrap_or(false), done_at })
        })
        .collect()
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

impl Session {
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

fn changed_tasks(mut rows: Rows) -> Result<Vec<i64>> {
    let mut ids = Vec::new();
    while rows.advance() {
        ids.push(int(rows.current_row(), 0));
    }
    rows.error().map_or(Ok(ids), Err)
}
