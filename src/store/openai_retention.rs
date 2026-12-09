//! Synthetic proof for the Spend and session parts of request retention. Production
//! does not create or write these tables until the other readers are ready.

use super::*;
use crate::harness::openai::pricing::{Estimate, Total};
use std::collections::BTreeMap;

// The one-column UNIQUE index is required by ON CONFLICT. Stoolap uses
// INTEGER only for primary keys, so the text bucket has a separate index.
const SPEND_SCHEMA: &str = "CREATE TABLE openai_spend_summary (bucket TEXT NOT NULL, name TEXT NOT NULL, model TEXT NOT NULL, \
    api BOOLEAN NOT NULL, long_context BOOLEAN NOT NULL, requests INTEGER NOT NULL, input INTEGER NOT NULL, cached INTEGER NOT NULL, output INTEGER NOT NULL)";
const SPEND_INDEX: &str = "CREATE UNIQUE INDEX openai_spend_summary_bucket ON openai_spend_summary (bucket)";
const SPEND_FOLD: &str = "SELECT name, model, COALESCE(api, false), input > 272000, COUNT(*), SUM(input), \
    SUM(CASE WHEN cached > input THEN input ELSE cached END), SUM(output) FROM openai_requests WHERE id > $1 AND id <= $2 \
    GROUP BY name, model, COALESCE(api, false), input > 272000";
const SPEND_READ: &str = "SELECT name, model, api, long_context, requests, input, cached, output FROM openai_spend_summary";
const SPEND_UPSERT: &str = "INSERT INTO openai_spend_summary (bucket, name, model, api, long_context, requests, input, cached, output) \
    VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (bucket) DO UPDATE SET requests = openai_spend_summary.requests + excluded.requests, \
    input = openai_spend_summary.input + excluded.input, cached = openai_spend_summary.cached + excluded.cached, output = openai_spend_summary.output + excluded.output";

const SESSION_SCHEMA: &str = "CREATE TABLE openai_session_summary (session TEXT NOT NULL, through INTEGER NOT NULL, requests INTEGER NOT NULL, \
    input INTEGER NOT NULL, cached INTEGER NOT NULL, output INTEGER NOT NULL, last_at TIMESTAMP NOT NULL, main_id INTEGER, main_kind TEXT, \
    main_input INTEGER, main_cached INTEGER, main_output INTEGER, main_reasoning INTEGER, main_at TIMESTAMP, main_api BOOLEAN)";
// Required for the session upsert and point reads.
const SESSION_INDEX: &str = "CREATE UNIQUE INDEX openai_session_summary_session ON openai_session_summary (session)";
const SESSION_FOLD: &str = "SELECT session, id, input, cached, output, at, kind, error, reasoning, api FROM openai_requests \
    WHERE id > $1 AND id <= $2 ORDER BY id";
const SESSION_UPSERT: &str = "INSERT INTO openai_session_summary (session, through, requests, input, cached, output, last_at) \
    VALUES ($1, $2, 1, $3, $4, $5, $6) ON CONFLICT (session) DO UPDATE SET through = excluded.through, \
    requests = openai_session_summary.requests + 1, input = openai_session_summary.input + excluded.input, \
    cached = openai_session_summary.cached + excluded.cached, output = openai_session_summary.output + excluded.output, \
    last_at = CASE WHEN excluded.last_at > openai_session_summary.last_at THEN excluded.last_at ELSE openai_session_summary.last_at END";
const SESSION_MAIN: &str = "UPDATE openai_session_summary SET main_id = $2, main_kind = $3, main_input = $4, main_cached = $5, \
    main_output = $6, main_reasoning = $7, main_at = $8, main_api = $9 WHERE session = $1";
const SESSION_READ: &str = "SELECT through, requests, input, cached, output, main_id, main_kind, main_input, main_cached, main_output, \
    main_reasoning, main_at FROM openai_session_summary WHERE session = $1";
// `openai_move` gives a codex thread's rows a new, unused session name; the
// summary row moves with them, in the same transaction, or the new name's
// counter misses what was folded. It joins MOVED_OPENAI_TABLES when the
// table is created in production.
const SESSION_MOVE: &str = "UPDATE openai_session_summary SET session = $1 WHERE session = $2";
const DETAIL_MAIN_ID: &str = "SELECT id FROM openai_requests WHERE session = $1 AND kind IN ('turn', 'compact') AND error IS NULL \
    ORDER BY id DESC LIMIT 1";
const WATERMARK_SCHEMA: &str = "CREATE TABLE openai_retention_state (id INTEGER PRIMARY KEY, through INTEGER NOT NULL)";
const WATERMARK_READ: &str = "SELECT through FROM openai_retention_state WHERE id = 1";
const WATERMARK_SET: &str = "UPDATE openai_retention_state SET through = $1 WHERE id = 1";
const DROP_FOLDED: &str = "DELETE FROM openai_requests WHERE id > $1 AND id <= $2";

