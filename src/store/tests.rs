use super::*;

#[test]
fn an_old_database_gains_an_empty_rename_log_without_rewriting_history() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    {
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        db.execute("DROP TABLE renames", ()).unwrap();
        db.execute("INSERT INTO messages (id, author, kind, body) VALUES (7, 'ann', 'say', 'history')", ()).unwrap();
        db.close().unwrap();
    }
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM renames", ()).unwrap(), 0);
    assert_eq!(db.query_one::<String, _>("SELECT author FROM messages WHERE id = 7 AND body = 'history'", ()).unwrap(), "ann");
}

#[test]
fn antigravity_session_directory_migrates_and_cannot_be_paired_with_the_wrong_id() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    {
        let db = Database::open(&dsn).unwrap();
        db.execute("CREATE TABLE sessions (id INTEGER PRIMARY KEY AUTO_INCREMENT, name TEXT NOT NULL UNIQUE, session TEXT NOT NULL, origin TEXT)", ()).unwrap();
        db.execute("INSERT INTO sessions (name, session) VALUES ('ann', 'original')", ()).unwrap();
        db.close().unwrap();
    }
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    assert_eq!(store.saved_session("ann").unwrap(), Some(("original".into(), None)));
    assert_eq!(store.session_cwd("ann", "original").unwrap(), None);
    // Interruption after the proof but before commit must not persist either
    // half of the new association or set a directory on the old session.
    store.db.execute("BEGIN", ()).unwrap();
    store.save_session_at("ann", "proved", None, Some("/repo/ann")).unwrap();
    store.db.execute("ROLLBACK", ()).unwrap();
    assert_eq!(store.saved_session("ann").unwrap(), Some(("original".into(), None)));
    assert_eq!(store.session_cwd("ann", "proved").unwrap(), None);
    store.save_session_at("ann", "proved", None, Some("/repo/ann")).unwrap();
    assert_eq!(store.session_cwd("ann", "proved").unwrap().as_deref(), Some("/repo/ann"));
    assert_eq!(store.session_cwd("bob", "proved").unwrap(), None);
    assert_eq!(store.session_cwd("ann", "original").unwrap(), None);
    // 0.4.7 changes the session but leaves the newer proof columns alone.
    db.execute(
        "INSERT INTO sessions (name, session, origin) VALUES ($1, $2, $3) \
         ON CONFLICT (name) DO UPDATE SET session = $2, origin = $3",
        ("ann", "old_writer", Some("/repo/old")),
    )
    .unwrap();
    assert_eq!(store.saved_session("ann").unwrap(), Some(("old_writer".into(), Some("/repo/old".into()))));
    assert_eq!(store.session_cwd("ann", "old_writer").unwrap(), None);
    assert_eq!(store.session_cwd("ann", "proved").unwrap(), None);
    db.execute("UPDATE sessions SET cwd_session = NULL WHERE name = 'ann'", ()).unwrap();
    assert_eq!(store.session_cwd("ann", "old_writer").unwrap(), None);
    db.execute("UPDATE sessions SET cwd = NULL, cwd_session = 'old_writer' WHERE name = 'ann'", ()).unwrap();
    assert_eq!(store.session_cwd("ann", "old_writer").unwrap(), None);
    store.save_session("ann", "other", None).unwrap();
    assert_eq!(store.session_cwd("ann", "other").unwrap(), None);
}

#[test]
fn a_rename_rolls_back_if_its_log_cannot_be_written() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    s.save_session("ann", "session", None).unwrap();
    db.execute("DROP TABLE renames", ()).unwrap();
    assert!(s.rename_member("ann", "bob", false).is_err());
    assert_eq!(s.saved_session("ann").unwrap(), Some(("session".into(), None)));
    assert_eq!(s.saved_session("bob").unwrap(), None);
}

