use super::*;

fn paths(dir: &tempfile::TempDir) -> Paths {
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("group.sock"));
    paths.make_data().unwrap();
    paths
}

fn seed(db: &Database, count: i64) -> At {
    init_schema(db).unwrap();
    let at = chrono::Utc::now() - chrono::Duration::days(31);
    db.execute(
        "INSERT INTO openai_requests (at, name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms, api) \
         SELECT $1, 'ann', 's1', 1, value, 'turn', 'gpt-5.4', 40, 3, 7, 0, 1, 3, true FROM generate_series(1, $2)",
        (at, count),
    )
    .unwrap();
    at
}

#[test]
fn offline_preview_and_confirmed_run_preserve_spend_and_leave_the_backup() {
    // Test close and reopen in a process without other tests forking children
    // that can briefly inherit the DB lock.
    const CHILD: &str = "COLLAB_TEST_RETENTION_REOPEN";
    if std::env::var_os(CHILD).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "store::openai_retention::run_tests::offline_preview_and_confirmed_run_preserve_spend_and_leave_the_backup"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{out:?}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = Database::open(&paths.dsn).unwrap();
    let at = seed(&db, BATCH + 1);
    let mut store = Session::new(db.clone()).unwrap();
    let spend = store.api_spend().unwrap();
    let count = || db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests", ()).unwrap();
    let mut out = Vec::new();
    run(&db, &paths, false, &mut out, |_| panic!("preview asked for confirmation")).unwrap();
    assert_eq!(count(), BATCH + 1);
    let out = String::from_utf8(out).unwrap();
    let scope = "Candidate ID range: 0 < id <= 501.";
    assert!(out.contains("501 candidate rows") && out.contains(scope), "{out}");

    let mut report = tempfile::NamedTempFile::new().unwrap();
    let path = report.path().to_owned();
    run(&db, &paths, true, report.as_file_mut(), |out| {
        assert_eq!(count(), BATCH + 1);
        out.flush().unwrap();
        let shown = std::fs::read_to_string(&path).unwrap();
        assert!(shown.contains(scope) && shown.contains("entire individual request rows") && shown.contains("per-request tokens"), "{shown}");
        assert!(shown.contains("Verified backup:") && !shown.contains("Removing"), "{shown}");
        Ok(true)
    })
    .unwrap();
    let out = std::fs::read_to_string(path).unwrap();
    assert!(out.contains("Verified backup:") && out.contains("Removed 501 detail rows"), "{out}");
    assert_eq!(count(), 0);
    assert_eq!(boundary(&db).unwrap(), (BATCH + 1, Some(at)));
    assert_eq!(store.api_spend().unwrap(), spend);
    store.refresh_retention().unwrap();
    assert_eq!(store.request_usage("s1", 0).unwrap().1, [501, 20_040, 1503, 3507]);
    let backup = std::fs::read_dir(&paths.data)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.file_name().unwrap().to_string_lossy().starts_with("openai-retention-backup-"))
        .unwrap();
    assert!(backup.join("snapshots").is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(backup).unwrap().permissions().mode() & 0o777, 0o700);
    }
    drop(store);
    db.close().unwrap();
    drop(db);

    let db = Database::open(&paths.dsn).unwrap();
    let id = db
        .query_one::<i64, _>(
            "INSERT INTO openai_requests (name, session, turn, seq, kind, model, input, cached, output, reasoning, tries, ms, api) \
             VALUES ('ann', 's1', 2, 1, 'turn', 'gpt-5.4', 1, 0, 1, 0, 1, 3, true) RETURNING id",
            (),
        )
        .unwrap();
    assert!(id > BATCH + 1);
    let mut store = Session::new(db).unwrap();
    store.refresh_retention().unwrap();
    assert_eq!(store.request_usage("s1", 0).unwrap().1, [502, 20_041, 1503, 3508]);
}

