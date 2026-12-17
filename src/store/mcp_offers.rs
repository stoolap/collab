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

//! The person's MCP tools that collab's own server lists to a member's
//! conversation: fixed as it begins, the same when it goes on.

use super::*;

impl Session {
    /// Keep the notice and its deduplication key in the same commit. The
    /// hub lock serializes this with other writes to the group stream.
    pub(crate) fn post_mcp_change(&self, id: i64, change: &crate::mcp_tools::ToolChange) -> Result<bool> {
        const KEEP: usize = 8;
        let mut tx = self.db.begin()?;
        let recent = {
            let mut rows = tx.query("SELECT digests FROM mcp_changes WHERE server = $1 AND registration = $2", (&change.server, &change.registration))?;
            if rows.advance() {
                text(rows.current_row(), 0).to_owned()
            } else if let Some(error) = rows.error() {
                return Err(error);
            } else {
                String::new()
            }
        };
        if recent.split_whitespace().any(|digest| digest == change.digest) {
            return Ok(false);
        }
        let digests = std::iter::once(change.digest.as_str()).chain(recent.split_whitespace().take(KEEP - 1)).collect::<Vec<_>>().join(" ");
        tx.execute(
            "INSERT INTO mcp_changes (server, registration, digests) VALUES ($1, $2, $3) \
             ON CONFLICT (server, registration) DO UPDATE SET digests = $3",
            (&change.server, &change.registration, digests),
        )?;
        tx.execute("INSERT INTO messages (id, author, kind, body) VALUES ($1, $2, $3, $4)", (id, SYSTEM, crate::mcp_tools::CHANGE_NOTICE, &change.body))?;
        tx.commit()?;
        Ok(true)
    }
}

#[test]
fn mcp_change_history_is_bounded_and_rolls_back_with_its_notice() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let session = Session::new(db).unwrap();
    let change = |registration: &str, i: i64| crate::mcp_tools::ToolChange {
        server: "fixture".into(),
        registration: registration.into(),
        digest: format!("{i:064x}"),
        body: format!("definition {i}"),
    };
    session.post(1, SYSTEM, "existing", "already posted", &About::default()).unwrap();
    assert!(session.post_mcp_change(1, &change("old", 0)).is_err());
    assert!(session.post_mcp_change(2, &change("old", 0)).unwrap());
    for i in 1..=8 {
        assert!(session.post_mcp_change(2 + i, &change("old", i)).unwrap());
    }
    assert!(session.post_mcp_change(11, &change("new", 8)).unwrap());
    assert!(!session.post_mcp_change(12, &change("old", 8)).unwrap());
    assert!(session.post_mcp_change(12, &change("old", 0)).unwrap());
}

/// What a member's conversation is offered.
#[derive(Debug, PartialEq)]
pub enum Offered {
    /// A new conversation: the servers are asked once, at its first list.
    Due,
    /// The tools as listed (a JSON array), and the notes on those not
    /// offered that the screen has not shown yet.
    Kept { tools: String, notes: String },
    /// A conversation that began before collab kept offers: no tool, so
    /// its tool list stays as it began.
    None,
}

/// The `calls` session of member `name`'s forwarded MCP calls.
pub fn mcp_calls(name: &str) -> String {
    format!("mcp:{name}")
}

/// The `calls` session of Claude member `name`'s Move Lines calls.
pub fn move_calls(name: &str) -> String {
    format!("move:{name}")
}

fn warning_key(session: &str, tool: &str) -> String {
    format!("{}:{session}{tool}", session.len())
}

/// What the id of an ACP agent's call begins with.
pub(crate) const ACP_CALL: &str = "agy:";

/// The scope an ACP call's warning is kept under: its id up to its
/// nonce, the fingerprint of its tool and arguments. None for a call of
/// another provider, whose scope is its tool.
pub(crate) fn acp_scope(call: &str) -> Option<&str> {
    let (fingerprint, _) = call.strip_prefix(ACP_CALL).and(call.rsplit_once(':'))?;
    call.get(..fingerprint.len() + 1)
}

