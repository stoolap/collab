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

use super::*;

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
}

const KINDS: [(ReceiptKind, &str); 4] =
    [(ReceiptKind::Check, "check"), (ReceiptKind::Command, "command"), (ReceiptKind::Shot, "shot"), (ReceiptKind::Metric, "metric")];
const RESULTS: [(ReceiptResult, &str); 10] = [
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
/// Where a check runs: a worktree that collab makes of the commit.
pub(crate) const AT_COMMIT: &str = "commit";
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
    /// The line of the task's accept that it belongs to.
    pub criterion: Option<String>,
}

impl Receipt {
    /// A command of collab's check, before its turn.
    pub(crate) fn waiting(kind: ReceiptKind, what: &str, criterion: Option<String>) -> Self {
        let (result, place) = (ReceiptResult::Waiting, Some(AT_COMMIT));
        Self { kind, what: what.to_owned(), result, reason: None, ms: None, runner: SYSTEM.to_owned(), place, criterion }
    }

    /// The project check that this delivery does not run.
    pub(crate) fn no_check(reason: &str) -> Self {
        let what = NO_PROJECT_CHECK.to_owned();
        let runner = SYSTEM.to_owned();
        Self { kind: ReceiptKind::Check, what, result: ReceiptResult::NotRun, reason: Some(reason.to_owned()), ms: None, runner, place: None, criterion: None }
    }

    /// A shot or a metric that `member` gave.
    pub(crate) fn given(kind: ReceiptKind, what: String, reason: Option<String>, member: &str, criterion: Option<&str>) -> Self {
        let (runner, criterion) = (member.to_owned(), criterion.map(str::to_owned));
        Self { kind, what, result: ReceiptResult::Given, reason, ms: None, runner, place: None, criterion }
    }

    pub(crate) fn line(&self) -> ReceiptLine {
        let mut head = self.result.name().to_owned();
        if let Some(ms) = self.ms {
            head = format!("{head} {}", took(ms));
        }
        // a file of more than one line: its first command, not its comments
        let first = self.what.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or(&self.what);
        let mut what = match self.kind {
            ReceiptKind::Check if self.what == NO_PROJECT_CHECK => String::new(),
            ReceiptKind::Check => "project check: ".to_owned(),
            ReceiptKind::Command => "$ ".to_owned(),
            ReceiptKind::Shot => "shot ".to_owned(),
            ReceiptKind::Metric => "metric ".to_owned(),
        };
        what.extend(first.chars().take(WHAT_CHARS));
        if first.len() < self.what.len() || first.chars().nth(WHAT_CHARS).is_some() {
            what.push('…');
        }
        if let Some(reason) = &self.reason {
            what = format!("{} ({})", what.trim_end(), reason.lines().next().unwrap_or_default());
        }
        ReceiptLine { result: self.result, head, what }
    }
}

/// A row as one short line: its result and time, then what it is of. Every
/// place that shows a receipt shows these two.
pub(crate) struct ReceiptLine {
    pub result: ReceiptResult,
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

/// Ends a task's open rows: one that runs as $1, one that waits as $2, both
/// with the reason $3.
const CLOSE: &str = "UPDATE receipts SET result = CASE WHEN result = 'running' THEN $1 ELSE $2 END, reason = $3 \
                     WHERE result IN ('waiting', 'running') AND task = $4";

fn insert(tx: &mut stoolap::ApiTransaction, task: i64, delivery: i64, receipt: &ReceiptRows) -> Result<()> {
    for r in receipt.rows {
        tx.execute(
            "INSERT INTO receipts (task, delivery, sha, tree, kind, what, result, reason, ms, runner, place, criterion) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            (
                task,
                delivery,
                receipt.sha,
                receipt.tree,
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
    delivery.map_or(Ok(()), |delivery| insert(tx, task, delivery, receipt))
}

/// Copies what the members gave with the task's last delivery to the one
/// that follows it with no `done`: collab's rebase of the approved change.
pub(super) fn carry_given(tx: &mut stoolap::ApiTransaction, task: i64, sha: &str, tree: Option<&str>) -> Result<()> {
    tx.execute(
        "INSERT INTO receipts (task, delivery, sha, tree, kind, what, result, reason, runner, criterion) \
         SELECT r.task, t.delivery, $2, $3, r.kind, r.what, r.result, COALESCE(r.reason, 'given before the rebase'), r.runner, r.criterion \
         FROM receipts r JOIN tasks t ON t.id = r.task WHERE r.task = $1 AND r.result = 'given' AND r.delivery = t.delivery - 1 ORDER BY r.id",
        (task, sha, tree),
    )?;
    Ok(())
}

impl Session {
    /// The receipt of the task's newest delivery, in the order its rows were
    /// written. Empty for a task that was done before collab kept receipts.
    pub(crate) fn receipt(&self, task: i64) -> Result<Vec<Receipt>> {
        let mut rows = self.db.query(
            "SELECT kind, what, result, reason, ms, runner, place, criterion FROM receipts \
             WHERE task = $1 AND delivery = (SELECT MAX(delivery) FROM receipts WHERE task = $1) ORDER BY id",
            (task,),
        )?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            let owned = |i| r.get(i).and_then(Value::as_str).map(str::to_owned);
            out.push(Receipt {
                kind: read_word(&KINDS, text(r, 0))?,
                what: text(r, 1).to_owned(),
                result: read_word(&RESULTS, text(r, 2))?,
                reason: owned(3),
                ms: r.get(4).and_then(Value::as_int64),
                runner: text(r, 5).to_owned(),
                place: r.get(6).and_then(Value::as_str).filter(|p| *p == AT_COMMIT).map(|_| AT_COMMIT),
                criterion: owned(7),
            });
        }
        rows.error().map_or(Ok(out), Err)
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

    /// Ends each open row whose check does not run again after a restart.
    pub(crate) fn close_lost_receipts(&self) -> Result<()> {
        self.db.execute(
            "UPDATE receipts SET result = CASE WHEN result = 'running' THEN 'stopped' ELSE 'not run' END, reason = 'collab restarted' \
             WHERE result IN ('waiting', 'running') AND NOT EXISTS (SELECT 1 FROM tasks t WHERE t.id = receipts.task \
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
                 LEFT JOIN agents a ON a.name = t.reviewer WHERE t.status = 'review' AND m.step IN ('check.pass', 'done.review') \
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
