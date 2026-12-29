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

//! The members as stored: how far each has read, the session it goes on
//! with, and its rename.

use super::*;

impl Session {
    /// Registers the agent if it is new; returns its id and the last message
    /// id it read. A known agent's row is only read: `ON CONFLICT DO NOTHING`
    /// fails when another session's write of the row commits meanwhile.
    pub fn join(&self, name: &str) -> Result<(i64, i64)> {
        let mut rows = self.agent_seen.query((name,))?;
        if rows.advance() {
            let r = rows.current_row();
            return Ok((int(r, 0), int(r, 1)));
        }
        rows.error().map_or(Ok(()), Err)?;
        self.agent_add.execute((name,))?;
        let mut rows = self.agent_seen.query((name,))?;
        if !rows.advance() {
            return Err(rows.error().unwrap_or_else(|| stoolap::Error::internal("agent row missing")));
        }
        let r = rows.current_row();
        Ok((int(r, 0), int(r, 1)))
    }

    /// The last message member `name` has read, as stored: 0 if it never joined.
    pub fn seen_of(&self, name: &str) -> Result<i64> {
        let mut rows = self.agent_seen.query((name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(0), Err);
        }
        Ok(int(rows.current_row(), 1))
    }

    pub fn set_seen(&self, name: &str, seen: i64) -> Result<()> {
        self.set_seen.execute((seen, name))?;
        Ok(())
    }

    /// Stores a wake's read position `seen` for member `name`, never one
    /// before what is stored: a later read may have stored more.
    pub fn keep_seen(&self, name: &str, seen: i64) -> Result<()> {
        self.keep_seen.execute((seen, name))?;
        Ok(())
    }

    /// Keeps a native wake's user `item` in conversation `session` and, in
    /// the same transaction, the background jobs `told` as taken by it and
    /// its read position `seen` when it has one.
    pub(crate) fn keep_item_seen(&self, session: &str, item: &serde_json::value::RawValue, told: &[&str], seen: Option<(&str, i64)>) -> Result<()> {
        let mut tx = self.db.begin()?;
        item_seen(&mut tx, session, item, told, seen)?;
        tx.commit()
    }

    /// The session member `name` goes on with, and the one it was forked from.
    pub fn saved_session(&self, name: &str) -> Result<Option<(String, Option<String>)>> {
        Ok(self.session_row(name)?.filter(|(session, _)| !session.is_empty()))
    }

    /// Keeps the outside session `origin` that member `name` goes on with a
    /// copy of once it starts: its row has no session until then.
    pub(crate) fn save_origin(&self, name: &str, origin: &str) -> Result<()> {
        self.save_session(name, "", Some(origin))
    }

    /// The outside session that member `name`, not started yet, goes on
    /// with a copy of.
    pub(crate) fn waiting_origin(&self, name: &str) -> Result<Option<String>> {
        Ok(self.session_row(name)?.filter(|(session, _)| session.is_empty()).and_then(|(_, origin)| origin))
    }