/// Member `old`'s warnings are member `new`'s: a /rename, or its undo.
pub(super) fn mcp_warnings_rename(db: &Database, old: &str, new: &str) -> Result<()> {
    let (old, new) = (mcp_calls(old), mcp_calls(new));
    let head = warning_key(&old, "").len();
    let mut moved = Vec::new();
    let mut rows = db.query("SELECT id, scope FROM mcp_warnings WHERE session = $1", (old.as_str(),))?;
    while rows.advance() {
        let r = rows.current_row();
        if let Some(tool) = text(r, 1).get(head..) {
            moved.push((int(r, 0), warning_key(&new, tool)));
        }
    }
    rows.error().map_or(Ok(()), Err)?;
    drop(rows);
    for (id, scope) in moved {
        db.execute("UPDATE mcp_warnings SET session = $1, scope = $2 WHERE id = $3", (new.as_str(), scope, id))?;
    }
    Ok(())
}

/// The table is new: a database from 0.5.1 kept an unknown call only in
/// `calls`, and 0.5.1 warned of it on each card. Each such call of a
/// conversation that goes on warns once more. A conversation that ended
/// lost its member's calls (`mcp_offer_drop`), or its OpenAI prompt
/// (`items_drop`). It runs in `tx`'s transaction, the one that creates
/// the table: an open that stops before the commit leaves no table, so
/// the next open does it all again.
pub(super) fn mcp_warnings_backfill(tx: &Database) -> Result<()> {
    let mut found = Vec::new();
    let mut rows = tx.query("SELECT session, call, tool FROM calls WHERE status IN ('mcp_unknown', 'mcp_notified') ORDER BY id", ())?;
    while rows.advance() {
        let r = rows.current_row();
        found.push((text(r, 0).to_owned(), text(r, 1).to_owned(), text(r, 2).to_owned()));
    }
    rows.error().map_or(Ok(()), Err)?;
    drop(rows);
    for (session, call, tool) in found {
        if !session.starts_with("mcp:") && !tx.query("SELECT 1 FROM openai_prompts WHERE session = $1", (session.as_str(),))?.advance() {
            continue;
        }
        let scope = warning_key(&session, acp_scope(&call).unwrap_or(&tool));
        tx.execute(
            "INSERT INTO mcp_warnings (scope, session, call) VALUES ($1, $2, $3) ON CONFLICT (scope) DO UPDATE SET call = $3",
            (scope, session.as_str(), call.as_str()),
        )?;
    }
    Ok(())
}

impl Session {
    /// What member `name`'s conversation is offered: as kept; due when
    /// none is kept and the member has no conversation to go on with.
    pub fn mcp_offered(&self, name: &str) -> Result<Offered> {
        let mut rows = self.db.query("SELECT tools, notes FROM mcp_offers WHERE name = $1", (name,))?;
        if rows.advance() {
            let r = rows.current_row();
            return Ok(Offered::Kept { tools: text(r, 0).to_owned(), notes: text(r, 1).to_owned() });
        }
        rows.error().map_or(Ok(()), Err)?;
        drop(rows);
        Ok(if self.saved_session(name)?.is_some() { Offered::None } else { Offered::Due })
    }

