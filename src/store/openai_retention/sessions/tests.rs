use super::*;

const OLD: &str = "openai-a-1";
const OLD2: &str = "native-b-1";
const NONCANONICAL: [&str; 6] = ["thread~openai--1", "openai-+a-1", "thread~openai-+1", "openai-A-1", "openai-a-01", "native-0b-1"];

fn store() -> Database {
    let db = Database::open_in_memory().unwrap();
    init_schema(&db).unwrap();
    db
}

fn content(db: &Database, id: &str) {
    db.execute("INSERT INTO openai_items (session, item) VALUES ($1, '{\"x\":\"ş\"}')", (id,)).unwrap();
    db.execute("INSERT INTO openai_prompts (session, instructions, tools) VALUES ($1, 'keep ü', '[]')", (id,)).unwrap();
    db.execute("INSERT INTO calls (session, call, tool, status, result) VALUES ($1, 'c', 'shell', 'done', 'ok')", (id,)).unwrap();
}

fn request(db: &Database, id: &str, at: At) {
    db.execute(
        "INSERT INTO openai_requests (session, at, name, turn, seq, kind, model, input, cached, output, reasoning, tries, ms, api) \
         VALUES ($1, $2, 'ann', 1, 1, 'turn', 'gpt-5.4', 40, 3, 7, 0, 1, 3, true)",
        (id, at),
    )
    .unwrap();
}

fn counts(db: &Database, id: &str) -> [i64; 3] {
    TABLES.map(|table| db.query_one(&format!("SELECT COUNT(*) FROM {table} WHERE session = $1"), (id,)).unwrap())
}

fn old() -> At {
    chrono::Utc::now() - chrono::Duration::days(100)
}

fn cut() -> At {
    chrono::Utc::now() - chrono::Duration::days(KEEP_DAYS)
}

#[test]
fn preview_protects_each_return_path_and_uses_both_clocks() {
    let db = store();
    let store = Session::new(db.clone()).unwrap();
    let cut = cut();
    let now = chrono::Utc::now().timestamp_nanos_opt().unwrap();
    let archive = format!("thread~openai-{:x}", old().timestamp_nanos_opt().unwrap());
    let young_archive = format!("other~openai-{now:x}");
    let held_archive = format!("openai-1-1~openai-{:x}", old().timestamp_nanos_opt().unwrap());
    for id in
        [OLD, OLD2, "openai-1-1", "openai-2-1", "openai-3-1", "openai-4-1", "bare-codex", "openai-5-1", "openai-6-1", &held_archive, &archive, &young_archive]
    {
        content(&db, id);
        if id != "openai-5-1" && id != OLD2 {
            request(&db, id, if id == "openai-6-1" { cut } else { old() });
        }
    }
    store.save_session("not-in-roster", "openai-1-1", Some("openai-2-1")).unwrap();
    store.call_started("openai-3-1", "in-flight", "shell").unwrap();
    assert!(store.web_offer("pending-login", "openai-4-1").unwrap());
    db.execute(SESSION_UPSERT, (OLD2, 8_i64, 4_i64, 3_i64, 2_i64, old())).unwrap();
    let (p, kept) = previews(&db, cut).unwrap();
    assert_eq!(p.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [OLD2, OLD, &archive]);
    assert_eq!(kept, 9);
    assert_eq!(p[0].member, None);
    assert_eq!(p[1].member.as_deref(), Some("ann"));
    assert_eq!(p[1].rows, [1, 1, 1]);
    assert_eq!(p[1].bytes, 3 * OLD.len() + "{\"x\":\"ş\"}keep ü[]cshelldoneok".len());
    db.execute(SESSION_UPSERT, (OLD, 9_i64, 4_i64, 3_i64, 2_i64, cut)).unwrap();
    let protected = Protected::read(&db).unwrap();
    assert!(candidate(&db, &protected, OLD, cut).unwrap().is_none());
    request(&db, OLD2, cut);
    assert!(candidate(&db, &protected, OLD2, cut).unwrap().is_none());
}

