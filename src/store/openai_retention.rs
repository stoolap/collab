//! OpenAI request summaries and the offline retention command.

use super::*;
use crate::openai_accounting::pricing::{Estimate, Total};
use crate::platform::paths::Paths;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use stoolap::ApiTransaction;

mod backup;
#[cfg(test)]
mod run_tests;
pub mod sessions;

// The one-column UNIQUE index is required by ON CONFLICT. Stoolap uses
// INTEGER only for primary keys, so the text bucket has a separate index.
const SPEND_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS openai_spend_summary (bucket TEXT NOT NULL, name TEXT NOT NULL, model TEXT NOT NULL, \
    api BOOLEAN NOT NULL, long_context BOOLEAN NOT NULL, requests INTEGER NOT NULL, input INTEGER NOT NULL, cached INTEGER NOT NULL, output INTEGER NOT NULL, \
    last_at TIMESTAMP)";
// The newest `at` a row folded: a span of its member that starts at or
// after it reads no row that is gone. NULL in a row folded before it was
// kept, and it stays NULL: that member's spans are known only past the cut.
const SPEND_LAST_AT: &str = "ALTER TABLE openai_spend_summary ADD COLUMN last_at TIMESTAMP";
// openai_requests' `tier`, as its rows had it; NULL is standard.
const SPEND_TIER: &str = "ALTER TABLE openai_spend_summary ADD COLUMN tier TEXT";
const SPEND_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS openai_spend_summary_bucket ON openai_spend_summary (bucket)";
const SPEND_FOLD: &str = "SELECT name, model, COALESCE(api, false), input > 272000, COUNT(*), SUM(input), \
    SUM(CASE WHEN cached > input THEN input ELSE cached END), SUM(output), MAX(at), tier FROM openai_requests WHERE id > $1 AND id <= $2 \
    GROUP BY name, model, COALESCE(api, false), input > 272000, tier";
const SPEND_READ: &str = "SELECT name, model, api, long_context, requests, input, cached, output, tier FROM openai_spend_summary";
const SPEND_NAMES: &str = "SELECT name, last_at FROM openai_spend_summary";
const SPEND_MEMBER: &str = "SELECT name, model, api, long_context, requests, input, cached, output, last_at, tier FROM openai_spend_summary WHERE name = $1";
const SPEND_UPSERT: &str = "INSERT INTO openai_spend_summary (bucket, name, model, api, long_context, requests, input, cached, output, last_at, tier) \
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) ON CONFLICT (bucket) DO UPDATE SET requests = openai_spend_summary.requests + excluded.requests, \
    input = openai_spend_summary.input + excluded.input, cached = openai_spend_summary.cached + excluded.cached, output = openai_spend_summary.output + excluded.output, \
    last_at = CASE WHEN excluded.last_at IS NULL OR excluded.last_at > openai_spend_summary.last_at THEN excluded.last_at ELSE openai_spend_summary.last_at END";

const SESSION_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS openai_session_summary (session TEXT NOT NULL, through INTEGER NOT NULL, requests INTEGER NOT NULL, \
    input INTEGER NOT NULL, cached INTEGER NOT NULL, output INTEGER NOT NULL, last_at TIMESTAMP NOT NULL, main_id INTEGER, main_kind TEXT, \
    main_input INTEGER, main_cached INTEGER, main_output INTEGER, main_reasoning INTEGER, main_at TIMESTAMP, main_api BOOLEAN)";
// Required for the session upsert and point reads.
const SESSION_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS openai_session_summary_session ON openai_session_summary (session)";
const SESSION_FOLD: &str = "SELECT session, id, input, cached, output, at, kind, error, reasoning, api FROM openai_requests \
    WHERE id > $1 AND id <= $2 ORDER BY id";
const SESSION_UPSERT: &str = "INSERT INTO openai_session_summary (session, through, requests, input, cached, output, last_at) \
    VALUES ($1, $2, 1, $3, $4, $5, $6) ON CONFLICT (session) DO UPDATE SET through = excluded.through, \
    requests = openai_session_summary.requests + 1, input = openai_session_summary.input + excluded.input, \
    cached = openai_session_summary.cached + excluded.cached, output = openai_session_summary.output + excluded.output, \
    last_at = CASE WHEN excluded.last_at > openai_session_summary.last_at THEN excluded.last_at ELSE openai_session_summary.last_at END";
const SESSION_MAIN: &str = "UPDATE openai_session_summary SET main_id = $2, main_kind = $3, main_input = $4, main_cached = $5, \
    main_output = $6, main_reasoning = $7, main_at = $8, main_api = $9 WHERE session = $1";
const SESSION_READ: &str = "SELECT through, requests, input, cached, output FROM openai_session_summary WHERE session = $1";
const SESSION_LAST: &str = "SELECT main_kind, main_input, main_cached, main_output, main_reasoning, main_at \
    FROM openai_session_summary WHERE session = $1 AND main_id IS NOT NULL";
// `through_at` is the newest `at` of the rows folded: a task's span that
// starts before it reads rows that are gone (`span_known`).
const WATERMARK_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS openai_retention_state (id INTEGER PRIMARY KEY, through INTEGER NOT NULL, through_at TIMESTAMP)";
const BOUNDARY: &str = "SELECT through, through_at FROM openai_retention_state WHERE id = 1";
#[cfg(test)]
const WATERMARK_READ: &str = "SELECT through FROM openai_retention_state WHERE id = 1";
#[cfg(test)]
const WATERMARK_AT: &str = "SELECT through_at FROM openai_retention_state WHERE id = 1";
const WATERMARK_SET: &str = "INSERT INTO openai_retention_state (id, through, through_at) VALUES (1, $1, $2) \
    ON CONFLICT (id) DO UPDATE SET through = excluded.through, through_at = excluded.through_at";
const DROP_FOLDED: &str = "DELETE FROM openai_requests WHERE id > $1 AND id <= $2";
// The tool calls those requests made.
const DROP_CALLS: &str = "DELETE FROM openai_tool_calls WHERE request <= $1";
// The tool calls whose request row could not be kept go by their own time.
const LOOSE_CALLS: &str = "SELECT COUNT(*) FROM openai_tool_calls WHERE request IS NULL AND at <= $1";
const DROP_LOOSE_CALLS: &str = "DELETE FROM openai_tool_calls WHERE request IS NULL AND at <= $1";
// The next rows a fold may take, in id order: it stops at the first past
// the cut, so a clock that stepped back folds no row a later span reads.
const CUT_BATCH: &str = "SELECT id, at FROM openai_requests WHERE id > $1 ORDER BY id LIMIT $2";
const PREVIEW_BATCH: &str = "SELECT id, at, name, session, kind, model, effort, error FROM openai_requests WHERE id > $1 ORDER BY id LIMIT $2";
const BATCH: i64 = 500;