fn fold_sessions(db: &Database, after: i64, through: i64) -> Result<()> {
    let mut rows = db.query(SESSION_FOLD, (after, through))?;
    while rows.advance() {
        let r = rows.current_row();
        let session = text(r, 0);
        let at = r.get(5).and_then(Value::as_timestamp).ok_or_else(|| stoolap::Error::internal("request has no timestamp"))?;
        let [input, cached, output] = [int(r, 2), int(r, 3), int(r, 4)];
        let id = int(r, 1);
        db.execute(SESSION_UPSERT, (session, id, input, cached, output, at))?;
        let kind = text(r, 6);
        if matches!(kind, "turn" | "compact") && r.get(7).is_some_and(Value::is_null) {
            // Rows arrive in ID order, which is also how last_in picks.
            db.execute(SESSION_MAIN, (session, id, kind, input, cached, output, int(r, 8), at, flag(r, 9)))?;
        }
    }
    rows.error().map_or(Ok(()), Err)
}

struct SessionUsage {
    reset: bool,
    through: i64,
    usage: [u64; 4],
    last: LastRequest,
}

fn session_usage(db: &Database, store: &Session, session: &str, after: i64) -> Result<SessionUsage> {
    let mut summary = db.query(SESSION_READ, (session,))?;
    let mut kept = [0_u64; 4];
    let (mut folded, mut main, mut last) = (0, 0, LastRequest::default());
    if summary.advance() {
        let r = summary.current_row();
        let n = |i| u64::try_from(int(r, i)).unwrap_or_default();
        folded = int(r, 0);
        kept = [n(1), n(2), n(3), n(4)];
        main = int(r, 5);
        last = LastRequest {
            compact: text(r, 6) == "compact",
            tokens: [n(7), n(8), n(9), n(10)],
            at: r.get(11).and_then(Value::as_timestamp).map(|t| t.timestamp_millis()),
        };
    }
    if let Some(e) = summary.error() {
        return Err(e);
    }
    // If the cursor is inside the folded prefix, return the entire total
    // instead of treating the entire summary as new usage.
    let reset = after < folded;
    let (through, mut usage) = store.requests_in(session, if reset { 0 } else { after })?;
    if reset {
        for (sum, old) in usage.iter_mut().zip(kept) {
            *sum = sum.saturating_add(old);
        }
    }
    if main == 0
        || db
            .query_one::<i64, _>(DETAIL_MAIN_ID, (session,))
            .map(Some)
            .or_else(|e| match e {
                stoolap::Error::NoRowsReturned => Ok(None),
                e => Err(e),
            })?
            .is_some_and(|id| id > main)
    {
        last = store.last_in(session)?;
    }
    Ok(SessionUsage { reset, through: through.max(folded), usage, last })
}

fn fold_spend(db: &Database, after: i64, through: i64) -> Result<()> {
    let mut rows = db.query(SPEND_FOLD, (after, through))?;
    while rows.advance() {
        let r = rows.current_row();
        let name = text(r, 0);
        let model = text(r, 1);
        let api = flag(r, 2);
        let long = flag(r, 3);
        // JSON encodes string boundaries and escapes delimiters, so no two
        // distinct tuples share a key, even if a model has punctuation.
        let key = serde_json::to_string(&(name, model, api, long)).map_err(|e| stoolap::Error::internal(e.to_string()))?;
        let params =
            vec![key.into(), name.into(), model.into(), api.into(), long.into(), int(r, 4).into(), int(r, 5).into(), int(r, 6).into(), int(r, 7).into()];
        db.execute(SPEND_UPSERT, params)?;
    }
    rows.error().map_or(Ok(()), Err)
}

fn flag(r: &Row, i: usize) -> bool {
    r.get(i).and_then(Value::as_boolean).unwrap_or(false)
}

fn spend(db: &Database, session: &Session) -> Result<BTreeMap<String, Total>> {
    let mut totals = session.api_spend()?;
    let mut rows = db.query(SPEND_READ, ())?;
    while rows.advance() {
        let r = rows.current_row();
        let n = |i| u64::try_from(int(r, i)).unwrap_or_default();
        let total = totals.entry(text(r, 0).to_owned()).or_default();
        if flag(r, 2) {
            // The prices are linear in usage within a tier. There is no
            // per-request fee here; the count preserves unpriced requests.
            total.api.add(Estimate::count(text(r, 1), n(4), [n(5), n(6), n(7)], if flag(r, 3) { 272_001 } else { 0 }));
        } else {
            total.plan_requests = total.plan_requests.saturating_add(n(4));
        }
    }
    rows.error().map_or(Ok(totals), Err)
}

