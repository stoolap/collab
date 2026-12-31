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

//! First task starts of members in the Claude context trial.

use super::*;

const LIMIT: usize = 19_000;
/// The most tasks looked up of those a task names.
const NAMED_MOST: usize = 20;
const INSERT_START: &str = "INSERT INTO task_context_starts (task, member, mode, session, message, record, head, offer) \
                            VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (member, task) DO NOTHING";
pub(super) const HAVE_WORK: &str = "SELECT id FROM tasks WHERE owner = $1 AND status = 'claimed' LIMIT 1";
const CAN_START: &str = "SELECT c.task FROM task_context_starts c JOIN tasks t ON t.id = c.task \
    WHERE c.member = $1 AND c.message = $2 AND c.mode = 'pending' \
    AND ((t.status = 'claimed' AND t.owner = $1) OR (t.status = 'open' AND c.offer = TRUE AND t.id NOT IN (SELECT task FROM task_waits))) \
    AND NOT EXISTS (SELECT 1 FROM tasks other WHERE other.id <> t.id AND other.owner = $1 AND other.status = 'claimed')";

/// Identities for a fresh conversation and its first message.
pub struct StartIds<'a> {
    pub session: &'a str,
    pub message: &'a str,
}

/// A task that still needs its first message in a fresh conversation.
#[derive(Debug, PartialEq, Eq)]
pub struct TaskStart {
    pub task: i64,
    pub session: String,
    pub message: String,
    pub record: String,
    /// HEAD when the member claimed the task in its earlier turn.
    pub head: Option<String>,
    /// A single-task wake that invites the member to claim the task.
    pub offer: bool,
    pub writing: bool,
}

#[derive(Clone, Copy)]
pub enum StartOutcome {
    New,
    Old,
    Uncertain,
}

impl Session {
    /// Claims the task and stages a fresh start in one transaction. Without
    /// a clean baseline, or with earlier work under way, it starts as old.
    pub fn claim_with_task_context(
        &self,
        task: i64,
        member: &str,
        title: &mut String,
        fresh: Option<(StartIds<'_>, Option<&str>)>,
    ) -> Result<(Option<Refusal>, bool)> {
        let mut tx = self.db.begin()?;
        let fresh = if tx.query_opt::<i64, _>(HAVE_WORK, (member,))?.is_none() { fresh } else { None };
        let changed = self.claim.execute_in(&mut tx, (member, task))? == 1;
        let staged = if !changed {
            false
        } else if let Some((ids, head)) = fresh {
            stage(&mut tx, task, member, ids, head, false)?
        } else {
            tx.execute(INSERT_START, (task, member, "old", None::<&str>, None::<&str>, None::<&str>, None::<&str>, false))?;
            false
        };
        if changed {
            record_mode(&mut tx, task, member)?;
        }
        tx.commit()?;
        Ok((self.describe(task, title, changed)?, staged))
    }

    /// A fast-forward made by claim advances its own baseline, not the member's work.
    pub(crate) fn advance_task_context_head(&self, task: i64, member: &str, old: &str, new: &str) -> Result<()> {
        self.db
            .execute("UPDATE task_context_starts SET head = $4 WHERE task = $1 AND member = $2 AND head = $3 AND mode = 'pending'", (task, member, old, new))?;
        Ok(())
    }

    /// Stages the record before an idle, single-task wake, with no claim yet.
    pub fn offer_task_context(&self, task: i64, member: &str, ids: StartIds<'_>) -> Result<bool> {
        let mut tx = self.db.begin()?;
        let open = tx.query_opt::<i64, _>(
            "SELECT id FROM tasks WHERE id = $1 AND status = 'open' AND COALESCE(quick, FALSE) = FALSE \
             AND id NOT IN (SELECT task FROM task_waits)",
            (task,),
        )?;
        let staged = open.is_some() && tx.query_opt::<i64, _>(HAVE_WORK, (member,))?.is_none() && stage(&mut tx, task, member, ids, None, true)?;
        tx.commit()?;
        Ok(staged)
    }

    /// The first message to recover. A handed-off claim does not start a
    /// conversation for its old owner. A write already in progress still
    /// has to be settled, even if the task changed hands meanwhile.
    pub fn pending_task_context(&self, member: &str) -> Result<Option<TaskStart>> {
        let mut rows = self.db.query(
            "SELECT c.task, c.session, c.message, c.record, c.head, c.offer, c.mode \
            FROM task_context_starts c JOIN tasks t ON t.id = c.task WHERE c.member = $1 AND \
            (c.mode = 'writing' OR (c.mode = 'pending' AND (\
              (t.status = 'claimed' AND t.owner = c.member) OR (t.status = 'open' AND c.offer = TRUE)))) ORDER BY c.id LIMIT 1",
            (member,),
        )?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some(TaskStart {
            task: int(r, 0),
            session: text(r, 1).to_owned(),
            message: text(r, 2).to_owned(),
            record: text(r, 3).to_owned(),
            head: r.get(4).and_then(Value::as_str).map(str::to_owned),
            offer: r.get(5).and_then(Value::as_boolean).unwrap_or(false),
            writing: text(r, 6) == "writing",
        }))
    }

