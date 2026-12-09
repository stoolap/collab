use super::*;
use crate::runtime::hub::Pays;

#[test]
fn shutdown_drains_a_write_without_waiting_for_an_idle_client() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (hub, mut server) = start(&paths).unwrap();
    let mut idle = ipc::connect(&paths.sock).unwrap();
    // Complete the CLI header but not the body. No DB work is admitted yet.
    idle.write_all(b"collab-cli alice say 4\n").unwrap();
    let work = hub.admit().unwrap();
    server.db.execute("CREATE TABLE close_probe (id INTEGER PRIMARY KEY)", ()).unwrap();
    let mut tx = server.db.begin().unwrap();
    tx.execute("INSERT INTO close_probe VALUES (1)", ()).unwrap();

    server.stop().unwrap();
    assert!(hub.admit().is_none());
    let (result, closed) = mpsc::channel();
    let closing = thread::spawn(move || result.send(server.close()).unwrap());
    assert!(matches!(closed.recv_timeout(Duration::from_millis(100)), Err(mpsc::RecvTimeoutError::Timeout)));
    tx.commit().unwrap();
    drop(work);
    closed.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    closing.join().unwrap();

    let reopened = open(&paths).unwrap();
    assert_eq!(reopened.query_one::<i64, _>("SELECT COUNT(*) FROM close_probe", ()).unwrap(), 1);
    reopened.close().unwrap();
    drop(idle);
}

/// What reading a tools/call's `_meta` costs, on Claude Code's line:
/// `cargo test --release --lib call_meta_cost -- --ignored --nocapture`.
#[test]
#[ignore]
fn call_meta_cost() {
    #[derive(Deserialize)]
    struct Bare<'a> {
        #[serde(borrow)]
        _name: &'a str,
        #[serde(borrow, default)]
        _arguments: Option<&'a RawValue>,
    }
    let line = r#"{"name":"post","arguments":{"kind":"finding","body":"the parser drops a trailing comma"},"_meta":{"claudecode/toolUseId":"toolu_01FoX2UZezkm6vmreiDCoUvi","progressToken":2}}"#;
    let bare = line.replace(r#""name""#, r#""_name""#).replace(r#""arguments""#, r#""_arguments""#);
    let rounds = 1_000_000;
    let time = |f: &dyn Fn()| {
        let at = std::time::Instant::now();
        for _ in 0..rounds {
            f();
        }
        at.elapsed().as_nanos() as f64 / rounds as f64
    };
    let before = time(&|| {
        std::hint::black_box(serde_json::from_str::<Bare>(std::hint::black_box(&bare)).unwrap());
    });
    let after = time(&|| {
        std::hint::black_box(serde_json::from_str::<Call>(std::hint::black_box(line)).unwrap());
    });
    println!("tools/call params: {before:.0} ns without _meta read, {after:.0} ns with it");
}