#[test]
fn preview_does_not_cross_a_newer_request_after_the_clock_steps_back() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = Database::open(&paths.dsn).unwrap();
    let at = seed(&db, 4);
    db.execute("UPDATE openai_requests SET at = $1 WHERE id = 3", (at + chrono::Duration::days(10),)).unwrap();
    db.execute("UPDATE openai_requests SET at = $1 WHERE id = 1", (at - chrono::Duration::days(10),)).unwrap();
    let p = preview(&db, 0, at - chrono::Duration::days(2), at + chrono::Duration::days(1)).unwrap();
    assert_eq!((p.through, p.rows, p.held), (1, 1, 1));
    assert!(p.bytes > 97);
}

#[test]
fn declining_confirmation_keeps_detail_and_earlier_backups() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let old = paths.data.join("openai-rename-backup-original");
    std::fs::create_dir(&old).unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    seed(&db, 1);
    let mut out = Vec::new();
    run(&db, &paths, true, &mut out, |_| Ok(false)).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("No detail removed. The backup remains."));
    assert_eq!(boundary(&db).unwrap(), (0, None));
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests", ()).unwrap(), 1);
    assert!(old.is_dir());
}

/// A call with no request goes at the effective cutoff, past the last
/// request a fold took and also with no old request at all: shown first,
/// in the backup, and only after the confirmation.
#[test]
fn old_calls_with_no_request_go_by_the_effective_cutoff() {
    for requests in [0, 1] {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let db = Database::open(&paths.dsn).unwrap();
        // 31 days ago, the time of the old request
        let at = seed(&db, 1);
        if requests == 0 {
            db.execute("DELETE FROM openai_requests", ()).unwrap();
        }
        for (bytes, days) in [(1_i64, 1), (2, 0), (3, -2)] {
            db.execute(
                "INSERT INTO openai_tool_calls (at, member, session, class, bytes, failed) VALUES ($1, 'ann', 's1', 'read', $2, false)",
                (at - chrono::Duration::days(days) + chrono::Duration::hours(1), bytes),
            )
            .unwrap();
        }
        let left =
            |db: &Database| db.query("SELECT bytes FROM openai_tool_calls ORDER BY id", ()).unwrap().map(|r| r?.get(0)).collect::<Result<Vec<i64>>>().unwrap();
        let shown = "Cleanup removes 2 tool call records up to the effective cutoff";
        let mut out = Vec::new();
        run(&db, &paths, false, &mut out, |_| panic!("preview asked for confirmation")).unwrap();
        assert!(String::from_utf8(out).unwrap().contains(shown));
        run(&db, &paths, true, &mut Vec::new(), |_| Ok(false)).unwrap();
        assert_eq!(left(&db), [1, 2, 3], "declined, {requests}");

        let mut out = Vec::new();
        run(&db, &paths, true, &mut out, |_| {
            assert_eq!(left(&db), [1, 2, 3]);
            Ok(true)
        })
        .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains(shown) && out.contains("Verified backup:") && out.contains("Removed 2 tool call records"), "{out}");
        assert_eq!(left(&db), [3], "{requests}");
        assert_eq!(boundary(&db).unwrap().0, requests);
        let mut out = Vec::new();
        run(&db, &paths, true, &mut out, |_| panic!("nothing is left to confirm")).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("No detail removed. No backup created."));
    }
}

#[test]
fn low_free_space_refuses_before_confirmation_or_any_fold() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = Database::open(&paths.dsn).unwrap();
    let at = seed(&db, 2);
    fold_batch(&db, 0, 1, at, 1, |_| Ok(())).unwrap();
    let spend = Session::new(db.clone()).unwrap().api_spend().unwrap();
    let e = run_with_space(&db, &paths, true, &mut Vec::new(), |_| panic!("confirmation with no space"), |_| Ok(0)).unwrap_err();
    assert!(e.to_string().contains("only 0 are available"), "{e}");
    assert_eq!(boundary(&db).unwrap(), (1, Some(at)));
    assert_eq!(db.query_one::<i64, _>("SELECT id FROM openai_requests", ()).unwrap(), 2);
    assert_eq!(db.query_one::<i64, _>("SELECT requests FROM openai_spend_summary", ()).unwrap(), 1);
    assert_eq!(db.query_one::<i64, _>("SELECT requests FROM openai_session_summary", ()).unwrap(), 1);
    assert_eq!(Session::new(db).unwrap().api_spend().unwrap(), spend);
    assert!(!std::fs::read_dir(&paths.data).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("openai-retention-backup-")));
}

