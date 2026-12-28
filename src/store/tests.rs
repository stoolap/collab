#[test]
fn task_wait_cleanup_and_task_state_commit_together() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("project").display());
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    let mut title = String::new();
    for id in [1, 2] {
        s.add_task(id, "Waiting", "ann", None, None).unwrap();
        s.claim(id, "ann", &mut title).unwrap();
        s.set_task_wait(id, TaskWait::Reply(10)).unwrap();
    }
    // Make cleanup fail after the task update; returning an error must
    // roll back the new state, not expose an open task in between.
    db.execute("ALTER TABLE task_waits RENAME TO held_waits", ()).unwrap();
    assert!(s.hand_off(1, "ann", "handoff", &mut title).is_err());
    assert!(s.release("ann", &mut Vec::new()).is_err());
    db.execute("ALTER TABLE held_waits RENAME TO task_waits", ()).unwrap();
    drop((s, db));
    let s = Session::new(Database::open(&dsn).unwrap()).unwrap();
    for id in [1, 2] {
        let (status, owner, ..) = s.task(id).unwrap().unwrap();
        assert_eq!((status.as_str(), owner.as_deref()), ("claimed", Some("ann")));
        assert_eq!(s.task_wait(id).unwrap(), Some(TaskWait::Reply(10)));
    }
    s.hand_off(1, "ann", "handoff", &mut title).unwrap();
    s.release("ann", &mut Vec::new()).unwrap();
    drop(s);
    let s = Session::new(Database::open(&dsn).unwrap()).unwrap();
    for id in [1, 2] {
        assert_eq!(s.task(id).unwrap().unwrap().0, "open");
        assert_eq!(s.task_wait(id).unwrap(), None);
    }
}

use super::*;

/// A member that connects again while its row is written is not refused.
/// About 1 of 3 joins failed here while each one inserted the row.
#[test]
fn a_known_member_joins_while_another_session_writes_its_row() {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let (last, next) = (Session::new(db.clone()).unwrap(), Session::new(db).unwrap());
    let (id, _) = last.join("ann").unwrap();
    let joined = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            for seen in 1.. {
                last.set_seen("ann", seen).unwrap();
                if joined.load(Relaxed) {
                    break;
                }
            }
        });
        let failed: Vec<_> = (0..2000).filter_map(|_| next.join("ann").err()).collect();
        joined.store(true, Relaxed);
        assert!(failed.is_empty(), "{} of 2000: {}", failed.len(), failed[0]);
    });
    assert_eq!(next.join("ann").unwrap().0, id);
}

/// Each table's statement, columns in order, and its indexes.
fn schema_of(db: &Database) -> Vec<String> {
    let rows = |sql: String| -> Vec<String> {
        let mut rows = db.query(&sql, ()).unwrap();
        let mut all = Vec::new();
        while rows.advance() {
            all.push(format!("{:?}", rows.current_row()));
        }
        all.sort();
        all
    };
    table_rows(db).unwrap().into_iter().flat_map(|(t, _)| [rows(format!("SHOW CREATE TABLE {t}")), rows(format!("SHOW INDEXES FROM {t}"))].concat()).collect()
}

/// The schema of a database that got its later columns one by one.
fn migrated() -> Vec<String> {
    let old = Database::open_in_memory().unwrap();
    for sql in SCHEMA {
        old.execute(sql, ()).unwrap();
    }
    init_schema(&old).unwrap();
    schema_of(&old)
}

/// The later columns are in a new table from the start, as a migration
/// leaves them: the same names, types and order, and the same indexes.
#[test]
fn a_new_database_equals_a_migrated_one() {
    let want = migrated();
    assert!(want.iter().any(|row| row.contains("cwd_session")), "{want:?}");
    let new = Database::open_in_memory().unwrap();
    init_schema(&new).unwrap();
    assert_eq!(schema_of(&new), want);
    // a start that stopped between two tables is completed by the next
    let part = Database::open_in_memory().unwrap();
    for sql in &SCHEMA[..SCHEMA.len() / 2] {
        part.execute(sql, ()).unwrap();
    }
    init_schema(&part).unwrap();
    assert_eq!(schema_of(&part), want);
}