#[test]
fn a_claude_member_s_move_lines_runs_only_as_collab_allowed_that_call() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (_hub, _server) = start(&paths).unwrap();
    let tree = paths.data.join("worktrees/carl");
    std::fs::create_dir_all(&tree).unwrap();
    // its guard lines are there twice: a second move would match them
    std::fs::write(tree.join("a.rs"), "one\ntwo\ntwo\n").unwrap();
    std::fs::write(tree.join("b.rs"), "zero\n").unwrap();
    let allow = |request: &str, call: &str, input: &serde_json::Value| {
        crate::runtime::move_lines::asked(request, call, Some("auto"));
        crate::runtime::move_lines::answered("carl", request, Some(input));
    };
    let connect = |hello: &str| {
        let mut w = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
        let r = BufReader::new(ipc::clone(&w).unwrap());
        writeln!(w, "collab-hello {hello}").unwrap();
        (w, r)
    };
    let call = |(w, r): &mut (Stream, BufReader<Stream>), meta: serde_json::Value| {
        let args = serde_json::json!({"source": "a.rs", "target": "b.rs", "first": 2, "last": 2, "first_text": "two", "last_text": "two", "at": "end"});
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "move_lines", "arguments": args, "_meta": meta}});
        writeln!(w, "{msg}").unwrap();
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        (v["result"]["content"][0]["text"].as_str().unwrap().to_owned(), v["result"]["isError"] == true, args)
    };
    // one that joined on its own: never
    let mut joined = connect("dora");
    let (text, err, args) = call(&mut joined, serde_json::json!({}));
    assert!(err && text.contains("only for a member collab runs"), "{text}");
    let mut carl = connect("carl managed");
    // no answer kept for the call, or one for another call or input
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s1"}));
    assert!(err && text.contains("did not allow"), "{text}");
    allow("rq_s1", "toolu_s1", &serde_json::json!({"source": "a.rs", "target": "x.rs"}));
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s1"}));
    assert!(err && text.contains("did not allow"), "{text}");
    let untouched = |tree: &Path| {
        assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\ntwo\n");
        assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\n");
    };
    untouched(&tree);
    // allowed, then /stop while it waits on the lock: no file changes,
    // and an allowance revoked before its call never runs
    allow("rq_s3", "toolu_s3", &args);
    let held = crate::runtime::move_lines::lock(&AtomicBool::new(false)).unwrap();
    let (text, err, _) = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_millis(100));
            crate::runtime::move_lines::revoke("carl");
        });
        call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s3"}))
    });
    drop(held);
    assert!(err && text.contains("stopped"), "{text}");
    untouched(&tree);
    allow("rq_s4", "toolu_s4", &args);
    crate::runtime::move_lines::revoke("carl");
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s4"}));
    assert!(err && text.contains("did not allow"), "{text}");
    untouched(&tree);
    // allowed with this input: it runs once
    allow("rq_s2", "toolu_s2", &args);
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
    assert!(!err && text == "Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
    assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
    // the same call again, even allowed again, with guards that still
    // match: its reply, not a second move
    allow("rq_s2b", "toolu_s2", &args);
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
    assert!(!err && text == "This call ran already: Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
    let moved = |tree: &Path| {
        assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\n");
        assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
    };
    moved(&tree);
    // an earlier collab's record file, with many calls and one that was
    // running as it stopped (a line cut by the crash reads as none): the
    // next call puts it in the store, and the reply kept there stays
    let mut old = String::new();
    for n in 0..100 {
        old.push_str(&format!("{{\"call\":\"toolu_other{n}\",\"reply\":{{\"Ok\":\"Moved 1 lines\"}}}}\n"));
    }
    old.push_str("{\"call\":\"toolu_s5\",\"reply\":null}\n{\"call\":\"toolu_s5\",\"rep");
    std::fs::create_dir_all(paths.data.join("moves")).unwrap();
    std::fs::write(paths.data.join("moves/carl.calls"), old).unwrap();
    allow("rq_s2c", "toolu_s2", &args);
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s2"}));
    assert!(!err && text.starts_with("This call ran already"), "{text}");
    assert!(!paths.data.join("moves/carl.calls").exists());
    moved(&tree);
    // the one that was running: its effect is not known, and it does not
    // run again
    allow("rq_s5", "toolu_s5", &args);
    let (text, err, _) = call(&mut carl, serde_json::json!({"claudecode/toolUseId": "toolu_s5"}));
    assert!(err && text.contains("its effect is not known"), "{text}");
    moved(&tree);
}

#[cfg(unix)]
#[test]
fn close_reports_a_missing_listener_path_without_hanging() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (_, server) = start(&paths).unwrap();
    std::fs::remove_file(&paths.sock).unwrap();
    let (result, closed) = mpsc::channel();
    thread::spawn(move || result.send(server.close()).unwrap());
    let err = closed.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err();
    assert!(err.to_string().contains("wake listener"), "{err}");
    // DB close is still safe: the stranded accept loop cannot dispatch.
    open(&paths).unwrap().close().unwrap();
}

/// A forked child keeps the lock a moment after a close:
/// a lock this process took last, `open` waits out; another process's
/// lock says collab runs, at once.
#[cfg(target_os = "linux")]
#[test]
fn open_waits_out_a_lock_no_collab_holds() {
    use std::io::Read;
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    paths.make_data().unwrap();
    open(&paths).unwrap().close().unwrap();
    let lock = paths.data.join("db").join("db.lock");
    // holds the lock from its "held" line until its stdin closes
    let hold = || {
        let mut child = std::process::Command::new("flock")
            .arg(&lock)
            .args(["sh", "-c", "echo held; read x"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut held = [0; 5];
        child.stdout.as_mut().unwrap().read_exact(&mut held).unwrap();
        assert_eq!(&held, b"held\n");
        child
    };
    let mut child = hold();
    let release = child.stdin.take().unwrap();
    let releasing = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        drop(release);
    });
    let t = std::time::Instant::now();
    open(&paths).unwrap().close().unwrap();
    assert!(t.elapsed() >= Duration::from_millis(300) && t.elapsed() < LOCK_WAIT, "{:?}", t.elapsed());
    releasing.join().unwrap();
    child.wait().unwrap();

    // another collab's lock: its pid in the file
    std::fs::write(&lock, "1").unwrap();
    let mut child = hold();
    let t = std::time::Instant::now();
    let Err(err) = open(&paths) else { panic!("opened a database another collab holds") };
    assert!(err.to_string().contains("already running") && t.elapsed() < Duration::from_millis(500), "{err} {:?}", t.elapsed());
    drop(child.stdin.take());
    child.wait().unwrap();
}

