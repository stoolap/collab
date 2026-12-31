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

//! The moves of the stack to a new origin/main: what each old commit became,
//! and why the next move waits.

use super::*;

/// A move of main from `old` to `new`, on `origin`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StackMove {
    pub id: i64,
    pub old: String,
    pub new: String,
    /// The commit of origin/main that it moved to.
    pub origin: String,
}

/// A commit of the stack before a move.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Moved {
    pub sha: String,
    pub patch: Option<String>,
    /// What it became. None: origin/main has its change.
    pub new: Option<String>,
    /// The pull request that brought the change, if one is known.
    pub pr: Option<i64>,
}

/// What a commit of the stack is after the moves since.
#[derive(Debug, PartialEq)]
pub(crate) enum Fate {
    /// This commit: itself, if no move had it.
    Now(String),
    /// Commit `origin` of origin/main has its change.
    Landed { origin: String, pr: Option<i64> },
}

/// Why the stack waits for its move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitKind {
    /// A branch is marked ready, and merges first.
    Ready,
    /// The main checkout cannot follow a move now.
    Checkout,
    /// A commit conflicts on the new origin/main.
    Conflict,
    /// A git call failed.
    Failed,
    /// The files would differ: the user decides.
    Differs,
}

impl WaitKind {
    const ALL: [(WaitKind, &'static str); 5] = [
        (WaitKind::Ready, "ready"),
        (WaitKind::Checkout, "checkout"),
        (WaitKind::Conflict, "conflict"),
        (WaitKind::Failed, "failed"),
        (WaitKind::Differs, "differs"),
    ];

    fn text(self) -> &'static str {
        Self::ALL.iter().find(|(kind, _)| *kind == self).map_or("failed", |(_, text)| text)
    }

    /// Whether its cause can end at any time, and costs little to look at.
    pub(crate) fn passes(self) -> bool {
        matches!(self, WaitKind::Ready | WaitKind::Checkout)
    }
}

/// What the user is asked to accept, by ids: the text is made from them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Shown {
    pub origin: String,
    pub old: String,
    /// The tree that main would get.
    pub tree: String,
}

/// The move that waits.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StackWait {
    pub kind: WaitKind,
    /// The numbers of the merged pull requests, as "7,9".
    pub prs: String,
    pub why: String,
    pub shown: Option<Shown>,
}

const FATE: &str = "SELECT d.move, d.new, d.pr, m.origin FROM stack_moved d JOIN stack_moves m ON m.id = d.move \
                    WHERE d.sha = $1 AND d.move > $2 AND m.state <> 'written' ORDER BY d.move DESC, d.id DESC LIMIT 1";

/// What `sha` is now. Each step goes to a later move, so it ends.
pub(in crate::store) fn fate(db: &Database, sha: &str) -> Result<Fate> {
    let (mut sha, mut after) = (sha.to_owned(), 0);
    loop {
        let mut rows = db.query(FATE, (sha.as_str(), after))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(Fate::Now(sha)), Err);
        }
        let r = rows.current_row();
        after = int(r, 0);
        match optional(r, 1) {
            Some(new) => sha = new,
            None => return Ok(Fate::Landed { origin: text(r, 3).to_owned(), pr: r.get(2).and_then(Value::as_int64) }),
        }
    }
}

fn null_or(text: Option<&str>) -> String {
    text.map_or_else(|| "NULL".to_owned(), |text| listed(&[text]))
}

impl Session {
    /// What commit `sha` is after the moves since.
    pub(crate) fn stack_fate(&self, sha: &str) -> Result<Fate> {
        fate(&self.db, sha)
    }

    /// What the newest moved commit with the patch id `patch` is now. None:
    /// no moved commit had it.
    pub(crate) fn stack_patch_fate(&self, patch: &str) -> Result<Option<Fate>> {
        let mut rows = self.db.query(
            "SELECT d.sha FROM stack_moved d JOIN stack_moves m ON m.id = d.move WHERE d.patch = $1 AND m.state <> 'written' ORDER BY d.id DESC LIMIT 1",
            (patch,),
        )?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let sha = text(rows.current_row(), 0).to_owned();
        fate(&self.db, &sha).map(Some)
    }

