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
//! task that its notice names, and the stack commits that each pull request
//! branch carries.

use super::*;

/// A stack commit in the set of a pull request branch.
pub(crate) struct Carried {
    pub branch: String,
    pub sha: String,
    /// The commit of the branch that has its change, if one is known.
    pub picked: Option<String>,
}

/// A build of a pull request branch that has not ended.
pub(crate) struct StackBuild {
    pub branch: String,
    pub member: String,
    pub dir: String,
    /// The branch's head before it. None: there was no branch.
    pub old: Option<String>,
    /// The last commit it made, or where it began.
    pub at: String,
    /// The first commit left waits in `dir` for a member to resolve it.
    pub conflict: bool,
}

/// A commit of such a build.
pub(crate) struct BuildCommit {
    pub sha: String,
    pub picked: Option<String>,
    /// Not picked yet.
    pub left: bool,
}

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

const KNOW_HEAD: &str = "INSERT INTO stack_branches (branch, head) VALUES ($1, $2) ON CONFLICT (branch) DO UPDATE SET head = EXCLUDED.head";

fn optional(r: &Row, i: usize) -> Option<String> {
    r.get(i).and_then(Value::as_str).map(str::to_owned)
}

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

    /// The set of each pull request branch, in the order it was stored. All
    /// that asks what a branch carries reads it here: a commit of a build
    /// that has not ended is not in a set.
    pub(crate) fn stack_sets(&self) -> Result<Vec<Carried>> {
        let mut found = Vec::new();
        let mut rows = self.db.query("SELECT branch, sha, picked FROM stack_carried WHERE state = 'carried' ORDER BY id", ())?;
        while rows.advance() {
            let r = rows.current_row();
            found.push(Carried { branch: text(r, 0).to_owned(), sha: text(r, 1).to_owned(), picked: optional(r, 2) });
        }
        rows.error().map_or(Ok(found), Err)
    }

    /// The head of pull request branch `branch` that collab knows.
    pub(crate) fn stack_head(&self, branch: &str) -> Result<Option<String>> {
        let mut rows = self.db.query("SELECT head FROM stack_branches WHERE branch = $1", (branch,))?;
        let head = rows.advance().then(|| text(rows.current_row(), 0).to_owned());
        rows.error().map_or(Ok(head), Err)
    }

    /// The builds that have not ended, oldest first.
    pub(crate) fn stack_builds(&self) -> Result<Vec<StackBuild>> {
        let mut found = Vec::new();
        let mut rows = self.db.query("SELECT branch, member, dir, old, at, conflict FROM stack_builds ORDER BY id", ())?;
        while rows.advance() {
            let r = rows.current_row();
            found.push(StackBuild {
                branch: text(r, 0).to_owned(),
                member: text(r, 1).to_owned(),
                dir: text(r, 2).to_owned(),
                old: optional(r, 3),
                at: text(r, 4).to_owned(),
                conflict: r.get(5).and_then(Value::as_boolean).unwrap_or(false),
            });
        }
        rows.error().map_or(Ok(found), Err)
    }

    /// The commits of `branch`'s build, in the order it picks them.
    pub(crate) fn stack_build_commits(&self, branch: &str) -> Result<Vec<BuildCommit>> {
        let mut found = Vec::new();
        let mut rows = self.db.query("SELECT sha, picked, state FROM stack_carried WHERE branch = $1 AND state <> 'carried' ORDER BY id", (branch,))?;
        while rows.advance() {
            let r = rows.current_row();
            found.push(BuildCommit { sha: text(r, 0).to_owned(), picked: optional(r, 1), left: text(r, 2) == "todo" });
        }
        rows.error().map_or(Ok(found), Err)
    }

    /// Begins `build`, which is to pick `todo` in that order. What a branch
    /// that is gone from git carried is forgotten.
    pub(crate) fn start_stack_build(&self, build: &StackBuild, todo: &[&str]) -> Result<()> {
        let StackBuild { branch, member, dir, old, at, conflict } = build;
        let branch = branch.as_str();
        let mut tx = self.db.begin()?;
        if old.is_none() {
            tx.execute("DELETE FROM stack_carried WHERE branch = $1", (branch,))?;
            tx.execute("DELETE FROM stack_branches WHERE branch = $1", (branch,))?;
        }
        tx.execute(
            "INSERT INTO stack_builds (branch, member, dir, old, at, conflict) VALUES ($1, $2, $3, $4, $5, $6)",
            (branch, member.as_str(), dir.as_str(), old.as_deref(), at.as_str(), *conflict),
        )?;
        for sha in todo {
            tx.execute("INSERT INTO stack_carried (branch, sha, state) VALUES ($1, $2, 'todo')", (branch, *sha))?;
        }
        tx.commit()
    }

    /// `branch`'s build has the change of `sha`: in commit `picked`, or with
    /// none of its own. The build is at commit `at` now.
    pub(crate) fn stack_picked(&self, branch: &str, sha: &str, picked: Option<&str>, at: &str) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute("UPDATE stack_carried SET state = 'picked', picked = $3 WHERE branch = $1 AND sha = $2", (branch, sha, picked))?;
        tx.execute("UPDATE stack_builds SET at = $2, conflict = FALSE WHERE branch = $1", (branch, at))?;
        tx.commit()
    }

    /// The first commit left of `branch`'s build waits for a member.
    pub(crate) fn stack_conflict(&self, branch: &str) -> Result<()> {
        self.db.execute("UPDATE stack_builds SET conflict = TRUE WHERE branch = $1", (branch,)).map(drop)
    }

    /// Ends `branch`'s build: its commits join the set, and `head` is the
    /// head that collab knows.
    pub(crate) fn finish_stack_build(&self, branch: &str, head: &str) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute("UPDATE stack_carried SET state = 'carried' WHERE branch = $1", (branch,))?;
        tx.execute("DELETE FROM stack_builds WHERE branch = $1", (branch,))?;
        tx.execute(KNOW_HEAD, (branch, head))?;
        tx.commit()
    }

    /// Ends `branch`'s build with nothing of it kept.
    pub(crate) fn drop_stack_build(&self, branch: &str) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute("DELETE FROM stack_carried WHERE branch = $1 AND state <> 'carried'", (branch,))?;
        tx.execute("DELETE FROM stack_builds WHERE branch = $1", (branch,))?;
        tx.commit()
    }

    /// `set`, each stack commit with the branch's commit for it, is what
    /// `branch` carries at `head`, in place of what was known.
    pub(crate) fn adopt_stack_branch(&self, branch: &str, head: &str, set: &[(String, Option<String>)]) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute("DELETE FROM stack_carried WHERE branch = $1", (branch,))?;
        for (sha, picked) in set {
            tx.execute("INSERT INTO stack_carried (branch, sha, picked, state) VALUES ($1, $2, $3, 'carried')", (branch, sha.as_str(), picked.as_deref()))?;
        }
        tx.execute(KNOW_HEAD, (branch, head))?;
        tx.commit()
    }
}
