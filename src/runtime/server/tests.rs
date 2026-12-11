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
fn an_acp_member_is_managed_and_is_not_offered_move_lines() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("s.sock"));
    let (_hub, _server) = start(&paths).unwrap();
    let ask = |hello: &str, method: &str| {
        let mut w = ipc::connect(&paths.sock).unwrap();
        ipc::read_timeout(&w, Some(Duration::from_secs(10))).unwrap();
        let mut r = BufReader::new(ipc::clone(&w).unwrap());
        writeln!(w, "collab-hello {hello}").unwrap();
        writeln!(w, "{}", serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": {}})).unwrap();
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    let names =
        |hello: &str| ask(hello, "tools/list")["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].to_string()).collect::<Vec<_>>().join(" ");
    let (acp, claude) = (names("gem acp"), names("carl managed"));
    assert!(acp.contains("\"read\"") && !acp.contains("move_lines") && !acp.contains("\"wait\""), "{acp}");
    assert!(claude.contains("move_lines"), "{claude}");
    assert!(acp.contains("\"task_accept\"") && claude.contains("\"task_accept\""));
    // managed: its brief is in its system prompt, not in the instructions
    let brief = ask("ann acp", "initialize")["result"]["instructions"].as_str().unwrap().to_owned();
    assert!(!brief.contains("You are @ann"), "{brief}");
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
    let why = |id, shot| refusal(&hub, id, "ann", shot, &hub.write(|s| s.accept(id)).unwrap()).unwrap();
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
fn task_accept_edits_only_the_authors_open_claimed_or_scheduled_task() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let mut ann = Local::join(hub.clone(), &paths, "ann").unwrap();
    let mut bob = Local::join(hub.clone(), &paths, "bob").unwrap();
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    let call = |local: &mut Local, name, args: serde_json::Value| {
        local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false))
    };
    let val = |id, accept| serde_json::json!({"id": id, "accept": accept});
    let initial = serde_json::json!({"title":"parser","accept":["old"]});
    assert!(!call(&mut ann, "task", initial).1);
    let (text, err) = call(&mut ann, "task_accept", val(1, vec!["one\ntwo"]));
    assert!(err && text.contains("one line"), "{text}");
    let (text, err) = call(&mut ann, "task_accept", serde_json::json!({"id":1}));
    assert!(err && text.contains("missing field"), "{text}");
    assert!(!call(&mut ann, "task_accept", val(1, vec!["open"])).1);
    assert!(!call(&mut bob, "claim", serde_json::json!({"id":1})).1);
    let (text, err) = call(&mut bob, "task_accept", val(1, vec!["not the author"]));
    assert!(err && text.contains("Only the author"), "{text}");
    assert!(!call(&mut ann, "task_accept", val(1, vec!["claimed", "claimed"])).1);
    let (text, err) = call(&mut ann, "task_accept", val(1, vec![" claimed "]));
    assert!(!err && text.contains("unchanged"), "{text}");
    let notices: Vec<_> = posts.try_iter().filter(|p| p.about.step.as_deref() == Some("task.accept")).collect();
    assert_eq!(notices.len(), 2);
    assert!(notices[0].mentions.is_empty());
    assert_eq!(notices[1].mentions, ["bob"]);
    assert_eq!(notices[1].about.task, Some(1));
    assert_eq!(notices[1].about.whom.as_deref(), Some("bob"));
    assert_eq!(notices[1].body, "@ann changed acceptance criteria for task 1.\nBefore:\n- open\nAfter:\n- claimed");
    let (text, err) = call(&mut bob, "read", serde_json::json!({}));
    assert!(!err && text.contains(&notices[1].body), "{text}");

    let checks = serde_json::json!({"title":"later","at":"+1h","accept":["old"]});
    assert!(!call(&mut ann, "task", checks).1);
    assert!(!call(&mut ann, "task_accept", val(2, vec![])).1);
    hub.write(|s| {
        assert_eq!(s.task(2).unwrap().unwrap().0, "scheduled");
        assert!(s.accept(2).unwrap().is_empty());
        assert!(s.done(1, "bob", Some("ready"), Some("ann"), &mut String::new()).unwrap().is_none());
    });
    let (text, err) = call(&mut ann, "task_accept", val(1, vec![]));
    assert!(err && text.contains("is review"), "{text}");
    assert!(hub.write(|s| s.review(1, true, "approved")).unwrap());
    let (text, err) = call(&mut ann, "task_accept", val(1, vec![]));
    assert!(err && text.contains("is done"), "{text}");
    let (text, err) = call(&mut ann, "query", serde_json::json!({"sql":"SELECT actor, task, body FROM messages WHERE step = 'task.accept' ORDER BY id"}));
    assert!(!err && text.contains("ann | 1 | @ann changed") && text.contains("ann | 2 | @ann changed") && text.contains("After: (none)"), "{text}");
}

