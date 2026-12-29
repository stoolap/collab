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

//! A delivery's receipt: a row for each thing that collab ran for it, did
//! not run or was given with it. It records; `tasks.check_*` decides.
//!
//! A run that a member makes with `collab verify` is a row of no delivery
//! (`NO_DELIVERY`). Each delivery gets a copy of the ones that it shows.

use super::*;
use std::borrow::Cow;

/// Gives the words that a shell line runs: `rules::command_words`, which is
/// in a layer above this one.
pub(crate) type Words = fn(&str) -> Vec<String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiptKind {
    Check,
    Command,
    Shot,
    Metric,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReceiptResult {
    /// Its check waits for its turn. Only a check that still runs has a row
    /// of this or the next kind.
    Waiting,
    Running,
    Pass,
    Fail,
    TimedOut,
    Stopped,
    /// A signal from outside collab ended it: neither a pass nor a failure.
    Killed,
    /// It did not start and will not start.
    NotRun,
    CollabError,
    /// Collab saw it but did not judge it.
    Given,
    /// It started, and collab did not get its result.
    Unknown,
    /// The commit or the files changed while it ran: its result is of neither.
    Changed,
    /// The person's rules ask for it, and the owner said why it gave none.
    NotNeeded,
}

const KINDS: [(ReceiptKind, &str); 4] =
    [(ReceiptKind::Check, "check"), (ReceiptKind::Command, "command"), (ReceiptKind::Shot, "shot"), (ReceiptKind::Metric, "metric")];
const RESULTS: [(ReceiptResult, &str); 13] = [
    (ReceiptResult::Waiting, "waiting"),
    (ReceiptResult::Running, "running"),
    (ReceiptResult::Pass, "pass"),
    (ReceiptResult::Fail, "fail"),
    (ReceiptResult::TimedOut, "timed out"),
    (ReceiptResult::Stopped, "stopped"),
    (ReceiptResult::Killed, "killed"),
    (ReceiptResult::NotRun, "not run"),
    (ReceiptResult::CollabError, "collab error"),
    (ReceiptResult::Given, "given"),
    (ReceiptResult::Unknown, "unknown"),
    (ReceiptResult::Changed, "changed"),
    (ReceiptResult::NotNeeded, "not needed"),
];

/// The table's word for `value`.
fn word<T: Copy + PartialEq>(words: &[(T, &'static str)], value: T) -> &'static str {
    words.iter().find(|(v, _)| *v == value).map_or("", |(_, w)| w)
}

fn read_word<T: Copy>(words: &[(T, &str)], word: &str) -> Result<T> {
    words.iter().find(|(_, w)| *w == word).map(|(v, _)| *v).ok_or_else(|| stoolap::Error::internal(format!("Unknown word in receipts: {word}")))
}

impl ReceiptResult {
    pub(crate) fn name(self) -> &'static str {
        word(&RESULTS, self)
    }
}

/// The check row of a delivery whose project check does not run.
pub(crate) const NO_PROJECT_CHECK: &str = "no project check";
/// The check row of a line of the person's evidence rules that collab could
/// not use.
const EVIDENCE_RULE: &str = "evidence rule";
/// Where a check runs: a worktree that collab makes of the commit.
pub(crate) const AT_COMMIT: &str = "commit";
/// Where `collab verify` runs: the worktree of the member that called it.
pub(crate) const IN_WORKTREE: &str = "worktree";
/// The delivery of a member's own run.
const NO_DELIVERY: i64 = 0;
const REPLACED: &str = "a newer delivery replaced this one";
/// The most of a row's command that a line shows.
const WHAT_CHARS: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Receipt {
    pub kind: ReceiptKind,
    pub what: String,
    pub result: ReceiptResult,
    pub reason: Option<String>,
    pub ms: Option<i64>,
    pub runner: String,
    pub place: Option<&'static str>,
    /// The line of the task's accept that it belongs to, or the person's
    /// evidence rule ("web/**: shot") when no such line asks for it.
    pub criterion: Option<String>,
    /// The commit that it ran at, when it is not the delivery's.
    pub old: Option<String>,
}

impl Receipt {
    /// A command of collab's check, before its turn.
    pub(crate) fn waiting(kind: ReceiptKind, what: &str, criterion: Option<String>) -> Self {
        let (result, place) = (ReceiptResult::Waiting, Some(AT_COMMIT));
        Self { kind, what: what.to_owned(), result, reason: None, ms: None, runner: SYSTEM.to_owned(), place, criterion, old: None }
    }

    /// The project check that this delivery does not run.
    pub(crate) fn no_check(reason: &str) -> Self {
        Self::not_run(NO_PROJECT_CHECK, reason)
    }

    /// An evidence rule that collab could not use.
    pub(crate) fn bad_rule(reason: &str) -> Self {
        Self::not_run(EVIDENCE_RULE, reason)
    }

    fn not_run(what: &str, reason: &str) -> Self {
        let (what, runner, reason) = (what.to_owned(), SYSTEM.to_owned(), Some(reason.to_owned()));
        Self { kind: ReceiptKind::Check, what, result: ReceiptResult::NotRun, reason, ms: None, runner, place: None, criterion: None, old: None }
    }

    /// What evidence rule `rule` asks for and `member` says is not needed.
    pub(crate) fn not_needed(kind: ReceiptKind, what: String, reason: &str, member: &str, rule: String) -> Self {
        Self { result: ReceiptResult::NotNeeded, ..Self::given(kind, what, Some(reason.to_owned()), member, Some(&rule)) }
    }

    /// A shot or a metric that `member` gave.
    pub(crate) fn given(kind: ReceiptKind, what: String, reason: Option<String>, member: &str, criterion: Option<&str>) -> Self {
        let (runner, criterion) = (member.to_owned(), criterion.map(str::to_owned));
        Self { kind, what, result: ReceiptResult::Given, reason, ms: None, runner, place: None, criterion, old: None }
    }

    /// A command that `member` starts in its own worktree.
    pub(crate) fn started(what: String, member: &str, criterion: Option<String>) -> Self {
        let (kind, result, runner) = (ReceiptKind::Command, ReceiptResult::Running, member.to_owned());
        Self { kind, what, result, reason: None, ms: None, runner, place: Some(IN_WORKTREE), criterion, old: None }
    }

    pub(crate) fn line(&self) -> ReceiptLine {
        // first in the line: a narrow screen cuts its end
        let mut head = format!("{}{}", if self.old.is_some() { "old " } else { "" }, self.result.name());
        if let Some(ms) = self.ms {
            head = format!("{head} {}", took(ms));
        }
        // a file of more than one line: its first command, not its comments
        let first = self.what.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or(&self.what);
        let mut what = match self.kind {
            ReceiptKind::Check if [NO_PROJECT_CHECK, EVIDENCE_RULE].contains(&self.what.as_str()) => String::new(),
            ReceiptKind::Check => "project check: ".to_owned(),
            ReceiptKind::Command => "$ ".to_owned(),
            ReceiptKind::Shot => "shot ".to_owned(),
            ReceiptKind::Metric => "metric ".to_owned(),
        };
        what.extend(first.chars().take(WHAT_CHARS));
        if first.len() < self.what.len() || first.chars().nth(WHAT_CHARS).is_some() {
            what.push('…');
        }
        let mut more: Vec<Cow<str>> = Vec::new();
        more.extend(self.reason.as_deref().map(|reason| reason.lines().next().unwrap_or_default().into()));
        if self.result == ReceiptResult::NotNeeded {
            let globs = self.criterion.as_deref().and_then(|rule| rule.split_once(':'));
            more.extend(globs.map(|(globs, _)| format!("rule {globs}").into()));
        }
        more.extend((self.place == Some(IN_WORKTREE)).then_some("member's worktree".into()));
        more.extend(self.old.as_deref().map(|sha| format!("old commit {}", &sha[..sha.len().min(7)]).into()));
        if !more.is_empty() {
            what = format!("{} ({})", what.trim_end(), more.join("; "));
        }
        ReceiptLine { result: self.result, old: self.old.is_some(), head, what }
    }
}

/// A row as one short line: its result and time, then what it is of. Every
/// place that shows a receipt shows these two.
pub(crate) struct ReceiptLine {
    pub result: ReceiptResult,
    /// It is of another commit than the delivery's.
    pub old: bool,
    pub head: String,
    pub what: String,
}

/// A time as a receipt says it: "41s", "2m05s".
pub(crate) fn took(ms: i64) -> String {
    let s = ms / 1000;
    if s < 60 { format!("{s}s") } else { format!("{}m{:02}s", s / 60, s % 60) }
}

/// A receipt's commit and its rows, saved with their delivery.
pub(crate) struct ReceiptRows<'a> {
    pub sha: Option<&'a str>,
    pub tree: Option<&'a str>,
    pub rows: &'a [Receipt],
}

pub(crate) struct ReviewBase {
    pub delivery: i64,
    pub sha: Option<String>,
    pub criteria: String,
    pub next_sha: Option<String>,
    pub next_command: Option<String>,
    pub next_paths: Option<String>,
}

/// Ends the open rows of a task's checks: one that runs as $1, one that
/// waits as $2, both with the reason $3. A member's own run goes on.
const CLOSE: &str = "UPDATE receipts SET result = CASE WHEN result = 'running' THEN $1 ELSE $2 END, reason = $3 \
                     WHERE result IN ('waiting', 'running') AND task = $4 AND delivery > 0";

fn insert(tx: &mut stoolap::ApiTransaction, task: i64, delivery: i64, receipt: &ReceiptRows) -> Result<()> {
    for r in receipt.rows {
        tx.execute(
            "INSERT INTO receipts (task, delivery, sha, tree, kind, what, result, reason, ms, runner, place, criterion) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            (
                task,
                delivery,
                r.old.as_deref().or(receipt.sha),
                receipt.tree.filter(|_| r.old.is_none()),
                word(&KINDS, r.kind),
                r.what.as_str(),
                r.result.name(),
                r.reason.as_deref(),
                r.ms,
                r.runner.as_str(),
                r.place,
                r.criterion.as_deref(),
            ),
        )?;
    }
    Ok(())
}

/// Opens the receipt of the delivery that `tx` just gave the task. The
/// check of the one before no longer runs, so its open rows end here.
pub(super) fn open(tx: &mut stoolap::ApiTransaction, task: i64, receipt: &ReceiptRows) -> Result<()> {
    tx.execute(CLOSE, (ReceiptResult::Stopped.name(), ReceiptResult::NotRun.name(), REPLACED, task))?;
    let delivery = tx.query("SELECT delivery FROM tasks WHERE id = $1", (task,))?.next().transpose()?.map(|r| r.get::<i64>(0)).transpose()?;
    let Some(delivery) = delivery else { return Ok(()) };
    insert(tx, task, delivery, receipt)?;
    copy_runs(tx, task, delivery, receipt.sha)
}

/// Copies the member's own runs that delivery `delivery` at commit `sha`
/// shows: each run at that commit, and of a command with none there its
/// newest run at another one. A run that goes on is no result yet.
fn copy_runs(tx: &mut stoolap::ApiTransaction, task: i64, delivery: i64, sha: Option<&str>) -> Result<()> {
    let runs = "SELECT id, sha, what, result = 'not run' FROM receipts WHERE task = $1 AND delivery = $2 AND result <> 'running' ORDER BY id DESC";
    let runs = tx.query(runs, (task, NO_DELIVERY))?.map(|r| r.and_then(|r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))));
    let runs: Vec<(i64, String, String, bool)> = runs.collect::<Result<_>>()?;
    let here = |run: &(i64, String, String, bool)| sha == Some(run.1.as_str());
    let mut shown: Vec<&str> = runs.iter().filter(|run| here(run)).map(|run| run.2.as_str()).collect();
    let mut ids = Vec::new();
    for run in &runs {
        let (id, _, what, not_run) = run;
        if here(run) {
            ids.push(*id);
        } else if !not_run && !shown.contains(&what.as_str()) {
            shown.push(what);
            ids.push(*id);
        }
    }
    for id in ids.into_iter().rev() {
        tx.execute(
            "INSERT INTO receipts (task, delivery, sha, tree, kind, what, result, reason, ms, runner, place, criterion) \
             SELECT task, $2, sha, tree, kind, what, result, reason, ms, runner, place, criterion FROM receipts WHERE id = $1",
            (id, delivery),
        )?;
    }
    Ok(())
}