    /// Keeps member `name`'s offer: `tools` from now on, `notes` until
    /// the screen shows them.
    pub fn mcp_offer_set(&self, name: &str, tools: &str, notes: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO mcp_offers (name, tools, notes) VALUES ($1, $2, $3) ON CONFLICT (name) DO UPDATE SET tools = $2, notes = $3",
            (name, tools, notes),
        )?;
        Ok(())
    }

    /// The notes of member `name`'s offer the screen has not shown, now
    /// marked shown.
    pub fn mcp_notes_take(&self, name: &str) -> Result<String> {
        let mut rows = self.db.query("SELECT notes FROM mcp_offers WHERE name = $1", (name,))?;
        if !rows.advance() {
            return rows.error().map_or(Ok(String::new()), Err);
        }
        let notes = text(rows.current_row(), 0).to_owned();
        drop(rows);
        if !notes.is_empty() {
            self.db.execute("UPDATE mcp_offers SET notes = '' WHERE name = $1", (name,))?;
        }
        Ok(notes)
    }

    /// The calls of `session` kept as started and never done: (call, tool).
    pub fn calls_started_in(&self, session: &str) -> Result<Vec<(String, String)>> {
        let mut rows = self.db.query("SELECT call, tool FROM calls WHERE session = $1 AND status = 'started'", (session,))?;
        let mut out = Vec::new();
        while rows.advance() {
            let r = rows.current_row();
            out.push((text(r, 0).to_owned(), text(r, 1).to_owned()));
        }
        rows.error().map_or(Ok(out), Err)
    }

    /// Keep an uncertain MCP call separately from a server's actual error.
    pub(crate) fn mcp_unknown(&self, session: &str, call: &str, tool: &str, result: &str, notified: bool) -> Result<()> {
        let mut tx = self.db.begin()?;
        let changed = tx.execute(
            "UPDATE calls SET status = $4, result = $3, is_error = TRUE WHERE session = $1 AND call = $2 AND status = 'started'",
            (session, call, result, if notified { "mcp_notified" } else { "mcp_unknown" }),
        )?;
        if changed != 0 {
            tx.execute(
                "INSERT INTO mcp_warnings (scope, session, call) VALUES ($1, $2, $3) ON CONFLICT (scope) DO UPDATE SET call = $3",
                (warning_key(session, tool), session, call),
            )?;
        }
        tx.commit()
    }

    pub(crate) fn mcp_warning(&self, session: &str, tool: &str) -> Result<Option<String>> {
        let mut rows = self.db.query("SELECT call FROM mcp_warnings WHERE scope = $1", (warning_key(session, tool),))?;
        if rows.advance() { Ok(Some(text(rows.current_row(), 0).to_owned())) } else { rows.error().map_or(Ok(None), Err) }
    }

    /// A card answered by the person acknowledges the warning it showed,
    /// not a later call whose result became unknown while the card was open.
    pub(crate) fn mcp_reviewed(&self, session: &str, tool: &str, call: &str) -> Result<()> {
        self.db.execute("DELETE FROM mcp_warnings WHERE scope = $1 AND call = $2", (warning_key(session, tool), call))?;
        Ok(())
    }

    pub(crate) fn mcp_unknown_notified(&self, session: &str, call: &str) -> Result<()> {
        self.db.execute("UPDATE calls SET status = 'mcp_notified' WHERE session = $1 AND call = $2 AND status = 'mcp_unknown'", (session, call))?;
        Ok(())
    }

    pub(crate) fn mcp_unknown_pending(&self, session: &str) -> Result<Vec<(String, String)>> {
        let mut rows = self.db.query("SELECT call, tool FROM calls WHERE session = $1 AND status = 'mcp_unknown'", (session,))?;
        let mut out = Vec::new();
        while rows.advance() {
            let row = rows.current_row();
            out.push((text(row, 0).to_owned(), text(row, 1).to_owned()));
        }
        rows.error().map_or(Ok(out), Err)
    }

    pub(super) fn mcp_warnings_drop(db: &Database, session: &str) -> Result<()> {
        db.execute("DELETE FROM mcp_warnings WHERE session = $1", (session,))?;
        Ok(())
    }

    /// Whether `session` has a call other than `call` of a tool whose
    /// full name begins with `prefix`: a server's process that starts now
    /// lost what such a call did. An error reads as yes.
    pub(crate) fn mcp_called(&self, session: &str, prefix: &str, call: &str) -> bool {
        // LIKE's _ matches any byte: the prefix is checked again here
        let rows = self.db.query("SELECT tool FROM calls WHERE session = $1 AND tool LIKE $2 AND call <> $3", (session, format!("{prefix}%"), call));
        let Ok(mut rows) = rows else { return true };
        while rows.advance() {
            if text(rows.current_row(), 0).starts_with(prefix) {
                return true;
            }
        }
        rows.error().is_some()
    }

    /// Forget the old conversation and its MCP offer, calls and warnings together.
    pub fn forget_session(&self, name: &str) -> Result<()> {
        let db = self.db.clone();
        let calls = mcp_calls(name);
        db.execute("BEGIN", ())?;
        let deleted = (|| {
            self.leave_session(name, None)?;
            db.execute("DELETE FROM sessions WHERE name = $1", (name,))?;
            db.execute("DELETE FROM mcp_offers WHERE name = $1", (name,))?;
            db.execute("DELETE FROM calls WHERE session = $1", (calls.as_str(),))?;
            Self::mcp_warnings_drop(&db, &calls)?;
            db.execute("COMMIT", ()).map(drop)
        })();
        if deleted.is_err() {
            let _ = db.execute("ROLLBACK", ());
        }
        deleted
    }
}