#[test]
fn a_claude_member_s_move_lines_calls_are_no_session_to_expire() {
    let db = store();
    let store = Session::new(db.clone()).unwrap();
    content(&db, OLD);
    request(&db, OLD, old());
    // its calls ended and one collab stopped in, with no request of theirs
    store.call_started("move:kim", "toolu_done", "move_lines").unwrap();
    store.call_done("move:kim", "toolu_done", "Moved 1 lines", false).unwrap();
    store.call_started("move:kim", "toolu_stopped", "move_lines").unwrap();
    let (p, kept) = previews(&db, cut()).unwrap();
    assert_eq!(p.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [OLD]);
    assert_eq!(kept, 1);
    // collab's start looks only at the OpenAI shell calls left running
    let mut open = Vec::new();
    store.calls_started("shell", &mut open).unwrap();
    assert!(open.is_empty());
}

/// A session its member left (/clear forgets it; a rewind's copy or another
/// endpoint saves another) with jobs running or ended unread expires: they
/// are told as it is left, and its new session reads none of them. A
/// session no member left keeps an end its member has not read.
#[test]
fn a_left_session_s_unread_jobs_let_it_expire_and_an_unleft_one_s_keep_it() {
    let db = store();
    let store = Session::new(db.clone()).unwrap();
    let (cleared, rewound, unheld) = ("openai-a-2", "openai-a-3", "openai-a-4");
    for (name, id) in [("ann", cleared), ("bob", rewound), ("", unheld)] {
        content(&db, id);
        request(&db, id, old());
        for job in ["b1", "b2"] {
            store.job_started(id, job, "cargo nextest run", "/tmp/x/b.log").unwrap();
        }
        assert!(store.call_done(id, "b2", "[collab] Background job b2 ended", false).unwrap());
        if !name.is_empty() {
            store.save_session(name, id, None).unwrap();
        }
    }
    // a job's end no turn read keeps the session no member holds
    assert!(previews(&db, cut()).unwrap().0.is_empty());
    store.forget_session("ann").unwrap();
    store.save_session("ann", "openai-b-1", None).unwrap();
    store.save_session("bob", "openai-b-2", None).unwrap();
    let (p, kept) = previews(&db, cut()).unwrap();
    assert_eq!(p.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), [cleared, rewound]);
    assert_eq!(kept, 1);
    let protected = Protected::read(&db).unwrap();
    for p in &p {
        remove(&db, &protected, p, |_| Ok(())).unwrap();
        assert_eq!(counts(&db, &p.id), [0; 3]);
    }
    for new in ["openai-b-1", "openai-b-2"] {
        assert!(store.jobs_untold(new).unwrap().is_empty() && store.calls_started_in(new).unwrap().is_empty());
    }
    assert_eq!(store.jobs_untold(unheld).unwrap().len(), 1);
}

#[test]
fn recheck_and_failed_commit_keep_the_whole_session() {
    let db = store();
    content(&db, OLD);
    request(&db, OLD, old());
    let (p, _) = previews(&db, cut()).unwrap();
    let store = Session::new(db.clone()).unwrap();
    store.save_session("ann", OLD, None).unwrap();
    let protected = Protected::read(&db).unwrap();
    assert!(remove(&db, &protected, &p[0], |_| panic!("protected session reached commit")).is_err());
    store.forget_session("ann").unwrap();
    assert!(store.web_offer("login", OLD).unwrap());
    let protected = Protected::read(&db).unwrap();
    assert!(remove(&db, &protected, &p[0], |_| panic!("pending web test reached commit")).is_err());
    store.web_took("login").unwrap();
    let protected = Protected::read(&db).unwrap();
    store.call_started(OLD, "late", "shell").unwrap();
    assert!(remove(&db, &protected, &p[0], |_| panic!("started call reached commit")).is_err());
    db.execute("DELETE FROM calls WHERE session = $1 AND call = 'late'", (OLD,)).unwrap();
    assert!(remove(&db, &protected, &p[0], |_| Err(stoolap::Error::internal("injected failure"))).is_err());
    assert_eq!(counts(&db, OLD), [1; 3]);
    remove(&db, &protected, &p[0], |_| Ok(())).unwrap();
    assert_eq!(counts(&db, OLD), [0; 3]);
}