#[test]
fn openai_spend_survives_every_detail_cut() {
    let dir = tempfile::tempdir().unwrap();
    for cut in 0..=6_i64 {
        let db = Database::open(&format!("file://{}", dir.path().join(cut.to_string()).display())).unwrap();
        init_schema(&db).unwrap();
        let session = Session::new(db.clone()).unwrap();
        db.execute(SPEND_SCHEMA, ()).unwrap();
        db.execute(SPEND_INDEX, ()).unwrap();
        // Each paid request priced alone: the price of the summed tokens
        // must equal it, as the price has no per-request term.
        let mut per_row = Estimate::default();
        for (model, api, input, cached) in [
            ("gpt-5.4", Value::Boolean(true), 272_000_i64, 272_001_i64),
            ("gpt-5.4", Value::Boolean(true), 272_001, 1),
            ("gpt-5.4", Value::Boolean(true), 6, 3),
            ("not-priced", Value::Boolean(true), 5, 1),
            ("gpt-5.4", Value::Boolean(false), 8, 3),
            ("gpt-5.4", Value::Null(stoolap::DataType::Boolean), 10, 4),
        ] {
            if api == Value::Boolean(true) {
                per_row.add(Estimate::count(model, 1, [input as u64, cached as u64, 8], input as u64));
            }
            db.execute(
                "INSERT INTO openai_requests (name, session, turn, seq, kind, model, api, input, cached, output, reasoning, tries, ms) \
                VALUES ('ann', 's1', 1, 1, 'turn', $1, $2, $3, $4, 8, 2, 1, 3)",
                vec![model.into(), api, input.into(), cached.into()],
            )
            .unwrap();
        }
        let before = session.api_spend().unwrap();
        assert_eq!(before["ann"].api, per_row);
        assert_eq!(before["ann"].plan_requests, 2);
        assert_eq!(before["ann"].api.unpriced, 1);
        assert!(before["ann"].api.long_context);
        // One-row batches exercise upsert, including two rows in a key.
        for id in 1..=cut {
            db.execute("BEGIN", ()).unwrap();
            fold_spend(&db, id - 1, id).unwrap();
            db.execute("DELETE FROM openai_requests WHERE id = $1", (id,)).unwrap();
            db.execute("COMMIT", ()).unwrap();
        }
        let after = spend(&db, &session).unwrap();
        assert_eq!(before["ann"].api, after["ann"].api, "cut {cut}");
        assert_eq!(before["ann"].plan_requests, after["ann"].plan_requests, "cut {cut}");
        db.close().unwrap();
    }
}

#[test]
fn openai_session_survives_every_detail_cut_and_rebases_a_live_cursor() {
    let dir = tempfile::tempdir().unwrap();
    for cut in 0..=5_i64 {
        let db = Database::open(&format!("file://{}", dir.path().join(cut.to_string()).display())).unwrap();
        init_schema(&db).unwrap();
        let session = Session::new(db.clone()).unwrap();
        db.execute(SESSION_SCHEMA, ()).unwrap();
        db.execute(SESSION_INDEX, ()).unwrap();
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
            db.execute("BEGIN", ()).unwrap();
            fold_sessions(&db, id - 1, id).unwrap();
            db.execute("DELETE FROM openai_requests WHERE id = $1", (id,)).unwrap();
            db.execute("COMMIT", ()).unwrap();
        }
        for after in 0..=5_i64 {
            let got = session_usage(&db, &session, "s1", after).unwrap();
            assert_eq!(got.reset, after < cut);
            assert_eq!((got.through, got.usage), expected[if got.reset { 0 } else { after as usize }], "cut {cut}, cursor {after}");
            assert_eq!((got.last.compact, got.last.tokens, got.last.at), (before.compact, before.tokens, before.at), "cut {cut}");
        }
        // The conversation, its instructions and its name (the request's
        // prompt_cache_key) are not the fold's to change.
        let mut items = Vec::new();
        session.items_of("s1", &mut items).unwrap();
        assert_eq!(items.iter().map(|i| i.get()).collect::<Vec<_>>(), ["{\"n\":1}"]);
        assert_eq!(session.prompt_of("s1").unwrap(), Some(("be brief".into(), Some("[]".into()))));
        // A moved codex thread keeps what was folded under its new name.
        db.execute("BEGIN", ()).unwrap();
        db.execute(&move_openai_rows("openai_requests"), ("s2", "s1")).unwrap();
        db.execute(SESSION_MOVE, ("s2", "s1")).unwrap();
        db.execute("COMMIT", ()).unwrap();
        let moved = session_usage(&db, &session, "s2", 0).unwrap();
        assert_eq!((moved.through, moved.usage), expected[0], "cut {cut}, moved");
        assert_eq!((moved.last.compact, moved.last.tokens, moved.last.at), (before.compact, before.tokens, before.at), "cut {cut}, moved");
        assert_eq!(session_usage(&db, &session, "s1", 0).unwrap().usage, [0; 4], "cut {cut}, moved");
        db.close().unwrap();
    }
}