#[test]
fn a_failed_commit_does_not_advance_the_fold() {
    let dir = tempfile::tempdir().unwrap();
    let paths = paths(&dir);
    let db = Database::open(&paths.dsn).unwrap();
    let at = seed(&db, 1);
    let e = fold_batch(&db, 0, 1, at, 1, ApiTransaction::rollback).unwrap_err();
    assert!(e.to_string().to_lowercase().contains("transaction"), "{e}");
    assert_eq!(boundary(&db).unwrap(), (0, None));
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests", ()).unwrap(), 1);
    assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_spend_summary", ()).unwrap(), 0);
    fold_batch(&db, 0, 1, at, 1, |_| Ok(())).unwrap();
    assert_eq!(boundary(&db).unwrap(), (1, Some(at)));
}

#[test]
fn a_kill_leaves_whole_batches_and_a_second_run_finishes_the_prefix() {
    const DSN: &str = "COLLAB_TEST_RETENTION_CRASH_DSN";
    const PHASE: &str = "COLLAB_TEST_RETENTION_CRASH_PHASE";
    const LOST: i32 = 73;
    if let Ok(dsn) = std::env::var(DSN) {
        let db = Database::open(&dsn).unwrap();
        let phase = std::env::var(PHASE).unwrap();
        if phase == "seed" {
            seed(&db, BATCH + 1);
            db.close().unwrap();
            return;
        }
        let stop = || -> ! {
            #[cfg(unix)]
            // SAFETY: SIGKILL targets this test subprocess only.
            unsafe {
                libc::raise(libc::SIGKILL)
            };
            std::process::exit(LOST);
        };
        if phase == "before" {
            stop();
        }
        let at = time(&db, "SELECT at FROM openai_requests WHERE id = 1").unwrap();
        fold_batch(&db, 0, BATCH, at, BATCH, |_| {
            if phase == "before-commit" {
                stop();
            }
            Ok(())
        })
        .unwrap();
        stop();
    }

    for (phase, folded) in [("before", 0), ("before-commit", 0), ("between-batches", BATCH)] {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let dsn = format!("{}?sync=full", paths.dsn);
        let child = |phase| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "store::openai_retention::run_tests::a_kill_leaves_whole_batches_and_a_second_run_finishes_the_prefix"])
                .env(DSN, &dsn)
                .env(PHASE, phase)
                .output()
                .unwrap()
        };
        let out = child("seed");
        assert!(out.status.success(), "{out:?}");
        let out = child(phase);
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(out.status.signal(), Some(libc::SIGKILL), "{phase}: {out:?}");
        }
        #[cfg(not(unix))]
        assert_eq!(out.status.code(), Some(LOST), "{phase}: {out:?}");
        let db = Database::open(&dsn).unwrap();
        let mut store = Session::new(db.clone()).unwrap();
        store.refresh_retention().unwrap();
        let spend = store.api_spend().unwrap();
        let last = store.last_in("s1").unwrap();
        assert_eq!(boundary(&db).unwrap().0, folded, "{phase}");
        assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM openai_requests", ()).unwrap(), BATCH + 1 - folded, "{phase}");
        assert_eq!(store.request_usage("s1", 0).unwrap().1, [501, 20_040, 1503, 3507], "{phase}");

        run(&db, &paths, true, &mut Vec::new(), |_| Ok(true)).unwrap();
        store.refresh_retention().unwrap();
        assert_eq!(boundary(&db).unwrap().0, BATCH + 1, "{phase}");
        assert_eq!(store.api_spend().unwrap(), spend, "{phase}");
        assert_eq!(store.request_usage("s1", 0).unwrap().1, [501, 20_040, 1503, 3507], "{phase}");
        let same = store.last_in("s1").unwrap();
        assert_eq!((same.at, same.tokens), (last.at, last.tokens), "{phase}");
    }
}