    /// Check again before clearing the old conversation. A claim or wait
    /// may have changed while the member finished its turn.
    pub fn can_start_task_context(&self, member: &str, message: &str) -> Result<bool> {
        Ok(self.db.query_opt::<i64, _>(CAN_START, (member, message))?.is_some())
    }

    pub fn other_claim_for_task_context(&self, member: &str, task: i64) -> Result<Option<i64>> {
        self.db.query_opt("SELECT id FROM tasks WHERE owner = $1 AND status = 'claimed' AND id <> $2 ORDER BY id LIMIT 1", (member, task))
    }

    /// Mark the write before the first input reaches Claude Code. Once
    /// attempted, check the transcript instead of writing again.
    pub fn writing_task_context(&self, member: &str, message: &str) -> Result<bool> {
        let mut tx = self.db.begin()?;
        let task = tx.query_opt::<i64, _>(CAN_START, (member, message))?;
        let Some(task) = task else { return Ok(false) };
        tx.execute("UPDATE task_context_starts SET mode = 'writing' WHERE member = $1 AND task = $2", (member, task))?;
        tx.commit()?;
        Ok(true)
    }

    /// Settles this message once, without retaining a duplicate of its text.
    pub fn settle_task_context(&self, member: &str, message: &str, outcome: StartOutcome) -> Result<bool> {
        let mode = match outcome {
            StartOutcome::New => "new",
            StartOutcome::Old => "old",
            StartOutcome::Uncertain => "uncertain",
        };
        let mut tx = self.db.begin()?;
        let task = tx.query_opt::<i64, _>(
            "SELECT task FROM task_context_starts WHERE member = $1 AND message = $2 AND mode IN ('pending', 'writing')",
            (member, message),
        )?;
        let Some(task) = task else { return Ok(false) };
        tx.execute("UPDATE task_context_starts SET mode = $3, record = NULL, head = NULL WHERE member = $1 AND task = $2", (member, task, mode))?;
        record_mode(&mut tx, task, member)?;
        tx.commit()?;
        Ok(true)
    }

    /// A sent-back task goes to the member's current conversation with the
    /// latest review and its evidence. It does not stage a new start.
    pub fn returned_task_context(&self, task: i64, findings: &str) -> Result<Option<String>> {
        let Some((_, _, title, _)) = self.task(task)? else { return Ok(None) };
        let accept = self.accept(task)?;
        let done = self.done_notice(task)?.map_or_else(String::new, |(body, _)| body);
        let mut receipt = String::new();
        for row in self.receipt(task)? {
            let row = row.line();
            let _ = writeln!(receipt, "- {}: {}", row.head, row.what);
            if receipt.len() >= LIMIT {
                break;
            }
        }
        Ok(Some(render(task, &title, &[("Criteria", &accept), ("Findings", findings), ("Last done", &done), ("Receipt", &receipt)], Holds::NotSaid)))
    }

    /// The finished tasks that `task` builds on: the one it follows, then
    /// those its title and criteria name, in their order. One with no merge
    /// and no approved pull request is left out.
    pub fn earlier_tasks(&self, task: i64) -> Result<EarlierTasks> {
        let mut out = EarlierTasks::default();
        let mut rows = self.db.query("SELECT follows, title, accept FROM tasks WHERE id = $1", (task,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(out), Err);
        }
        let row = rows.current_row();
        let mut ids: Vec<i64> = row.get(0).and_then(Value::as_int64).into_iter().collect();
        named_tasks(text(row, 1), &mut ids);
        named_tasks(text(row, 2), &mut ids);
        drop(rows);
        ids.retain(|id| *id != task);
        out.unread = ids.split_off(ids.len().min(NAMED_MOST));
        for id in ids {
            out.tasks.extend(self.earlier_task(id)?);
        }
        Ok(out)
    }