#[test]
fn a_turn_from_before_the_claude_search_trial_has_no_measurement() {
    let db = Database::open_in_memory().unwrap();
    for sql in SCHEMA {
        db.execute(sql, ()).unwrap();
    }
    db.execute("INSERT INTO turns (name, cost, context) VALUES ('kite', 0.0, 100)", ()).unwrap();
    init_schema(&db).unwrap();
    let untouched: i64 = db
        .query_one("SELECT COUNT(*) FROM turns WHERE name = 'kite' AND subagent_input IS NULL AND subagent_cached IS NULL AND subagent_output IS NULL", ())
        .unwrap();
    assert_eq!(untouched, 1);
}

/// What a stopped `create` left is no database and is made again; one that
/// is there already is not replaced.
#[test]
fn create_makes_a_whole_database_or_none() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    let new = dir.path().join("db.new");
    let part = Database::open(&format!("file://{}?sync=none", new.display())).unwrap();
    part.execute("CREATE TABLE agents (id INTEGER PRIMARY KEY)", ()).unwrap();
    part.close().unwrap();
    drop(part);
    create(dir.path(), || false).unwrap();
    assert!(!new.exists());
    let db = Database::open(&dsn).unwrap();
    assert_eq!(schema_of(&db), migrated());
    init_schema(&db).unwrap();
    let id = Session::new(db.clone()).unwrap().join("ann").unwrap().0;
    db.close().unwrap();
    drop(db);

    assert!(create(dir.path(), || false).is_err());
    assert!(!new.exists());
    assert_eq!(Session::new(Database::open(&dsn).unwrap()).unwrap().join("ann").unwrap().0, id);

    // `collab main-flow` made it meanwhile: open, and with no table yet
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    let held = Database::open(&dsn).unwrap();
    assert!(create(dir.path(), || false).is_err());
    assert!(!dir.path().join("db.new").exists());
    assert!(table_rows(&held).unwrap().is_empty());
    init_schema(&held).unwrap();
    held.close().unwrap();
    drop(held);
    assert_eq!(schema_of(&Database::open(&dsn).unwrap()), migrated());
}

#[test]
fn web_tape_reads_the_whole_day_and_only_new_notices_after_its_cursor() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    let day = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let old = day - chrono::TimeDelta::hours(1);
    db.execute("BEGIN", ()).unwrap();
    for task in 1..=340_i64 {
        s.add_task(task, "sample", "ann", (task == 340).then_some(1), None).unwrap();
        db.execute(
            "INSERT INTO messages (id, author, kind, body, at, actor, task) VALUES ($1, 'collab', 'claim', '', $2, 'ann', $1)",
            (task, Value::Timestamp(if task == 1 { old } else { day })),
        )
        .unwrap();
    }
    for id in 341..=2000_i64 {
        db.execute(
            "INSERT INTO messages (id, author, kind, body, at, actor, task, step) VALUES ($1, 'collab', 'check', '', $2, 'ann', $3, 'check.pass')",
            (id, Value::Timestamp(day), (id % 340) + 1),
        )
        .unwrap();
    }
    db.execute("COMMIT", ()).unwrap();

    let mut history = Vec::new();
    s.tape_notices(day, None, 1999, |notice| history.push(notice)).unwrap();
    assert_eq!(history.len(), 1999);
    assert_eq!(history.iter().filter(|row| row.kind == "claim").count(), 340);
    assert_eq!((history[0].task, history[0].at, history[0].has_parts), (1, old.timestamp_millis(), true));
    assert_eq!(history[339].parent, Some(1));
    history.clear();
    s.tape_notices(day, Some(1999), 2000, |notice| history.push(notice)).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].task, (2000 % 340) + 1);
}

#[test]
fn task_rename_rolls_back_when_the_notice_id_is_taken() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    s.add_task(1, "original title", "ann", None, None).unwrap();
    db.execute("INSERT INTO messages (id, author, kind, body) VALUES (1, 'bob', 'say', 'existing message')", ()).unwrap();
    let about = About::of("ann", Some(1), Some("task.rename"));

    assert!(s.post_task_rename(1, "new title", 1, "rename notice", &about).is_err());

    assert_eq!(s.task(1).unwrap().unwrap().2, "original title");
    let mut messages = Vec::new();
    s.messages_before(2, 2, &mut messages).unwrap();
    assert_eq!(messages.len(), 1);
    let original = &messages[0];
    assert_eq!((original.id, original.author.as_str(), original.kind.as_str(), original.body.as_str()), (1, "bob", "say", "existing message"));
}