pub(super) fn init(db: &Database) -> Result<()> {
    for sql in [SPEND_SCHEMA, SPEND_INDEX, SESSION_SCHEMA, SESSION_INDEX, WATERMARK_SCHEMA] {
        db.execute(sql, ())?;
    }
    for sql in [SPEND_LAST_AT, SPEND_TIER] {
        match db.execute(sql, ()) {
            Ok(_) | Err(stoolap::Error::DuplicateColumn) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(super) fn last(db: &Database, session: &str) -> Result<Option<LastRequest>> {
    last_request(db.query(SESSION_LAST, (session,))?)
}

pub(super) fn boundary(db: &Database) -> Result<(i64, Option<At>)> {
    let mut rows = db.query(BOUNDARY, ())?;
    if rows.advance() {
        let r = rows.current_row();
        return Ok((int(r, 0), r.get(1).and_then(Value::as_timestamp)));
    }
    rows.error().map_or(Ok((0, None)), Err)
}

/// The members whose requests a fold took, each with the newest `at` it
/// took of theirs: only a span of theirs that starts before it can read
/// rows that are gone. None when one of their rows has no `last_at`.
pub(super) fn folded_names(db: &Database) -> Result<Vec<(String, Option<At>)>> {
    let mut rows = db.query(SPEND_NAMES, ())?;
    let mut names: Vec<(String, Option<At>)> = Vec::new();
    while rows.advance() {
        let r = rows.current_row();
        let (name, at) = (text(r, 0), r.get(1).and_then(Value::as_timestamp));
        match names.iter_mut().find(|n| n.0 == name) {
            Some(n) => n.1 = n.1.zip(at).map(|(a, b)| a.max(b)),
            None => names.push((name.to_owned(), at)),
        }
    }
    rows.error().map_or(Ok(names), Err)
}

pub(super) fn session_totals(db: &Database, session: &str) -> Result<Option<(i64, [u64; 4])>> {
    let mut rows = db.query(SESSION_READ, (session,))?;
    if rows.advance() {
        let r = rows.current_row();
        return Ok(Some((int(r, 0), std::array::from_fn(|i| u64::try_from(int(r, i + 1)).unwrap_or_default()))));
    }
    rows.error().map_or(Ok(None), Err)
}

/// Request detail is kept this long.
const KEEP_DAYS: i64 = 30;
/// An unfinished task holds the cut back for its spans this long after the
/// turn end its first event follows. Past it the cut goes on, and that
/// task's tokens are unknown, so one stale task does not stop retention.
const PIN_DAYS: i64 = 90;

/// The newest request time a fold may take at `now`, and the task that
/// holds it back with the start of its span, for the preview to name.
/// A task's tokens are its owners' requests in spans (from, to] between
/// their turn ends; the replay of a start (`held_claims`) reads every
/// unfinished task's events and each member's turn end at or before its
/// first one. No span starts before that turn end, so the cut stops there.
/// Only an unfinished task pins: a finished one's tokens are in its
/// metrics. A task pins by its first span start alone, so its own later
/// events do not renew PIN_DAYS.
fn cut(store: &Session, now: At) -> Result<(At, Option<(i64, At)>)> {
    let (held, _) = store.held_claims()?;
    let mut unfinished = std::collections::HashSet::new();
    let mut rows = store.db.query(HELD, ())?;
    while rows.advance() {
        unfinished.insert(int(rows.current_row(), 0));
    }
    rows.error().map_or(Ok(()), Err)?;
    let mut first: BTreeMap<i64, At> = BTreeMap::new();
    for h in held.iter().filter(|h| unfinished.contains(&h.task)) {
        // a member with no turn before it starts at the turn after it
        let Some(from) = h.before.map(|t| t.1).or(h.at) else { continue };
        first.entry(h.task).and_modify(|f| *f = (*f).min(from)).or_insert(from);
    }
    let floor = now - chrono::Duration::days(PIN_DAYS);
    let mut cut = (now - chrono::Duration::days(KEEP_DAYS), None);
    for (task, from) in first {
        if from >= floor && from < cut.0 {
            cut = (from, Some((task, from)));
        }
    }
    Ok(cut)
}

/// The last request a fold after `after` may take with `cut`, at most
/// `limit` rows on, and the newest `at` among them (none when none).
fn fold_through(db: &Database, after: i64, cut: At, limit: i64) -> Result<(i64, Option<At>, i64)> {
    let mut rows = db.query(CUT_BATCH, (after, limit))?;
    let (mut through, mut newest, mut count) = (after, None, 0);
    while rows.advance() {
        let r = rows.current_row();
        let at = r.get(1).and_then(Value::as_timestamp).ok_or_else(|| stoolap::Error::internal("request has no timestamp"))?;
        if at > cut {
            break;
        }
        through = int(r, 0);
        newest = newest.max(Some(at));
        count += 1;
    }
    rows.error().map_or(Ok((through, newest, count)), Err)
}

struct Preview {
    through: i64,
    rows: i64,
    bytes: usize,
    held: i64,
}

fn preview(db: &Database, after: i64, cut: At, nominal: At) -> Result<Preview> {
    let mut p = Preview { through: after, rows: 0, bytes: 0, held: 0 };
    let mut cursor = after;
    let mut pinned = false;
    loop {
        let mut rows = db.query(PREVIEW_BATCH, (cursor, BATCH))?;
        let before = cursor;
        while rows.advance() {
            let r = rows.current_row();
            let at = r.get(1).and_then(Value::as_timestamp).ok_or_else(|| stoolap::Error::internal("request has no timestamp"))?;
            if at > nominal {
                return Ok(p);
            }
            cursor = int(r, 0);
            pinned |= at > cut;
            if pinned {
                p.held += 1;
            } else {
                p.through = cursor;
                p.rows += 1;
                // Eleven numbers, a timestamp, a flag and the text bytes.
                p.bytes = p.bytes.saturating_add(97 + (2..8).map(|i| text(r, i).len()).sum::<usize>());
            }
        }
        if let Some(e) = rows.error() {
            return Err(e);
        }
        if cursor == before {
            return Ok(p);
        }
    }
}

fn fold_batch(db: &Database, after: i64, through: i64, at: At, count: i64, before_commit: impl FnOnce(&mut ApiTransaction) -> Result<()>) -> Result<()> {
    let mut tx = db.begin()?;
    fold_spend(&mut tx, after, through)?;
    fold_sessions(&mut tx, after, through)?;
    tx.execute(WATERMARK_SET, (through, at))?;
    if tx.execute(DROP_FOLDED, (after, through))? != count {
        return Err(stoolap::Error::internal("retention batch changed since it was selected"));
    }
    tx.execute(DROP_CALLS, (through,))?;
    before_commit(&mut tx)?;
    tx.commit()
}

/// Run only with the exclusive database and maintenance locks. The CLI
/// checks the terminal before calling this and supplies its confirmation.
pub fn run(db: &Database, paths: &Paths, apply: bool, out: &mut dyn Write, confirm: impl FnOnce(&mut dyn Write) -> io::Result<bool>) -> io::Result<()> {
    run_with_space(db, paths, apply, out, confirm, backup::available)
}

fn run_with_space(
    db: &Database,
    paths: &Paths,
    apply: bool,
    out: &mut dyn Write,
    confirm: impl FnOnce(&mut dyn Write) -> io::Result<bool>,
    free_space: impl FnOnce(&Path) -> io::Result<u64>,
) -> io::Result<()> {
    let store = Session::new(db.clone()).map_err(io::Error::other)?;
    let (mut after, mut newest) = boundary(db).map_err(io::Error::other)?;
    let now = chrono::Utc::now();
    let nominal = now - chrono::Duration::days(KEEP_DAYS);
    let (cut, pin) = cut(&store, now).map_err(io::Error::other)?;
    let p = preview(db, after, cut, nominal).map_err(io::Error::other)?;
    writeln!(out, "OpenAI request retention for {}", paths.root.display())?;
    writeln!(out, "30-day UTC cutoff: {nominal}. Effective cutoff: {cut}.")?;
    writeln!(out, "{} candidate rows ({} estimated detail bytes, not disk space freed).", p.rows, p.bytes)?;
    if p.rows > 0 {
        writeln!(out, "Candidate ID range: {after} < id <= {}.", p.through)?;
        writeln!(
            out,
            "Cleanup removes the entire individual request rows in this range, including turn, sequence, model, timestamp, per-request tokens, status, error, tries and duration, and the records of the tool calls they made. Summaries do not preserve a request time series."
        )?;
    }
    let loose = db.query_one::<i64, _>(LOOSE_CALLS, (cut,)).map_err(io::Error::other)?;
    if loose > 0 {
        writeln!(out, "Cleanup removes {loose} tool call records up to the effective cutoff whose request was not kept.")?;
    }
    if let Some((task, from)) = pin {
        writeln!(out, "Task {task}, first span {from}, holds {} rows beyond 30 days.", p.held)?;
    }
    if (p.rows == 0 && loose == 0) || !apply {
        writeln!(out, "No detail removed. No backup created.")?;
        return Ok(());
    }

    let spend = store.api_spend().map_err(io::Error::other)?;
    let path = verified_backup(db, paths, out, free_space, |_, _| Ok(()))?;
    if !confirm(out)? {
        writeln!(out, "No detail removed. The backup remains.")?;
        return Ok(());
    }

    let mut removed = 0;
    while after < p.through {
        let (through, at, count) = fold_through(db, after, cut, BATCH).map_err(io::Error::other)?;
        if through <= after || through > p.through || count > p.rows - removed {
            return Err(io::Error::other("retention prefix changed since confirmation"));
        }
        let at = newest.max(at).ok_or_else(|| io::Error::other("retention batch has no timestamp"))?;
        writeln!(out, "Removing {count} request rows with IDs > {after} and <= {through}.")?;
        out.flush()?;
        fold_batch(db, after, through, at, count, |_| Ok(())).map_err(io::Error::other)?;
        after = through;
        newest = Some(at);
        removed += count;
    }
    if removed != p.rows || store.api_spend().map_err(io::Error::other)? != spend {
        return Err(io::Error::other(format!("retention check failed after {removed} committed deletions; backup: {}", path.display())));
    }
    if loose > 0 {
        let dropped = db.execute(DROP_LOOSE_CALLS, (cut,)).map_err(io::Error::other)?;
        writeln!(out, "Removed {dropped} tool call records whose request was not kept.")?;
    }
    writeln!(out, "Removed {removed} detail rows. OpenAI Spend totals match.")
}

fn verified_backup(
    db: &Database,
    paths: &Paths,
    out: &mut dyn Write,
    free_space: impl FnOnce(&Path) -> io::Result<u64>,
    compare: impl FnOnce(&Database, &Database) -> Result<()>,
) -> io::Result<std::path::PathBuf> {
    let (path, bytes) = backup::verified(db, &paths.data, free_space, compare)?;
    writeln!(out, "Verified backup: {} ({bytes} bytes).", path.display())?;
    writeln!(out, "The private backup holds full request and conversation content. Only you decide when to remove it.")?;
    writeln!(out, "Restore to a separate directory first. Do not use the restore if its next request ID does not exceed its summary watermark.")?;
    Ok(path)
}

/// Whether a span from `from` reads only rows still there: a fold took
/// none after `through_at`, and the span leaves out rows at `from`. A
/// span that is not makes its task's tokens unknown, never a smaller
/// number; its dollars come from the turns' spend and stay.
pub(super) fn span_known(through_at: Option<At>, from: At) -> bool {
    through_at.is_none_or(|t| from >= t)
}

fn fold_sessions(tx: &mut ApiTransaction, after: i64, through: i64) -> Result<()> {
    let mut rows = tx.query(SESSION_FOLD, (after, through))?;
    while rows.advance() {
        let r = rows.current_row();
        let session = text(r, 0);
        let at = r.get(5).and_then(Value::as_timestamp).ok_or_else(|| stoolap::Error::internal("request has no timestamp"))?;
        let [input, cached, output] = [int(r, 2), int(r, 3), int(r, 4)];
        let id = int(r, 1);
        tx.execute(SESSION_UPSERT, (session, id, input, cached, output, at))?;
        let kind = text(r, 6);
        if matches!(kind, "turn" | "compact") && r.get(7).is_some_and(Value::is_null) {
            // Rows arrive in ID order, which is also how last_in picks.
            tx.execute(SESSION_MAIN, (session, id, kind, input, cached, output, int(r, 8), at, flag(r, 9)))?;
        }
    }
    rows.error().map_or(Ok(()), Err)
}

fn fold_spend(tx: &mut ApiTransaction, after: i64, through: i64) -> Result<()> {
    let mut rows = tx.query(SPEND_FOLD, (after, through))?;
    while rows.advance() {
        let r = rows.current_row();
        tx.execute(SPEND_UPSERT, spend_params(text(r, 0), r)?)?;
    }
    rows.error().map_or(Ok(()), Err)
}

/// Re-key the folded rows in the member rename transaction so the next
/// fold adds to the same bucket. Unknown history stays unknown in a merge.
pub(super) fn rename_spend(tx: &Database, old: &str, new: &str) -> Result<()> {
    let mut rows = tx.query(SPEND_MEMBER, (old,))?;
    while rows.advance() {
        tx.execute(SPEND_UPSERT, spend_params(new, rows.current_row())?)?;
    }
    rows.error().map_or(Ok(()), Err)?;
    drop(rows);
    tx.execute("DELETE FROM openai_spend_summary WHERE name = $1", (old,))?;
    Ok(())
}

fn spend_params(name: &str, r: &Row) -> Result<Vec<Value>> {
    let model = text(r, 1);
    let api = flag(r, 2);
    let long = flag(r, 3);
    // JSON encodes string boundaries and escapes delimiters, so no two
    // distinct tuples share a key, even if a model has punctuation.
    // A standard bucket keeps the key it had before `tier`.
    let tier = tier(r, 9).kept();
    let key = match tier {
        None => serde_json::to_string(&(name, model, api, long)),
        Some(tier) => serde_json::to_string(&(name, model, api, long, tier)),
    };
    let key = key.map_err(|e| stoolap::Error::internal(e.to_string()))?;
    let last = r.get(8).cloned().unwrap_or(Value::null_unknown());
    let tier = tier.map_or_else(Value::null_unknown, Value::text);
    let [requests, input, cached, output] = [4, 5, 6, 7].map(|i| int(r, i).into());
    Ok(vec![key.into(), name.into(), model.into(), api.into(), long.into(), requests, input, cached, output, last, tier])
}

fn flag(r: &Row, i: usize) -> bool {
    r.get(i).and_then(Value::as_boolean).unwrap_or(false)
}

pub(super) fn add_spend(db: &Database, totals: &mut BTreeMap<String, Total>) -> Result<()> {
    let mut rows = db.query(SPEND_READ, ())?;
    while rows.advance() {
        let r = rows.current_row();
        let n = |i| u64::try_from(int(r, i)).unwrap_or_default();
        // Each bucket already gives the context length for every request it folded.
        let largest = if flag(r, 3) { 272_001 } else { 0 };
        totals.entry(text(r, 0).to_owned()).or_default().add(Total::count_at(tier(r, 8), text(r, 1), flag(r, 2), n(4), [n(5), n(6), n(7)], largest));
    }
    rows.error().map_or(Ok(()), Err)
}

#[test]
fn a_rename_keeps_live_and_reopened_spend_across_colliding_folds() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}?sync=full", dir.path().display());
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    store.join("ann").unwrap();
    let at = chrono::Utc::now();
    for (name, input) in [("ann", 10_i64), ("bea", 20), ("ann", 30)] {
        db.execute(
            "INSERT INTO openai_requests (name, session, turn, seq, kind, model, api, input, cached, output, reasoning, tries, ms, at) \
             VALUES ($1, 's1', 1, 1, 'turn', 'gpt-5.4', true, $2, 0, 8, 0, 1, 3, $3)",
            (name, input, at),
        )
        .unwrap();
    }
    fold_batch(&db, 0, 2, at, 2, |_| Ok(())).unwrap();
    db.execute("UPDATE openai_spend_summary SET last_at = NULL WHERE name = 'ann'", ()).unwrap();
    let hub = crate::runtime::hub::Hub::new(store).unwrap();
    hub.load_api_spend().unwrap();
    let total = hub.api_spend.group();
    assert_eq!(total.tokens, [60, 0, 24]);

    // Fail after the raw update; the member's old name and raw rows must stay.
    db.execute("ALTER TABLE openai_spend_summary RENAME TO test_hidden_summary", ()).unwrap();
    assert!(hub.rename_member("ann", "bea").is_err());
    db.execute("ALTER TABLE test_hidden_summary RENAME TO openai_spend_summary", ()).unwrap();
    assert!(hub.read(|s| s.known("ann")).unwrap());
    assert_eq!(db.query_one::<String, _>("SELECT name FROM openai_requests WHERE id = 3", ()).unwrap(), "ann");

    hub.rename_member("ann", "bea").unwrap();
    assert_eq!(hub.api_spend.member("bea"), total);
    assert_eq!(hub.api_spend.member("ann"), Default::default());
    assert_eq!(hub.api_spend.group(), total);
    let before = at - chrono::Duration::seconds(1);
    assert!(!hub.read(|s| s.request_span_known("bea", before)));
    assert!(hub.read(|s| s.request_span_known("ann", before)));
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_spend_summary WHERE name = 'bea' AND last_at IS NULL", ()).unwrap(), 1);
    assert_eq!(db.query_one::<String, _>("SELECT name FROM openai_requests WHERE id = 3 AND session = 's1'", ()).unwrap(), "bea");

    // The next fold must find the moved key; an undo returns the combined total.
    fold_batch(&db, 2, 3, at, 1, |_| Ok(())).unwrap();
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_spend_summary", ()).unwrap(), 1);
    hub.undo_rename_member("ann", "bea").unwrap();
    assert_eq!(hub.api_spend.member("ann"), total);
    assert_eq!(hub.api_spend.group(), total);
    drop(hub);
    db.close().unwrap();

    let db = Database::open(&dsn).unwrap();
    let store = Session::new(db).unwrap();
    let spending = store.api_spend().unwrap();
    assert_eq!(spending.len(), 1);
    assert_eq!(spending["ann"], total);
}

/// A fold keeps each tier's requests apart, also ultrafast's two prices,
/// and reads a summary row and a request from before the column as standard.
#[test]
fn fast_mode_spend_keeps_its_tiers_through_a_fold_and_reads_old_rows_as_standard() {
    use crate::openai_accounting::{Route, Tier, Usage};
    let db = Database::open_in_memory().unwrap();
    // the tables as they were before `tier`
    init_schema(&db).unwrap();
    for table in ["openai_requests", "openai_spend_summary"] {
        db.execute(&format!("ALTER TABLE {table} DROP COLUMN tier"), ()).unwrap();
    }
    db.execute(
        "INSERT INTO openai_requests (name, session, turn, seq, kind, model, api, input, cached, output, reasoning, tries, ms) \
         VALUES ('ann', 's1', 1, 1, 'turn', 'gpt-6.2-sol', true, 1000000, 0, 0, 0, 1, 3)",
        (),
    )
    .unwrap();
    let key = r#"["ann","gpt-6.2-sol",true,true]"#;
    db.execute("INSERT INTO openai_spend_summary VALUES ($1, 'ann', 'gpt-6.2-sol', true, true, 1, 1000000, 0, 0, NOW())", (key,)).unwrap();
    init_schema(&db).unwrap();

    let store = Session::new(db.clone()).unwrap();
    assert_eq!(store.api_spend().unwrap()["ann"].api.dollars(), 4.0);
    let request = Request { name: "ann", session: "s1", turn: 1, seq: 1, kind: "turn", model: "gpt-6.2-sol", effort: None };
    let at = |time: &str| chrono::DateTime::parse_from_rfc3339(time).unwrap().to_utc();
    let served = [
        Some(Tier::named("priority")),
        // one request on each side of March 1, 2027 Pacific
        Some(Tier::named("ultrafast").sent_at(at("2027-03-01T07:59:59Z"))),
        Some(Tier::named("ultrafast").sent_at(at("2027-03-01T08:00:00Z"))),
        Some(Tier::Standard),
        Some(Tier::Other),
        None,
    ];
    for tier in served {
        let usage = Usage { input: 1_000_000, tier, ..Usage::default() };
        store.request_add_on(&request, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 }, Route::Api).unwrap();
    }
    // $ per 1M input: 2, fast 4, ultrafast 6 and then 12, and one with no price
    let before = store.api_spend().unwrap();
    assert_eq!((before["ann"].api.dollars(), before["ann"].api.unpriced, before["ann"].api.requests), (30.0, 1, 8));
    fold_batch(&db, 0, 7, chrono::Utc::now(), 7, |_| Ok(())).unwrap();
    assert_eq!(store.api_spend().unwrap(), before);
    let rows = |sql: &str| db.query_one::<i64, _>(sql, ()).unwrap();
    // the old summary row took the standard ones
    assert_eq!(rows("SELECT requests FROM openai_spend_summary WHERE tier IS NULL"), 4);
    assert_eq!(rows("SELECT COUNT(*) FROM openai_spend_summary"), 5);
    rename_spend(&db, "ann", "bea").unwrap();
    assert_eq!(store.api_spend().unwrap()["bea"], before["ann"]);
}