/// Copies what the members gave with the task's last delivery to the one
/// that follows it with no `done`: collab's rebase of the approved change.
pub(super) fn carry_given(tx: &mut stoolap::ApiTransaction, task: i64, sha: &str, tree: Option<&str>) -> Result<()> {
    tx.execute(
        "INSERT INTO receipts (task, delivery, sha, tree, kind, what, result, reason, runner, criterion) \
         SELECT r.task, t.delivery, $2, $3, r.kind, r.what, r.result, COALESCE(r.reason, 'given before the rebase'), r.runner, r.criterion \
         FROM receipts r JOIN tasks t ON t.id = r.task WHERE r.task = $1 AND r.result IN ('given', 'not needed') AND r.delivery = t.delivery - 1 ORDER BY r.id",
        (task, sha, tree),
    )?;
    Ok(())
}

impl Session {
    /// The receipt of the task's newest delivery, in the order its rows were
    /// written. Empty for a task that was done before collab kept receipts.
    pub(crate) fn receipt(&self, task: i64) -> Result<Vec<Receipt>> {
        self.receipt_at(task, None)
    }

    pub(crate) fn receipt_at(&self, task: i64, delivery: Option<i64>) -> Result<Vec<Receipt>> {
        let mut rows = self.db.query(
            "SELECT kind, what, result, reason, ms, runner, place, criterion, sha FROM receipts \
             WHERE task = $1 AND delivery > 0 AND delivery = COALESCE($2, (SELECT MAX(delivery) FROM receipts WHERE task = $1)) ORDER BY id",
            (task, delivery),
        )?;
        let mut out = Vec::new();
        // the first row is of the delivery's own check, at its commit
        let mut at = None;
        while rows.advance() {
            let r = rows.current_row();
            let owned = |i| r.get(i).and_then(Value::as_str).map(str::to_owned);
            let sha = owned(8);
            let at = at.get_or_insert_with(|| sha.clone());
            out.push(Receipt {
                kind: read_word(&KINDS, text(r, 0))?,
                what: text(r, 1).to_owned(),
                result: read_word(&RESULTS, text(r, 2))?,
                reason: owned(3),
                ms: r.get(4).and_then(Value::as_int64),
                runner: text(r, 5).to_owned(),
                place: r.get(6).and_then(Value::as_str).and_then(|p| [AT_COMMIT, IN_WORKTREE].into_iter().find(|place| *place == p)),
                criterion: owned(7),
                old: sha.filter(|_| at.is_some()).filter(|sha| Some(sha) != at.as_ref()),
            });
        }
        rows.error().map_or(Ok(out), Err)
    }