/// Each read of an offer takes the one row by its member's unique name;
/// the calls a restart cut take the calls key.
#[cfg(test)]
#[test]
fn offer_reads_take_their_indexes() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    db.execute("INSERT INTO mcp_offers (name, tools, notes) VALUES ('ann', '[]', '')", ()).unwrap();
    db.execute("INSERT INTO calls (session, call, tool, status) VALUES ('mcp:ann', 'c1', 't', 'started')", ()).unwrap();
    let check = super::openai_plans::check;
    check(&db, "offered", "SELECT tools, notes FROM mcp_offers WHERE name = $1", ("ann",), "Index", false);
    check(&db, "dropped", "DELETE FROM mcp_offers WHERE name = $1", ("ann",), "Index", false);
    check(&db, "started", "SELECT call, tool FROM calls WHERE session = $1 AND status = 'started'", ("mcp:ann",), "calls_key", false);
    check(&db, "warning", "SELECT call FROM mcp_warnings WHERE scope = $1", ("7:mcp:annt",), "Index", false);
}

#[cfg(test)]
#[test]
fn reviews_do_not_erase_a_later_warning_and_the_journal_changes_atomically() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    let (session, tool) = ("mcp:ann", "mcp__collab__example__echo");
    s.call_started(session, "lost", tool).unwrap();
    db.execute("DROP TABLE mcp_warnings", ()).unwrap();
    assert!(s.mcp_unknown(session, "lost", tool, "unknown", false).is_err());
    assert!(matches!(s.call_of(session, "lost").unwrap(), Some(Call::Started(_))));
    init_schema(&db).unwrap();
    s.mcp_unknown(session, "lost", tool, "unknown", false).unwrap();
    let shown = s.mcp_warning(session, tool).unwrap().unwrap();
    assert_eq!(shown, "lost");
    s.call_started(session, "later", tool).unwrap();
    s.mcp_unknown(session, "later", tool, "unknown too", false).unwrap();
    s.mcp_unknown_notified(session, "later").unwrap();
    s.mcp_reviewed(session, tool, &shown).unwrap();
    assert_eq!(s.mcp_warning(session, tool).unwrap().as_deref(), Some("later"));
    assert!(s.mcp_warning("mcp:bob", tool).unwrap().is_none());
    s.forget_session("ann").unwrap();
    assert!(s.mcp_warning(session, tool).unwrap().is_none());
}

#[cfg(test)]
#[test]
fn a_renamed_member_keeps_its_warnings_and_an_undo_gives_them_back() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    let (tool, acp) = ("mcp__collab__example__echo", "agy:00ff:");
    for (call, scope) in [("lost", tool), ("agy:00ff:01", acp)] {
        s.call_started("mcp:ann", call, tool).unwrap();
        s.mcp_unknown("mcp:ann", call, scope, "unknown", false).unwrap();
    }
    s.call_started("mcp:annb", "other", tool).unwrap();
    s.mcp_unknown("mcp:annb", "other", tool, "unknown", false).unwrap();
    s.rename_member("ann", "bea", false).unwrap();
    assert_eq!(s.mcp_warning("mcp:bea", tool).unwrap().as_deref(), Some("lost"));
    assert_eq!(s.mcp_warning("mcp:bea", acp).unwrap().as_deref(), Some("agy:00ff:01"));
    assert!(s.mcp_warning("mcp:ann", tool).unwrap().is_none());
    assert_eq!(s.mcp_warning("mcp:annb", tool).unwrap().as_deref(), Some("other"));
    s.rename_member("bea", "ann", true).unwrap();
    assert_eq!(s.mcp_warning("mcp:ann", tool).unwrap().as_deref(), Some("lost"));
    assert!(s.mcp_warning("mcp:bea", acp).unwrap().is_none());
}

