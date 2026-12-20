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

//! The user's delegation of plan approval to a task tree.

use super::*;

/// The member's verdict is saved. Collab still has to change the author's mode.
pub(crate) const PLAN_MEMBER: &str = "plan.member";

pub(crate) struct PlanScope {
    pub(crate) root: i64,
    pub(crate) title: String,
    pub(crate) added_late_by: Option<String>,
}

impl Session {
    pub(crate) fn has_later_plan(&self, author: &str, id: i64) -> Result<bool> {
        let mut rows = self.db.query("SELECT id FROM messages WHERE id > $1 AND author = $2 AND kind = 'plan' AND step IS NOT NULL LIMIT 1", (id, author))?;
        let found = rows.advance();
        rows.error().map_or(Ok(found), Err)
    }

    /// Read once at startup, not once per member or post.
    pub(crate) fn pending_member_plans(&self) -> Result<Vec<(i64, String)>> {
        self.db
            .query("SELECT id, author FROM messages WHERE kind = 'plan' AND step = $1", (PLAN_MEMBER,))?
            .map(|row| row.and_then(|r| Ok((r.get(0)?, r.get(1)?))))
            .collect()
    }

    /// The root recorded at submission and the plan's own text. An ordinary
    /// plan has no root. A later grant does not change how it is reviewed.
    pub(crate) fn scoped_plan(&self, id: i64) -> Result<Option<(i64, String)>> {
        let mut rows = self.db.query("SELECT task, body FROM messages WHERE id = $1 AND kind = 'plan' AND task IS NOT NULL", (id,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((int(r, 0), text(r, 1).to_owned())))
    }

    /// A task itself can be a root; the board allows one level of parts.
    pub(crate) fn plan_scope(&self, task: i64, author: &str) -> Result<Option<PlanScope>> {
        let Some((status, owner, _, parent)) = self.task(task)? else { return Ok(None) };
        if status != "claimed" || owner.as_deref() != Some(author) {
            return Ok(None);
        }
        let root = parent.unwrap_or(task);
        let mut rows = self.db.query("SELECT title, plan_delegate_through FROM tasks WHERE id = $1 AND plan_delegate_through IS NOT NULL", (root,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        let (title, through) = (text(r, 0).to_owned(), int(r, 1));
        drop(rows);
        let added_late_by = (task > through).then(|| self.author(task)).transpose()?;
        Ok(Some(PlanScope { root, title, added_late_by }))
    }

    pub(crate) fn plan_delegations(&self) -> Result<Vec<i64>> {
        self.db.query("SELECT id FROM tasks WHERE plan_delegate_through > 0", ())?.map(|row| row?.get(0)).collect()
    }

    pub(crate) fn plan_delegation(&self, root: i64) -> Result<bool> {
        let mut rows = self.db.query("SELECT 1 FROM tasks WHERE id = $1 AND plan_delegate_through IS NOT NULL", (root,))?;
        let found = rows.advance();
        rows.error().map_or(Ok(found), Err)
    }

    /// `through` is the last task at the time of the grant; NULL revokes it.
    /// Repeat operations do not change when the user granted approval.
    pub(crate) fn post_plan_delegation(&self, id: i64, root: i64, through: Option<i64>, body: &str, about: &About) -> Result<bool> {
        let mut tx = self.db.begin()?;
        let changed = if let Some(through) = through {
            tx.execute(
                "UPDATE tasks SET plan_delegate_through = $2 WHERE id = $1 AND parent IS NULL \
                 AND status IN ('open', 'claimed', 'review') AND plan_delegate_through IS NULL",
                (root, through),
            )?
        } else {
            tx.execute("UPDATE tasks SET plan_delegate_through = NULL WHERE id = $1 AND plan_delegate_through IS NOT NULL", (root,))?
        };
        if changed == 0 {
            return Ok(false);
        }
        let About { actor, task, sha, step, whom, .. } = about;
        tx.execute(INSERT_MESSAGE, (id, "collab", "task", body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref()))?;
        tx.commit()?;
        Ok(true)
    }

    /// Save the decision and its notice together. The screen handles the
    /// exit only after commit, or finds the pending decision on restart.
    pub(crate) fn post_plan_verdict(&self, id: i64, plan: i64, from: &str, body: &str, about: &About) -> Result<bool> {
        let mut tx = self.db.begin()?;
        if self.plan_set.execute_in(&mut tx, (plan, about.step.as_deref(), from))? != 1 {
            return Ok(false);
        }
        let About { actor, task, sha, step, whom, .. } = about;
        tx.execute(INSERT_MESSAGE, (id, "collab", "review", body, actor.as_deref(), *task, sha.as_deref(), step.as_deref(), whom.as_deref()))?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_delegation_survives_reopen_but_not_task_settlement() {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        for root in 1..=3 {
            s.add_task(root, "Root", "alice", None, None).unwrap();
            assert!(s.post_plan_delegation(root, root, Some(3), "Delegated", &About::default()).unwrap());
        }
        drop(s);
        db.close().unwrap();

        let db = Database::open(&dsn).unwrap();
        let s = Session::new(db).unwrap();
        let mut roots = s.plan_delegations().unwrap();
        roots.sort_unstable();
        assert_eq!(roots, [1, 2, 3]);
        let mut out = String::new();
        assert!(s.claim(1, "alice", &mut out).unwrap().is_none());
        assert!(s.done(1, "alice", None, Some("bob"), &mut out).unwrap().is_none());
        assert!(s.plan_delegation(1).unwrap());
        assert!(s.review(1, true, "Checks pass.").unwrap());
        assert!(s.undone(1).unwrap());
        assert!(!s.plan_delegation(1).unwrap());
        assert!(s.done(1, "alice", None, None, &mut out).unwrap().is_none());
        assert!(s.drop_task(2, "alice", "Not needed.", &mut out).unwrap().is_none());
        s.drop_unfinished("Clear.", &mut Vec::new()).unwrap();
        assert!(s.plan_delegations().unwrap().is_empty());
    }
}
