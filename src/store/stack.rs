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

//! The stack flow's record: the commits each local merge brought, with the
//! task that its notice names.

use super::*;

/// A merge notice: what `stack_commits` is filled from.
pub(crate) struct MergeNotice {
    pub id: i64,
    pub task: Option<i64>,
    /// The merge's last commit, in full.
    pub sha: String,
    pub body: String,
}

/// A commit's recorded task, and the task's title.
pub(crate) type StackTask = (i64, String);

/// `shas` as an SQL list. Each comes from git: hexadecimal, so inlined.
fn listed(shas: &[&str]) -> String {
    debug_assert!(shas.iter().all(|sha| sha.bytes().all(|b| b.is_ascii_hexdigit())));
    format!("'{}'", shas.join("', '"))
}

impl Session {
    /// The merge notices, oldest first, whose last commit is one of `shas`
    /// and has no record.
    pub(crate) fn unrecorded_merges(&self, shas: &[&str]) -> Result<Vec<MergeNotice>> {
        let mut found = Vec::new();
        if shas.is_empty() {
            return Ok(found);
        }
        let sql = format!(
            "SELECT m.id, m.task, m.sha, m.body FROM messages m LEFT JOIN stack_commits c ON c.sha = m.sha \
             WHERE m.step = 'merge.ok' AND m.sha IN ({}) AND c.sha IS NULL ORDER BY m.id",
            listed(shas)
        );
        let mut rows = self.db.query(&sql, ())?;
        while rows.advance() {
            let r = rows.current_row();
            found.push(MergeNotice { id: int(r, 0), task: r.get(1).and_then(Value::as_int64), sha: text(r, 2).to_owned(), body: text(r, 3).to_owned() });
        }
        rows.error().map_or(Ok(found), Err)
    }

    /// Records the commits `shas` that `merge` brought, all in one
    /// statement. A commit that has a record keeps it.
    pub(crate) fn record_merge(&self, merge: &MergeNotice, shas: &[&str]) -> Result<()> {
        if shas.is_empty() {
            return Ok(());
        }
        let task = merge.task.map_or_else(|| "NULL".to_owned(), |id| id.to_string());
        let rows: Vec<String> = shas.iter().map(|sha| format!("({}, {task}, {})", listed(&[sha]), merge.id)).collect();
        self.db.execute(&format!("INSERT INTO stack_commits (sha, task, notice) VALUES {} ON CONFLICT (sha) DO NOTHING", rows.join(", ")), ())?;
        Ok(())
    }

    /// The task of each of `shas` that has one, by the commit.
    pub(crate) fn stack_tasks(&self, shas: &[&str]) -> Result<HashMap<String, StackTask>> {
        let mut found = HashMap::new();
        if shas.is_empty() {
            return Ok(found);
        }
        let mut rows =
            self.db.query(&format!("SELECT c.sha, t.id, t.title FROM stack_commits c JOIN tasks t ON t.id = c.task WHERE c.sha IN ({})", listed(shas)), ())?;
        while rows.advance() {
            let r = rows.current_row();
            found.insert(text(r, 0).to_owned(), (int(r, 1), text(r, 2).to_owned()));
        }
        rows.error().map_or(Ok(found), Err)
    }
}