    pub(crate) fn review_base(&self, task: i64, reviewer: &str) -> Result<Option<ReviewBase>> {
        let mut rows = self.db.query(
            "SELECT delivery, sha, criteria, next_sha, next_command, next_paths FROM review_bases WHERE task = $1 AND reviewer = $2",
            (task, reviewer),
        )?;
        rows.next()
            .transpose()?
            .map(|r| {
                Ok(ReviewBase { delivery: r.get(0)?, sha: r.get(1)?, criteria: r.get(2)?, next_sha: r.get(3)?, next_command: r.get(4)?, next_paths: r.get(5)? })
            })
            .transpose()
    }

    pub(crate) fn keep_review_delta(&self, task: i64, delivery: i64, sha: &str, command: &str, paths: &str) -> Result<()> {
        self.db.execute(
            "UPDATE review_bases SET next_sha = $3, next_command = $4, next_paths = $5 WHERE task = $1 AND delivery = $2",
            (task, delivery, sha, command, paths),
        )?;
        Ok(())
    }

    pub(crate) fn review_shot(&self, task: i64) -> Result<Option<String>> {
        let mut rows = self.db.query(
            "SELECT body FROM messages WHERE task = $1 AND kind = 'done' AND author = $2 AND body LIKE $3 ORDER BY id DESC",
            (task, SYSTEM, "%\nshot: %"),
        )?;
        while rows.advance() {
            if let Some(path) = text(rows.current_row(), 0).lines().rev().find_map(|line| line.strip_prefix("shot: ")) {
                return Ok(Some(path.to_owned()));
            }
        }
        rows.error().map_or(Ok(None), Err)
    }