/// What a start's read of the held tasks' history costs:
/// 100,000 messages, a tenth of them claims, dones, send-backs and
/// give-backs of 2,000 tasks, 20 of them not finished, by 4 members
/// with 5,000 turns. N=0 gives the setup alone.
#[test]
#[ignore]
fn held_claims_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(20u64);
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    let who = ["ann", "bob", "cid", "dee"];
    db.execute("BEGIN", ()).unwrap();
    for id in 1..=2000_i64 {
        let status = if id > 1980 { "claimed" } else { "done" };
        db.execute("INSERT INTO tasks (id, title, status, owner, author) VALUES ($1, 't', $2, $3, 'eve')", (id, status, who[id as usize % 4])).unwrap();
    }
    let insert = db.prepare("INSERT INTO messages (id, author, kind, body, actor, task, step, whom) VALUES ($1, $2, $3, 'b', $4, $5, $6, $7)").unwrap();
    for id in 1..=100_000_i64 {
        let task = id / 50 + 1;
        let member = who[task as usize % 4];
        let (kind, step, actor, whom) = match id % 50 {
            0 => ("claim", None, member, None),
            10 => ("done", Some("done.review"), member, None),
            20 => ("review", Some("review.back"), "eve", Some(member)),
            30 => ("done", Some("done.review"), member, None),
            40 if id % 7 == 0 => ("drop", Some("drop.give"), member, None),
            _ => ("say", None, "eve", None),
        };
        insert.execute((id, "collab", kind, actor, task, step, whom)).unwrap();
    }
    for t in 0..5000 {
        s.add_turn(who[t % 4], t as f64, 0.0, 0, [1, 1, 1, 1], None, None).unwrap();
    }
    db.execute("COMMIT", ()).unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    let mut events = 0;
    for _ in 0..n {
        events = s.held_claims().unwrap().0.len();
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("held_claims: {events} events, {allocs} allocations, {bytes} bytes, {took:?} per start");
}

#[test]
fn an_openai_call_is_kept_from_its_start_to_its_result() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    assert_eq!(s.call_of("s1", "c1").unwrap(), None);
    s.call_started("s1", "c1", "shell").unwrap();
    // the same call again is one kept already
    assert!(s.call_started("s1", "c1", "shell").is_err());
    // another session's call of the same id is its own
    s.call_started("s2", "c1", "apply_patch").unwrap();
    assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Started(None)));
    s.call_group("s1", "c1", 4242, 17).unwrap();
    assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Started(Some((4242, 17)))));
    let mut open = Vec::new();
    s.calls_started("shell", &mut open).unwrap();
    assert_eq!(open, [("s1".to_owned(), "c1".to_owned(), Some((4242, 17)))]);
    // a second start of a kept call leaves it as it was
    assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Started(Some((4242, 17)))));
    assert!(s.call_done("s1", "c1", "exit 0\nhi", false).unwrap());
    assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Done { text: "exit 0\nhi".into(), is_error: false }));
    // the first result stays; none is kept for a call never started
    assert!(!s.call_done("s1", "c1", "other", true).unwrap());
    assert_eq!(s.call_of("s1", "c1").unwrap(), Some(Call::Done { text: "exit 0\nhi".into(), is_error: false }));
    assert!(!s.call_done("s1", "never", "x", false).unwrap());
    assert_eq!(s.call_of("s1", "never").unwrap(), None);
    s.call_done("s2", "c1", "refused", true).unwrap();
    assert_eq!(s.call_of("s2", "c1").unwrap(), Some(Call::Done { text: "refused".into(), is_error: true }));
    open.clear();
    s.calls_started("shell", &mut open).unwrap();
    assert!(open.is_empty());
}