#[test]
fn openai_spend_survives_every_detail_cut() {
    let dir = tempfile::tempdir().unwrap();
    for cut in 0..=6_i64 {
        let db = Database::open(&format!("file://{}", dir.path().join(cut.to_string()).display())).unwrap();
        init_schema(&db).unwrap();
        let session = Session::new(db.clone()).unwrap();
        // Each paid request priced alone: the price of the summed tokens
        // must equal it, as the price has no per-request term.
        let mut per_row = Estimate::default();
        for (model, api, input, cached, tries) in [
            ("gpt-5.4", Value::Boolean(true), 272_000_i64, 272_001_i64, 1),
            // A legacy combined row stays one row in its original bucket.
            ("gpt-5.4", Value::Boolean(true), 272_001, 1, 2),
            ("gpt-5.4", Value::Boolean(true), 6, 3, 1),
            ("not-priced", Value::Boolean(true), 5, 1, 1),
            ("gpt-5.4", Value::Boolean(false), 8, 3, 1),
            ("gpt-5.4", Value::Null(stoolap::DataType::Boolean), 10, 4, 1),
        ] {
            if api == Value::Boolean(true) {
                per_row.add(Estimate::count(model, 1, [input as u64, cached as u64, 8], input as u64));
            }
            db.execute(
                "INSERT INTO openai_requests (name, session, turn, seq, kind, model, api, input, cached, output, reasoning, tries, ms) \
                VALUES ('ann', 's1', 1, 1, 'turn', $1, $2, $3, $4, 8, 2, $5, 3)",
                vec![model.into(), api, input.into(), cached.into(), tries.into()],
            )
            .unwrap();
        }
        let before = session.api_spend_detail().unwrap();
        assert_eq!(before["ann"].api, per_row);
        assert_eq!(before["ann"].plan_requests, 2);
        assert_eq!(before["ann"].tokens, [544_030, 272_012, 48]);
        assert_eq!(before["ann"].api.unpriced, 1);
        assert!(before["ann"].api.long_context);
        // One-row batches exercise upsert, including two rows in a key.
        for id in 1..=cut {
            let at = time(&db, &format!("SELECT at FROM openai_requests WHERE id = {id}")).unwrap();
            fold_batch(&db, id - 1, id, at, 1, |_| Ok(())).unwrap();
        }
        let after = session.api_spend().unwrap();
        assert_eq!(before, after, "cut {cut}");
        db.close().unwrap();
    }
}