#[test]
fn task_approval_notices_record_the_current_criteria_only_when_present() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let (hub, _server) = start(&paths).unwrap();
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    hub.write(|s| {
        for (id, accept) in [(1, Some("author criterion")), (2, None)] {
            s.add_task(id, "parse", "eve", None, accept).unwrap();
            assert!(s.claim(id, "ann", &mut String::new()).unwrap().is_none());
            assert!(s.done_as(id, "ann", None, Some("bob"), true, &mut String::new()).unwrap().is_none());
        }
    });
    let verdict = |id, approve, findings| {
        assert!(review(&hub, tmp.path(), &paths.data, "bob", id, approve, "verdict", findings, &[], &[], &mut String::new()).unwrap());
    };
    verdict(1, false, &["$ echo repro"]);
    hub.write(|s| assert!(s.done_as(1, "ann", None, Some("bob"), true, &mut String::new()).unwrap().is_none()));
    verdict(1, true, &[]);
    verdict(2, true, &[]);
    let notices: Vec<_> = posts.try_iter().filter(|p| p.about.step.as_deref() == Some("review.approve")).collect();
    assert_eq!(notices.len(), 2);
    assert_eq!(
        notices[0].body,
        format!("@bob approved task 1 by @ann (parse): verdict\nAcceptance criteria:\n- author criterion\n- $ echo repro{NO_COMMIT_END}")
    );
    assert_eq!(notices[1].body, format!("@bob approved task 2 by @ann (parse): verdict{NO_COMMIT_END}"));
}

#[test]
fn check_timeout_is_a_positive_number_of_seconds() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(check_limit(tmp.path()).as_secs(), 600);
    let f = tmp.path().join("check-timeout");
    for (value, want) in [("0", 600), ("-5", 600), ("2m", 600), (" 42\r\n", 42)] {
        std::fs::write(&f, value).unwrap();
        assert_eq!(check_limit(tmp.path()).as_secs(), want, "{value}");
    }
}

#[test]
fn task_accept_does_not_save_or_wake_when_its_notice_fails() {
    let db = Database::open_in_memory().unwrap();
    store::init_schema(&db).unwrap();
    let session = Session::new(db.clone()).unwrap();
    session.add_task(1, "parser", "ann", None, Some("old")).unwrap();
    session.claim(1, "bob", &mut String::new()).unwrap();
    let hub = Hub::new(session).unwrap();
    let (tx, posts) = mpsc::channel();
    hub.set_listener(tx);
    db.execute("INSERT INTO messages (id, author, kind, body) VALUES (1, 'test', 'say', 'conflict')", ()).unwrap();
    assert!(hub.task_accept(1, "ann", "new", || true).unwrap().is_err());
    assert!(hub.task_accept(1, "ann", "new", || false).is_err());
    assert_eq!(hub.write(|s| s.accept(1)).unwrap(), "old");
    assert!(posts.try_recv().is_err());
    db.execute("DELETE FROM messages WHERE id = 1", ()).unwrap();
    assert!(hub.task_accept(1, "ann", "new", || false).unwrap().unwrap());
    let post = posts.try_recv().unwrap();
    assert_eq!(post.id, 1);
    assert_eq!(post.mentions, ["bob"]);
    assert_eq!(hub.write(|s| s.accept(1)).unwrap(), "new");
}

#[test]
fn task_accept_reopens_a_database_without_the_review_accept_column() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    {
        paths.make_data().unwrap();
        let db = Database::open(&paths.dsn).unwrap();
        store::init_schema(&db).unwrap();
        db.execute("ALTER TABLE tasks DROP COLUMN review_accept", ()).unwrap();
        db.execute(
            "INSERT INTO tasks (id, title, author, status, owner, accept) VALUES (1, 'legacy', 'ann', 'claimed', 'bob', 'old' || $1 || '$ true')",
            ("\n",),
        )
        .unwrap();
        db.execute("INSERT INTO messages (id, author, kind, body, task, step) VALUES (1, 'collab', 'review', 'legacy return', 1, 'review.back')", ()).unwrap();
        db.close().unwrap();
    }
    let (hub, _server) = start(&paths).unwrap();
    assert!(hub.task_accept(1, "ann", "new", || false).unwrap().unwrap_err().contains("Keep the review command"));
    assert!(hub.task_accept(1, "ann", "new\n$ true", || false).unwrap().unwrap());
    assert_eq!(hub.write(|s| s.accept(1)).unwrap(), "new\n$ true");
}