    /// Whether the stack ever moved.
    pub(crate) fn stack_has_moved(&self) -> Result<bool> {
        let mut rows = self.db.query("SELECT id FROM stack_moves WHERE state <> 'written' LIMIT 1", ())?;
        let any = rows.advance();
        rows.error().map_or(Ok(any), Err)
    }

    /// The moves in `state`, oldest first.
    fn moves_in(&self, state: &str) -> Result<Vec<StackMove>> {
        let mut found = Vec::new();
        let mut rows = self.db.query("SELECT id, old, new, origin FROM stack_moves WHERE state = $1 ORDER BY id", (state,))?;
        while rows.advance() {
            let r = rows.current_row();
            found.push(StackMove { id: int(r, 0), old: text(r, 1).to_owned(), new: text(r, 2).to_owned(), origin: text(r, 3).to_owned() });
        }
        rows.error().map_or(Ok(found), Err)
    }

    /// The moves whose record does not say that main moved.
    pub(crate) fn unfinished_stack_moves(&self) -> Result<Vec<StackMove>> {
        self.moves_in("written")
    }

    /// The moves that the group has no notice of.
    pub(crate) fn untold_stack_moves(&self) -> Result<Vec<StackMove>> {
        self.moves_in("applied")
    }

    /// The number of the last move. 0: none.
    pub(crate) fn last_stack_move(&self) -> Result<i64> {
        let mut rows = self.db.query("SELECT id FROM stack_moves ORDER BY id DESC LIMIT 1", ())?;
        let last = if rows.advance() { int(rows.current_row(), 0) } else { 0 };
        rows.error().map_or(Ok(last), Err)
    }

    /// What each commit of the stack became in move `id`, in the stack's order.
    pub(crate) fn stack_moved(&self, id: i64) -> Result<Vec<Moved>> {
        let mut found = Vec::new();
        let mut rows = self.db.query("SELECT sha, patch, new, pr FROM stack_moved WHERE move = $1 ORDER BY id", (id,))?;
        while rows.advance() {
            let r = rows.current_row();
            found.push(Moved { sha: text(r, 0).to_owned(), patch: optional(r, 1), new: optional(r, 2), pr: r.get(3).and_then(Value::as_int64) });
        }
        rows.error().map_or(Ok(found), Err)
    }

    /// Writes the record of `step`, before main moves.
    pub(crate) fn write_stack_move(&self, step: &StackMove, moved: &[Moved]) -> Result<()> {
        let mut tx = self.db.begin()?;
        let StackMove { id, old, new, origin } = step;
        tx.execute(
            "INSERT INTO stack_moves (id, old, new, origin, state) VALUES ($1, $2, $3, $4, 'written')",
            (*id, old.as_str(), new.as_str(), origin.as_str()),
        )?;
        if !moved.is_empty() {
            let rows: Vec<String> = moved
                .iter()
                .map(|m| {
                    let pr = m.pr.map_or_else(|| "NULL".to_owned(), |pr| pr.to_string());
                    format!("({id}, {}, {}, {}, {pr})", listed(&[&m.sha]), null_or(m.patch.as_deref()), null_or(m.new.as_deref()))
                })
                .collect();
            tx.execute(&format!("INSERT INTO stack_moved (move, sha, patch, new, pr) VALUES {}", rows.join(", ")), ())?;
        }
        tx.commit()
    }

    /// Removes the record of move `id`, which did not happen.
    pub(crate) fn drop_stack_move(&self, id: i64) -> Result<()> {
        let mut tx = self.db.begin()?;
        tx.execute("DELETE FROM stack_moved WHERE move = $1", (id,))?;
        tx.execute("DELETE FROM stack_moves WHERE id = $1", (id,))?;
        tx.commit()
    }

    /// Main moved: the commits of the tasks, the sets and their pairs follow
    /// move `id`, and nothing waits. A commit that origin/main has leaves
    /// each set. A build that has not ended keeps the commits it began with:
    /// git has them in its worktree, and its end follows the moves.
    pub(crate) fn apply_stack_move(&self, id: i64) -> Result<()> {
        let moved = self.stack_moved(id)?;
        let mut tx = self.db.begin()?;
        for Moved { sha, new, .. } in &moved {
            match new {
                Some(new) => {
                    tx.execute("UPDATE stack_commits SET sha = $2 WHERE sha = $1", (sha.as_str(), new.as_str()))?;
                    tx.execute("UPDATE stack_carried SET sha = $2 WHERE sha = $1 AND state = 'carried'", (sha.as_str(), new.as_str()))?;
                }
                None => _ = tx.execute("DELETE FROM stack_carried WHERE sha = $1 AND state = 'carried'", (sha.as_str(),))?,
            }
        }
        tx.execute("DELETE FROM stack_wait", ())?;
        tx.execute("UPDATE stack_moves SET state = 'applied' WHERE id = $1", (id,))?;
        tx.commit()
    }