    fn earlier_task(&self, id: i64) -> Result<Option<EarlierTask>> {
        let Some((status, _, title, _)) = self.task(id)? else { return Ok(None) };
        let mut newest = None;
        for row in self.db.query("SELECT id, body FROM messages WHERE task = $1 AND step = 'merge.ok'", (id,))? {
            let row = row?;
            newest = newest.max(Some((row.get::<i64>(0)?, row.get::<String>(1)?)));
        }
        let landed = match newest.as_ref().and_then(|(_, body)| merged_range(body)) {
            Some((from, to)) => Landed::Merged { from: from.to_owned(), to: to.to_owned() },
            None => match self.wait_target(id)?.and_then(|t| t.pr) {
                Some(pr) if status == "done" => Landed::Pr(pr),
                _ => return Ok(None),
            },
        };
        let mut done = Vec::new();
        for row in self.db.query("SELECT id, body, whom FROM messages WHERE task = $1 AND kind = 'done'", (id,))? {
            let row = row?;
            done.push(DoneNotice { id: row.get(0)?, body: row.get(1)?, whom: row.get(2)? });
        }
        done.sort_unstable_by_key(|d| d.id);
        Ok(Some(EarlierTask { id, title, landed, done }))
    }
}

/// What [`Session::earlier_tasks`] finds.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct EarlierTasks {
    pub tasks: Vec<EarlierTask>,
    /// The numbers named after the first [`NAMED_MOST`], not looked up.
    pub unread: Vec<i64>,
}

