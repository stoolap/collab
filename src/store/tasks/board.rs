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

//! The task board as text: one line per task, for a running group and for
//! a stopped one.

use super::*;
use crate::text::local_time;

impl Session {
    /// Appends the open and claimed tasks to `out`; returns how many.
    pub fn board(&self, out: &mut String) -> Result<usize> {
        self.board_for_person(out, "the user", |_| false, &PrWaits::new())
    }

    pub(crate) fn board_for_person(&self, out: &mut String, person: &str, member: impl Fn(&str) -> bool, pr_waits: &PrWaits) -> Result<usize> {
        Self::write_board(self.board.query(())?, out, person, member, pr_waits)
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
}