#[test]
fn openai_session_survives_every_detail_cut_and_rebases_a_live_cursor() {
    let dir = tempfile::tempdir().unwrap();
    for cut in 0..=5_i64 {
        let db = Database::open(&format!("file://{}", dir.path().join(cut.to_string()).display())).unwrap();
        init_schema(&db).unwrap();
        let mut session = Session::new(db.clone()).unwrap();
        db.execute("INSERT INTO openai_retention_state VALUES (1, 0, NULL)", ()).unwrap();
        for (seq, (kind, error)) in
            [("turn", None), ("compact", Some("unkept")), ("compact", None), ("btw", None), ("turn", Some("refused"))].into_iter().enumerate()
        {
            db.execute(
                "INSERT INTO openai_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, error, tries, ms, api) \
                VALUES ('ann', 's1', 1, $1, $2, 'gpt-5.4', $1 + 10, 13, 8, 2, $3, 1, 3, true)",
                ((seq + 1) as i64, kind, error),
            )
            .unwrap();
        }
        session.prompt_set("s1", "be brief", Some("[]")).unwrap();
        session.items_set("s1", &[RawValue::from_string("{\"n\":1}".into()).unwrap()], None, None).unwrap();
        let before = session.last_in("s1").unwrap();
        assert!(before.compact);
        let expected: Vec<_> = (0..=5_i64).map(|after| session.requests_in("s1", after).unwrap()).collect();
        for id in 1..=cut {
            let at = time(&db, &format!("SELECT at FROM openai_requests WHERE id = {id}")).unwrap();
            fold_batch(&db, id - 1, id, at, 1, |_| Ok(())).unwrap();
        }
        session.refresh_retention().unwrap();
        for after in 0..=5_i64 {
            let (through, usage, reset) = session.request_usage("s1", after).unwrap();
            assert_eq!(reset, after < cut);
            assert_eq!((through, usage), expected[if reset { 0 } else { after as usize }], "cut {cut}, cursor {after}");
        }
        let last = session.last_in("s1").unwrap();
        assert_eq!((last.compact, last.tokens, last.at), (before.compact, before.tokens, before.at), "cut {cut}");
        // The conversation, its instructions and its name (the request's
        // prompt_cache_key) are not the fold's to change.
        let mut items = Vec::new();
        session.items_of("s1", &mut items).unwrap();
        assert_eq!(items.iter().map(|i| i.get()).collect::<Vec<_>>(), ["{\"n\":1}"]);
        assert_eq!(session.prompt_of("s1").unwrap(), Some(("be brief".into(), Some("[]".into()))));
        // A moved codex thread keeps what was folded under its new name.
        session.openai_move("s1", "s2").unwrap();
        let (through, usage, _) = session.request_usage("s2", 0).unwrap();
        assert_eq!((through, usage), expected[0], "cut {cut}, moved");
        let last = session.last_in("s2").unwrap();
        assert_eq!((last.compact, last.tokens, last.at), (before.compact, before.tokens, before.at), "cut {cut}, moved");
        assert_eq!(session.request_usage("s1", 0).unwrap().1, [0; 4], "cut {cut}, moved");
        db.close().unwrap();
    }
}