#[test]
fn a_start_names_the_retention_run_that_holds_the_database() {
    const CHILD: &str = "COLLAB_TEST_RETENTION_ROOT";
    let paths = |root: std::path::PathBuf| Paths::new(root.clone(), root.join("group.sock"));
    if let Some(root) = std::env::var_os(CHILD) {
        let Err(err) = start(&paths(root.into())) else { panic!("opened the database during retention") };
        assert!(err.to_string().contains("OpenAI request retention is in progress"), "{err}");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let paths = paths(dir.path().to_owned());
    paths.make_data().unwrap();
    std::fs::create_dir(paths.data.join("db")).unwrap();
    let (db, _lock) = open_for_retention(&paths).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "runtime::server::tests::a_start_names_the_retention_run_that_holds_the_database"])
        .env(CHILD, dir.path())
        .output()
        .unwrap();
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"), "{out:?}");
    db.close().unwrap();
}

#[test]
fn a_git_call_past_its_limit_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(git_within(dir.path(), &["--version"], Duration::from_secs(10), None), Ran::Ok);
    assert_eq!(git_within(dir.path(), &["no-such-command"], Duration::from_secs(10), None), Ran::Failed);
    // a command that hangs, as a fetch on a network that never answers
    let start = std::time::Instant::now();
    assert_eq!(git_within(dir.path(), &["-c", "alias.hang=!sleep 30", "hang"], Duration::from_millis(300), None), Ran::Late);
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
}

#[test]
fn a_git_whose_group_cannot_be_ended_is_left_with_its_group_named() {
    let dir = tempfile::tempdir().unwrap();
    // the group kill (on Windows the job's) fails: git alone is killed,
    // and its shell and sleeps, as a fetch's remote helper, still run
    let fail = |_| Err(io::Error::other("no kill"));
    let start = std::time::Instant::now();
    let ran = git_killed_by(dir.path(), &["-c", "alias.hang=!sleep 30 & sleep 30", "hang"], Duration::from_millis(300), None, fail);
    let Ran::Left(pgid) = ran else { panic!("{ran:?}") };
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
    // on Unix the group still runs, until a group kill ends it; on
    // Windows git_within closed its tied job, which ended it
    #[cfg(unix)]
    {
        assert!(crate::platform::proc::group_left(pgid), "its group still runs");
        crate::platform::proc::kill_group(pgid).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while crate::platform::proc::group_left(pgid) && std::time::Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!crate::platform::proc::group_left(pgid), "a group kill ends it");
    }
    #[cfg(windows)]
    let _ = pgid;
}

#[test]
fn a_job_goes_to_its_role_first_and_the_others_without_one() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let s = Session::new(db).unwrap();
    let names = ["ann", "bob", "cy", "dee"].map(String::from).to_vec();
    let mut crew = Crew { names, warm: Vec::new(), plan: Vec::new(), roles: Vec::new() };
    let pick = |crew: &Crew, job, owner| pick_reviewer(&s, crew, job, owner, "").unwrap().unwrap_or_default();
    // no roles: as before, the least in hand, then by name
    assert_eq!(pick(&crew, Role::Reviewer, "ann"), "bob");
    assert_eq!(pick(&crew, Role::Advisor, "ann"), "bob");
    crew.roles = vec![("bob".into(), Role::Writer), ("cy".into(), Role::Reviewer), ("dee".into(), Role::Advisor)];
    assert_eq!(pick(&crew, Role::Reviewer, "ann"), "cy");
    assert_eq!(pick(&crew, Role::Advisor, "ann"), "dee");
    assert_eq!(pick(&crew, Role::Writer, "ann"), "bob");
    // its own task: a member with no role reviews it, not a writer
    // nor an advisor; an advisor takes a task last
    assert_eq!(pick(&crew, Role::Reviewer, "cy"), "ann");
    assert_eq!(pick(&crew, Role::Writer, "bob"), "ann");
    // only those kept from it left: one of them, not no one
    crew.roles.push(("ann".into(), Role::Writer));
    assert_eq!(pick(&crew, Role::Reviewer, "cy"), "ann");
    crew.roles.retain(|(n, _)| n != "ann");
    // the role's member gone from the group: as if it had none
    crew.names.retain(|n| n != "cy");
    assert_eq!(pick(&crew, Role::Reviewer, "bob"), "ann");
    crew.names.retain(|n| n != "dee");
    assert_eq!(pick(&crew, Role::Advisor, "ann"), "bob");
}