#[cfg(unix)]
mod check_queue {
    use super::*;
    use std::time::Instant;

    struct Fixture {
        _tmp: tempfile::TempDir,
        paths: Paths,
        hub: Arc<Hub>,
        posts: mpsc::Receiver<hub::Posted>,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            assert!(git(root, &["init", "-qb", "main"]).is_some());
            let paths = Paths::new(root.to_owned(), root.join("sock"));
            paths.make_data().unwrap();
            let db = Database::open(&paths.dsn).unwrap();
            store::init_schema(&db).unwrap();
            let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
            hub.set_person("person");
            let (tx, posts) = mpsc::channel();
            hub.set_listener(tx);
            let f = Self { _tmp: tmp, paths, hub, posts };
            f.commit();
            f
        }

        fn commit(&self) -> String {
            let root = &self.paths.root;
            assert!(git(root, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--no-gpg-sign", "-qm", "test", "--allow-empty"]).is_some());
            git(root, &["rev-parse", "HEAD"]).unwrap()
        }

        fn prepare(&self, id: i64, owner: &str) {
            self.hub
                .write(|s| {
                    let mut title = String::new();
                    s.add_task(id, "check test", owner, None, None)?;
                    s.claim(id, owner, &mut title)?;
                    s.done_as(id, owner, None, Some("person"), false, &mut title)?;
                    Ok::<_, stoolap::Error>(())
                })
                .unwrap();
        }

        fn queue(&self, id: i64, owner: &str, head: &str, cmd: &str) {
            self.hub.set_done_at(id, head).unwrap();
            run_check(
                self.hub.clone(),
                self.paths.root.clone().into(),
                self.paths.data.clone().into(),
                id,
                head.into(),
                Checks::Commands { project: Some(cmd.into()), accept: self.hub.write(|s| s.accept(id)).unwrap() },
                owner.into(),
                Some("person".into()),
                false,
            );
        }

        fn status(&self, id: i64) -> String {
            self.hub.write(|s| s.task(id)).unwrap().unwrap().0
        }

        fn result(&self) -> hub::Posted {
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                let post = self.posts.recv_timeout(until.saturating_duration_since(Instant::now())).expect("missing check result");
                if matches!(post.kind.as_str(), "check" | "review") {
                    return post;
                }
            }
        }

        fn started(&self, id: i64, head: &str) {
            let marker = self.paths.data.join("checks").join(format!("{id}-{}", &head[..7])).join("started");
            wait_until(|| marker.exists());
        }
    }