#[test]
fn an_interrupted_fold_does_not_advance_totals_or_watermark() {
    const CHILD: &str = "COLLAB_TEST_RETENTION_DSN";
    const ABRUPT_EXIT: i32 = 73;
    if let Ok(dsn) = std::env::var(CHILD) {
        let db = Database::open(&dsn).unwrap();
        let at = time(&db, "SELECT at FROM openai_requests WHERE id = 1").unwrap();
        // Skip destructors and checkpoint, as when the process dies.
        fold_batch(&db, 0, 1, at, 1, |_| std::process::exit(ABRUPT_EXIT)).unwrap();
        unreachable!();
    }

    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    for sql in [SPEND_SCHEMA, SPEND_INDEX, SESSION_SCHEMA, SESSION_INDEX, WATERMARK_SCHEMA, "INSERT INTO openai_retention_state VALUES (1, 0, NULL)"] {
        db.execute(sql, ()).unwrap();
    }
    db.execute(
        "INSERT INTO openai_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms, api) \
        VALUES ('ann', 's1', 1, 1, 'turn', 'gpt-5.4', 40, 3, 7, 0, 1, 3, true)",
        (),
    )
    .unwrap();
    let expected = Session::new(db.clone()).unwrap().api_spend().unwrap();
    db.close().unwrap();

    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "store::openai_retention::an_interrupted_fold_does_not_advance_totals_or_watermark"])
        .env(CHILD, &dsn)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(ABRUPT_EXIT));

    let db = Database::open(&dsn).unwrap();
    let store = Session::new(db.clone()).unwrap();
    assert_eq!(db.query_one::<i64, _>(WATERMARK_READ, ()).unwrap(), 0);
    // the row and an unset through_at: a span over it is read whole
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests", ()).unwrap(), 1);
    assert!(time(&db, WATERMARK_AT).is_none());
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_session_summary", ()).unwrap(), 0);
    assert!(folded_names(&db).unwrap().is_empty());
    assert_eq!(store.api_spend().unwrap()["ann"].api, expected["ann"].api);
    let at = time(&db, "SELECT at FROM openai_requests WHERE id = 1").unwrap();
    // the fold takes the calls of its requests only
    for (bytes, request) in [(1_i64, Some(1_i64)), (2, Some(2)), (3, None)] {
        db.execute(
            "INSERT INTO openai_tool_calls (at, member, session, class, bytes, failed, request) VALUES ($1, 'ann', 's1', 'read', $2, false, $3)",
            (at, bytes, request),
        )
        .unwrap();
    }
    fold_batch(&db, 0, 1, at, 1, |_| Ok(())).unwrap();
    let left = db.query("SELECT bytes FROM openai_tool_calls ORDER BY id", ()).unwrap().map(|r| r?.get(0)).collect::<Result<Vec<i64>>>().unwrap();
    assert_eq!(left, [2, 3]);
    db.close().unwrap();

    let db = Database::open(&dsn).unwrap();
    let mut store = Session::new(db.clone()).unwrap();
    store.refresh_retention().unwrap();
    assert_eq!(db.query_one::<i64, _>(WATERMARK_READ, ()).unwrap(), 1);
    // the row gone, and a span from before it is known to miss it
    assert_eq!(time(&db, WATERMARK_AT), Some(at));
    // ann's newest folded request commits with the sums
    assert_eq!(folded_names(&db).unwrap(), [("ann".to_owned(), Some(at))]);
    let s = chrono::Duration::seconds(1);
    assert!(!store.request_span_known("ann", at - s) && store.request_span_known("ann", at));
    // a member with no request folded, as a Claude member, reads all
    assert!(store.request_span_known("bob", at - s));
    assert_eq!(store.api_spend().unwrap()["ann"].api, expected["ann"].api);
    assert_eq!(store.request_usage("s1", 0).unwrap().1, [1, 40, 3, 7]);
    db.close().unwrap();
}