    /// Writes a receipt for a scene that has no delivery.
    #[cfg(test)]
    pub(crate) fn scene_receipt(&self, task: i64, receipt: &ReceiptRows) -> Result<()> {
        let mut tx = self.db.begin()?;
        insert(&mut tx, task, 1, receipt)?;
        tx.commit()
    }

    /// The rows of a delivery's check, in the order that it runs them.
    pub(crate) fn check_rows(&self, task: i64, delivery: i64) -> Result<Vec<i64>> {
        self.db
            .query("SELECT id FROM receipts WHERE task = $1 AND delivery = $2 AND place = $3 ORDER BY id", (task, delivery, AT_COMMIT))?
            .map(|r| r?.get(0))
            .collect()
    }

    /// Puts the rows of a check that runs again back to waiting, so that it
    /// writes them once. A delivery from before collab kept receipts, or one
    /// that armed only this check, gets them now.
    pub(crate) fn rearm_receipt(&self, task: i64, delivery: i64, receipt: &ReceiptRows) -> Result<()> {
        let mut tx = self.db.begin()?;
        let kept = tx.execute(
            "UPDATE receipts SET result = 'waiting', reason = NULL, ms = NULL WHERE task = $1 AND delivery = $2 AND place = $3",
            (task, delivery, AT_COMMIT),
        )?;
        if kept == 0 {
            insert(&mut tx, task, delivery, receipt)?;
        }
        tx.commit()
    }