#[test]
fn activity_days_count_persisted_member_turns_in_the_local_date() {
    use chrono::{FixedOffset, NaiveDate};
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}?sync=full", dir.path().display());
    let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
    let zone = FixedOffset::east_opt(5 * 3600 + 45 * 60).unwrap();
    {
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap();
        assert!(s.activity_days(day(14), day(15), &zone).unwrap().is_empty());
        db.execute(
            "INSERT INTO turns (name, cost, context, at) VALUES \
             ('alice', 0, 0, TIMESTAMP '2026-12-13 18:14:59'), ('alice', 0, 0, TIMESTAMP '2026-12-13 18:15:00'), \
             ('bob', 0, 0, TIMESTAMP '2026-12-14 18:14:59'), ('bob', 0, 0, TIMESTAMP '2026-12-14 18:15:00'), \
             ('(recap)', 0, 0, TIMESTAMP '2026-12-14 18:15:00'), ('alice', 0, 0, TIMESTAMP '2026-12-15 18:15:00')",
            (),
        )
        .unwrap();
        let (_, _, at) = s.add_turn("latest", 0.0, 0.0, 0, [0; 4], None, None, None, false).unwrap();
        let mut rows = db.query("SELECT at FROM turns WHERE name = 'latest'", ()).unwrap();
        assert!(rows.advance());
        assert_eq!(rows.current_row().get(0).and_then(Value::as_timestamp), Some(at));
        drop(rows);
        db.execute("DELETE FROM turns WHERE name = 'latest'", ()).unwrap();
    }
    let db = Database::open(&dsn).unwrap();
    let s = Session::new(db).unwrap();
    let got = s.activity_days(day(14), day(15), &zone).unwrap();
    assert_eq!(got.into_iter().collect::<Vec<_>>(), [(day(14), 2), (day(15), 1)]);
}

#[test]
fn activity_days_accept_skipped_and_repeated_local_midnight() {
    use chrono::{FixedOffset, MappedLocalTime, NaiveDate, NaiveDateTime, TimeZone};
    let skipped = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
    let repeated = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
    #[derive(Clone)]
    struct Midnight(NaiveDate, NaiveDate);
    fn offset(hours: i32) -> FixedOffset {
        FixedOffset::east_opt(hours * 3600).unwrap()
    }
    impl TimeZone for Midnight {
        type Offset = FixedOffset;
        fn from_offset(_: &Self::Offset) -> Self {
            unreachable!("the query supplies the zone")
        }
        fn offset_from_local_date(&self, _: &NaiveDate) -> MappedLocalTime<Self::Offset> {
            unreachable!("the query uses a full date and time")
        }
        fn offset_from_utc_date(&self, _: &NaiveDate) -> Self::Offset {
            unreachable!("the query uses a full date and time")
        }
        fn offset_from_local_datetime(&self, at: &NaiveDateTime) -> MappedLocalTime<Self::Offset> {
            if at.date() == self.0 {
                MappedLocalTime::None
            } else if at.date() == self.1 {
                MappedLocalTime::Ambiguous(offset(-4), offset(-5))
            } else {
                MappedLocalTime::Single(self.offset_from_utc_datetime(at))
            }
        }
        fn offset_from_utc_datetime(&self, at: &NaiveDateTime) -> Self::Offset {
            let start = self.0.and_hms_opt(5, 0, 0).unwrap();
            let end = self.1.and_hms_opt(5, 0, 0).unwrap();
            offset(if (start..end).contains(at) { -4 } else { -5 })
        }
    }
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    db.execute(
        "INSERT INTO turns (name, cost, context, at) VALUES \
         ('alice', 0, 0, TIMESTAMP '2026-03-08 04:59:59'), ('alice', 0, 0, TIMESTAMP '2026-03-08 05:00:00'), \
         ('bob', 0, 0, TIMESTAMP '2026-11-01 03:59:59'), ('bob', 0, 0, TIMESTAMP '2026-11-01 04:00:00'), \
         ('bob', 0, 0, TIMESTAMP '2026-11-01 05:00:00')",
        (),
    )
    .unwrap();
    let s = Session::new(db).unwrap();
    let zone = Midnight(skipped, repeated);
    assert_eq!(s.activity_days(skipped, skipped, &zone).unwrap().get(&skipped), Some(&1));
    assert_eq!(s.activity_days(repeated, repeated, &zone).unwrap().get(&repeated), Some(&2));
}