fn paths(dir: &tempfile::TempDir) -> Paths {
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("group.sock"));
    paths.make_data().unwrap();
    paths
}

#[test]
fn stopped_process_leaves_an_entire_session_and_retry_finishes() {
    const CHILD: &str = "COLLAB_TEST_SESSION_RETENTION_PHASE";
    const DSN: &str = "COLLAB_TEST_SESSION_RETENTION_DSN";
    if let Ok(phase) = std::env::var(CHILD) {
        let db = Database::open(&std::env::var(DSN).unwrap()).unwrap();
        if phase == "seed" {
            init_schema(&db).unwrap();
            for id in [OLD, OLD2] {
                content(&db, id);
                request(&db, id, old());
            }
            db.close().unwrap();
            return;
        }
        let (p, _) = previews(&db, cut()).unwrap();
        fn stop() -> ! {
            #[cfg(unix)]
            unsafe {
                // Signal only this disposable child.
                libc::raise(libc::SIGKILL);
            }
            std::process::exit(99)
        }
        if phase == "before" {
            stop();
        }
        let protected = Protected::read(&db).unwrap();
        remove(&db, &protected, &p[0], |_| if phase == "inside" { stop() } else { Ok(()) }).unwrap();
        stop();
    }
    for phase in ["before", "inside", "after"] {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let dsn = format!("{}?sync=full", paths.dsn);
        let child = |phase| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "store::openai_retention::sessions::tests::stopped_process_leaves_an_entire_session_and_retry_finishes"])
                .env(CHILD, phase)
                .env(DSN, &dsn)
                .output()
                .unwrap()
        };
        let seed = child("seed");
        assert!(seed.status.success(), "{seed:?}");
        let stopped = child(phase);
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(stopped.status.signal(), Some(libc::SIGKILL), "{stopped:?}");
        }
        #[cfg(not(unix))]
        assert_eq!(stopped.status.code(), Some(99), "{stopped:?}");
        let db = Database::open(&dsn).unwrap();
        assert_eq!(counts(&db, OLD), [1; 3]);
        assert_eq!(counts(&db, OLD2), [i64::from(phase != "after"); 3]);
        let spend = Session::new(db.clone()).unwrap().api_spend().unwrap();
        let mut out = Vec::new();
        run(&db, &paths, true, &mut out, |_| Ok(true)).unwrap();
        assert_eq!((counts(&db, OLD), counts(&db, OLD2)), ([0; 3], [0; 3]));
        assert_eq!(Session::new(db.clone()).unwrap().api_spend().unwrap(), spend);
        run(&db, &paths, true, &mut Vec::new(), |_| panic!("nothing left to confirm")).unwrap();
    }
}

#[test]
fn per_session_deletes_use_the_existing_indexes() {
    let db = store();
    content(&db, OLD);
    for (table, expected) in TABLES.into_iter().zip(["Index openai_items_session", "Index openai_prompts_session", "CompositeIndex calls_key"]) {
        crate::store::openai_plans::check(&db, table, &delete_rows(table), (OLD,), expected, false);
    }
    crate::store::openai_plans::check(&db, "started call guard", STARTED, (OLD,), "CompositeIndex calls_key", false);
}