    /// Writes that a member starts `run` at commit `sha`: the row's id.
    pub(crate) fn start_run(&self, task: i64, sha: &str, tree: Option<&str>, run: &Receipt) -> Result<i64> {
        let mut tx = self.db.begin()?;
        insert(&mut tx, task, NO_DELIVERY, &ReceiptRows { sha: Some(sha), tree, rows: std::slice::from_ref(run) })?;
        let id = tx.query("SELECT MAX(id) FROM receipts WHERE task = $1 AND delivery = $2", (task, NO_DELIVERY))?.next().transpose()?;
        let id = id.map(|r| r.get(0)).transpose()?.ok_or_else(|| stoolap::Error::internal("No row for a started run"))?;
        tx.commit()?;
        Ok(id)
    }

    /// The `$` lines of `lines` whose command the task's member ran at commit
    /// `sha` and that passed each time there. One bad or open run between
    /// them is a reason to run the line again: a test can pass by chance. A
    /// run is of each line with the same `words`, however the line writes them.
    pub(crate) fn passed_lines(&self, task: i64, sha: &str, lines: &str, words: Words) -> Result<Vec<String>> {
        self.passed_runs(task, sha, NO_DELIVERY, lines, words)
    }

    /// `passed_lines` as delivery `delivery` has them.
    pub(super) fn passed_runs(&self, task: i64, sha: &str, delivery: i64, lines: &str, words: Words) -> Result<Vec<String>> {
        let runs = self
            .db
            .query(
                "SELECT what, result = 'pass' FROM receipts WHERE task = $1 AND sha = $2 AND delivery = $3 AND place = $4 AND result <> 'not run'",
                (task, sha, delivery, IN_WORKTREE),
            )?
            .map(|r| {
                let r = r?;
                Ok((words(&r.get::<String>(0)?), r.get(1)?))
            })
            .collect::<Result<Vec<(Vec<String>, bool)>>>()?;
        let passed = |line: &str| {
            let line = words(line);
            let mut of_line = runs.iter().filter(|(run, _)| *run == line).peekable();
            of_line.peek().is_some() && of_line.all(|(_, pass)| *pass)
        };
        Ok(lines.lines().filter(|l| l.strip_prefix("$ ").is_some_and(passed)).map(str::to_owned).collect())
    }