/// A fold keeps each member's newest request it took, of every kind: a
/// side question has no turn row, and still makes the span over it
/// unknown once it is gone. A member's span past their own newest folded
/// request is known, though it starts before the cut.
#[test]
fn a_span_is_known_past_its_member_s_newest_folded_request() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    init(&db).unwrap();
    let t = chrono::Utc::now();
    let s = chrono::Duration::seconds(1);
    for (name, kind, at) in [("bob", "turn", t - s * 10), ("ann", "btw", t), ("ann", "turn", t + s * 10)] {
        db.execute(
            "INSERT INTO openai_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms, api, at) \
            VALUES ($1, $1, 1, 1, $2, 'gpt-5.4', 40, 3, 7, 0, 1, 3, true, $3)",
            (name, kind, at),
        )
        .unwrap();
    }
    let session = |db: &Database| {
        let mut store = Session::new(db.clone()).unwrap();
        store.refresh_retention().unwrap();
        store
    };
    let store = session(&db);
    assert!(store.request_span_known("ann", t - s));
    assert_eq!(store.requests_between("ann", t - s, t + s).unwrap(), [1, 40, 3, 7]);

    fold_batch(&db, 0, 2, t, 2, |_| Ok(())).unwrap();
    let store = session(&db);
    assert_eq!(store.requests_between("ann", t - s, t + s).unwrap(), [0; 4]);
    assert!(!store.request_span_known("ann", t - s) && store.request_span_known("ann", t));
    // bob's newest folded request is before the cut
    assert!(store.request_span_known("bob", t - s * 5) && !store.request_span_known("bob", t - s * 11));

    // a row folded before last_at was kept: known only past the cut, and
    // a later fold of that member leaves it so
    db.execute("UPDATE openai_spend_summary SET last_at = NULL", ()).unwrap();
    fold_batch(&db, 2, 3, t + s * 10, 1, |_| Ok(())).unwrap();
    assert_eq!(folded_names(&db).unwrap(), [("bob".to_owned(), None), ("ann".to_owned(), None)]);
    let store = session(&db);
    assert!(!store.request_span_known("bob", t - s * 5) && store.request_span_known("bob", t + s * 10));
}

