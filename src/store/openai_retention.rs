//! Synthetic proof for the Spend part of request retention. Production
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
        for (model, api, input, cached) in [
            ("gpt-5.4", Value::Boolean(true), 272_000_i64, 272_001_i64),
            ("gpt-5.4", Value::Boolean(true), 272_001, 1),
            ("gpt-5.4", Value::Boolean(true), 6, 3),
            ("not-priced", Value::Boolean(true), 5, 1),
            ("gpt-5.4", Value::Boolean(false), 8, 3),
            ("gpt-5.4", Value::Null(stoolap::DataType::Boolean), 10, 4),
        ] {
            db.execute(
                "INSERT INTO openai_requests (name, session, turn, seq, kind, model, api, input, cached, output, reasoning, tries, ms) \
                VALUES ('ann', 's1', 1, 1, 'turn', $1, $2, $3, $4, 8, 2, 1, 3)",
                vec![model.into(), api, input.into(), cached.into()],
            )
            .unwrap();
        }
        let before = session.api_spend().unwrap();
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