#[test]
fn at_equal_load_a_warm_openai_writer_precedes_a_cold_claude_writer() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let s = Session::new(db).unwrap();
    hub.set_roster(vec!["claude".into(), "openai".into()]);
    hub.join("claude").unwrap();
    hub.join("openai").unwrap();
    let pick = || pick_reviewer(&s, &Crew::of(&hub), Role::Writer, "owner", "").unwrap().unwrap();
    assert_eq!(pick(), "claude");
    let until = std::time::Instant::now() + Duration::from_secs(300);
    hub.set_warm("openai", Some(until));
    assert_eq!(pick(), "openai");
    hub.set_warm("claude", Some(until));
    assert_eq!(pick(), "claude");
}

/// At equal load a member on a plan goes first, then a warm one, then by
/// name; the load still comes first. The same rule picks a reviewer and a
/// taker.
#[test]
fn at_equal_load_a_member_on_a_plan_precedes_a_warm_one_on_the_api() {
    // its own database: "memory://" is one the process shares, and other
    // tests add task 1 to it
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db.clone()).unwrap()).unwrap();
    let s = Session::new(db).unwrap();
    hub.set_roster(["ann", "bob", "cy"].map(String::from).to_vec());
    // cy not started yet: it can be picked, and its route counts
    for n in ["ann", "bob"] {
        hub.join(n).unwrap();
    }
    let pick = |job| pick_reviewer(&s, &Crew::of(&hub), job, "owner", "").unwrap().unwrap();
    let pays = |p: [Pays; 3]| hub.set_pays(["ann", "bob", "cy"].into_iter().map(String::from).zip(p).collect());
    let warm = Some(std::time::Instant::now() + Duration::from_secs(300));
    // ann warm on the API, cy cold on a plan: cy, for a review and a take
    hub.set_warm("ann", warm);
    pays([Pays::Other, Pays::Other, Pays::Plan]);
    assert_eq!(pick(Role::Reviewer), "cy");
    assert_eq!(pick(Role::Writer), "cy");
    // two on a plan: the warm one, then by name
    hub.set_warm("bob", warm);
    pays([Pays::Other, Pays::Plan, Pays::Plan]);
    assert_eq!(pick(Role::Reviewer), "bob");
    hub.set_warm("bob", None);
    assert_eq!(pick(Role::Reviewer), "bob");
    // a route not known counts as the API: as the cache and the name say
    pays([Pays::Other; 3]);
    assert_eq!(pick(Role::Reviewer), "ann");
    // an OpenAI member is on a plan while no API key is selected, as the
    // pick reads it, not as the TUI last said it
    pays([Pays::Other, Pays::Other, Pays::OpenAi]);
    assert_eq!(pick(Role::Reviewer), "cy");
    hub.api_spend.select_api(true);
    assert_eq!(pick(Role::Reviewer), "ann");
    hub.api_spend.select_api(false);
    // the load comes first: cy on a plan with a task in hand loses to ann
    s.add_task(1, "cy's", "cy", None, None).unwrap();
    s.claim(1, "cy", &mut String::new()).unwrap();
    assert_eq!(pick(Role::Reviewer), "ann");
}

#[test]
fn a_local_member_s_stop_ends_the_fetch_its_done_waits_on_and_the_task_stays() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // an origin that never answers, as a network that hangs
    for args in [&["init", "-q"][..], &["config", "protocol.ext.allow", "always"], &["remote", "add", "origin", "ext::sleep 30"]] {
        assert!(git(root, args).is_some(), "{args:?}");
    }
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub, &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let task = RawValue::from_string(r#"{"title":"x","claim":true}"#.into()).unwrap();
    let (text, err) = ann.call("task", Some(&task), "c1", &go);
    assert!(!err, "{text}");
    let stop = AtomicBool::new(false);
    let done = RawValue::from_string(r#"{"id":1,"note":"n","pr":7}"#.into()).unwrap();
    let start = std::time::Instant::now();
    let (text, err) = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_millis(300));
            stop.store(true, Ordering::Relaxed);
        });
        ann.call("done", Some(&done), "c2", &stop)
    });
    assert!(err && text == "PR #7: git fetch origin pull/7/head was stopped by /stop. Call done again.", "{text}");
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    let sql = RawValue::from_string(r#"{"sql":"SELECT status FROM tasks WHERE id = 1"}"#.into()).unwrap();
    let (text, err) = ann.call("query", Some(&sql), "c3", &go);
    assert!(!err && text.contains("claimed"), "{text}");
}