#[test]
fn an_interrupted_fold_does_not_advance_totals_or_watermark() {
    const CHILD: &str = "COLLAB_TEST_RETENTION_DSN";
    const ABRUPT_EXIT: i32 = 73;
    if let Ok(dsn) = std::env::var(CHILD) {
        let db = Database::open(&dsn).unwrap();
        db.execute("BEGIN", ()).unwrap();
        fold_spend(&db, 0, 1).unwrap();
        fold_sessions(&db, 0, 1).unwrap();
        // Skip destructors and checkpoint, as when the process dies.
        std::process::exit(ABRUPT_EXIT);
    }

    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    for sql in [SPEND_SCHEMA, SPEND_INDEX, SESSION_SCHEMA, SESSION_INDEX, WATERMARK_SCHEMA, "INSERT INTO openai_retention_state VALUES (1, 0)"] {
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
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_session_summary", ()).unwrap(), 0);
    assert_eq!(spend(&db, &store).unwrap()["ann"].api, expected["ann"].api);
    db.execute("BEGIN", ()).unwrap();
    fold_spend(&db, 0, 1).unwrap();
    fold_sessions(&db, 0, 1).unwrap();
    db.execute(WATERMARK_SET, (1_i64,)).unwrap();
    db.execute(DROP_FOLDED, (0_i64, 1_i64)).unwrap();
    db.execute("COMMIT", ()).unwrap();
    db.close().unwrap();

    let db = Database::open(&dsn).unwrap();
    let store = Session::new(db.clone()).unwrap();
    assert_eq!(db.query_one::<i64, _>(WATERMARK_READ, ()).unwrap(), 1);
    assert_eq!(spend(&db, &store).unwrap()["ann"].api, expected["ann"].api);
    assert_eq!(session_usage(&db, &store, "s1", 0).unwrap().usage, [1, 40, 3, 7]);
    db.close().unwrap();
}

/// Every statement of the summaries, planned on disk as the 1066 list
/// plans the others. The folds and the delete read an id range; the reads
/// run at start and per counter read, not per message or frame.
#[test]
fn retention_statements_keep_their_indexes_on_disk() {
    use super::openai_plans::check;
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    {
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        for sql in [SPEND_SCHEMA, SPEND_INDEX, SESSION_SCHEMA, SESSION_INDEX, WATERMARK_SCHEMA, "INSERT INTO openai_retention_state VALUES (1, 0)"] {
            db.execute(sql, ()).unwrap();
        }
        db.close().unwrap();
    }
    let db = Database::open(&dsn).unwrap();
    let now = Value::Timestamp(chrono::Utc::now());
    let range = "Index __pk_openai_requests_id (id range)";
    check(&db, "spend_fold", SPEND_FOLD, (0_i64, 1_i64), range, false);
    let spend = vec!["k".into(), "ann".into(), "m".into(), true.into(), false.into(), 1_i64.into(), 1_i64.into(), 0_i64.into(), 1_i64.into()];
    check(&db, "spend_upsert", SPEND_UPSERT, spend, "Values: 1 row(s)", false);
    // Deliberate: one row per member, model, route and tier, read once at start.
    check(&db, "spend_read", SPEND_READ, (), "SeqScan openai_spend_summary", true);
    check(&db, "session_fold", SESSION_FOLD, (0_i64, 1_i64), range, false);
    let session = vec!["s1".into(), 1_i64.into(), 1_i64.into(), 0_i64.into(), 1_i64.into(), now.clone()];
    check(&db, "session_upsert", SESSION_UPSERT, session, "Values: 1 row(s)", false);
    let main = vec!["s1".into(), 1_i64.into(), "turn".into(), 1_i64.into(), 0_i64.into(), 1_i64.into(), 0_i64.into(), now, true.into()];
    check(&db, "session_main", SESSION_MAIN, main, "Index openai_session_summary_session", false);
    check(&db, "session_read", SESSION_READ, ("s1",), "Index openai_session_summary_session", false);
    check(&db, "session_move", SESSION_MOVE, ("s2", "s1"), "Index openai_session_summary_session", false);
    check(&db, "detail_main_id", DETAIL_MAIN_ID, ("s1",), "Index openai_requests_session", false);
    check(&db, "watermark_read", WATERMARK_READ, (), "PkGet openai_retention_state", false);
    check(&db, "watermark_set", WATERMARK_SET, (1_i64,), "PkGet openai_retention_state", false);
    check(&db, "drop_folded", DROP_FOLDED, (0_i64, 1_i64), range, false);
}