#[test]
fn preview_and_backup_precede_delete_and_accounting_does_not_change() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = Database::open(&paths.dsn).unwrap();
    init_schema(&db).unwrap();
    content(&db, OLD);
    content(&db, OLD2);
    let at = old();
    request(&db, OLD, at);
    request(&db, OLD2, at);
    for id in NONCANONICAL {
        content(&db, id);
        request(&db, id, at);
    }
    let store = Session::new(db.clone()).unwrap();
    store.save_session("ann", OLD2, None).unwrap();
    store.keep_rejected_images(OLD, "{}").unwrap();
    store.keep_rejected_images(OLD2, "{}").unwrap();
    assert!(store.web_offer("known-login", OLD).unwrap());
    store.web_took("known-login").unwrap();
    for sql in [
        "INSERT INTO messages (id, author, kind, body) VALUES (1, 'ann', 'say', 'keep me')",
        "INSERT INTO tasks (id, title, author) VALUES (1, 'keep task', 'ann')",
        "INSERT INTO metrics (task, author, name, value) VALUES (1, 'ann', 'keep metric', 1)",
    ] {
        db.execute(sql, ()).unwrap();
    }
    let preserved = |db: &Database| {
        ["messages", "tasks", "metrics", "openai_web", "openai_requests", "openai_spend_summary", "openai_session_summary"].map(|table| {
            let mut rows = db.query(&format!("SELECT * FROM {table}"), ()).unwrap();
            let mut copy = Vec::new();
            while rows.advance() {
                copy.push(rows.current_row().clone());
            }
            assert!(rows.error().is_none());
            copy
        })
    };
    let keep = preserved(&db);
    let spend = store.api_spend().unwrap();
    let task = || store.requests_between("ann", at - chrono::Duration::seconds(1), at).unwrap();
    let usage = task();
    let mut out = Vec::new();
    run(&db, &paths, false, &mut out, |_| panic!("preview asks for confirmation")).unwrap();
    let preview = String::from_utf8_lossy(&out);
    assert!(preview.contains(&format!("Session {OLD:?}, member \"ann\", last request {at}: 1 items, 1 prompts, 1 calls")));
    for id in NONCANONICAL {
        assert!(!preview.contains(id), "noncanonical candidate: {preview}");
    }
    let mut report = tempfile::NamedTempFile::new().unwrap();
    let report_path = report.path().to_owned();
    run(&db, &paths, true, report.as_file_mut(), |out| {
        out.flush().unwrap();
        let before = std::fs::read_to_string(&report_path).unwrap();
        assert!(before.contains(&format!("Session {OLD:?}")) && before.contains("Verified backup:") && !before.contains("Removing session"), "{before}");
        assert_eq!(counts(&db, OLD), [1; 3]);
        Ok(true)
    })
    .unwrap();
    assert_eq!(counts(&db, OLD), [0; 3]);
    assert_eq!(counts(&db, OLD2), [1; 3]);
    assert!(store.rejected_images(OLD).unwrap().is_none());
    assert!(store.rejected_images(OLD2).unwrap().is_some());
    for id in NONCANONICAL {
        assert_eq!(counts(&db, id), [1; 3], "{id}");
    }
    assert_eq!(keep, preserved(&db));
    assert_eq!(store.api_spend().unwrap(), spend);
    assert_eq!(task(), usage);
    assert!(store.web_offer("known-login", "new-session").unwrap());
    let mut items = Vec::new();
    store.items_of(OLD2, &mut items).unwrap();
    assert_eq!(items[0].get(), "{\"x\":\"ş\"}");
    assert_eq!(store.prompt_of(OLD2).unwrap(), Some(("keep ü".into(), Some("[]".into()))));
}

#[test]
#[ignore = "synthetic 1M item retention measurement"]
fn a_million_items() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = Database::open(&format!("{}?sync=full&query_timeout=120000", paths.dsn)).unwrap();
    init_schema(&db).unwrap();
    let recent = chrono::Utc::now();
    for i in 1..=100 {
        let id = format!("openai-{i:x}-1");
        request(&db, &id, if i <= 20 { old() } else { recent });
        db.execute(
            "INSERT INTO openai_items (session, item) SELECT $1, '{\"type\":\"message\",\"role\":\"assistant\",\"content\":\"synthetic response\"}' FROM generate_series(1, 10000)",
            (&*id,),
        )
        .unwrap();
    }
    let start = std::time::Instant::now();
    run(&db, &paths, false, &mut Vec::new(), |_| unreachable!()).unwrap();
    let preview = start.elapsed();
    let start = std::time::Instant::now();
    let mut checked = None;
    run(&db, &paths, true, &mut Vec::new(), |_| {
        checked = Some(start.elapsed());
        Ok(true)
    })
    .unwrap();
    let total = start.elapsed();
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_items", ()).unwrap(), 800_000);
    eprintln!("preview {preview:?}; backup and preview {:?}; deletion {:?}; total apply {total:?}", checked.unwrap(), total - checked.unwrap());
}