/// A rebase's failed check says check.back only when it gave its done
/// task back; one held again already says check.fail.
#[test]
fn a_rebase_s_failed_check_says_back_only_when_it_gave_the_task_back() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    let mut t = String::new();
    hub.write(|s| {
        s.add_task(1, "x", "alice", None, None)?;
        s.claim(1, "alice", &mut t)?;
        s.done(1, "alice", None, None, &mut t)
    })
    .unwrap();
    let about = |step: &str| About::of("alice", Some(1), Some(step));
    let steps = |hub: &Hub| {
        let mut out = String::new();
        hub.write(|s| s.query("SELECT step FROM messages WHERE kind = 'check' ORDER BY id", 4000, &mut out)).unwrap();
        out
    };
    rebase_failed(&hub, 1, "alice", "✗ task 1", about).unwrap();
    assert!(steps(&hub).contains("check.back"), "{}", steps(&hub));
    // held by alice again: no task goes back
    rebase_failed(&hub, 1, "alice", "✗ task 1", about).unwrap();
    let said = steps(&hub);
    assert_eq!((said.matches("check.back").count(), said.matches("check.fail").count()), (1, 1), "{said}");
}

#[test]
fn a_local_member_moves_lines_in_its_own_worktree_and_a_stop_ends_the_lock_wait() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub, &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let args = RawValue::from_string(r#"{"source":"a.rs","target":"b.rs","first":2,"last":2,"first_text":"two","last_text":"two","at":"end"}"#.into()).unwrap();
    let (text, err) = ann.call("move_lines", Some(&args), "c1", &go);
    assert!(err && text.contains("only in your own worktree"), "{text}");
    let tree = paths.data.join("worktrees/ann");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("a.rs"), "one\ntwo\n").unwrap();
    std::fs::write(tree.join("b.rs"), "zero\n").unwrap();
    let held = crate::runtime::move_lines::lock(&go).unwrap();
    let stop = AtomicBool::new(false);
    let (text, err) = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Relaxed);
        });
        ann.call("move_lines", Some(&args), "c2", &stop)
    });
    drop(held);
    assert!(err && text.contains("stopped"), "{text}");
    assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\ntwo\n");
    let (text, err) = ann.call("move_lines", Some(&args), "c3", &go);
    assert!(!err && text == "Moved 1 lines from a.rs to b.rs:2–2.", "{text}");
    assert_eq!(std::fs::read_to_string(tree.join("a.rs")).unwrap(), "one\n");
    assert_eq!(std::fs::read_to_string(tree.join("b.rs")).unwrap(), "zero\ntwo\n");
    assert!(paths.data.join("moves").is_dir() && !paths.data.join("moves/ann.json").exists());
}

#[test]
fn a_local_member_joins_calls_tools_and_leaves_with_its_read_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    assert!(hub.online_slot("ann").is_some());
    assert!(Local::join(hub.clone(), &paths, "ann").is_err(), "one connection a member");
    hub.post("bob", "question", "@ann does it build?").unwrap();
    let stop = &AtomicBool::new(false);
    let (text, err) = ann.call("read", None, "c1", stop);
    assert!(!err && text.contains("does it build?"), "{text}");
    let post = RawValue::from_string(r#"{"kind":"answer","body":"it builds"}"#.into()).unwrap();
    let (text, err) = ann.call("post", Some(&post), "c2", stop);
    assert!(!err, "{text}");
    hub.post("bob", "question", "@ann and the tests?").unwrap();
    let (text, err) = ann.call("read", None, "c3", stop);
    assert!(!err && text.contains("and the tests?") && !text.contains("it builds"), "{text}");
    let (text, err) = ann.call("wait", None, "c4", stop);
    assert!(err && text == MANAGED_WAIT, "{text}");
    let seen = ann.conn.seen();
    drop(ann);
    assert!(hub.online_slot("ann").is_none());
    let (_, kept) = Session::new(Database::open(&paths.dsn).unwrap()).unwrap().join("ann").unwrap();
    assert_eq!(kept, seen, "its read position is kept when it leaves");
}