/// A 0.5.1 database kept an unknown call only in `calls`: it warns once
/// after the upgrade, as 0.5.1 warned, and a reviewed warning stays gone.
#[cfg(test)]
#[test]
fn an_upgrade_keeps_the_unknown_calls_of_live_conversations_as_warnings_once() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    db.execute("DROP TABLE mcp_warnings", ()).unwrap();
    let s = Session::new(db.clone()).unwrap();
    let (tool, openai) = ("mcp__collab__example__echo", "mcp__example__echo");
    let row = |session: &str, call: &str, tool: &str, status: &str| {
        db.execute("INSERT INTO calls (session, call, tool, status, result, is_error) VALUES ($1, $2, $3, $4, 'r', TRUE)", (session, call, tool, status))
            .unwrap();
    };
    row("mcp:ann", "agy:00ff:01", tool, "mcp_notified");
    row("mcp:ann", "agy:00ff:02", tool, "mcp_unknown");
    row("mcp:bob", "toolu_1", tool, "mcp_notified");
    row("mcp:bob", "toolu_2", "mcp__collab__example__other", "done");
    // an OpenAI conversation that goes on, and one /clear ended
    s.prompt_set("live", "instructions", None).unwrap();
    row("live", "call_1", openai, "mcp_notified");
    row("cleared", "call_2", openai, "mcp_unknown");
    init_schema(&db).unwrap();
    assert_eq!(s.mcp_warning("mcp:ann", "agy:00ff:").unwrap().as_deref(), Some("agy:00ff:02"));
    assert_eq!(s.mcp_warning("mcp:bob", tool).unwrap().as_deref(), Some("toolu_1"));
    assert!(s.mcp_warning("mcp:bob", "mcp__collab__example__other").unwrap().is_none());
    assert_eq!(s.mcp_warning("live", openai).unwrap().as_deref(), Some("call_1"));
    assert!(s.mcp_warning("cleared", openai).unwrap().is_none());
    s.mcp_reviewed("mcp:bob", tool, "toolu_1").unwrap();
    init_schema(&db).unwrap();
    assert!(s.mcp_warning("mcp:bob", tool).unwrap().is_none());
}

#[test]
fn an_upgrade_cut_before_its_commit_is_done_again_at_the_next_open() {
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let path = format!("file://{}", dir.path().join("db").display());
    let tool = "mcp__collab__example__echo";
    let db = Database::open(&path).unwrap();
    init_schema(&db).unwrap();
    db.execute("DROP TABLE mcp_warnings", ()).unwrap();
    db.execute("INSERT INTO calls (session, call, tool, status, result, is_error) VALUES ('mcp:bob', 'toolu_1', $1, 'mcp_notified', 'r', TRUE)", (tool,))
        .unwrap();
    // the log write of the upgrade's commit fails: neither the table nor
    // its index stays, in this open or the next one
    stoolap::test_failpoints::WAL_WRITE_FAIL.store(true, Ordering::SeqCst);
    let cut = init_schema(&db);
    stoolap::test_failpoints::WAL_WRITE_FAIL.store(false, Ordering::SeqCst);
    assert!(cut.is_err());
    assert!(db.query("SELECT 1 FROM mcp_warnings", ()).is_err());
    // the failed write poisoned the log, as a stop would end the process:
    // the next open replays it
    assert!(db.close().is_err());
    drop(db);
    let db = Database::open(&path).unwrap();
    assert!(db.query("SELECT 1 FROM mcp_warnings", ()).is_err());
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    assert_eq!(s.mcp_warning("mcp:bob", tool).unwrap().as_deref(), Some("toolu_1"));
    s.mcp_reviewed("mcp:bob", tool, "toolu_1").unwrap();
    db.close().unwrap();
    let db = Database::open(&path).unwrap();
    init_schema(&db).unwrap();
    assert!(Session::new(db).unwrap().mcp_warning("mcp:bob", tool).unwrap().is_none());
}
