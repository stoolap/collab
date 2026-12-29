use super::*;

pub(super) fn check(db: &Database, name: &str, sql: &str, params: impl stoolap::Params, expected: &str, scan: bool) {
    let mut rows = db.query(&format!("EXPLAIN {sql}"), params).unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut plan = String::new();
    while rows.advance() {
        plan.push_str(text(rows.current_row(), 0));
        plan.push('\n');
    }
    assert!(rows.error().is_none(), "{name}: {:?}", rows.error());
    assert!(plan.contains(expected), "{name}: expected {expected}\n{plan}");
    assert_eq!(plan.contains("SeqScan") || plan.contains("Seq Scan"), scan, "{name}:\n{plan}");
}

#[test]
fn openai_store_plans_keep_their_indexes_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    {
        let db = Database::open(&dsn).unwrap();
        openai_migration::old_schema(&db);
        for sql in [
            "INSERT INTO calls (session, call, tool, status) VALUES ('s1', 'c1', 'shell', 'started')",
            "INSERT INTO native_items (session, item) VALUES ('s1', '{}')",
            "INSERT INTO native_prompts (session, instructions) VALUES ('s1', 'test')",
            "INSERT INTO native_web (sign_in, state, session) VALUES ('key', 'trying', 's1')",
            "INSERT INTO native_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms) \
             VALUES ('ann', 's1', 1, 1, 'turn', 'test', 5, 0, 1, 0, 1, 1)",
        ] {
            db.execute(sql, ()).unwrap();
        }
        openai_migration::init(&db, dir.path()).unwrap();
        db.close().unwrap();
    }
    let db = Database::open(&dsn).unwrap();
    let s = Session::new(db.clone()).unwrap();
    // Use the SQL of the actual prepared statements, not copies. Inserts
    // have no search plan; the prompt upsert's UNIQUE key is tested by the
    // conversation tests, since EXPLAIN shows it as a plain INSERT.
    macro_rules! indexed {
        ($statement:ident, $params:expr, $index:expr) => {
            check(&db, stringify!($statement), s.$statement.sql(), $params, $index, false)
        };
    }
    indexed!(call_get, ("s1", "c1"), "CompositeIndex calls_key");
    indexed!(call_start, ("s1", "c2", "shell"), "Values: 1 row(s)");
    indexed!(call_group, ("s1", "c1", 42_i64, 7_i64), "CompositeIndex calls_key");
    indexed!(call_finish, ("s1", "c1", "ok", false), "CompositeIndex calls_key");
    indexed!(jobs_left, ("s1",), "CompositeIndex calls_key");
    indexed!(item_add, ("s1", "{}"), "Values: 1 row(s)");
    indexed!(items_get, ("s1",), "Index openai_items_session");
    indexed!(rejected_images_get, ("s1",), "Index openai_rejected_images_session");
    indexed!(items_drop, ("s1",), "Index openai_items_session");
    indexed!(prompt_get, ("s1",), "Index openai_prompts_session");
    indexed!(prompt_add, ("s1", "test", "[]"), "Values: 1 row(s)");
    indexed!(prompt_update, ("s1", "test", "[]"), "Values: 1 row(s)");
    indexed!(prompt_route, ("s1", true), "Index openai_prompts_session");
    indexed!(prompt_drop, ("s1",), "Index openai_prompts_session");
    // the row to change comes from the session's index, as this finds it
    check(&db, "effort_add", openai::EFFORT_ADD, ("s1", "high"), "openai_items", false);
    check(&db, "effort_pin", openai::EFFORT_PIN, ("s1",), "Index openai_prompts_session", false);
    check(&db, "effort_pin_set", openai::EFFORT_PIN_SET, ("s1", "gpt-test low -"), "Index openai_prompts_session", false);
    let request = vec![
        "ann".into(),
        "s1".into(),
        1_i64.into(),
        1_i64.into(),
        "turn".into(),
        "test".into(),
        "low".into(),
        5_i64.into(),
        0_i64.into(),
        1_i64.into(),
        0_i64.into(),
        200_i64.into(),
        "none".into(),
        1_i64.into(),
        1_i64.into(),
        true.into(),
    ];
    indexed!(request_add, request, "Values: 1 row(s)");
    indexed!(request_route, ("s1",), "Index openai_prompts_session");
    indexed!(request_move_summary, (1_i64, "s2", "s1"), "PkGet openai_requests");
    indexed!(request_kept, (1_i64,), "PkGet openai_requests");
    indexed!(side_refused, ("s1", "refused", 0_i64), "Index openai_requests_session");
    let at = chrono::Utc::now();
    indexed!(requests_between, ("ann", at, at), "Index openai_requests_name");
    indexed!(turns_between, ("ann", at, at), "Index turns_name");
    indexed!(turns_from, ("ann", at), "Index turns_name");
    indexed!(antigravity_tokens_add, ("ann", 1_i64, 1_i64, 1_i64), "Values: 1 row(s)");
    indexed!(antigravity_tokens_of, ("ann",), "Index");
    // a start's one read: messages has no index on kind or task
    check(&db, "held_claims", HELD_EVENTS, (), "SeqScan messages", true);
    indexed!(requests_in, ("s1", 0_i64), "Index __pk_openai_requests_id (id range)");
    indexed!(turn_requests, ("s1", 0_i64), "Index __pk_openai_requests_id (id range)");
    indexed!(last_in, ("s1",), "Index openai_requests_session");
    check(&db, "last_turn_request", openai::LAST_TURN_REQUEST, ("s1",), "Index openai_requests_session", false);

    check(&db, "web_offer insert", WEB_OFFER, ("key", "s1"), "Values: 1 row(s)", false);
    check(&db, "web_offer lookup", WEB_STATE, ("key",), "Index openai_web_sign_in", false);
    check(&db, "web_took", WEB_TOOK, ("key",), "Index openai_web_sign_in", false);
    check(&db, "web_refused update", WEB_REFUSE, ("key", "no"), "Index openai_web_sign_in", false);
    check(&db, "web_refused insert", WEB_ADD_REFUSAL, ("key", "no"), "Values: 1 row(s)", false);

    for (table, (expected, scan)) in MOVED_OPENAI_TABLES.into_iter().zip([
        ("Index openai_items_session", false),
        ("Index openai_prompts_session", false),
        ("Index openai_requests_session", false),
        ("SeqScan openai_web", true), // Only when an old conversation moves; web is keyed by sign-in.
        ("CompositeIndex calls_key (session =)", false),
        ("Index openai_session_summary_session", false),
        ("Index openai_rejected_images_session", false),
        ("SeqScan openai_tool_calls", true), // Only when an old conversation moves.
    ]) {
        check(&db, table, &move_openai_rows(table), ("s2", "s1"), expected, scan);
    }
    // Deliberate scans: sweep abandoned calls at startup and read all
    // historical OpenAI usage once to seed the Spend ledger.
    check(&db, "calls_open", s.calls_open.sql(), ("shell",), "SeqScan calls", true);
    check(&db, "api_spend", API_SPEND, (), "SeqScan openai_requests", true);
}