#[test]
fn a_read_leaves_out_what_its_reader_did_and_a_review_s_title() {
    let t = |author, kind, body| told("claude", author, kind, body).map(Cow::into_owned);
    // its own posts and collab's notices of what it did
    assert_eq!(t("claude", "plan", "a plan"), None);
    for kind in ["task", "claim", "done", "ready", "join", "leave", "review"] {
        assert_eq!(t(SYSTEM, kind, "@claude claimed task 9: x"), None, "{kind}");
    }
    // a dropped connection reopened what it held: that it reads
    assert_eq!(t(SYSTEM, "leave", "@claude left; reopened task 3, 4").as_deref(), Some("@claude left; reopened task 3, 4"));
    // another's join and leave, as the online line says who is there;
    // but a leave that reopened tasks, which are on the board again
    assert_eq!(t(SYSTEM, "join", "@bob joined"), None);
    assert_eq!(t(SYSTEM, "leave", "@bob left"), None);
    for body in ["@bob left; reopened task 3", "@bob is not a member; reopened task 3"] {
        assert_eq!(t(SYSTEM, "leave", body).as_deref(), Some(body));
    }
    // its restart's ask it made; what came of it it reads
    assert_eq!(t(SYSTEM, "restart", "@claude asks collab to restart: 41 is in"), None);
    for body in [
        "@claude the build for your restart failed; collab goes on as it is:\nerror",
        "@claude your restart waited 10m for bob and was given up; collab goes on as it is: ask again",
    ] {
        assert_eq!(t(SYSTEM, "restart", body).as_deref(), Some(body));
    }
    // its own review it wrote; another's, or a review of its task, it reads
    assert_eq!(t(SYSTEM, "review", "@claude approved task 9 by @bob: ok"), None);
    assert_eq!(t(SYSTEM, "claim", "@claudette claimed task 9: x").as_deref(), Some("@claudette claimed task 9: x"));
    assert_eq!(t("alice", "plan", "a plan").as_deref(), Some("a plan"));
    // a title with parentheses of its own goes whole, the note and findings stay
    let review = format!("@alice approved task 216 by @claude (Logo (ann #85, poll 8/9): the rings): ok (it reads)\n- a.rs:1 x{APPROVED_END}");
    assert_eq!(t(SYSTEM, "review", &review).as_deref(), Some("@alice approved task 216 by @claude: ok (it reads)\n- a.rs:1 x"));
    let back = format!("@collab sent back task 2 by @alice (lexer): its check failed{SENT_BACK_END}");
    assert_eq!(t(SYSTEM, "review", &back).as_deref(), Some("@collab sent back task 2 by @alice: its check failed"));
    // one it cannot read the title of stays as it is
    assert_eq!(t(SYSTEM, "review", "@alice approved task 3 by @bob (open: x").as_deref(), Some("@alice approved task 3 by @bob (open: x"));
    // another's work it neither reviews nor owns: what happened only
    let done = "@bob finished task 5 at 1a2b3c4 (lexer.rs: the EOF case (tested)); @alice reviews it once its check passes\n- accept: x\nshot: a.png";
    assert_eq!(t(SYSTEM, "done", done).as_deref(), Some("@bob finished task 5 at 1a2b3c4; @alice reviews it once its check passes"));
    // a note over lines, or one that never closes, goes too
    let lines = "@bob finished task 5 at 1a2b3c4 (one\ntwo (2)); @alice reviews it\n- accept: x";
    assert_eq!(t(SYSTEM, "done", lines).as_deref(), Some("@bob finished task 5 at 1a2b3c4; @alice reviews it"));
    assert_eq!(t(SYSTEM, "done", "@bob finished task 5 at 1a2b3c4 (open\nx").as_deref(), Some("@bob finished task 5 at 1a2b3c4"));
    // without a note, a parenthesis further down is no note
    assert_eq!(t(SYSTEM, "done", "@bob finished task 5; @alice reviews it\n- accept: x (y)").as_deref(), Some("@bob finished task 5; @alice reviews it"));
    let review = format!("@alice approved task 5 by @bob: ok\n- nit: a.rs:1 y{APPROVED_END}");
    assert_eq!(t(SYSTEM, "review", &review).as_deref(), Some("@alice approved task 5 by @bob: ok"));
    assert_eq!(t(SYSTEM, "ready", "@bob marked collab/bob ready to merge into master: 1 commit(s), at 1a2b3c4 x"), None);
    assert_eq!(t(SYSTEM, "check", "✓ task 5's check passed at 1a2b3c4 in 0m10s: @alice reviews it"), None);
    // ... but whole for its reviewer, and a failed check for everyone
    let mine = done.replace("@alice", "@claude");
    assert_eq!(t(SYSTEM, "done", &mine).as_deref(), Some(mine.as_str()));
    assert!(t(SYSTEM, "check", "✓ task 5's check passed at 1a2b3c4 in 0m10s: @claude reviews it").is_some());
    assert!(t(SYSTEM, "check", "✗ task 5's check failed: a test").is_some());
    // @claudette is not @claude
    assert!(!mentions("@claudette reviews it", "claude") && mentions("by @claude: ok", "claude"));
}

// a socket's file: a named pipe leaves none behind
#[cfg(unix)]
#[test]
fn a_dead_collab_socket_is_swept_a_live_one_and_the_rest_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let dead = dir.join("collab-1.sock");
    drop(Listener::bind(&dead).unwrap()); // its file stays, nobody answers
    let live = dir.join("collab-2.sock");
    let _keep = Listener::bind(&live).unwrap();
    let own = dir.join("collab-3.sock");
    drop(Listener::bind(&own).unwrap());
    let other = dir.join("other.sock");
    drop(Listener::bind(&other).unwrap());
    // another test's child, spawned before it execs, may hold the dead
    // one's listener a moment: it answers till then, as a live one does
    for _ in 0..100 {
        sweep(dir, &own);
        if !dead.exists() {
            break;
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!dead.exists() && live.exists() && own.exists() && other.exists());
}