    /// Writes row `id`'s state. A row that has ended keeps its result.
    pub(crate) fn set_receipt(&self, id: i64, result: ReceiptResult, reason: Option<&str>, ms: Option<i64>) -> Result<bool> {
        Ok(self.db.execute(
            "UPDATE receipts SET result = $2, reason = $3, ms = $4 WHERE id = $1 AND result IN ('waiting', 'running')",
            (id, result.name(), reason, ms),
        )? == 1)
    }

    /// Ends the rows of a delivery that its check left open: the one that
    /// ran as `started`, the ones after it as `rest`.
    pub(crate) fn close_receipt(&self, task: i64, delivery: i64, started: ReceiptResult, rest: ReceiptResult, reason: &str) -> Result<bool> {
        Ok(self.db.execute(&format!("{CLOSE} AND delivery = $5"), (started.name(), rest.name(), reason, task, delivery))? > 0)
    }

    /// Ends each open row whose check does not run again after a restart. A
    /// member's own run can have ended meanwhile: its result is not known.
    pub(crate) fn close_lost_receipts(&self) -> Result<()> {
        self.db.execute("UPDATE receipts SET result = 'unknown', reason = 'collab restarted' WHERE result = 'running' AND delivery = 0", ())?;
        self.db.execute(
            "UPDATE receipts SET result = CASE WHEN result = 'running' THEN 'stopped' ELSE 'not run' END, reason = 'collab restarted' \
             WHERE result IN ('waiting', 'running') AND delivery > 0 AND NOT EXISTS (SELECT 1 FROM tasks t WHERE t.id = receipts.task \
             AND t.delivery = receipts.delivery AND t.status IN ('review', 'done') AND t.check_sha IS NOT NULL AND t.check_passed = false)",
            (),
        )?;
        Ok(())
    }

    /// The tasks in review whose reviewer did not yet read the notice that
    /// wakes it, with that reviewer. None whose check still runs.
    pub(crate) fn unread_reviews(&self) -> Result<Vec<(i64, String)>> {
        self.db
            .query(
                "SELECT DISTINCT t.id, t.reviewer FROM tasks t JOIN messages m ON m.task = t.id AND m.whom = t.reviewer \
                 LEFT JOIN agents a ON a.name = t.reviewer WHERE t.status = 'review' AND m.step IN ('check.pass', 'done.review', 'review.hand') \
                 AND m.id > COALESCE(a.seen, 0) AND (t.check_sha IS NULL OR t.check_passed = true)",
                (),
            )?
            .map(|r| r.and_then(|r| Ok((r.get(0)?, r.get(1)?))))
            .collect()
    }

    /// The file of the newest shot that a delivery of the task gave.
    pub(crate) fn last_shot(&self, task: i64) -> Result<Option<String>> {
        let mut rows = self.db.query("SELECT what FROM receipts WHERE task = $1 AND kind = 'shot' ORDER BY id DESC LIMIT 1", (task,))?;
        rows.next().transpose()?.map(|r| r.get(0)).transpose()
    }

    /// Each measurement of the members on the task as a receipt names it,
    /// with its member: those at commit `sha`, or with no commit `owner`'s
    /// since the task's last done.
    pub(crate) fn metrics_at(&self, task: i64, owner: &str, sha: Option<&str>) -> Result<Vec<(String, String)>> {
        let mut done = self.db.query("SELECT MAX(at) FROM messages WHERE task = $1 AND kind = 'done'", (task,))?;
        let done = if done.advance() { done.current_row().get(0).and_then(Value::as_timestamp) } else { None };
        let mut rows = self.db.query("SELECT author, name, value, unit, sha, at FROM metrics WHERE task = $1 AND author <> $2 ORDER BY id", (task, SYSTEM))?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            let author = text(r, 0);
            let here = match sha {
                Some(sha) => r.get(4).and_then(Value::as_str).is_some_and(|s| !s.is_empty() && sha.starts_with(s)),
                None => author == owner && r.get(5).and_then(Value::as_timestamp) > done,
            };
            if !here {
                continue;
            }
            let value = r.get(2).and_then(Value::as_float64).unwrap_or(0.0);
            out.push((author.to_owned(), format!("{} {value} {}", text(r, 1), text(r, 3)).trim_end().to_owned()));
        }
        rows.error().map_or(Ok(out), Err)
    }
}