/// Every statement of the summaries, planned on disk as
/// `openai_plans` plans the others. The folds and the delete read an id range; the reads
/// run at start and per counter read, not per message or frame.
#[test]
fn retention_statements_keep_their_indexes_on_disk() {
    use super::openai_plans::check;
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    {
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        for sql in [SPEND_SCHEMA, SPEND_INDEX, SESSION_SCHEMA, SESSION_INDEX, WATERMARK_SCHEMA, "INSERT INTO openai_retention_state VALUES (1, 0, NULL)"] {
            db.execute(sql, ()).unwrap();
        }
        db.close().unwrap();
    }
    let db = Database::open(&dsn).unwrap();
    let now_at = chrono::Utc::now();
    let now = Value::Timestamp(now_at);
    let range = "Index __pk_openai_requests_id (id range)";
    check(&db, "spend_fold", SPEND_FOLD, (0_i64, 1_i64), range, false);
    let spend = vec!["k".into(), "ann".into(), "m".into(), true.into(), false.into(), 1_i64.into(), 1_i64.into(), 0_i64.into(), 1_i64.into(), now.clone()];
    check(&db, "spend_upsert", SPEND_UPSERT, spend, "Values: 1 row(s)", false);
    // Deliberate: one row per member, model, route and tier, read once at start.
    check(&db, "spend_read", SPEND_READ, (), "SeqScan openai_spend_summary", true);
    check(&db, "spend_names", SPEND_NAMES, (), "SeqScan openai_spend_summary", true);
    check(&db, "session_fold", SESSION_FOLD, (0_i64, 1_i64), range, false);
    let session = vec!["s1".into(), 1_i64.into(), 1_i64.into(), 0_i64.into(), 1_i64.into(), now.clone()];
    check(&db, "session_upsert", SESSION_UPSERT, session, "Values: 1 row(s)", false);
    let main = vec!["s1".into(), 1_i64.into(), "turn".into(), 1_i64.into(), 0_i64.into(), 1_i64.into(), 0_i64.into(), now, true.into()];
    check(&db, "session_main", SESSION_MAIN, main, "Index openai_session_summary_session", false);
    check(&db, "session_read", SESSION_READ, ("s1",), "Index openai_session_summary_session", false);
    check(&db, "session_move", &move_openai_rows("openai_session_summary"), ("s2", "s1"), "Index openai_session_summary_session", false);
    check(&db, "session_last", SESSION_LAST, ("s1",), "Index openai_session_summary_session", false);
    check(&db, "retention_boundary", BOUNDARY, (), "PkGet openai_retention_state", false);
    check(&db, "watermark_read", WATERMARK_READ, (), "PkGet openai_retention_state", false);
    check(&db, "watermark_set", WATERMARK_SET, (1_i64, now_at), "Values: 1 row(s)", false);
    check(&db, "watermark_at", WATERMARK_AT, (), "PkGet openai_retention_state", false);
    check(&db, "drop_folded", DROP_FOLDED, (0_i64, 1_i64), range, false);
    check(&db, "cut_batch", CUT_BATCH, (0_i64, 500_i64), range, false);
    check(&db, "preview_batch", PREVIEW_BATCH, (0_i64, 500_i64), range, false);
}

/// The first column of `sql`'s first row as a time: none when NULL.
#[cfg(test)]
fn time(db: &Database, sql: &str) -> Option<At> {
    let mut rows = db.query(sql, ()).unwrap();
    rows.advance().then(|| rows.current_row().get(0).and_then(Value::as_timestamp)).flatten()
}

/// A group on disk from 2026-01-01: ann and bob's turn ends, a request of
/// each every 6 hours for 40 days (and one of ann's at her turn end that
/// pins the cut), task 1 held since day 1, task 2 handed from bob to ann,
/// task 3 done, sent back and done again, task 4 finished before them.
#[cfg(test)]
fn tasks_on_disk(dir: &std::path::Path) -> (Database, Session, impl Fn(i64, u32) -> At) {
    use chrono::TimeZone;
    let base = chrono::Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    let d = move |day: i64, hour: u32| base + chrono::Duration::days(day) + chrono::Duration::hours(i64::from(hour));
    let db = Database::open(&format!("file://{}", dir.display())).unwrap();
    init_schema(&db).unwrap();
    db.execute(WATERMARK_SCHEMA, ()).unwrap();
    db.execute("INSERT INTO openai_retention_state VALUES (1, 0, NULL)", ()).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let turns = [
        ("ann", [(0, 12), (1, 9), (1, 12), (4, 10), (4, 18), (20, 0), (35, 0), (39, 0)]),
        ("bob", [(0, 12), (2, 9), (3, 12), (5, 10), (6, 10), (7, 10), (8, 10), (39, 0)]),
    ];
    for (name, ends) in turns {
        for (day, hour) in ends {
            db.execute("INSERT INTO turns (name, cost, context, at) VALUES ($1, 0.0, 0, $2)", (name, d(day, hour))).unwrap();
        }
    }
    let request = |name: &str, at: At, input: i64| {
        db.execute(
            "INSERT INTO openai_requests (at, name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms, api) \
            VALUES ($1, $2, $2, 1, 1, 'turn', 'gpt-5.4', $3, 1, 2, 0, 1, 3, false)",
            (at, name, input),
        )
        .unwrap();
    };
    for h in (0..40 * 24).step_by(6) {
        request("ann", d(0, 0) + chrono::Duration::hours(h), 10 + h);
        request("bob", d(0, 1) + chrono::Duration::hours(h), 20 + h);
        if h == 30 {
            request("ann", d(1, 9), 7);
        }
    }
    // a clock stepped back: a row older than the cut after newer ones is
    // not folded, as the fold stops at the first row past the cut
    request("bob", d(0, 2), 5);
    for (id, status, owner) in [(1, "claimed", "ann"), (2, "claimed", "ann"), (3, "review", "bob"), (4, "done", "ann")] {
        db.execute("INSERT INTO tasks (id, title, status, owner, author) VALUES ($1, 't', $2, $3, 'robin')", (id, status, owner)).unwrap();
    }
    let events = [
        (4, "claim", None, "ann", d(0, 1)),
        (1, "claim", None, "ann", d(1, 10)),
        (2, "claim", None, "bob", d(2, 10)),
        (2, "drop", None, "bob", d(3, 13)),
        (2, "claim", None, "ann", d(4, 11)),
        (3, "claim", None, "bob", d(5, 11)),
        (3, "done", None, "bob", d(6, 11)),
        (3, "review", Some("review.back"), "aspen", d(7, 11)),
        (3, "done", None, "bob", d(8, 11)),
    ];
    for (id, (task, kind, step, actor, at)) in events.into_iter().enumerate() {
        let whom = if kind == "review" { Some("bob") } else { None };
        db.execute(
            "INSERT INTO messages (id, author, kind, body, at, actor, task, step, whom) VALUES ($1, 'collab', $2, '', $3, $4, $5, $6, $7)",
            (id as i64 + 1, kind, at, actor, task, step, whom),
        )
        .unwrap();
    }
    (db, store, d)
}