/// `collab scratch`'s one read: the tasks of its directories, by primary key.
#[test]
fn task_states_read_only_the_tasks_asked_by_primary_key() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    for (id, status) in [(1, "done"), (2, "dropped"), (3, "claimed")] {
        db.execute(&format!("INSERT INTO tasks (id, title, author, status) VALUES ({id}, 't', 'a', '{status}')"), ()).unwrap();
    }
    db.execute("UPDATE tasks SET no_commit = true WHERE id = 1", ()).unwrap();
    db.execute("UPDATE tasks SET done_at = 'abc' WHERE id = 3", ()).unwrap();
    let mut got = task_states(&db, &[1, 3, 9]).unwrap();
    got.sort_by_key(|t| t.id);
    let want = [
        TaskState { id: 1, status: "done".into(), no_commit: true, done_at: None },
        TaskState { id: 3, status: "claimed".into(), no_commit: false, done_at: Some("abc".into()) },
    ];
    assert_eq!(got, want);
    assert!(task_states(&db, &[]).unwrap().is_empty());
    openai_plans::check(&db, "task_states", "SELECT id, status, no_commit, done_at FROM tasks WHERE id IN (1, 3)", (), "PkKeys", false);
}

#[test]
fn a_failed_session_reset_keeps_the_session_and_its_mcp_journal() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}?sync=full", dir.path().display());
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    let store = Session::new(db.clone()).unwrap();
    let tool = "mcp__collab__example__echo";
    store.save_session("ann", "conversation", None).unwrap();
    db.execute("INSERT INTO mcp_offers (name, tools, notes) VALUES ('ann', '[]', '')", ()).unwrap();
    store.call_started("mcp:ann", "call", tool).unwrap();
    store.mcp_unknown("mcp:ann", "call", tool, "unknown", false).unwrap();
    db.execute("ALTER TABLE mcp_warnings RENAME TO test_hidden_warnings", ()).unwrap();
    assert!(store.forget_session("ann").is_err());
    drop(store);
    db.close().unwrap();

    let db = Database::open(&dsn).unwrap();
    db.execute("ALTER TABLE test_hidden_warnings RENAME TO mcp_warnings", ()).unwrap();
    let store = Session::new(db.clone()).unwrap();
    assert_eq!(store.saved_session("ann").unwrap(), Some(("conversation".into(), None)));
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM mcp_offers WHERE name = 'ann'", ()).unwrap(), 1);
    assert!(store.call_of("mcp:ann", "call").unwrap().is_some());
    assert_eq!(store.mcp_warning("mcp:ann", tool).unwrap().as_deref(), Some("call"));

    store.forget_session("ann").unwrap();
    assert_eq!(store.saved_session("ann").unwrap(), None);
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM mcp_offers WHERE name = 'ann'", ()).unwrap(), 0);
    assert!(store.call_of("mcp:ann", "call").unwrap().is_none());
    assert!(store.mcp_warning("mcp:ann", tool).unwrap().is_none());
}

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
    store.keep_session("ann", "proved", None, Some("/repo/ann")).unwrap();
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
        s.add_turn(who[t % 4], t as f64, 0.0, 0, [1, 1, 1, 1], None, None, None, false).unwrap();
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

/// What a turn's receipt reads under the hub's lock: its own requests,
/// after 50,000 of four sessions. N=0 gives the setup alone.
#[test]
#[ignore]
fn turn_requests_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(20u64);
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    let usage = Usage::default();
    let ended = Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 };
    db.execute("BEGIN", ()).unwrap();
    for i in 0..50_000_u32 {
        let session = ["s1", "s2", "s3", "s4"][i as usize % 4];
        s.request_add(&Request { name: "ann", session, turn: i64::from(i / 40), seq: 0, kind: "turn", model: "m", effort: None }, &ended).unwrap();
    }
    db.execute("COMMIT", ()).unwrap();
    let after = db.query_one::<i64, _>("SELECT MAX(id) FROM openai_requests", ()).unwrap();
    for seq in 0..30 {
        s.request_add(&Request { name: "ann", session: "s1", turn: 2000, seq, kind: "turn", model: "m", effort: None }, &ended).unwrap();
    }
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(s.turn_requests("s1", after).unwrap());
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("turn_requests: {allocs} allocations, {bytes} bytes, {took:?} per receipt");
}