#[test]
fn own_lines_leave_out_where_and_give_none_for_a_binary_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| assert!(git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).is_some(), "git {args:?}");
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(root.join("f"), "a\nb\n-- c\n").unwrap();
    git(&["add", "f"]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["checkout", "-q", "-b", "x"]);
    std::fs::write(root.join("f"), "a\nB\n").unwrap();
    git(&["commit", "-q", "-am", "x"]);
    git(&["checkout", "-q", "main"]);
    // a taken-out line that starts with "--" is a line of its own
    let lines = own_lines(root, "x").unwrap();
    assert_eq!(lines, ["diff --git a/f b/f", " a", "-b", "--- c", "+B"]);
    // the same line added in another place is another change
    git(&["checkout", "-q", "-b", "y"]);
    std::fs::write(root.join("f"), "a\nb\n-- c\nX\n").unwrap();
    git(&["commit", "-q", "-am", "y"]);
    git(&["checkout", "-q", "-b", "z", "main"]);
    std::fs::write(root.join("f"), "X\na\nb\n-- c\n").unwrap();
    git(&["commit", "-q", "-am", "z"]);
    git(&["checkout", "-q", "main"]);
    assert_ne!(own_lines(root, "y"), own_lines(root, "z"));
    git(&["checkout", "-q", "x"]);
    std::fs::write(root.join("p.png"), [0u8, 159, 146, 150]).unwrap();
    git(&["add", "p.png"]);
    git(&["commit", "-q", "-m", "png"]);
    git(&["checkout", "-q", "main"]);
    assert!(own_lines(root, "x").is_none());
}

#[test]
fn a_claim_and_a_done_name_the_files_others_unmerged_branches_change() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| assert!(git(root, &[&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat()).is_some(), "git {args:?}");
    let commit = |branch: &str, file: &str| {
        git(&["checkout", "-q", branch]);
        std::fs::write(root.join(file), branch).unwrap();
        git(&["add", file]);
        git(&["commit", "-q", "-m", branch]);
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    for b in ["collab/alice", "collab/bob", "collab/claude", "collab/carol"] {
        git(&["branch", b, "main"]);
    }
    let held = [store::Held { id: 7, review: false, owner: "bob".into(), reviewer: None, title: "x".into(), no_commit: false }];
    let said = |name: &str| {
        git(&["checkout", "-q", "main"]);
        let mut out = String::new();
        overlap(root, name, &["alice".into(), "bob".into(), "claude".into()], &held, &mut out);
        out
    };
    // nothing unmerged anywhere: nothing to say
    assert_eq!(said("alice"), "");
    commit("collab/bob", "tui.rs");
    commit("collab/bob", "b");
    // just claimed, with nothing of its own: all that others change
    assert_eq!(said("alice"), "\nOthers' unmerged branches change these files; work there may conflict:\n- @bob: task 7, b, tui.rs");
    // its own changes: only the files both change
    commit("collab/alice", "tui.rs");
    commit("collab/claude", "c");
    // one gone from the group: its branch is no one's work
    commit("collab/carol", "tui.rs");
    assert_eq!(said("alice"), "\nYour branch changes files others' unmerged branches change too; a rebase may conflict:\n- @bob: task 7, tui.rs");
    // none shared: nothing
    assert_eq!(said("claude"), "");
}

#[test]
fn a_done_missing_its_marked_shot_or_metric_goes_back_and_an_unmarked_one_goes_on() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let hub = Hub::new(Session::new(db).unwrap()).unwrap();
    hub.write(|s| {
        s.add_task(1, "x", "fable", None, Some("shot: the card in both front ends\nmetric: frame time before and after"))?;
        s.claim(1, "ann", &mut String::new())?;
        // what reads as a shot or a measurement but has no marker
        s.add_task(2, "y", "fable", None, Some("Done'da iki ön yüzün çekimi\nmeasure the frame time"))?;
        s.claim(2, "ann", &mut String::new()).map(|_| ())
    })
    .unwrap();
    let why = |id, shot| refusal(&hub, id, "ann", shot).unwrap();
    assert_eq!(
        why(1, false).unwrap(),
        "task 1's accept asks for a shot (\"shot: the card in both front ends\"). Call done again with shot, a png in your worktree."
    );
    assert_eq!(
        why(1, true).unwrap(),
        "task 1's accept asks for a measurement (\"metric: frame time before and after\"). Record it with metric on task 1, then call done again."
    );
    // another member's metric is not its owner's
    hub.write(|s| s.add_metric(1, "bob", "frame_ms", 1.0, None, None, None).map(|_| ())).unwrap();
    assert!(why(1, true).is_some());
    hub.write(|s| s.add_metric(1, "ann", "frame_ms", 1.0, None, None, None).map(|_| ())).unwrap();
    assert_eq!(why(1, true), None);
    // a shot given on an earlier done of the task counts
    assert!(why(1, false).is_some());
    hub.notice_to("done", "@ann finished task 1 at 1a2b3c4 (n)\nshot: /d/shots/task-1-1.png", None, About::of("ann", Some(1), Some("done.check"))).unwrap();
    assert_eq!(why(1, false), None);
    assert_eq!(why(2, false), None);
}