/// Each held task's spans as the replay can start them: from its member's
/// turn end before or after an event, or the event; to each later turn end.
#[cfg(test)]
fn held_spans(db: &Database, store: &Session, now: At) -> Vec<(String, At, At)> {
    let (held, _) = store.held_claims().unwrap();
    let mut spans = Vec::new();
    for h in &held {
        let ends: Vec<At> = {
            let mut rows = db.query("SELECT at FROM turns WHERE name = $1 ORDER BY id", (h.who.as_str(),)).unwrap();
            let mut ends = Vec::new();
            while rows.advance() {
                ends.extend(rows.current_row().get(0).and_then(Value::as_timestamp));
            }
            ends
        };
        for from in [h.before.map(|t| t.1), h.after.map(|t| t.1), h.at].into_iter().flatten() {
            for to in ends.iter().copied().filter(|&t| t > from).chain([now]) {
                spans.push((h.who.clone(), from, to));
            }
        }
    }
    spans
}

/// Folds the detail after the watermark up to `cut`, as a batch commits:
/// its watermark and through_at, then its delete, in one transaction.
#[cfg(test)]
fn fold_to(db: &Database, cut: At) -> Option<At> {
    let after = db.query_one::<i64, _>(WATERMARK_READ, ()).unwrap();
    let was = time(db, WATERMARK_AT);
    let (through, newest, count) = fold_through(db, after, cut, 10_000).unwrap();
    let through_at = was.max(newest);
    if let Some(at) = newest.and(through_at) {
        fold_batch(db, after, through, at, count, |_| Ok(())).unwrap();
    }
    through_at
}

#[test]
fn a_held_task_s_tokens_are_the_same_at_every_cut_or_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store, d) = tasks_on_disk(dir.path());
    let now = d(40, 0);
    // task 1's claim follows ann's turn end at day 1, 9:00: it holds the cut
    assert_eq!(cut(&store, now).unwrap(), (d(1, 9), Some((1, d(1, 9)))));
    // a report reads a done task's output tokens from its metric
    store.add_metric(4, SYSTEM, "tokens_output", 123.0, None, None, None).unwrap();
    let spans = held_spans(&db, &store, now);
    assert!(spans.len() > 40, "{}", spans.len());
    let whole: Vec<_> = spans.iter().map(|(who, from, to)| store.requests_between(who, *from, *to).unwrap()).collect();
    let rows = |db: &Database| db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests", ()).unwrap();
    let all = rows(&db);
    // every point a span's sum can change at, and just past it, oldest first
    let mut cuts: Vec<At> = spans.iter().flat_map(|s| [s.1, s.1 + chrono::Duration::seconds(1)]).chain([now]).collect();
    cuts.sort();
    cuts.dedup();
    let (mut known, mut unknown) = (0, 0);
    for at in cuts {
        let through_at = fold_to(&db, at);
        for ((who, from, to), sum) in spans.iter().zip(&whole) {
            if span_known(through_at, *from) {
                assert_eq!(store.requests_between(who, *from, *to).unwrap(), *sum, "{who} ({from}, {to}] cut at {at}");
                known += 1;
            } else {
                unknown += 1;
            }
        }
        if at == d(1, 9) {
            // the cut itself: rows up to it gone, the one at it too, every
            // held span read whole, and the span from just before it not
            assert!(rows(&db) < all && rows(&db) > 0);
            assert_eq!(through_at, Some(d(1, 9)));
            assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests WHERE at = $1", (d(0, 2),)).unwrap(), 1);
            assert!(spans.iter().all(|s| span_known(through_at, s.1)));
            assert!(!span_known(through_at, d(1, 9) - chrono::Duration::seconds(1)));
        }
    }
    assert!(known > 0 && unknown > 0, "{known} {unknown}");
    assert_eq!(rows(&db), 0);
    assert_eq!(db.query_one::<f64, _>("SELECT value FROM metrics WHERE task = 4 AND name = 'tokens_output'", ()).unwrap(), 123.0);
}

#[test]
fn a_task_held_past_the_pin_lets_the_cut_go_on_and_its_tokens_are_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store, d) = tasks_on_disk(dir.path());
    let now = d(200, 0);
    // every first claim is past PIN_DAYS: the cut is KEEP_DAYS back, held by none
    assert_eq!(cut(&store, now).unwrap(), (now - chrono::Duration::days(KEEP_DAYS), None));
    let spans = held_spans(&db, &store, now);
    let through_at = fold_to(&db, cut(&store, now).unwrap().0);
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests", ()).unwrap(), 0);
    // no held span reads a smaller sum as known: all are unknown but the
    // ones from the last turn ends, which read nothing and nothing is gone
    for (who, from, to) in &spans {
        assert!(!span_known(through_at, *from) || store.requests_between(who, *from, *to).unwrap()[0] == 0, "{who} {from}");
    }
    assert!(spans.iter().any(|s| !span_known(through_at, s.1)));
}

#[test]
fn only_an_unfinished_task_s_first_span_start_pins_the_cut() {
    let dir = tempfile::tempdir().unwrap();
    let (db, store, d) = tasks_on_disk(dir.path());
    // task 3 finished: its events from day 5 on are in the replay, as its
    // owner's, but pin nothing; task 1, held since day 1, is sent back on
    // day 35: that does not renew its PIN_DAYS
    db.execute("UPDATE tasks SET status = 'done' WHERE id = 3", ()).unwrap();
    db.execute(
        "INSERT INTO messages (id, author, kind, body, at, actor, task, step, whom) VALUES (10, 'collab', 'review', '', $1, 'aspen', 1, 'review.back', 'ann')",
        (d(35, 1),),
    )
    .unwrap();
    let now = d(96, 0);
    assert_eq!(cut(&store, now).unwrap(), (now - chrono::Duration::days(KEEP_DAYS), None));
    // task 5, claimed on day 39 within PIN_DAYS, still holds the cut at
    // bob's turn end before it, and its spans read every row
    db.execute("INSERT INTO tasks (id, title, status, owner, author) VALUES (5, 't', 'claimed', 'bob', 'robin')", ()).unwrap();
    db.execute("INSERT INTO messages (id, author, kind, body, at, actor, task) VALUES (11, 'collab', 'claim', '', $1, 'bob', 5)", (d(39, 1),)).unwrap();
    assert_eq!(cut(&store, now).unwrap(), (d(39, 0), Some((5, d(39, 0)))));
    let whole = store.requests_between("bob", d(39, 0), now).unwrap();
    assert!(whole[0] > 0);
    let through_at = fold_to(&db, cut(&store, now).unwrap().0);
    assert!(span_known(through_at, d(39, 0)));
    assert_eq!(store.requests_between("bob", d(39, 0), now).unwrap(), whole);
}