#[test]
fn each_recap_spends_its_own_cost_and_changes_no_member() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    s.add_turn("alice", 5.0, 0.0, 40_000, [1, 100, 50, 10], None, None, None, false).unwrap();
    s.add_turn("alice", 6.0, 0.0, 41_000, [1, 100, 50, 10], None, None, None, false).unwrap();
    s.add_recap(0.25, [1, 1_100, 0, 40], Some(true), Some("claude")).unwrap();
    s.add_recap(0.5, [1, 1_200, 0, 50], Some(true), Some("claude")).unwrap();
    // alice's $1, then each recap's own cost, not the total kept
    assert_eq!(s.days(1).unwrap(), [1.75]);
    assert_eq!(s.turns(RECAP, 9).unwrap(), [(0.0, 0), (0.25, 0), (0.75, 0)]);
    assert_eq!(s.turn_api(RECAP).unwrap(), 0.75);
    // alice's card reads her own last turn still
    assert_eq!(s.turns("alice", 1).unwrap(), [(6.0, 41_000)]);
    let day = chrono::Duration::days(1);
    assert_eq!(s.turns_between(RECAP, chrono::Utc::now() - day, chrono::Utc::now() + day).unwrap(), [2, 2_300, 0, 90]);
    assert!(!crate::runtime::hub::valid_name(RECAP));
}