/// An OpenAI session's rows move to another
/// name in each table, all or none, also when collab ends mid-way; the
/// member's requests count the same.
#[test]
fn an_openai_session_moves_all_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    let open = || {
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        Session::new(db).unwrap()
    };
    let count = |s: &Session, session: &str| -> Vec<i64> {
        ["openai_items", "openai_prompts", "openai_requests", "openai_web", "calls"]
            .iter()
            .map(|t| s.db.query_one::<i64, _>(&format!("SELECT COUNT(*) FROM {t} WHERE session = $1"), (session,)).unwrap())
            .collect()
    };
    let raw = |j: &str| RawValue::from_string(j.to_owned()).unwrap();
    let usage = crate::harness::openai::responses::Usage::default();
    let spent = |s: &Session| s.db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests WHERE name = 'ann'", ()).unwrap();
    {
        let s = open();
        s.items_add("t1", &[raw("{}"), raw("{}")]).unwrap();
        s.prompt_set("t1", "you are @ann", None).unwrap();
        let r = Request { name: "ann", session: "t1", turn: 1, seq: 0, kind: "turn", model: "m", effort: None };
        s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 }).unwrap();
        s.db.execute("INSERT INTO openai_web (sign_in, state, session) VALUES ('a', 'trying', 't1')", ()).unwrap();
        s.call_started("t1", "c1", "shell").unwrap();
        s.items_add("t2", &[raw("{}")]).unwrap();
        assert_eq!(count(&s, "t1"), [2, 1, 1, 1, 1]);
        // cut after one table: the next start finds none moved
        s.db.execute("BEGIN", ()).unwrap();
        s.db.execute("UPDATE openai_items SET session = 'x' WHERE session = 't1'", ()).unwrap();
    }
    let s = open();
    assert_eq!((count(&s, "t1"), count(&s, "x")), (vec![2, 1, 1, 1, 1], vec![0; 5]));
    s.openai_move("t1", "t1~openai-1").unwrap();
    assert_eq!((count(&s, "t1"), count(&s, "t1~openai-1")), (vec![0; 5], vec![2, 1, 1, 1, 1]));
    // another session's stay; the member's requests count the same
    assert_eq!((count(&s, "t2")[0], spent(&s)), (1, 1));
}