    /// Posts `body`, the notice of move `id`, as message `msg`. False: the
    /// group has one.
    pub(crate) fn tell_stack_move(&self, id: i64, msg: i64, body: &str) -> Result<bool> {
        let mut tx = self.db.begin()?;
        if tx.execute("UPDATE stack_moves SET state = 'told' WHERE id = $1 AND state = 'applied'", (id,))? == 0 {
            return Ok(false);
        }
        tx.execute(INSERT_MESSAGE, (msg, SYSTEM, "task", body, None::<&str>, None::<i64>, None::<&str>, None::<&str>, None::<&str>))?;
        tx.commit()?;
        Ok(true)
    }

    /// Ends the records of `branches`, whose pull requests merged and whose
    /// commits are no more in the stack, and what waited.
    pub(crate) fn end_stack_branches(&self, branches: &[&str]) -> Result<()> {
        let mut tx = self.db.begin()?;
        for branch in branches {
            tx.execute("DELETE FROM stack_carried WHERE branch = $1 AND state = 'carried'", (*branch,))?;
            tx.execute("DELETE FROM stack_branches WHERE branch = $1", (*branch,))?;
        }
        tx.execute("DELETE FROM stack_wait", ())?;
        tx.commit()
    }

    /// The branch commits that have the change of stack commit `sha`, the
    /// newest first.
    pub(crate) fn stack_picks_of(&self, sha: &str) -> Result<Vec<String>> {
        let mut found = Vec::new();
        let mut rows = self.db.query("SELECT picked FROM stack_carried WHERE sha = $1 AND picked IS NOT NULL ORDER BY id DESC", (sha,))?;
        while rows.advance() {
            found.push(text(rows.current_row(), 0).to_owned());
        }
        rows.error().map_or(Ok(found), Err)
    }

    /// Why the stack waits for its move, if it does.
    pub(crate) fn stack_wait(&self) -> Result<Option<StackWait>> {
        let mut rows = self.db.query("SELECT kind, prs, why, origin, old, tree FROM stack_wait", ())?;
        if !rows.advance() {
            return rows.error().map_or(Ok(None), Err);
        }
        let r = rows.current_row();
        let kind = WaitKind::ALL.iter().find(|(_, name)| *name == text(r, 0)).map_or(WaitKind::Failed, |(kind, _)| *kind);
        let shown = optional(r, 3).zip(optional(r, 4)).zip(optional(r, 5)).map(|((origin, old), tree)| Shown { origin, old, tree });
        Ok(Some(StackWait { kind, prs: text(r, 1).to_owned(), why: text(r, 2).to_owned(), shown }))
    }

    /// `wait` is why the stack waits now. `notice`: its message and text,
    /// posted with it.
    pub(crate) fn keep_stack_wait(&self, wait: &StackWait, notice: Option<(i64, &str)>) -> Result<()> {
        let mut tx = self.db.begin()?;
        let StackWait { kind, prs, why, shown } = wait;
        let shown = shown.as_ref();
        tx.execute(
            "INSERT INTO stack_wait (id, kind, prs, why, origin, old, tree) VALUES (1, $1, $2, $3, $4, $5, $6) ON CONFLICT (id) DO UPDATE SET \
             kind = EXCLUDED.kind, prs = EXCLUDED.prs, why = EXCLUDED.why, origin = EXCLUDED.origin, old = EXCLUDED.old, tree = EXCLUDED.tree",
            (kind.text(), prs.as_str(), why.as_str(), shown.map(|s| s.origin.as_str()), shown.map(|s| s.old.as_str()), shown.map(|s| s.tree.as_str())),
        )?;
        if let Some((msg, body)) = notice {
            tx.execute(INSERT_MESSAGE, (msg, SYSTEM, "task", body, None::<&str>, None::<i64>, None::<&str>, None::<&str>, None::<&str>))?;
        }
        tx.commit()
    }
}