/// A recap's rows go in one transaction: when its last write fails, its
/// first, the $0 row, is not kept either.
#[test]
fn a_recap_whose_last_write_fails_keeps_no_row() {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    let failed = s.atomic(|| {
        s.add_turn(RECAP, 0.0, 0.0, 0, [0; 4], None, None, None, false)?;
        Err::<(), _>(stoolap::Error::internal("the last write failed"))
    });
    assert!(failed.is_err());
    assert!(s.turns(RECAP, 9).unwrap().is_empty());
    // the next one opens the total itself
    s.add_recap(0.25, [1, 1_100, 0, 40], Some(true), None).unwrap();
    assert_eq!(s.turns(RECAP, 9).unwrap(), [(0.0, 0), (0.25, 0)]);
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
    let usage = Usage::default();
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
    let usage = Usage::default();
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
    let stop = std::sync::atomic::AtomicBool::new(true);
    assert!(!s.items_set_on("s2", &[raw(r#"{"n":"stopped"}"#)], Some(("stopped", "[]")), None, None, Some(&stop)).unwrap());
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
    use crate::openai_accounting::Route;
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    let ledger = std::sync::Arc::new(Ledger::default());
    {
        let db = Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let s = Session::new(db.clone()).unwrap().with_api_spend(Some(&ledger));
        let usage = Usage { input: 1_000_000, cached: 980_000, output: 1_000_000, reasoning: 999_999, tier: None };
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
        let failed = Ended { error: Some("failed"), ..ended };
        assert!(s.request_add_attempts(&row, [(failed, Route::Api), (ended, Route::Api)].into_iter(), Some(Route::Api)).is_err());
        assert_eq!(s.requests_in("previous", 0).unwrap().1[0], 1);
    }
    // Restore the prompt table so Session can prepare its usual queries.
    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    let restored = Ledger::default();
    restored.replace(Session::new(db).unwrap().api_spend().unwrap());
    let stored = restored.member("ann");
    assert_eq!(stored, ledger.member("ann"));
    assert_eq!(stored.tokens, [4_000_000, 3_920_000, 4_000_000]);
    assert_eq!((stored.plan_requests, stored.api.requests, stored.api.unpriced), (1, 3, 1));
    assert!(stored.api.long_context);
    assert_eq!(stored.api.dollars(), 19.8835);
    let group = restored.group();
    assert_eq!(group, ledger.group());
    assert_eq!(group.tokens, [5_000_000, 4_900_000, 5_000_000]);
    assert_eq!((group.plan_requests, group.api.requests, group.api.unpriced), (1, 4, 2));
    assert_eq!(group.api.dollars(), 19.8835);
}

#[test]
fn cancelling_a_credential_rotation_leaves_the_old_requests_and_session() {
    use crate::openai_accounting::Route;
    use std::sync::atomic::{AtomicBool, Ordering};
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    s.save_session("ann", "old", Some("origin")).unwrap();
    s.prompt_mcp_drop("old", "Work.", "[]").unwrap();
    s.items_add("old", &[serde_json::value::to_raw_value("old item").unwrap()]).unwrap();
    let usage = Usage::default();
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
    assert!(s.mcp_refused("new").unwrap());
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
    assert!(!s.mcp_refused("s1").unwrap());
    s.prompt_set("s2", "you are @bob", Some("[1]")).unwrap();
    assert_eq!(s.prompt_of("s2").unwrap(), Some(("you are @bob".to_owned(), Some("[1]".to_owned()))));
}

#[test]
fn an_interrupted_spend_migration_repairs_only_original_rows() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}?sync=full", dir.path().display());
    let db = Database::open(&dsn).unwrap();
    for sql in SCHEMA {
        db.execute(sql, ()).unwrap();
    }
    db.execute("ALTER TABLE turns ADD COLUMN base FLOAT", ()).unwrap();
    db.execute(
        "INSERT INTO turns (id, name, cost, context, at) VALUES \
         (1, 'ann', 10.0, 0, TIMESTAMP '2026-01-01 10:01:00'), \
         (2, 'ann', 10.5, 0, TIMESTAMP '2026-01-01 10:02:00'), \
         (3, 'ann', 11.0, 0, TIMESTAMP '2026-01-01 10:03:00')",
        (),
    )
    .unwrap();
    db.execute(
        "INSERT INTO metrics (id, task, author, name, value, at) VALUES \
         (1, 1, 'collab', 'group cost', 4.0, TIMESTAMP '2026-01-01 10:01:00'), \
         (2, 2, 'collab', 'group cost', 99.0, TIMESTAMP '2026-01-01 10:02:00')",
        (),
    )
    .unwrap();
    db.execute("CREATE TABLE turns_uncorrected AS SELECT * FROM turns", ()).unwrap();
    db.execute("CREATE TABLE metrics_uncorrected AS SELECT * FROM metrics", ()).unwrap();
    // The older migration corrected its first turn, then stopped. A later
    // writer edited one row and appended a new turn and metric.
    db.execute("UPDATE turns SET cost = 0.0 WHERE id = 1", ()).unwrap();
    db.execute("UPDATE turns SET cost = 42.0 WHERE id = 3", ()).unwrap();
    db.execute("ALTER TABLE turns ADD COLUMN provider TEXT", ()).unwrap();
    db.execute("ALTER TABLE turns ADD COLUMN reported_usd FLOAT", ()).unwrap();
    db.execute("INSERT INTO turns (id, name, cost, context, base, provider, reported_usd) VALUES (4, 'ann', 100.0, 0, 0.0, 'claude', 100.0)", ()).unwrap();
    db.execute("INSERT INTO metrics (id, task, author, name, value) VALUES (3, 3, 'collab', 'group cost', 101.0)", ()).unwrap();
    db.close().unwrap();

    let db = Database::open(&dsn).unwrap();
    let read = |table, column, id| db.query_one::<f64, _>(&format!("SELECT {column} FROM {table} WHERE id = $1"), (id,)).unwrap();
    for _ in 0..2 {
        init_schema(&db).unwrap();
        assert_eq!(read("turns", "cost", 1_i64).to_bits(), 0.0_f64.to_bits());
        assert_eq!(read("turns", "cost", 2).to_bits(), 0.5_f64.to_bits());
        assert_eq!(read("turns", "cost", 3).to_bits(), 42.0_f64.to_bits());
        assert_eq!(read("turns", "cost", 4).to_bits(), 100.0_f64.to_bits());
        assert_eq!(read("turns", "reported_usd", 4).to_bits(), 100.0_f64.to_bits());
        assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM turns WHERE reported_usd IS NULL", ()).unwrap(), 3);
        assert_eq!(read("metrics", "value", 2).to_bits(), 0.5_f64.to_bits());
        assert_eq!(read("metrics", "value", 3).to_bits(), 101.0_f64.to_bits());
        assert_eq!(read("turns_uncorrected", "cost", 2).to_bits(), 10.5_f64.to_bits());
        assert_eq!(read("metrics_uncorrected", "value", 2).to_bits(), 99.0_f64.to_bits());
    }
}

#[test]
fn an_error_after_correcting_turns_rolls_back_spend_migration_before_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}?sync=full", dir.path().display());
    let db = Database::open(&dsn).unwrap();
    for sql in SCHEMA {
        db.execute(sql, ()).unwrap();
    }
    db.execute("INSERT INTO turns (id, name, cost, context) VALUES (1, 'ann', 10.0, 0)", ()).unwrap();
    db.execute("ALTER TABLE metrics RENAME COLUMN value TO hidden_value", ()).unwrap();
    assert!(matches!(init_schema(&db), Err(stoolap::Error::ColumnNotFound(_))));
    db.close().unwrap();

    let db = Database::open(&dsn).unwrap();
    assert_eq!(db.query_one::<f64, _>("SELECT cost FROM turns WHERE id = 1", ()).unwrap(), 10.0);
    assert!(db.query("SELECT base FROM turns", ()).is_err());
    for table in ["turns_uncorrected", "metrics_uncorrected", "spend_correction"] {
        assert!(db.query(&format!("SELECT 1 FROM {table}"), ()).is_err());
    }
    db.execute("ALTER TABLE metrics RENAME COLUMN hidden_value TO value", ()).unwrap();
    init_schema(&db).unwrap();
    assert_eq!(db.query_one::<f64, _>("SELECT cost FROM turns WHERE id = 1", ()).unwrap(), 0.0);
    assert_eq!(db.query_one::<f64, _>("SELECT cost FROM turns_uncorrected WHERE id = 1", ()).unwrap(), 10.0);
}