#[test]
fn a_refused_done_says_why_records_done_refused_and_wakes_no_reviewer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(git(root, &["init", "-q", "-b", "main"]).is_some());
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub, &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let task = RawValue::from_string(r#"{"title":"x","claim":true,"accept":["metric: frame time"]}"#.into()).unwrap();
    let (text, err) = ann.call("task", Some(&task), "c1", &go);
    assert!(!err, "{text}");
    // a valid shot with the metric missing: refused before collab keeps a copy
    let tree = paths.data.join("worktrees/ann");
    std::fs::create_dir_all(&tree).unwrap();
    std::fs::write(tree.join("p.png"), [0u8, 159, 146, 150]).unwrap();
    let done = RawValue::from_string(r#"{"id":1,"note":"n","shot":"p.png"}"#.into()).unwrap();
    let (text, err) = ann.call("done", Some(&done), "c2", &go);
    assert!(err && text.starts_with("task 1's accept asks for a measurement"), "{text}");
    assert!(!paths.data.join("shots").exists());
    let sql = RawValue::from_string(r#"{"sql":"SELECT kind, step FROM messages WHERE task = 1 ORDER BY id"}"#.into()).unwrap();
    let (text, _) = ann.call("query", Some(&sql), "c3", &go);
    assert!(text.contains("refused | done.refused") && text.matches("| done.").count() == 1 && !text.contains("review"), "{text}");
    let sql = RawValue::from_string(r#"{"sql":"SELECT status, reviewer FROM tasks WHERE id = 1"}"#.into()).unwrap();
    let (text, _) = ann.call("query", Some(&sql), "c4", &go);
    assert!(text.contains("claimed | NULL"), "{text}");
}

/// A member in its turn when the person cleared the board: its done of the
/// task it held is refused with the note that says why.
#[test]
fn a_done_of_a_task_the_clear_dropped_says_why() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(git(root, &["init", "-q", "-b", "main"]).is_some());
    let paths = Paths::new(root.to_owned(), root.join("sock"));
    paths.make_data().unwrap();
    let db = Database::open(&paths.dsn).unwrap();
    store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let go = AtomicBool::new(false);
    let task = RawValue::from_string(r#"{"title":"x","claim":true}"#.into()).unwrap();
    let (text, err) = ann.call("task", Some(&task), "c1", &go);
    assert!(!err, "{text}");
    let mut ids = Vec::new();
    hub.write(|s| s.drop_unfinished("@semih cleared the board with /clear", &mut ids)).unwrap();
    assert_eq!(ids, [1]);
    let done = RawValue::from_string(r#"{"id":1,"note":"n","no_commit":true}"#.into()).unwrap();
    let (text, _) = ann.call("done", Some(&done), "c2", &go);
    assert_eq!(text, "task 1 is dropped by @ann: @semih cleared the board with /clear");
}

#[test]
fn a_check_past_its_limit_is_killed_with_what_it_started() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("c");
    std::fs::create_dir(&dir).unwrap();
    let target = tmp.path().join("t");
    let (status, text) = run_limited(&dir, "echo ok; echo err >&2; exit 2", &target, Duration::from_secs(5), None).unwrap();
    assert_eq!((status.and_then(|s| s.code()), text.as_str()), (Some(2), "ok\nerr\n"));
    // a hung test and what it left running in the background
    let start = std::time::Instant::now();
    let (status, text) = run_limited(&dir, "echo started; sleep 30 & sleep 30", &target, Duration::from_secs(1), None).unwrap();
    assert!(status.is_none() && text == "started\n" && start.elapsed() < Duration::from_secs(5), "{status:?} {text:?}");
    // collab stopping ends it before its limit
    let start = std::time::Instant::now();
    let (d, t) = (dir.clone(), target.clone());
    let running = thread::spawn(move || run_limited(&d, "sleep 30 & sleep 30", &t, Duration::from_secs(60), None).unwrap());
    while CHECK_GROUP.lock().unwrap().is_none() {
        thread::sleep(Duration::from_millis(10));
    }
    stop_check();
    let (status, _) = running.join().unwrap();
    assert!(status.is_some_and(|s| !s.success()) && start.elapsed() < Duration::from_secs(5), "{status:?}");
    // its log is gone
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
}