/// A finished task that a new one builds on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarlierTask {
    pub id: i64,
    pub title: String,
    pub landed: Landed,
    /// Oldest first.
    pub done: Vec<DoneNotice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Landed {
    /// The main branch before and after its newest merge, as short commits.
    Merged { from: String, to: String },
    /// Approved as a pull request: collab does not see here that it merged.
    Pr(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoneNotice {
    pub id: i64,
    pub body: String,
    pub whom: Option<String>,
}

/// Adds the tasks that `text` names as "task 12" or `task://12`, each once.
fn named_tasks(text: &str, ids: &mut Vec<i64>) {
    let lower = text.to_lowercase();
    for (at, _) in lower.match_indices("task") {
        let rest = &lower[at + "task".len()..];
        let Some(rest) = rest.strip_prefix("://").or_else(|| rest.strip_prefix(' ')) else { continue };
        let (number, after) = rest.split_at(rest.bytes().take_while(u8::is_ascii_digit).count());
        if lower[..at].ends_with(char::is_alphanumeric) || after.starts_with(char::is_alphanumeric) {
            continue;
        }
        if let Ok(id) = number.parse()
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
}

/// The two commits of "merged collab/ann into main (1a2b3c4..5d6e7f8): …".
fn merged_range(body: &str) -> Option<(&str, &str)> {
    let (head, _) = body.split_once("): ")?;
    let (from, to) = head.rsplit_once('(')?.1.split_once("..")?;
    let commit = |c: &str| !c.is_empty() && c.bytes().all(|b| b.is_ascii_hexdigit());
    (commit(from) && commit(to)).then_some((from, to))
}

fn record_mode(tx: &mut stoolap::ApiTransaction, task: i64, member: &str) -> Result<()> {
    tx.execute(
        "UPDATE tasks SET task_context_member = $2, task_context_mode = \
        (SELECT mode FROM task_context_starts WHERE task = $1 AND member = $2 AND mode IN ('old', 'new', 'uncertain')) WHERE id = $1 AND owner = $2",
        (task, member),
    )?;
    Ok(())
}

fn stage(tx: &mut stoolap::ApiTransaction, task: i64, member: &str, ids: StartIds<'_>, head: Option<&str>, offer: bool) -> Result<bool> {
    let mut rows = tx.query(tasks::FOLLOWED, (task,))?;
    let follows = if rows.advance() { tasks::follows_line(rows.current_row()) } else { rows.error().map_or(Ok(String::new()), Err)? };
    drop(rows);
    let mut rows = tx.query("SELECT title, accept, handoff FROM tasks WHERE id = $1", (task,))?;
    if !rows.advance() {
        return rows.error().map_or(Ok(false), Err);
    }
    let row = rows.current_row();
    let record = render(
        task,
        text(row, 0),
        &[("Earlier task", &follows), ("Criteria", text(row, 1)), ("Handoff", text(row, 2))],
        if offer { Holds::No } else { Holds::Yes },
    );
    drop(rows);
    tx.execute(INSERT_START, (task, member, "pending", ids.session, ids.message, record, head, offer)).map(|n| n == 1)
}

/// Whether the member holds the task that a record is of, as the record says.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Holds {
    Yes,
    No,
    /// Its conversation knows it: the record of a sent-back task.
    NotSaid,
}

fn render(task: i64, title: &str, sections: &[(&str, &str)], holds: Holds) -> String {
    let held = if holds == Holds::Yes { format!("\n\nYou hold task {task}. Do not claim it again.") } else { String::new() };
    let tail = if holds == Holds::No { format!("\n\nClaim task {task} before starting work.") } else { String::new() };
    let omitted = format!("\n\nThe task record is cut. Read task {task} for the full record.");
    let mut out = format!("[collab] Task {task}: ");
    let budget = LIMIT - tail.len() - omitted.len();
    let titled = push(&mut out, title, budget - held.len());
    out.push_str(&held);
    if !titled
        || sections.iter().filter(|(_, body)| !body.is_empty()).any(|(label, body)| {
            let header = format!("\n\n{label}:\n");
            out.len() + header.len() >= budget || !push(&mut out, &header, budget) || !push(&mut out, body, budget)
        })
    {
        out.push_str(&omitted);
    }
    out.push_str(&tail);
    out
}

fn push(out: &mut String, text: &str, budget: usize) -> bool {
    let end = text.floor_char_boundary((budget - out.len()).min(text.len()));
    out.push_str(&text[..end]);
    end == text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Database {
        let db = Database::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        db
    }

    fn ids() -> StartIds<'static> {
        StartIds { session: "session-fixture", message: "message-fixture" }
    }

    #[test]
    fn a_task_context_start_survives_restart_with_one_first_record() {
        let dir = tempfile::tempdir().unwrap();
        let file = format!("file://{}", dir.path().join("db").display());
        let start = {
            let db = Database::open(&file).unwrap();
            init_schema(&db).unwrap();
            let s = Session::new(db).unwrap();
            s.add_task(1, "Title", "bob", None, Some("Write a test.")).unwrap();
            let (_, staged) = s.claim_with_task_context(1, "ann", &mut String::new(), Some((ids(), Some("head")))).unwrap();
            assert!(staged);
            let start = s.pending_task_context("ann").unwrap().unwrap();
            assert!(start.record.starts_with("[collab] Task 1: Title\n\nYou hold task 1. Do not claim it again.\n\nCriteria:\nWrite a test."));
            assert!(!start.writing);
            start
        };
        let s = Session::new(Database::open(&file).unwrap()).unwrap();
        s.db.execute("UPDATE tasks SET accept = 'Different.' WHERE id = 1", ()).unwrap();
        assert_eq!(s.pending_task_context("ann").unwrap(), Some(start));
        assert!(s.writing_task_context("ann", ids().message).unwrap());
        let writing = s.pending_task_context("ann").unwrap().unwrap();
        assert!(writing.writing);
        assert!(!s.writing_task_context("ann", ids().message).unwrap());
        assert!(s.settle_task_context("ann", ids().message, StartOutcome::New).unwrap());
        assert!(!s.settle_task_context("ann", ids().message, StartOutcome::Old).unwrap());
        assert!(s.pending_task_context("ann").unwrap().is_none());
        let mut out = String::new();
        s.query("SELECT id, task_context_member, task_context_mode FROM tasks", 4096, &mut out).unwrap();
        assert_eq!(out.lines().nth(1), Some("1 | ann | new"));
        assert_eq!(s.db.query_one::<i64, _>("SELECT COUNT(*) FROM task_context_starts WHERE record IS NULL", ()).unwrap(), 1);
    }

    #[test]
    fn a_task_context_claim_preserves_an_offer_and_skips_a_second_task() {
        let s = Session::new(store()).unwrap();
        for task in 1..=3 {
            s.add_task(task, "Title", "bob", None, None).unwrap();
        }
        assert!(s.offer_task_context(1, "ann", ids()).unwrap());
        let start = s.pending_task_context("ann").unwrap().unwrap();
        assert!(start.offer && start.record.ends_with("Claim task 1 before starting work."));
        let next_ids = || StartIds { session: "another-session", message: "another-message" };
        for task in [1, 2] {
            let (refused, staged) = s.claim_with_task_context(task, "ann", &mut String::new(), Some((next_ids(), Some("head")))).unwrap();
            assert!(refused.is_none());
            assert!(!staged);
        }
        assert_eq!(s.pending_task_context("ann").unwrap(), Some(start));
        s.claim(3, "bob", &mut String::new()).unwrap();
        let mut out = String::new();
        s.query("SELECT id, task_context_member, task_context_mode FROM tasks ORDER BY id", 4096, &mut out).unwrap();
        assert_eq!(out.lines().skip(1).collect::<Vec<_>>(), ["1 | ann | NULL", "2 | ann | old", "3 | NULL | NULL"]);
    }

    #[test]
    fn a_task_context_record_names_the_task_it_follows() {
        let s = Session::new(store()).unwrap();
        s.add_task(1, "Parser", "bob", None, None).unwrap();
        s.add_task_due(2, "Lexer", "bob", None, Some("Run it."), None, Some(1)).unwrap();
        assert!(s.claim_with_task_context(2, "ann", &mut String::new(), Some((ids(), Some("head")))).unwrap().1);
        let record = s.pending_task_context("ann").unwrap().unwrap().record;
        let line = "This task follows task 1: Parser. `query` shows the note and the messages of task 1.";
        assert_eq!(record, format!("[collab] Task 2: Lexer\n\nYou hold task 2. Do not claim it again.\n\nEarlier task:\n{line}\n\nCriteria:\nRun it."));
    }

    #[test]
    fn a_task_context_start_finds_the_landed_tasks_it_follows_or_names() {
        let s = Session::new(store()).unwrap();
        for id in 1..=6 {
            s.add_task(id, &format!("Part {id}"), "bob", None, None).unwrap();
        }
        let merged = |msg, task, range: &str| {
            let body = format!("merged collab/ann into main ({range}): 1 file changed; main is 2 commits (all) ahead");
            s.post(msg, SYSTEM, "merge", &body, &About::of("ann", Some(task), Some("merge.ok"))).unwrap();
        };
        merged(10, 1, "aaaaaaa..bbbbbbb");
        merged(12, 3, "ccccccc..ddddddd");
        merged(14, 3, "ddddddd..eeeeeee");
        for (msg, note) in [(11, "First"), (13, "Second")] {
            s.post(msg, SYSTEM, "done", note, &About { whom: Some("cid".into()), ..About::of("ann", Some(3), Some("done.review")) }).unwrap();
        }
        // 4 has no merge; 5 and 6 are pull requests, 6 not approved yet
        s.db.execute("UPDATE tasks SET pr = 42, status = 'done' WHERE id = 5", ()).unwrap();
        s.db.execute("UPDATE tasks SET pr = 43, status = 'review' WHERE id = 6", ()).unwrap();
        let accept = "Read Task 3, task 3 and subtask 2 again.\nAlso task 10, task 4, task 5, task 6, task 1a, tasks 1 and task 7.";
        s.add_task_due(7, "After task://3 (from #1)", "bob", None, Some(accept), None, Some(1)).unwrap();

        let EarlierTasks { tasks: found, unread } = s.earlier_tasks(7).unwrap();
        assert!(unread.is_empty());
        assert_eq!(found.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 3, 5]);
        let range = |from: &str, to: &str| Landed::Merged { from: from.into(), to: to.into() };
        assert_eq!(found[0], EarlierTask { id: 1, title: "Part 1".into(), landed: range("aaaaaaa", "bbbbbbb"), done: Vec::new() });
        assert_eq!(found[1].landed, range("ddddddd", "eeeeeee"));
        assert_eq!(
            found[1].done.iter().map(|d| (d.id, d.body.as_str(), d.whom.as_deref())).collect::<Vec<_>>(),
            [(11, "First", Some("cid")), (13, "Second", Some("cid"))]
        );
        assert_eq!(found[2].landed, Landed::Pr(42));
        for none in [1, 99] {
            assert_eq!(s.earlier_tasks(none).unwrap(), EarlierTasks::default());
        }

        // after the first 20 numbers a task is only named, also one that landed
        let many: String = (100..119).chain([8, 3, 5]).map(|id| format!("task {id}\n")).collect();
        s.add_task_due(8, "After task 1", "bob", None, Some(&many), None, None).unwrap();
        let found = s.earlier_tasks(8).unwrap();
        assert_eq!((found.tasks.iter().map(|t| t.id).collect::<Vec<_>>(), found.unread), (vec![1], vec![3, 5]));
    }

    #[test]
    fn a_failed_task_context_stage_does_not_take_the_task() {
        let s = Session::new(store()).unwrap();
        s.add_task(1, "Title", "bob", None, None).unwrap();
        s.db.execute("DROP TABLE task_context_starts", ()).unwrap();
        assert!(s.claim_with_task_context(1, "ann", &mut String::new(), Some((ids(), Some("head")))).is_err());
        assert_eq!(s.task(1).unwrap().unwrap().0, "open");
    }

    #[test]
    fn a_task_context_offer_that_became_blocked_cannot_write() {
        for blocked in ["wait", "other owner", "other task"] {
            let s = Session::new(store()).unwrap();
            for task in [1, 2] {
                s.add_task(task, "Title", "bob", None, None).unwrap();
            }
            assert!(s.offer_task_context(1, "ann", ids()).unwrap());
            match blocked {
                "wait" => s.set_task_wait(1, crate::store::TaskWait::Task(2)).unwrap(),
                "other owner" => assert!(s.claim(1, "zed", &mut String::new()).unwrap().is_none()),
                _ => assert!(s.claim(2, "ann", &mut String::new()).unwrap().is_none()),
            }
            assert!(!s.can_start_task_context("ann", ids().message).unwrap(), "{blocked}");
            assert!(!s.writing_task_context("ann", ids().message).unwrap(), "{blocked}");
        }
    }

    #[test]
    fn a_returned_task_context_has_the_delivery_and_findings_without_a_reset() {
        use crate::store::receipts::{Receipt, ReceiptRows};

        let s = Session::new(store()).unwrap();
        s.add_task(1, "Title", "bob", None, Some("Run the related test.")).unwrap();
        s.post(2, SYSTEM, "done", "Fixed the reader.", &About::of("ann", Some(1), Some("done.review"))).unwrap();
        s.scene_receipt(1, &ReceiptRows { sha: None, tree: None, rows: &[Receipt::no_check("no check file")] }).unwrap();
        let record = s.returned_task_context(1, "Preserve the old reader.").unwrap().unwrap();
        for text in ["Criteria:\nRun the related test.", "Findings:\nPreserve the old reader.", "Last done:\nFixed the reader.", "Receipt:", "no project check"]
        {
            assert!(record.contains(text), "{record}");
        }
        assert!(s.pending_task_context("ann").unwrap().is_none());
    }

    #[test]
    fn a_task_context_record_keeps_the_criteria_before_the_handoff() {
        let long = "çalışma 🦀".repeat(LIMIT);
        let record = render(1, "Title", &[("Criteria", "Keep this."), ("Handoff", &long)], Holds::Yes);
        assert!(record.starts_with("[collab] Task 1: Title\n\nYou hold task 1. Do not claim it again.\n\nCriteria:\nKeep this.\n\nHandoff:\n"));
        assert!(record.ends_with("The task record is cut. Read task 1 for the full record."));
        assert!(record.len() <= LIMIT && record.len() >= LIMIT - 4);
        let record = render(2, "Title", &[("Criteria", &long), ("Handoff", "Drop this.")], Holds::No);
        assert!(!record.contains("Handoff"));
        assert!(record.contains("The task record is cut. Read task 2 for the full record."));
        assert!(record.ends_with("Claim task 2 before starting work."));
        assert!(record.len() <= LIMIT && record.len() >= LIMIT - 4);
    }
}