#[test]
fn a_legacy_spend_cut_without_backups_leaves_new_turns_and_metrics_alone() {
    let db = Database::open_in_memory().unwrap();
    for sql in SCHEMA {
        db.execute(sql, ()).unwrap();
    }
    db.execute("ALTER TABLE turns ADD COLUMN base FLOAT", ()).unwrap();
    db.execute("INSERT INTO turns (id, name, cost, context, base) VALUES (1, 'ann', 10.0, 0, NULL), (2, 'ann', 11.0, 0, 0.0)", ()).unwrap();
    db.execute("INSERT INTO metrics (id, task, author, name, value) VALUES (1, 1, 'collab', 'group cost', 7.0)", ()).unwrap();

    init_schema(&db).unwrap();
    assert_eq!(db.query_one::<f64, _>("SELECT cost FROM turns WHERE id = 1", ()).unwrap(), 0.0);
    assert_eq!(db.query_one::<f64, _>("SELECT cost FROM turns WHERE id = 2", ()).unwrap(), 11.0);
    assert_eq!(db.query_one::<f64, _>("SELECT value FROM metrics WHERE id = 1", ()).unwrap(), 7.0);
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM turns_uncorrected", ()).unwrap(), 1);
    assert!(db.query("SELECT 1 FROM metrics_uncorrected", ()).is_err());
}

#[test]
fn reopening_with_spend_marker_but_no_base_only_adds_the_column() {
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}?sync=full", dir.path().display());
    let db = Database::open(&dsn).unwrap();
    for sql in SCHEMA {
        db.execute(sql, ()).unwrap();
    }
    db.execute("INSERT INTO turns (id, name, cost, context) VALUES (1, 'ann', 10.0, 0)", ()).unwrap();
    db.execute("CREATE TABLE spend_correction (id INTEGER PRIMARY KEY)", ()).unwrap();
    db.close().unwrap();

    let db = Database::open(&dsn).unwrap();
    init_schema(&db).unwrap();
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM turns WHERE base IS NULL", ()).unwrap(), 1);
    assert_eq!(db.query_one::<f64, _>("SELECT cost FROM turns WHERE id = 1", ()).unwrap(), 10.0);
    assert!(db.query("SELECT 1 FROM turns_uncorrected", ()).is_err());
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
    for start in 0..2 {
        let live = || {
            ["SELECT cost FROM turns ORDER BY id", "SELECT value FROM metrics ORDER BY id"]
                .map(|sql| read(sql).into_iter().map(f64::to_bits).collect::<Vec<_>>())
        };
        let before = (start > 0).then(live);
        if start > 0 {
            // A completed migration from the version that wrote both backups
            // without a marker must leave the live values bit-for-bit intact.
            db.execute("DROP TABLE spend_correction", ()).unwrap();
        }
        init_schema(&db).unwrap();
        if let Some(before) = before {
            assert_eq!(live(), before);
        }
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
    s.add_turn("alice", 13.0, 0.0, 0, [2, 300, 200, 30], None, None, None, false).unwrap();
    let day = chrono::Duration::days(1);
    assert_eq!(s.turns_between("alice", chrono::Utc::now() - day, chrono::Utc::now() + day).unwrap(), [2, 300, 200, 30]);
    // a database new to collab has nothing to correct
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    assert!(db.query("SELECT * FROM turns_uncorrected", ()).is_err());
}