/// The cost of moving a long OpenAI session: 10,000
/// items, 20 MB. `cargo test --release -- --ignored openai_move_cost`.
#[test]
#[ignore]
fn openai_move_cost() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&format!("file://{}", dir.path().join("db").display())).unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    let item = RawValue::from_string(format!(r#"{{"text":"{}"}}"#, "x".repeat(2000))).unwrap();
    let items = vec![item; 10_000];
    s.items_add("t1", &items).unwrap();
    s.items_add("other", &items[..1000]).unwrap();
    let at = std::time::Instant::now();
    s.openai_move("t1", "t1~openai-1").unwrap();
    println!("openai_move: 10000 items, 20 MB: {:?}", at.elapsed());
}

#[test]
fn an_openai_conversation_is_kept_in_order_and_resumed() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    let raw = |j: &str| RawValue::from_string(j.to_owned()).unwrap();
    s.items_add("s1", &[raw(r#"{"type":"message","n":1}"#), raw(r#"{"type":"function_call","n":2}"#)]).unwrap();
    s.items_add("s2", &[raw(r#"{"n":"other"}"#)]).unwrap();
    s.items_add("s1", &[raw(r#"{"type":"function_call_output","n":3}"#)]).unwrap();
    s.items_add("s1", &[]).unwrap();
    let mut got = Vec::new();
    s.items_of("s1", &mut got).unwrap();
    let got: Vec<&str> = got.iter().map(|i| i.get()).collect();
    assert_eq!(got, [r#"{"type":"message","n":1}"#, r#"{"type":"function_call","n":2}"#, r#"{"type":"function_call_output","n":3}"#]);
    // its instructions: none at first, then one in place of the last,
    // each session its own
    let kept = |i: &str, t: &str| Some((i.to_owned(), Some(t.to_owned())));
    assert_eq!(s.prompt_of("s1").unwrap(), None);
    s.prompt_set("s1", "you are @alice", Some("[1]")).unwrap();
    s.prompt_set("s2", "other", Some("[2]")).unwrap();
    s.prompt_set("s1", "you are @ann", Some("[3]")).unwrap();
    assert_eq!(s.prompt_of("s1").unwrap(), kept("you are @ann", "[3]"));
    s.items_drop("s1").unwrap();
    let mut got = Vec::new();
    s.items_of("s1", &mut got).unwrap();
    assert!(got.is_empty());
    assert_eq!((s.prompt_of("s1").unwrap(), s.prompt_of("s2").unwrap()), (None, kept("other", "[2]")));
    s.items_of("s2", &mut got).unwrap();
    assert_eq!(got.len(), 1, "another session's items stay");
    // items_add's BEGIN holds the prepared insert: a rollback undoes it
    s.db.execute("BEGIN", ()).unwrap();
    s.item_add.execute(("s3", "{}")).unwrap();
    s.db.execute("ROLLBACK", ()).unwrap();
    s.items_of("s3", &mut got).unwrap();
    assert_eq!(got.len(), 1, "a rolled back item was kept");
    // a compaction's list takes the place of the conversation, in its order
    // with no row of its request (its insert failed), no unkept row is
    // marked kept
    let usage = crate::harness::openai::responses::Usage::default();
    let r = Request { name: "ann", session: "s2", turn: 1, seq: 0, kind: "compact", model: "m", effort: None };
    s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: Some("unkept"), tries: 1, ms: 1 }).unwrap();
    s.items_set("s2", &[raw(r#"{"n":"a"}"#), raw(r#"{"n":"b"}"#)], None, None).unwrap();
    assert_eq!(s.db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests WHERE error = 'unkept'", ()).unwrap(), 1);
    let mut got = Vec::new();
    s.items_of("s2", &mut got).unwrap();
    assert_eq!(got.iter().map(|i| i.get()).collect::<Vec<_>>(), [r#"{"n":"a"}"#, r#"{"n":"b"}"#]);
    assert_eq!(s.prompt_of("s2").unwrap(), kept("other", "[2]"));
    // with new instructions and tools, both or neither
    s.items_set("s2", &[raw(r#"{"n":"c"}"#)], Some(("you are @bob", "[4]")), None).unwrap();
    assert_eq!(s.prompt_of("s2").unwrap(), kept("you are @bob", "[4]"));
    s.db.execute("DROP TABLE openai_prompts", ()).unwrap();
    assert!(s.items_set("s2", &[raw(r#"{"n":"d"}"#)], Some(("you are @cy", "[5]")), None).is_err());
    let mut got = Vec::new();
    s.items_of("s2", &mut got).unwrap();
    assert_eq!(got.iter().map(|i| i.get()).collect::<Vec<_>>(), [r#"{"n":"c"}"#], "the items went without their instructions");
}

/// A session's instructions kept before its tools were
/// come with none: it goes on with the tools of then.
#[test]
fn paid_totals_from_the_request_rows_match_incremental_totals_after_reopen() {
    use crate::harness::openai::{auth::Route, pricing::Ledger, responses::Usage};
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    let ledger = std::sync::Arc::new(Ledger::default());
    {
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap().with_api_spend(Some(&ledger));
        let usage = Usage { input: 1_000_000, cached: 980_000, output: 1_000_000, reasoning: 999_999 };
        let ended = Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 };
        let mut row = Request { name: "ann", session: "old", turn: 1, seq: 1, kind: "turn", model: "gpt-5.4-mini", effort: None };
        s.request_add_on(&row, &ended, Route::Plan).unwrap();
        row.seq += 1;
        s.request_add_on(&row, &ended, Route::Api).unwrap();
        row.seq += 1;
        row.model = "gpt-5.4";
        row.kind = "transition";
        s.save_session("ann", "old", None).unwrap();
        s.prompt_set("old", "Work.", None).unwrap();
        let id = s.request_add_on(&row, &Ended { error: Some("unkept"), ..ended }, Route::Api).unwrap();
        let summary = [RawValue::from_string("{}".into()).unwrap()];
        s.rotate_openai_session("ann", "old", "new", &summary, ("Work.", "[]"), id, Route::Api, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        row.session = "new";
        row.kind = "btw";
        row.model = "unpriced";
        s.request_add_on(&row, &ended, Route::Api).unwrap();
        row.name = "departed";
        row.session = "previous";
        s.request_add_on(&row, &ended, Route::Api).unwrap();
        // Force the prompt UPDATE in the transaction to fail. Its
        // attempted API request must not appear in the running total.
        db.execute("DROP TABLE openai_prompts", ()).unwrap();
        assert!(s.request_add_with_route(&row, &ended, Route::Api).is_err());
    }
    // Restore the prompt table so Session can prepare its usual queries.
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    let restored = Ledger::default();
    restored.replace(Session::new(db).unwrap().api_spend().unwrap());
    let stored = restored.member("ann");
    assert_eq!(stored, ledger.member("ann"));
    assert_eq!((stored.plan_requests, stored.api.requests, stored.api.unpriced), (1, 3, 1));
    assert!(stored.api.long_context);
    assert_eq!(stored.api.dollars(), 19.8835);
    let group = restored.group();
    assert_eq!(group, ledger.group());
    assert_eq!((group.plan_requests, group.api.requests, group.api.unpriced), (1, 4, 2));
    assert_eq!(group.api.dollars(), 19.8835);
}

#[test]
fn cancelling_a_credential_rotation_leaves_the_old_requests_and_session() {
    use crate::harness::openai::auth::Route;
    use std::sync::atomic::{AtomicBool, Ordering};
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    s.save_session("ann", "old", Some("origin")).unwrap();
    s.prompt_set("old", "Work.", Some("[]")).unwrap();
    s.items_add("old", &[serde_json::value::to_raw_value("old item").unwrap()]).unwrap();
    let usage = crate::harness::openai::responses::Usage::default();
    let row = Request { name: "ann", session: "old", turn: 1, seq: 0, kind: "transition", model: "m", effort: None };
    let ended = Ended { usage: &usage, status: Some(200), error: Some("unkept"), tries: 1, ms: 1 };
    let id = s.request_add_on(&row, &ended, Route::Api).unwrap();
    let summary = [serde_json::value::to_raw_value("summary").unwrap()];
    // Stop after the writes were staged and before they can commit.
    let stop = AtomicBool::new(true);
    assert!(s.rotate_openai_session("ann", "old", "new", &summary, ("Work.", "[]"), id, Route::Api, &stop).is_err());
    drop(s);
    let s = Session::new(db.clone()).unwrap();
    assert_eq!(s.saved_session("ann").unwrap().unwrap().0, "old");
    assert!(s.prompt_of("new").unwrap().is_none());
    assert_eq!(db.query_one::<String, _>("SELECT error FROM openai_requests WHERE id = $1", (id,)).unwrap(), "unkept");
    stop.store(false, Ordering::Relaxed);
    s.rotate_openai_session("ann", "old", "new", &summary, ("Work.", "[]"), id, Route::Api, &stop).unwrap();
    let mut old = Vec::new();
    s.items_of("old", &mut old).unwrap();
    assert_eq!(old[0].get(), r#""old item""#);
    assert_eq!(s.saved_session("ann").unwrap().unwrap().0, "new");
    assert_eq!(s.request_route("new").unwrap(), Some(Route::Api));
    assert!(db.query_one::<bool, _>("SELECT api FROM openai_requests WHERE id = $1 AND session = 'new' AND error IS NULL", (id,)).unwrap());
}

#[test]
fn instructions_kept_before_the_tools_column_have_no_tools() {
    let db = Database::open_in_memory().unwrap();
    db.execute("CREATE TABLE openai_prompts (id INTEGER PRIMARY KEY AUTO_INCREMENT, session TEXT NOT NULL, instructions TEXT NOT NULL)", ()).unwrap();
    db.execute("INSERT INTO openai_prompts (session, instructions) VALUES ('s1', 'you are @ann')", ()).unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    assert_eq!(s.prompt_of("s1").unwrap(), Some(("you are @ann".to_owned(), None)));
    s.prompt_set("s2", "you are @bob", Some("[1]")).unwrap();
    assert_eq!(s.prompt_of("s2").unwrap(), Some(("you are @bob".to_owned(), Some("[1]".to_owned()))));
}

#[test]
fn the_spend_kept_before_the_base_loses_its_restart_jumps_once() {
    let db = Database::open_in_memory().unwrap();
    // the tables as they were before the base
    for sql in SCHEMA {
        db.execute(sql, ()).unwrap();
    }
    let t0 = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let at = |minutes: f64| t0 + chrono::Duration::seconds((minutes * 60.0) as i64);
    // alice: a restart at 4 adds her session's $6 again; bob's first
    // turn kept is one such too
    for (name, cost, m) in [("alice", 2.0, 1.0), ("bob", 20.0, 1.0), ("alice", 6.0, 2.0), ("bob", 20.5, 3.0), ("alice", 12.25, 4.0), ("alice", 12.75, 5.0)] {
        db.execute("INSERT INTO turns (name, cost, context, at) VALUES ($1, $2, 0, $3)", (name, cost, at(m))).unwrap();
    }
    // the notices of old, with no task or actor kept but in the text
    for (id, kind, body, m) in [(1, "claim", "@alice claimed task 7: parser", 2.5), (2, "done", "@alice finished task 7 at abc", 5.2)] {
        db.execute("INSERT INTO messages (id, author, kind, body, at) VALUES ($1, 'collab', $2, $3, $4)", (id, kind, body, at(m))).unwrap();
    }
    // what was measured then: before the first turn kept, and on the jumps
    for (task, name, value, m) in
        [(3, "group cost", 4.0, 0.5), (3, "cost", 1.5, 0.6), (5, "group cost", 2.5, 2.2), (7, "cost", 6.75, 5.5), (7, "group cost", 99.0, 5.6)]
    {
        db.execute("INSERT INTO metrics (task, author, name, value, at) VALUES ($1, 'collab', $2, $3, $4)", (task, name, value, at(m))).unwrap();
    }
    let read = |sql: &str| {
        let mut rows = db.query(sql, ()).unwrap();
        let mut out = Vec::new();
        while rows.advance() {
            out.push(rows.current_row().get(0).and_then(Value::as_float64).unwrap());
        }
        out
    };
    for _ in 0..2 {
        init_schema(&db).unwrap();
        // the jumps count $0, each turn after them the same less
        assert_eq!(read("SELECT cost FROM turns ORDER BY id"), [2.0, 0.0, 6.0, 0.5, 6.0, 6.5]);
        // task 7: alice's $6.00 to $6.50 from its claim to its done;
        // the merge: alice's $0.50 and bob's since the one at 2.2; what
        // was measured before the first turn kept stays
        assert_eq!(read("SELECT value FROM metrics ORDER BY id"), [4.0, 1.5, 2.5, 0.5, 1.0]);
    }
    // what was there is kept
    assert_eq!(read("SELECT cost FROM turns_uncorrected ORDER BY id"), [2.0, 20.0, 6.0, 20.5, 12.25, 12.75]);
    assert_eq!(read("SELECT value FROM metrics_uncorrected ORDER BY id"), [4.0, 1.5, 2.5, 6.75, 99.0]);
    // the turns kept before their tokens were count none, a new one its
    // own
    let s = Session::new(db.clone()).unwrap();
    s.add_turn("alice", 13.0, 0.0, 0, [2, 300, 200, 30], None, None).unwrap();
    let day = chrono::Duration::days(1);
    assert_eq!(s.turns_between("alice", chrono::Utc::now() - day, chrono::Utc::now() + day).unwrap(), [2, 300, 200, 30]);
    // a database new to collab has nothing to correct
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    assert!(db.query("SELECT * FROM turns_uncorrected", ()).is_err());
}

#[test]
fn antigravity_turn_tokens_migrate_from_old_schema_and_commit_atomically() {
    use crate::harness::Kind;

    let db = Database::open_in_memory().unwrap();
    for sql in SCHEMA {
        db.execute(sql, ()).unwrap();
    }
    for sql in [
        "ALTER TABLE agents ADD COLUMN approved TEXT",
        "ALTER TABLE turns ADD COLUMN requests INTEGER",
        "ALTER TABLE turns ADD COLUMN input INTEGER",
        "ALTER TABLE turns ADD COLUMN cached INTEGER",
        "ALTER TABLE turns ADD COLUMN output INTEGER",
        "ALTER TABLE turns ADD COLUMN api FLOAT",
        "ALTER TABLE turns ADD COLUMN base FLOAT",
    ] {
        db.execute(sql, ()).unwrap();
    }
    db.execute("INSERT INTO agents (name, seen) VALUES ('alex', 5)", ()).unwrap();
    db.execute("INSERT INTO turns (name, cost, base, context, requests, input, cached, output) VALUES ('alex', 1.5, 0.0, 40000, 3, 100000, 90000, 2000)", ())
        .unwrap();
    db.execute("INSERT INTO turns (name, cost, base, context, requests, input, cached, output) VALUES ('alex', 1.5, 0.0, 50000, 0, 50000, 40000, 1000)", ())
        .unwrap();

    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    let agy = Kind::Antigravity.provider().unwrap();
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM turns WHERE provider IS NULL", ()).unwrap(), 2);
    let mut raw = db.query("SELECT antigravity_input, antigravity_cached, antigravity_output FROM agents WHERE name = 'alex'", ()).unwrap();
    assert!(raw.advance());
    for col in 0..3 {
        assert!(raw.current_row().get(col).and_then(Value::as_int64).is_none());
    }
    drop(raw);
    assert_eq!(s.provider_tokens("alex", agy).unwrap(), [0; 4]);

    s.add_turn("alex", 2.0, 0.0, 60_000, [2, 80_000, 70_000, 1_500], Some(false), Kind::Claude.provider()).unwrap();
    s.add_turn("alex", 2.0, 0.0, 20_000, [1, 30_000, 25_000, 800], None, Kind::OpenAi.provider()).unwrap();
    s.add_turn("alex", 2.0, 0.0, 20_000, [0, 0, 0, 0], None, Some(agy)).unwrap();
    let mut raw = db.query("SELECT antigravity_input FROM agents WHERE name = 'alex'", ()).unwrap();
    assert!(raw.advance() && raw.current_row().get(0).and_then(Value::as_int64).is_none());
    drop(raw);

    s.add_turn("alex", 2.0, 0.0, 25_000, [0, 12_000, 7_000, 900], None, Some(agy)).unwrap();
    s.add_turn("alex", 2.0, 0.0, 28_000, [0, 3_000, 1_000, 100], None, Some(agy)).unwrap();
    assert_eq!(s.provider_tokens("alex", agy).unwrap(), [0, 15_000, 8_000, 1_000]);
    assert_eq!(s.provider_tokens("alex", Kind::Claude.provider().unwrap()).unwrap(), [0; 4]);
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM turns WHERE provider = 'antigravity'", ()).unwrap(), 3);

    // Mid-transaction failure rolls back the turns insert as well.
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    {
        let disk = Database::open(&dsn).unwrap();
        init_schema(&disk).unwrap();
        let disk_s = Session::new(disk.clone()).unwrap();
        disk_s.add_turn("alex", 0.0, 0.0, 10_000, [0, 10_000, 5_000, 500], None, Some(agy)).unwrap();
        assert_eq!(disk.query_one::<i64, _>("SELECT COUNT(*) FROM turns", ()).unwrap(), 1);
        disk.execute("DROP TABLE agents", ()).unwrap();
        assert!(disk_s.add_turn("alex", 0.0, 0.0, 15_000, [0, 4_000, 2_000, 200], None, Some(agy)).is_err());
        assert_eq!(disk.query_one::<i64, _>("SELECT COUNT(*) FROM turns", ()).unwrap(), 1);
    }
    let disk = Database::open(&dsn).unwrap();
    init_schema(&disk).unwrap();
    assert_eq!(disk.query_one::<i64, _>("SELECT COUNT(*) FROM turns", ()).unwrap(), 1);
}