    fn session_row(&self, name: &str) -> Result<Option<(String, Option<String>)>> {
        let mut rows = self.session_get.query((name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        Ok(Some((text(r, 0).to_owned(), r.get(1).and_then(Value::as_str).map(str::to_owned))))
    }

    pub fn save_session(&self, name: &str, session: &str, origin: Option<&str>) -> Result<()> {
        self.save_session_at(name, session, origin, None)
    }

    pub(crate) fn save_session_at(&self, name: &str, session: &str, origin: Option<&str>, cwd: Option<&str>) -> Result<()> {
        self.db.execute("BEGIN", ())?;
        let write = (|| {
            self.keep_session(name, session, origin, cwd)?;
            self.db.execute("COMMIT", ()).map(drop)
        })();
        if write.is_err() {
            let _ = self.db.execute("ROLLBACK", ());
        }
        write
    }

    /// `save_session_at`, inside a transaction its caller holds.
    pub(crate) fn keep_session(&self, name: &str, session: &str, origin: Option<&str>, cwd: Option<&str>) -> Result<()> {
        self.leave_session(name, Some(session))?;
        self.session_set.execute((name, session, origin, cwd, cwd.map(|_| session)))?;
        Ok(())
    }

    /// Member `name` leaves its saved session for `to` (none: it forgets
    /// it): the jobs that session kept unread are told, as no turn reads
    /// them. Their processes ended with the member that ran them; a
    /// cleanup removes the session.
    pub(crate) fn leave_session(&self, name: &str, to: Option<&str>) -> Result<()> {
        if let Some((old, _)) = self.saved_session(name)?
            && to != Some(&*old)
        {
            self.jobs_left.execute((old.as_str(),))?;
        }
        Ok(())
    }

    pub(crate) fn session_cwd(&self, name: &str, session: &str) -> Result<Option<String>> {
        let mut rows = self.db.query("SELECT cwd FROM sessions WHERE name = $1 AND session = $2 AND cwd_session = $2", (name, session))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        Ok(rows.current_row().get(0).and_then(Value::as_str).map(str::to_owned))
    }

    /// Why member `name` cannot be renamed now, if it cannot: a plan of its
    /// own or one it reviews waits, which its messages' names carry, or one
    /// of the tasks in `checking` (their checks run) is its, whose result
    /// goes to the name the check began with.
    pub fn rename_held(&self, name: &str, checking: &[i64]) -> Result<Option<String>> {
        if self.planning(name)? {
            return Ok(Some(format!("@{name}'s plan waits for its approval")));
        }
        let db = self.db.clone();
        let mut plans = db.query("SELECT id FROM messages WHERE kind = 'plan' AND step = 'plan.review' AND whom = $1 LIMIT 1", (name,))?;
        if plans.advance() {
            return Ok(Some(format!("@{name} reviews plan #{}", int(plans.current_row(), 0))));
        }
        for &id in checking {
            let mut rows = db.query("SELECT 1 FROM tasks WHERE id = $1 AND (owner = $2 OR reviewer = $2)", (id, name))?;
            if rows.advance() {
                return Ok(Some(format!("task {id}'s check runs for @{name}")));
            }
        }
        Ok(None)
    }

    /// Member `old` is called `new` from now on (/rename @old new): what it
    /// holds, its read, session, spend, measurements and votes go with it.
    /// Log the rename in the same transaction, or remove its entry when
    /// undoing it. What it wrote stays as written. Refused when `new` was
    /// a member here before.
    pub(crate) fn rename_member(&self, old: &str, new: &str, undo: bool) -> Result<()> {
        if self.known(new)? {
            return Err(stoolap::Error::internal(format!("@{new} was a member here before")));
        }
        let db = self.db.clone();
        db.execute("BEGIN", ())?;
        let moved = [
            "UPDATE agents SET name = $2 WHERE name = $1",
            // The destination may have a dormant colour without a read or session.
            "DELETE FROM member_palette WHERE name = $2 AND name <> $1",
            "UPDATE member_palette SET name = $2 WHERE name = $1",
            "UPDATE sessions SET name = $2 WHERE name = $1",
            "UPDATE mcp_offers SET name = $2 WHERE name = $1",
            "UPDATE tasks SET owner = $2 WHERE owner = $1",
            "UPDATE task_context_starts SET member = $2 WHERE member = $1",
            "UPDATE tasks SET task_context_member = $2 WHERE task_context_member = $1",
            "UPDATE tasks SET author = $2 WHERE author = $1",
            "UPDATE tasks SET reviewer = $2 WHERE reviewer = $1",
            "UPDATE turns SET name = $2 WHERE name = $1",
            "UPDATE openai_requests SET name = $2 WHERE name = $1",
            "UPDATE openai_tool_calls SET member = $2 WHERE member = $1",
            "UPDATE metrics SET author = $2 WHERE author = $1",
            "UPDATE votes SET voter = $2 WHERE voter = $1",
            "UPDATE polls SET author = $2 WHERE author = $1",
            "UPDATE pending_questions SET member = $2 WHERE member = $1",
            "UPDATE open_questions SET asker = $2 WHERE asker = $1",
            "UPDATE messages SET whom = $2 WHERE kind = 'ask' AND whom = $1",
            if undo {
                "DELETE FROM renames WHERE id = (SELECT MAX(id) FROM renames WHERE old = $2 AND new = $1)"
            } else {
                "INSERT INTO renames (old, new) VALUES ($1, $2)"
            },
        ]
        .iter()
        .try_for_each(|sql| db.execute(sql, (old, new)).map(drop))
        // its calls of the person's MCP tools and of Move Lines: a call
        // that ran is not run again after the rename
        .and_then(|()| {
            [mcp_calls, move_calls]
                .iter()
                .try_for_each(|session| db.execute("UPDATE calls SET session = $2 WHERE session = $1", (session(old), session(new))).map(drop))
        })
        // and a warning of an unknown result still shows on its next card
        .and_then(|()| mcp_offers::mcp_warnings_rename(&db, old, new))
        .and_then(|()| openai_retention::rename_spend(&db, old, new));
        match moved {
            Ok(()) => db.execute("COMMIT", ()).map(drop),
            Err(e) => {
                let _ = db.execute("ROLLBACK", ());
                Err(e)
            }
        }
    }

    /// Whether `name` has a read or a session here.
    pub fn known(&self, name: &str) -> Result<bool> {
        let mut rows = self.db.query("SELECT 1 FROM agents WHERE name = $1 UNION ALL SELECT 1 FROM sessions WHERE name = $1", (name,))?;
        Ok(rows.advance())
    }
}