#[test]
fn idle_tasks_migrate_an_existing_open_task() {
    let db = Database::open_in_memory().unwrap();
    for sql in SCHEMA {
        db.execute(sql, ()).unwrap();
    }
    db.execute("INSERT INTO tasks (id, title, author) VALUES (5, 'Open before upgrade', 'alice')", ()).unwrap();
    init_schema(&db).unwrap();
    assert_eq!(db.query_one::<Option<bool>, _>("SELECT quick FROM tasks WHERE id = 5", ()).unwrap(), None);
    let session = Session::new(db.clone()).unwrap();
    session.init_question_deliveries().unwrap();
    let tasks = session.idle_tasks(0).unwrap();
    assert_eq!(tasks, [(5, "Open before upgrade".into(), false)]);
    session.save_idle_task_wakes(&tasks, 20, "Open task #5", &["alice"], IDLE_TASK_WAKE).unwrap();
    init_schema(&db).unwrap();
    assert!(Session::new(db).unwrap().idle_tasks(0).unwrap().is_empty());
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
    assert_eq!(s.kept_tokens("alex").unwrap(), [0; 4]);

    let keeps = |kind: Kind| kind.features().turn_tokens;
    s.add_turn("alex", 2.0, 0.0, 60_000, [2, 80_000, 70_000, 1_500], Some(false), Kind::Claude.provider(), None, keeps(Kind::Claude)).unwrap();
    s.add_turn("alex", 2.0, 0.0, 20_000, [1, 30_000, 25_000, 800], None, Kind::OpenAi.provider(), None, keeps(Kind::OpenAi)).unwrap();
    s.add_turn("alex", 2.0, 0.0, 20_000, [0, 0, 0, 0], None, Some(agy), None, true).unwrap();
    let mut raw = db.query("SELECT antigravity_input FROM agents WHERE name = 'alex'", ()).unwrap();
    assert!(raw.advance() && raw.current_row().get(0).and_then(Value::as_int64).is_none());
    drop(raw);

    s.add_turn("alex", 2.0, 0.0, 25_000, [0, 12_000, 7_000, 900], None, Some(agy), None, true).unwrap();
    s.add_turn("alex", 2.0, 0.0, 28_000, [0, 3_000, 1_000, 100], None, Some(agy), None, true).unwrap();
    // only the turns that keep tokens: not the Claude nor the OpenAI one
    assert_eq!(s.kept_tokens("alex").unwrap(), [0, 15_000, 8_000, 1_000]);
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM turns WHERE provider = 'antigravity'", ()).unwrap(), 3);

    // Mid-transaction failure rolls back the turns insert as well.
    let dir = tempfile::tempdir().unwrap();
    let dsn = format!("file://{}", dir.path().join("db").display());
    {
        let disk = Database::open(&dsn).unwrap();
        init_schema(&disk).unwrap();
        let disk_s = Session::new(disk.clone()).unwrap();
        disk_s.add_turn("alex", 0.0, 0.0, 10_000, [0, 10_000, 5_000, 500], None, Some(agy), None, true).unwrap();
        assert_eq!(disk.query_one::<i64, _>("SELECT COUNT(*) FROM turns", ()).unwrap(), 1);
        disk.execute("DROP TABLE agents", ()).unwrap();
        assert!(disk_s.add_turn("alex", 0.0, 0.0, 15_000, [0, 4_000, 2_000, 200], None, Some(agy), None, true).is_err());
        assert_eq!(disk.query_one::<i64, _>("SELECT COUNT(*) FROM turns", ()).unwrap(), 1);
    }
    let disk = Database::open(&dsn).unwrap();
    init_schema(&disk).unwrap();
    assert_eq!(disk.query_one::<i64, _>("SELECT COUNT(*) FROM turns", ()).unwrap(), 1);
}

/// A task's parts and the notices about one task are read by index, on
/// disk: the review of a task reads them per part, not the whole table.
#[test]
fn task_part_plans_keep_their_indexes_on_disk() {
    use super::openai_plans::check;
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&format!("file://{}", dir.path().join("db").display())).unwrap();
    init_schema(&db).unwrap();
    let s = Session::new(db.clone()).unwrap();
    for i in 1..=20 {
        s.add_task(i, "t", "ann", (i > 1).then_some(1), None).unwrap();
        s.post(i, "ann", "done", "x", &About { task: Some(i), ..About::default() }).unwrap();
    }
    check(&db, "parts", s.parts.sql(), (1_i64,), "Index tasks_parent", false);
    check(&db, "settled_parts", s.settled_parts.sql(), (1_i64,), "Index tasks_parent", false);
    check(&db, "all_parts", s.all_parts.sql(), (1_i64,), "Index tasks_parent", false);
    check(&db, "approval", s.approval.sql(), (2_i64,), "Index messages_task", false);
    check(&db, "done_notice", s.done_notice.sql(), (2_i64,), "Index messages_task", false);
    check(&db, "review_back", "SELECT id FROM messages WHERE task = $1 AND step = 'review.back' LIMIT 1", (2_i64,), "Index messages_task", false);
}