    #[test]
    fn task_accept_checks_only_new_author_criteria_and_keeps_the_review_command() {
        let f = Fixture::new();
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        let call = |local: &mut Local, name, args: serde_json::Value| {
            local.call(name, Some(&RawValue::from_string(args.to_string()).unwrap()), "1", &AtomicBool::new(false))
        };
        let repro = r#"$ mkdir -p "$CARGO_TARGET_DIR" && echo repro >> "$CARGO_TARGET_DIR/repro" "#;
        let check = r#"$ mkdir -p "$CARGO_TARGET_DIR" && echo new >> "$CARGO_TARGET_DIR/new""#;
        let original = serde_json::json!({"title":"old", "accept":["$ exit 17", repro]});
        assert!(!call(&mut ann, "task", original).1);
        assert!(!call(&mut bob, "claim", serde_json::json!({"id":1})).1);
        // A reviewer can require a command already in the author's list.
        f.hub.write(|s| s.done_as(1, "bob", Some("first"), Some("ann"), true, &mut String::new())).unwrap();
        let (text, err) = call(&mut ann, "review", serde_json::json!({"id":1,"approve":false,"note":"Run the repro.","findings":[repro]}));
        assert!(!err, "{text}");
        let edit = |lines| serde_json::json!({"id":1,"accept":lines});
        let (text, err) = call(&mut ann, "task_accept", edit(vec![check]));
        assert!(err && text.contains("Keep the review command"), "{text}");
        let (text, err) = call(&mut ann, "task_accept", edit(vec!["shot: new screenshot", "metric: new timing", check, repro, repro]));
        assert!(!err, "{text}");
        let done = serde_json::json!({"id":1,"note":"revised","no_commit":true});
        let (text, err) = call(&mut bob, "done", done.clone());
        assert!(err && text.contains("shot: new screenshot"), "{text}");
        let shot = f.paths.data.join("frame.png");
        std::fs::write(&shot, []).unwrap();
        let done = serde_json::json!({"id":1,"note":"revised","no_commit":true,"shot":shot});
        let (text, err) = call(&mut bob, "done", done.clone());
        assert!(err && text.contains("metric: new timing"), "{text}");
        f.hub.write(|s| s.add_metric(1, "bob", "time", 1.0, None, None, None)).unwrap();
        let (text, err) = call(&mut bob, "done", done);
        assert!(!err, "{text}");
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            let notice = f.posts.recv_timeout(until.saturating_duration_since(Instant::now())).expect("missing check pass");
            if notice.about.step.as_deref() == Some("check.pass") {
                assert_eq!(notice.mentions, ["ann"]);
                break;
            }
        }
        let target = f.paths.data.join("check-target");
        assert_eq!(std::fs::read_to_string(target.join("new")).unwrap(), "new\n");
        assert_eq!(std::fs::read_to_string(target.join("repro")).unwrap(), "repro\n");
        let (text, err) = call(&mut ann, "read", serde_json::json!({}));
        assert!(!err && text.contains(&format!("\n- accept: {check}\n- accept: {repro}")) && !text.contains("\n- accept: $ exit 17"), "{text}");
    }

    #[test]
    fn task_accept_refuses_done_if_the_criteria_change_before_the_transition() {
        let f = Fixture::new();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        let mut body = String::new();
        f.hub.add_task("parser", "ann", None, &[], i64::MAX, &mut body).unwrap();
        f.hub.write(|s| s.claim(1, "bob", &mut body)).unwrap();
        let shot = f.paths.data.join("frame.png");
        std::fs::write(&shot, []).unwrap();
        let args = RawValue::from_string(serde_json::json!({"id":1,"no_commit":true,"note":"done","shot":shot}).to_string()).unwrap();
        let guard = f.hub.lock_check_result(|| false).unwrap();
        let done = thread::spawn(move || bob.call("done", Some(&args), "1", &AtomicBool::new(false)));
        // The initial criteria were read before the shot was copied.
        wait_until(|| f.paths.data.join("shots").read_dir().is_ok_and(|mut dir| dir.next().is_some()));
        assert!(f.hub.task_accept(1, "ann", "metric: add evidence", || false).unwrap().unwrap());
        drop(guard);
        let (text, err) = done.join().unwrap();
        assert!(err && text.contains("Acceptance criteria changed"), "{text}");
        assert_eq!(f.status(1), "claimed");
    }

    fn wait_until(probe: impl Fn() -> bool) {
        let start = Instant::now();
        while !probe() {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn process_gone(pid: &str) -> bool {
        assert!(pid.parse::<u32>().is_ok(), "{pid}");
        let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        let state = String::from_utf8_lossy(&out.stdout);
        state.trim().is_empty() || state.trim().starts_with('Z')
    }

    #[test]
    fn timeout_kills_the_group_reports_the_tail_and_releases_the_queue() {
        let f = Fixture::new();
        let head = f.commit();
        std::fs::write(f.paths.data.join("check-timeout"), "1").unwrap();
        f.prepare(1, "ann");
        f.prepare(2, "bob");
        f.queue(1, "ann", &head, "echo discard-me; for n in $(seq 1 20); do echo line-$n; done; sleep 30 & echo child=$!; echo shell=$$ >&2; wait");
        f.queue(2, "bob", &head, "echo next");
        let timed_out = f.result();
        assert!(timed_out.body.contains("timed out (limit: 1 s)") && timed_out.body.contains("check-timeout"), "{}", timed_out.body);
        assert!(timed_out.body.lines().any(|l| l == "line-20") && !timed_out.body.lines().any(|l| l == "discard-me"), "{}", timed_out.body);
        for prefix in ["child=", "shell="] {
            let pid = timed_out.body.lines().find_map(|l| l.strip_prefix(prefix)).unwrap();
            wait_until(|| process_gone(pid));
        }
        assert!(f.result().body.contains("task 2's check passed"));
        assert_eq!(f.status(1), "claimed");
        assert_eq!(f.status(2), "review");
    }

    #[test]
    fn acceptance_commands_share_the_projects_deadline() {
        let f = Fixture::new();
        let head = f.commit();
        std::fs::write(f.paths.data.join("check-timeout"), "1").unwrap();
        f.prepare(1, "ann");
        f.hub.write(|s| s.add_accept(1, "$ echo accept-started; sleep 0.7")).unwrap();
        f.queue(1, "ann", &head, "sleep 0.7");
        let post = f.result();
        assert!(post.body.contains("timed out") && post.body.lines().any(|l| l == "accept-started"), "{}", post.body);
    }

    #[test]
    fn a_timeout_leaves_no_child_from_a_successful_earlier_command() {
        let f = Fixture::new();
        let head = f.commit();
        std::fs::write(f.paths.data.join("check-timeout"), "1").unwrap();
        f.prepare(1, "ann");
        f.hub.write(|s| s.add_accept(1, "$ cat pid; sleep 60")).unwrap();
        f.queue(1, "ann", &head, "sleep 60 & echo child=$! > pid");
        let post = f.result();
        assert!(post.body.contains("timed out"), "{}", post.body);
        let pid = post.body.lines().find_map(|l| l.strip_prefix("child=")).unwrap();
        wait_until(|| process_gone(pid));
    }

    #[test]
    fn a_carried_checks_git_reads_do_not_block_a_different_done() {
        const SHIM_DIR: &str = "COLLAB_TEST_CARRIED_READY_SHIM";
        let Some(shim_dir) = std::env::var_os(SHIM_DIR) else {
            // Change PATH only for the fresh test process. The parallel
            // suite must never see this project's fake Git.
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let shim = tmp.path().join("git");
            std::fs::write(
                &shim,
                "#!/bin/sh\nif [ \"$3:$6\" = 'rev-parse:collab/ann' ]; then echo $$ > \"$COLLAB_TEST_CARRIED_READY_SHIM/reading\"; exec sleep 60; fi\nexec \"$COLLAB_TEST_REAL_GIT\" \"$@\"\n",
            )
            .unwrap();
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700)).unwrap();
            let path = std::env::var_os("PATH").unwrap();
            let git = std::env::split_paths(&path).map(|d| d.join("git")).find(|p| p.is_file()).unwrap();
            let path = std::env::join_paths(std::iter::once(tmp.path().to_owned()).chain(std::env::split_paths(&path))).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "runtime::server::tests::check_queue::a_carried_checks_git_reads_do_not_block_a_different_done", "--nocapture"])
                .env("PATH", path)
                .env(SHIM_DIR, tmp.path())
                .env("COLLAB_TEST_REAL_GIT", git)
                .status()
                .unwrap();
            assert!(status.success());
            return;
        };
        let marker = std::path::PathBuf::from(shim_dir).join("reading");
        let f = Fixture::new();
        let head = f.commit();
        f.prepare(50, "ann");
        assert!(f.hub.write(|s| s.review(50, true, "approved")).unwrap());
        f.hub.set_done_at(50, &head).unwrap();
        run_check(
            f.hub.clone(),
            f.paths.root.clone().into(),
            f.paths.data.clone().into(),
            50,
            head.clone(),
            Checks::Commands { project: Some("true".into()), accept: String::new() },
            "ann".into(),
            None,
            true,
        );
        wait_until(|| std::fs::read_to_string(&marker).is_ok_and(|pid| !pid.trim().is_empty()));
        let pid = std::fs::read_to_string(marker).unwrap();

        assert!(git(&f.paths.root, &["branch", "collab/bob", &head]).is_some());
        std::fs::write(f.paths.data.join("check"), "true").unwrap();
        let mut bob = Local::join(f.hub.clone(), &f.paths, "bob").unwrap();
        let go = AtomicBool::new(false);
        let task = RawValue::from_string(r#"{"title":"independent check","claim":true}"#.into()).unwrap();
        let (out, err) = bob.call("task", Some(&task), "b1", &go);
        assert!(!err, "{out}");
        let done = RawValue::from_string(r#"{"id":1,"note":"independent delivery"}"#.into()).unwrap();
        let (out, err) = bob.call("done", Some(&done), "b2", &go);
        assert!(!err, "{out}");
        let post = f.result();
        assert!(post.body.contains("task 1's check passed"), "{}", post.body);
        assert!(!process_gone(pid.trim()));

        f.hub.stop_checks(&["ann".into()]);
        let stopped = f.result();
        assert!(stopped.body.contains("task 50") && stopped.body.contains("stopped"), "{}", stopped.body);
        wait_until(|| process_gone(pid.trim()));
        assert_eq!(f.status(50), "claimed");
        assert!(f.hub.ready_at("ann").is_none());
    }

    #[test]
    fn a_carried_pass_waits_for_another_check_of_the_same_commit() {
        let f = Fixture::new();
        let root = &f.paths.root;
        let base = git(root, &["rev-parse", "HEAD"]).unwrap();
        let head = f.commit();
        assert!(git(root, &["branch", "collab/ann", &head]).is_some());
        assert!(git(root, &["reset", "--hard", &base]).is_some());
        std::fs::write(f.paths.data.join("check-timeout"), "8").unwrap();
        let target = f.paths.data.join("check-target");
        std::fs::create_dir_all(&target).unwrap();
        for id in 1..=2 {
            f.prepare(id, "ann");
            assert!(f.hub.write(|s| s.review(id, true, "approved")).unwrap());
            f.hub.set_done_at(id, &head).unwrap();
        }
        f.hub.write(|s| s.add_accept(2, "$ touch started; until test -f \"$CARGO_TARGET_DIR/second\"; do sleep 0.02; done")).unwrap();
        let carry = |id, cmd| {
            let checks = Checks::Commands { project: cmd, accept: f.hub.write(|s| s.accept(id)).unwrap() };
            run_check(f.hub.clone(), root.clone().into(), f.paths.data.clone().into(), id, head.clone(), checks, "ann".into(), None, true);
        };
        carry(1, Some("touch started; until test -f \"$CARGO_TARGET_DIR/first\"; do sleep 0.02; done".into()));
        f.started(1, &head);
        carry(2, None);
        std::fs::write(target.join("first"), "").unwrap();
        f.started(2, &head);
        let first = f.result();
        let mut out = String::new();
        let manual = Conn::ready_for(&f.hub, root, "ann", &mut out, &mut String::new()).unwrap();
        let early = f.hub.ready_at("ann");
        std::fs::write(target.join("second"), "").unwrap();

        assert!(first.body.contains("task 1's check passed") && first.body.contains("can call ready"), "{}", first.body);
        assert!(early.is_none());
        assert!(!manual && out.contains("task 2's check still runs"), "{out}");
        let second = f.result();
        assert!(second.body.contains("task 2's check passed") && second.body.contains("merges @ann's branch now"), "{}", second.body);
        assert_eq!(f.hub.ready_at("ann").as_deref(), Some(head.as_str()));
    }

    #[test]
    fn an_external_signal_gets_one_retry_but_an_exit_code_does_not() {
        let f = Fixture::new();
        let head = f.commit();
        for id in 1..=3 {
            f.prepare(id, "ann");
        }
        f.queue(
            1,
            "ann",
            &head,
            "mkdir -p \"$CARGO_TARGET_DIR\"; mark=\"$CARGO_TARGET_DIR/retry\"; if ! test -f \"$mark\"; then touch \"$mark\"; kill -9 $$; fi",
        );
        let retry = f.result();
        assert!(retry.body.contains("Retrying once") && retry.body.contains("signal 9 from outside collab after"), "{}", retry.body);
        assert!(f.result().body.contains("task 1's check passed"));

        f.queue(2, "ann", &head, "kill -TERM $$");
        assert!(f.result().body.contains("Retrying once"));
        let back = f.result();
        assert!(back.body.contains("sent back task 2") && back.body.contains("signal 15 from outside collab after"), "{}", back.body);
        assert_eq!(f.status(2), "claimed");

        f.queue(3, "ann", &head, "exit 137");
        let back = f.result();
        assert!(back.body.contains("sent back task 3") && back.body.contains("exit status: 137"), "{}", back.body);
    }

    #[test]
    fn a_new_done_stops_the_old_check_and_publishes_only_the_new_result() {
        let f = Fixture::new();
        let root = &f.paths.root;
        let old = f.commit();
        assert!(git(root, &["branch", "collab/ann", &old]).is_some());
        let mut ann = Local::join(f.hub.clone(), &f.paths, "ann").unwrap();
        let go = AtomicBool::new(false);
        let task = RawValue::from_string(r#"{"title":"check test","claim":true}"#.into()).unwrap();
        let (out, err) = ann.call("task", Some(&task), "c1", &go);
        assert!(!err, "{out}");
        let done = RawValue::from_string(r#"{"id":1,"note":"ready"}"#.into()).unwrap();
        let check = f.paths.data.join("check");
        std::fs::write(&check, "touch started; sleep 60; exit 1").unwrap();
        let (out, err) = ann.call("done", Some(&done), "c2", &go);
        assert!(!err, "{out}");
        f.started(1, &old);
        let new = f.commit();
        assert!(git(root, &["branch", "-f", "collab/ann", &new]).is_some());
        std::fs::write(&check, "echo new-check").unwrap();
        let (out, err) = ann.call("done", Some(&done), "c3", &go);
        assert!(!err, "{out}");
        let post = f.result();
        assert!(post.body.contains("task 1's check passed"), "{}", post.body);
        assert_eq!(post.about.sha.as_deref(), Some(new.as_str()));
        assert_eq!(f.status(1), "review");
    }

    #[test]
    fn stop_cancels_checks_before_and_during_execution() {
        let f = Fixture::new();
        let head = f.commit();
        f.prepare(1, "ann");
        f.prepare(2, "bob");
        f.queue(1, "ann", &head, "touch started; sleep 60");
        f.started(1, &head);
        f.queue(2, "bob", &head, "echo must-not-run; exit 1");
        f.hub.stop_checks(&["bob".into()]);
        let queued = f.result();
        assert!(queued.body.contains("task 2") && queued.body.contains("stopped") && !queued.body.contains("must-not-run"), "{}", queued.body);
        assert!(f.hub.checking(1));
        f.hub.stop_checks(&["all".into()]);
        let running = f.result();
        assert!(running.body.contains("task 1") && running.body.contains("stopped"), "{}", running.body);
        assert_eq!(f.status(1), "claimed");
        assert_eq!(f.status(2), "claimed");
    }

    #[test]
    fn stop_interrupts_git_before_the_check_command_starts() {
        use std::os::unix::fs::PermissionsExt;

        let f = Fixture::new();
        let head = f.commit();
        let hook = f.paths.root.join(".git/hooks/post-checkout");
        assert!(git(&f.paths.root, &["config", "core.hooksPath", hook.parent().unwrap().to_str().unwrap()]).is_some());
        std::fs::write(&hook, "#!/bin/sh\ntouch started\nsleep 60\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
        f.prepare(1, "ann");
        f.queue(1, "ann", &head, "echo must-not-run; exit 1");
        f.started(1, &head);
        f.hub.stop_checks(&["ann".into()]);
        let post = f.result();
        assert!(post.body.contains("stopped") && !post.body.contains("must-not-run"), "{}", post.body);
        assert_eq!(f.status(1), "claimed");
    }

    #[test]
    fn shutdown_leaves_an_interrupted_check_for_resume() {
        let f = Fixture::new();
        let head = f.commit();
        f.prepare(1, "ann");
        f.queue(1, "ann", &head, "touch started; sleep 60");
        f.started(1, &head);
        f.hub.stop_work();
        f.hub.drain_work();
        assert_eq!(f.status(1), "review");
        std::fs::write(f.paths.data.join("check"), "echo resumed").unwrap();
        let hub = Arc::new(Hub::new(Session::new(Database::open(&f.paths.dsn).unwrap()).unwrap()).unwrap());
        let (tx, posts) = mpsc::channel();
        hub.set_listener(tx);
        resume_checks(&hub, &f.paths.root.clone().into(), &f.paths.data.clone().into());
        let post = posts.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(post.body.contains("task 1's check passed"), "{}", post.body);
    }

    #[test]
    fn a_restarted_check_does_not_pass_with_unreadable_criteria() {
        let f = Fixture::new();
        let head = f.commit();
        f.prepare(1, "ann");
        f.hub.write(|s| s.add_accept(1, "$ false")).unwrap();
        f.hub.set_done_at(1, &head).unwrap();
        // The project check alone would pass, but its result cannot replace
        // the unreadable task command.
        std::fs::write(f.paths.data.join("check"), "true").unwrap();
        let db = Database::open(&f.paths.dsn).unwrap();
        db.execute("ALTER TABLE tasks DROP COLUMN accept", ()).unwrap();
        let hub = Arc::new(Hub::new(Session::new(db).unwrap()).unwrap());
        let (tx, posts) = mpsc::channel();
        hub.set_listener(tx);
        resume_checks(&hub, &f.paths.root.clone().into(), &f.paths.data.clone().into());
        let post = posts.recv_timeout(Duration::from_secs(8)).unwrap();
        assert_eq!(post.about.step.as_deref(), Some("review.back"), "{}", post.body);
        assert!(post.body.contains("Could not read acceptance criteria"), "{}", post.body);
        assert_eq!(hub.write(|s| s.task(1)).unwrap().unwrap().0, "claimed");
        assert!(!hub.write(|s| s.passed(1, &head[..7])).unwrap());
    }

    #[test]
    fn a_review_cannot_approve_or_rebase_when_its_criteria_cannot_be_read() {
        let f = Fixture::new();
        let root = &f.paths.root;
        assert!(git(root, &["config", "user.name", "Test"]).is_some());
        assert!(git(root, &["config", "user.email", "test@example.com"]).is_some());
        assert!(git(root, &["switch", "-qc", "collab/ann"]).is_some());
        std::fs::write(root.join("parser"), "content\n").unwrap();
        assert!(git(root, &["add", "parser"]).is_some());
        let head = f.commit();
        assert!(git(root, &["switch", "-q", "main"]).is_some());
        let main = f.commit();
        f.prepare(1, "ann");
        f.hub.write(|s| s.add_accept(1, "$ false")).unwrap();
        f.hub.set_done_at(1, &head).unwrap();
        // Without the criteria, the review cannot record its decision or
        // approve a commit that would otherwise be rebased and merged.
        let db = Database::open(&f.paths.dsn).unwrap();
        db.execute("ALTER TABLE tasks DROP COLUMN accept", ()).unwrap();
        let err = review(&f.hub, root, &f.paths.data, "person", 1, true, "approved", &[], &[], &[], &mut String::new()).unwrap_err();
        assert!(err.to_string().contains("Could not read acceptance criteria for task 1"), "{err}");
        assert!(f.posts.try_iter().all(|p| p.about.step.as_deref() != Some("review.approve")));
        assert_eq!(f.status(1), "review");
        assert!(f.hub.approved_at("ann").is_none());
        assert_eq!(git(root, &["rev-parse", "collab/ann"]).unwrap(), head);
        assert_eq!(git(root, &["rev-parse", "HEAD"]).unwrap(), main);
    }
}

#[cfg(windows)]
#[test]
fn a_timed_out_check_kills_its_windows_job() {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Command;
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};

    const PID_FILE: &str = "COLLAB_TEST_CHECK_CHILD_PID_FILE";
    if let Some(pid_file) = std::env::var_os(PID_FILE) {
        let mut child = Command::new("ping.exe").args(["-n", "300", "127.0.0.1"]).spawn().unwrap();
        let pending = Path::new(&pid_file).with_extension("pending");
        std::fs::write(&pending, child.id().to_string()).unwrap();
        std::fs::rename(pending, pid_file).unwrap();
        let _ = child.wait();
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", "runtime::server::tests::a_timed_out_check_kills_its_windows_job"]).env(PID_FILE, &pid_file);
    let limit = Duration::from_secs(5);
    let mut observed = None;
    let (end, text) = run_limited_with_clock(&mut cmd, limit, &|| false, |start| {
        if let Some(pid) = std::fs::read_to_string(&pid_file).ok().and_then(|text| text.parse::<u32>().ok()) {
            // SAFETY: Own the live process handle returned by OpenProcess.
            let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
            if !raw.is_null() {
                let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
                if unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } == WAIT_TIMEOUT {
                    observed = Some((pid, handle));
                    return limit;
                }
            }
        }
        // Test the timeout only once a descendant is known alive. This
        // watchdog is only a bound on a broken fixture, not the check limit.
        if start.elapsed() >= Duration::from_secs(30) { limit } else { Duration::ZERO }
    })
    .unwrap();
    let (pid, handle) = observed.unwrap_or_else(|| panic!("the job's child never became ready: {end:?}: {text}"));
    let ended = unsafe { WaitForSingleObject(handle.as_raw_handle(), 5000) } == WAIT_OBJECT_0;
    if !ended {
        unsafe { TerminateProcess(handle.as_raw_handle(), 1) };
    }
    assert!(matches!(end, End::Late), "{end:?}: {text}");
    assert!(ended, "the job's child {pid} is alive");
}
