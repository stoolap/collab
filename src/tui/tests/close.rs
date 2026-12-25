use super::*;

#[cfg(unix)]
fn process_state(pid: &str) -> Option<String> {
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
    let state = String::from_utf8(out.stdout).unwrap();
    let state = state.trim();
    if state.is_empty() && out.stderr.is_empty() && matches!(out.status.code(), Some(0 | 1)) {
        return None;
    }
    assert!(out.status.success() && !state.is_empty(), "ps for {pid}: {}: {}", out.status, String::from_utf8_lossy(&out.stderr));
    Some(state.into())
}

#[test]
fn close_releases_the_disk_lock_before_the_process_exits() {
    const PROBE: &str = "COLLAB_TEST_SHUTDOWN_DSN";
    if let Ok(dsn) = std::env::var(PROBE) {
        let db = open_freed(&dsn);
        assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM shutdown_probe", ()).unwrap(), 1);
        db.close().unwrap();
        return;
    }

    let mut app = app();
    let (hub, server) = server::start(&app.paths).unwrap();
    let db = stoolap::Database::open(&app.paths.dsn).unwrap();
    app.hub = hub.clone();
    let write = hub.admit().unwrap();
    db.execute("CREATE TABLE shutdown_probe (id INTEGER PRIMARY KEY)", ()).unwrap();
    let mut tx = db.begin().unwrap();
    tx.execute("INSERT INTO shutdown_probe VALUES (1)", ()).unwrap();
    let closing = app.begin_close(server).unwrap();
    assert!(matches!(closing.result.recv_timeout(Duration::from_millis(100)), Err(mpsc::RecvTimeoutError::Timeout)));
    tx.commit().unwrap();
    drop(write);
    closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    assert!(!closing.abort(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)), "a finished checkpoint cannot be abandoned");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "app::tests::close::close_releases_the_disk_lock_before_the_process_exits"])
        .env(PROBE, &app.paths.dsn)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_failed_start_closes_the_database_while_the_hub_lives() {
    const PROBE: &str = "COLLAB_TEST_FAILED_START_DSN";
    if let Ok(dsn) = std::env::var(PROBE) {
        let db = open_freed(&dsn);
        assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM messages WHERE body = 'before the failure'", ()).unwrap(), 1);
        db.close().unwrap();
        return;
    }
    let app = app();
    let (hub, server) = server::start(&app.paths).unwrap();
    let starting = Starting(Some(server));
    hub.post("alice", "finding", "before the failure").unwrap();
    // a step of the start fails: the guard drops; the hub lives on in
    // this process, as in the threads that hold it
    drop(starting);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "app::tests::close::a_failed_start_closes_the_database_while_the_hub_lives"])
        .env(PROBE, &app.paths.dsn)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(hub.is_stopping());
}

/// The asks rows and answers still queued at close reach the database
/// before it closes: answered cards and an open one. So many wait that a
/// close which did not wait for the writer would close the database first.
#[test]
fn close_keeps_the_asks_still_queued() {
    const PROBE: &str = "COLLAB_TEST_ASKS_CLOSE_DSN";
    const KEPT: &str = "SELECT COUNT(*), COUNT(outcome), SUM(CASE WHEN outcome = 'allowed' THEN 1 ELSE 0 END) FROM asks";
    if let Ok(dsn) = std::env::var(PROBE) {
        let db = open_freed(&dsn);
        assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM asks", ()).unwrap(), 101);
        assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM asks WHERE outcome = 'allowed'", ()).unwrap(), 100);
        assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM asks WHERE outcome IS NULL AND tool = 'Write'", ()).unwrap(), 1);
        db.close().unwrap();
        return;
    }
    let mut app = app();
    let (hub, mut server) = server::start(&app.paths).unwrap();
    app.hub = hub.clone();
    // the writer waits for the group's lock while the cards come and the
    // close begins; the lock is let go a while later
    let (held_tx, held) = mpsc::channel();
    let holder = thread::spawn({
        let hub = hub.clone();
        move || {
            hub.read(|_| {
                held_tx.send(()).unwrap();
                thread::sleep(Duration::from_millis(300));
            })
        }
    });
    held.recv().unwrap();
    let ask = |id: &str, tool: &str| AgentEvent::Ask {
        request_id: id.into(),
        tool: tool.into(),
        input: serde_json::json!({"command": "ls"}),
        suggestions: Value::Null,
        why: String::new(),
    };
    for n in 0..100 {
        app.agent_event(0, ask(&format!("a{n}"), "Bash"));
        app.answer(true, false);
    }
    app.agent_event(0, ask("open", "Write"));
    // just before the database closes: every row is in
    let (seen_tx, seen) = mpsc::channel();
    server.at_database = Some(Box::new(move || {
        let mut out = String::new();
        let rows = hub.try_read(|s| s.query(KEPT, 10_000, &mut out).map(|_| out));
        seen_tx.send(rows).unwrap();
    }));
    let closing = app.begin_close(server).unwrap();
    closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    holder.join().unwrap();
    let seen = seen.recv().unwrap().map(Result::unwrap).unwrap_or_default();
    assert!(seen.ends_with("\n101 | 100 | 100"), "{seen}");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "app::tests::close::close_keeps_the_asks_still_queued"])
        .env(PROBE, &app.paths.dsn)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn cancelling_a_stalled_close_does_not_checkpoint() {
    let mut app = app();
    let (hub, server) = server::start(&app.paths).unwrap();
    app.hub = hub.clone();
    let work = hub.admit().unwrap();
    app.restart = true;
    let closing = app.begin_close(server).unwrap();
    assert!(!closing.abort(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE)));
    assert!(closing.abort(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    drop(work);
    let err = closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Interrupted);
    assert!(!app.paths.data.join(RESTARTED_FILE).exists());
}

#[test]
fn a_slow_database_close_holds_the_last_dot_and_allows_force_exit() {
    use super::close_screen::{Dissolve, Outcome, Step};

    let mut app = app();
    let (hub, mut server) = server::start(&app.paths).unwrap();
    app.hub = hub;
    let (entered, at_database) = mpsc::channel();
    let (release, held) = mpsc::channel();
    server.at_database = Some(Box::new(move || {
        stoolap::test_failpoints::after_close_began(move || {
            entered.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(5)).unwrap();
        });
    }));
    let closing = app.begin_close(server).unwrap();
    at_database.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut progress = closing.progress();
    closing.update(&mut progress);
    assert_eq!(progress.steps.iter().map(|&(s, _)| s).collect::<Vec<_>>(), [Step::Claude, Step::Mcp, Step::Database]);
    assert!(matches!(progress.steps[1], (Step::Mcp, Some(Outcome::Mcp { shell_signals: 0, stopped: true }))));
    assert_eq!(progress.steps[2], (Step::Database, None));
    for i in 1..=2 {
        assert_eq!(progress.frame(Dissolve::TOTAL * i / 3, false).visible, i as usize);
    }
    let elapsed = Dissolve::TOTAL + Duration::from_secs(1);
    let frame = progress.frame(elapsed, false);
    assert_eq!((frame.lit.count_ones(), frame.visible), (1, 2));
    assert!(closing.poll().is_none());
    assert!(closing.abort(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
    release.send(()).unwrap();
    closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    closing.update(&mut progress);
    assert!(matches!(progress.steps[2], (Step::Database, Some(Outcome::Database(_)))));
    assert_eq!(progress.frame(elapsed, true).lit, 0);
}

#[test]
fn shutdown_counts_antigravity_separately_and_omits_absent_platforms() {
    use super::close_screen::{Outcome, Step};

    struct SlowStop(Arc<AtomicBool>, Option<mpsc::Receiver<()>>);
    impl harness::Harness for SlowStop {
        fn send(&mut self, _: &str, _: &harness::Turn) -> io::Result<()> {
            Ok(())
        }
        fn compact(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn interrupt(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn set_model(&mut self, _: Option<&str>) -> io::Result<()> {
            Ok(())
        }
        fn set_effort(&mut self, _: Option<&str>) -> io::Result<()> {
            Ok(())
        }
        fn set_mode(&mut self, _: &str) -> io::Result<()> {
            Ok(())
        }
        fn answer(&mut self, _: &str, _: harness::Answer) -> io::Result<()> {
            Ok(())
        }
        fn kill(&mut self) {
            self.0.store(true, Ordering::Release);
        }
        fn wait(&mut self) -> bool {
            if let Some(rx) = self.1.take() {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
            true
        }
    }

    let mut app = App::offline(&["alice", "cobalt"]);
    app.agents[1].harness = harness::Kind::Antigravity;
    let killed = Arc::new(AtomicBool::new(false));
    let (release, rx) = mpsc::channel();
    app.agents[1].run_on(Box::new(SlowStop(killed.clone(), Some(rx))));
    let (hub, server) = server::start(&app.paths).unwrap();
    app.hub = hub;
    let closing = app.begin_close(server).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while !killed.load(Ordering::Acquire) {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    let mut progress = closing.progress();
    assert_eq!(progress.steps.iter().map(|&(s, _)| s).collect::<Vec<_>>(), [Step::Claude, Step::Antigravity, Step::Mcp, Step::Database]);
    let until = Instant::now() + Duration::from_secs(5);
    while closing.line() != "Closing Antigravity members. Ctrl+C to exit without waiting." {
        assert!(Instant::now() < until, "unexpected line: {}", closing.line());
        thread::sleep(Duration::from_millis(5));
    }
    release.send(()).unwrap();
    closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    closing.update(&mut progress);
    assert_eq!(progress.steps[0], (Step::Claude, Some(Outcome::Members { stopped: 0, all_stopped: true })));
    assert_eq!(progress.steps[1], (Step::Antigravity, Some(Outcome::Members { stopped: 1, all_stopped: true })));
}

#[cfg(windows)]
#[test]
fn close_does_not_count_a_shell_whose_job_was_already_removed() {
    use crate::platform::proc::{ended, kill_group, spawn_group};
    use close_screen::{Outcome, Step};

    let mut app = app();
    let (hub, server) = server::start(&app.paths).unwrap();
    app.hub = hub;
    let mut shell = spawn_group(std::process::Command::new("cmd.exe").args(["/C", "exit 0"])).unwrap();
    let pid = shell.id();
    assert!(shell.wait().unwrap().success());
    ended(pid);
    // A normal stop can repeat safely. The UI can still hold the old PID.
    kill_group(pid).unwrap();
    app.shells.push(pid);
    let closing = app.begin_close(server).unwrap();
    closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    let mut progress = closing.progress();
    closing.update(&mut progress);
    assert_eq!(progress.steps[1], (Step::Mcp, Some(Outcome::Mcp { shell_signals: 0, stopped: true })));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn force_exit_kills_children_and_recovers_commits() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};

    const TEST: &str = "app::tests::close::force_exit_kills_children_and_recovers_commits";
    const ROOT: &str = "COLLAB_TEST_FORCE_ROOT";
    const STAGE: &str = "COLLAB_TEST_FORCE_STAGE";

    if let Some(root) = std::env::var_os(ROOT) {
        let root = std::path::PathBuf::from(root);
        let mut app = app();
        app.paths = Paths::new(root.clone(), root.join("sock"));
        app.paths.dsn.push_str("?sync=full");
        let (hub, mut server) = server::start(&app.paths).unwrap();
        app.hub = hub.clone();
        hub.post("alice", "finding", "committed before forced exit").unwrap();

        let child_with_grandchild = |name| {
            let file = root.join(name);
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "sleep 60 & printf '%s %s\n' \"$$\" \"$!\" > \"$1\"; wait", "sh"]).arg(&file).stdin(Stdio::piped()).stdout(Stdio::null());
            (file, cmd)
        };
        let (group_pids, mut group) = child_with_grandchild("group");
        let mut group = crate::platform::proc::spawn_group(&mut group).unwrap();
        thread::spawn(move || {
            let _ = group.wait();
            crate::platform::proc::ended(group.id());
        });
        let (claude_pids, mut claude) = child_with_grandchild("claude");
        let mut claude = claude.spawn().unwrap();
        let stdin = claude.stdin.take().unwrap();
        app.agents[0].run_on(Box::new(harness::claude::Claude::new(claude, stdin, "alice").unwrap()));
        let start = Instant::now();
        while ![&group_pids, &claude_pids].into_iter().all(|file| std::fs::read_to_string(file).is_ok_and(|s| s.split_whitespace().count() == 2)) {
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
        }

        let stage = std::env::var(STAGE).unwrap();
        let work = matches!(stage.as_str(), "drain" | "spawn").then(|| hub.admit().unwrap());
        let (inside, reached) = mpsc::channel();
        server.at_database = Some(Box::new(move || {
            stoolap::test_failpoints::after_close_began(move || {
                inside.send(()).unwrap();
                loop {
                    thread::park();
                }
            });
        }));
        let closing = app.begin_close(server).unwrap();
        if stage == "database" {
            reached.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(closing.line().starts_with("Closing the database"));
        } else if stage == "signal" {
            let start = Instant::now();
            while !root.join("helper").exists() {
                assert!(start.elapsed() < Duration::from_secs(5), "the slow ps did not start");
                thread::sleep(Duration::from_millis(5));
            }
            assert!(closing.line().starts_with("Closing Claude Code"));
        } else if stage == "spawn" {
            use std::io::Read as _;
            use std::os::fd::AsRawFd as _;
            use std::os::unix::net::UnixStream;
            use std::os::unix::process::CommandExt as _;

            let (mut from_child, to_parent) = UnixStream::pair().unwrap();
            from_child.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            thread::spawn(move || {
                let mut cmd = Command::new("/bin/sleep");
                cmd.arg("60");
                let fd = to_parent.as_raw_fd();
                // SAFETY: the forked child only writes its PID and waits for a signal.
                unsafe {
                    cmd.pre_exec(move || {
                        let pid = libc::getpid().to_ne_bytes();
                        libc::write(fd, pid.as_ptr().cast(), pid.len());
                        loop {
                            libc::pause();
                        }
                    });
                }
                if let Ok(mut child) = crate::platform::proc::spawn_group(&mut cmd) {
                    let _ = child.wait();
                    crate::platform::proc::ended(child.id());
                }
            });
            let mut pid = [0; 4];
            from_child.read_exact(&mut pid).unwrap();
            std::fs::write(root.join("spawn"), i32::from_ne_bytes(pid).to_string()).unwrap();
            assert!(work.is_some());
        } else {
            assert!(work.is_some());
            assert!(matches!(closing.result.recv_timeout(Duration::from_millis(100)), Err(mpsc::RecvTimeoutError::Timeout)));
        }
        assert!(closing.abort(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        exit_without_waiting();
    }

    for stage in ["signal", "spawn", "drain", "database"] {
        let dir = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        // The child exits without running the offline App's destructors.
        child.args(["--exact", TEST]).env(ROOT, dir.path()).env(STAGE, stage).env("TMPDIR", dir.path());
        if stage == "signal" {
            let ps = dir.path().join("ps");
            std::fs::write(&ps, format!("#!/bin/sh\nprintf '%s\\n' \"$$\" > \"${{{ROOT}}}/helper\"\nexec /bin/sleep 60\n")).unwrap();
            std::fs::set_permissions(ps, std::fs::Permissions::from_mode(0o700)).unwrap();
            let path = std::env::join_paths([dir.path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
            child.env("PATH", path);
        }
        let mut child = child.spawn().unwrap();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() >= Duration::from_secs(10) {
                let _ = child.kill();
                let _ = child.wait();
                if let Ok(pid) = std::fs::read_to_string(dir.path().join("spawn")) {
                    let _ = Command::new("kill").args(["-KILL", &pid]).status();
                }
                panic!("forced exit waited for {stage}");
            }
            thread::sleep(Duration::from_millis(10));
        };
        let extra = match stage {
            "signal" => Some("helper"),
            "spawn" => Some("spawn"),
            _ => None,
        };
        for file in ["group", "claude"].into_iter().chain(extra) {
            let pids = std::fs::read_to_string(dir.path().join(file)).unwrap();
            for pid in pids.split_whitespace() {
                let gone = (0..50).any(|_| {
                    if process_state(pid).is_none_or(|state| state.starts_with('Z')) {
                        return true;
                    }
                    thread::sleep(Duration::from_millis(20));
                    false
                });
                if !gone {
                    let _ = Command::new("kill").args(["-KILL", pid]).status();
                }
                assert!(gone, "{file} PID {pid} outlived exit during {stage}");
            }
        }
        assert!(status.success(), "forced exit during {stage}: {status}");
        let dsn = format!("file://{}/.collab/db?sync=full", dir.path().display());
        let db = stoolap::Database::open(&dsn).unwrap();
        assert_eq!(db.query_one::<i64, _>("SELECT COUNT(*) FROM messages WHERE body = 'committed before forced exit'", ()).unwrap(), 1);
        db.close().unwrap();
    }
}

#[test]
fn stop_interrupts_only_the_named_side_questions_until_stop_all() {
    let mut app = app();
    let mut stop = Vec::new();
    for name in ["alice", "bob", "alice"] {
        let flag = Arc::new(AtomicBool::new(false));
        app.commands.side_runs.push(SideWork { name: name.into(), stop: flag.clone(), thread: thread::spawn(|| ()) });
        stop.push(flag);
    }
    app.interrupt(&["alice".into()]);
    assert_eq!(stop.iter().map(|s| s.load(Ordering::Acquire)).collect::<Vec<_>>(), [true, false, true]);
    app.interrupt(&["all".into()]);
    assert!(stop.iter().all(|s| s.load(Ordering::Acquire)));
    assert!(!app.hub.is_stopping());
}

#[test]
fn terminal_takes_stop_at_once_before_and_amid_quiet_progress_ticks() {
    use crate::runtime::member::{AgentEvent, RequestState};

    struct FirstFrame(Option<mpsc::Sender<()>>);

    impl io::Write for FirstFrame {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            if let Some(ready) = self.0.take() {
                let _ = ready.send(());
            }
            Ok(())
        }
    }

    for amid in [false, true] {
        let mut app = app();
        app.agents[0].status = Status::Working;
        app.agents[0].since = Some(Instant::now());
        app.agents[0].request_state = Some((Instant::now(), RequestState::Progress));
        let stopped = Arc::new(AtomicBool::new(false));
        app.app.commands.side_runs.push(SideWork { name: app.app.agents[0].name.clone(), stop: stopped.clone(), thread: thread::spawn(|| ()) });
        let (tx, rx) = mpsc::channel();
        let (ready, first_frame) = mpsc::channel();
        let sender = thread::spawn(move || {
            // Measure input after startup and the initial draw, not Git or the first frame.
            first_frame.recv_timeout(Duration::from_secs(5)).unwrap();
            // ticks 5ms apart: each lands inside the 100ms tick, so none draws
            let ticks = |n| {
                for _ in 0..n {
                    tx.send(Ev::Agent(0, AgentEvent::RequestState(RequestState::Progress))).unwrap();
                    thread::sleep(Duration::from_millis(5));
                }
            };
            ticks(if amid { 25 } else { 0 });
            let mut taken = [(); 21].map(|()| {
                // The loop goes back to its wait first: it takes what comes sooner with the /stop before.
                thread::sleep(Duration::from_millis(10));
                ticks(if amid { 2 } else { 0 });
                let sent = Instant::now();
                tx.send(Ev::Paste("/stop @all".into())).unwrap();
                tx.send(Ev::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))).unwrap();
                while !stopped.swap(false, Ordering::AcqRel) {
                    assert!(sent.elapsed() < Duration::from_secs(5), "amid {amid}: /stop reached the member's work");
                    thread::yield_now();
                }
                sent.elapsed()
            });
            ticks(25);
            taken.sort();
            taken
        });
        let viewport = ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 100, 40));
        let backend = ratatui::backend::CrosstermBackend::new(FirstFrame(Some(ready)));
        let mut term = ratatui::Terminal::with_options(backend, ratatui::TerminalOptions { viewport }).unwrap();
        app.run(&mut term, &rx).unwrap();
        let taken = sender.join().unwrap();
        // Taken as it came, not at the next 100ms tick. Each /stop follows the one before, so a loop
        // that waits is late for all of them. A pause of the machine makes only the one it falls on late.
        assert!(taken[taken.len() / 2] < Duration::from_millis(50), "amid {amid}: /stop took {taken:?}");
    }
}

#[test]
fn a_terminal_input_failure_wakes_the_screen() {
    let (tx, rx) = mpsc::channel();
    let _other_sender = tx.clone();
    read_keys_using(tx, || Err(io::Error::other("test input ended"))).unwrap();
    let event = rx.recv_timeout(Duration::from_secs(1)).expect("input failure did not reach the screen");
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    tx.send(event).unwrap();
    let viewport = ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 100, 40));
    let mut term = ratatui::Terminal::with_options(ratatui::backend::CrosstermBackend::new(Vec::new()), ratatui::TerminalOptions { viewport }).unwrap();
    let err = app.run(&mut term, &rx).unwrap_err();
    assert!(app.quit);
    assert!(err.to_string().contains("test input ended"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_side_question_running_at_close_ends_with_its_processes() {
    // its command waits for its sleep; or it ends first and the sleep keeps
    // its stdout open
    for wait in ["wait", ""] {
        let mut app = app();
        let (hub, server) = server::start(&app.paths).unwrap();
        app.hub = hub.clone();
        let pid = app.paths.data.join("btw.pid");
        let side = |file: &std::path::Path| {
            let mut cmd = std::process::Command::new("sh");
            cmd.arg("-c").arg(format!("sleep 30 & echo $$ $! > {0}.tmp; mv {0}.tmp {0}; {wait}", file.display()));
            harness::SideRun::Command(cmd, |_| None)
        };
        let (run, stop) = (side(&pid), hub.clone());
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_stop = cancelled.clone();
        let thread = thread::spawn(move || assert_eq!(run.run(stop.stop_flag(), &worker_stop).unwrap_err().kind(), io::ErrorKind::Interrupted));
        app.commands.side_runs.push(SideWork { name: "ann".into(), stop: cancelled, thread });
        let started = Instant::now();
        while !pid.exists() {
            assert!(started.elapsed() < Duration::from_secs(5), "the side question did not start");
            thread::sleep(Duration::from_millis(10));
        }
        let pids = std::fs::read_to_string(&pid).unwrap();
        let (parent, grandchild) = pids.trim().split_once(' ').unwrap();
        if wait.is_empty() {
            // the command has ended and is reaped before the close
            while process_state(parent).is_some() {
                assert!(started.elapsed() < Duration::from_secs(5), "the side question's command did not end");
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(process_state(grandchild).is_some_and(|state| !state.starts_with('Z')), "the sleep stopped before close ({wait:?})");
        let closing = app.begin_close(server).unwrap();
        closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        assert!(app.commands.side_runs.is_empty());
        assert!(process_state(parent).is_none(), "the command {parent} was not reaped ({wait:?})");
        // The orphan may still have a PID until its adoptive parent reaps it.
        let state = process_state(grandchild);
        assert!(state.as_ref().is_none_or(|state| state.starts_with('Z')), "the sleep {grandchild} outlived the close ({wait:?}): {state:?}");
        // one asked as collab closes does not start
        let late = app.paths.data.join("late.pid");
        assert_eq!(side(&late).run(hub.stop_flag(), &AtomicBool::new(false)).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(!late.exists());
    }
}

#[test]
fn offline_apps_keep_picks_in_separate_temporary_roots() {
    let first = app();
    let second = app();
    assert_ne!(first.paths.root, second.paths.root);
    let first_root = first.paths.root.clone();
    let second_root = second.paths.root.clone();

    first.paths.keep_picks(std::iter::once(("alice", Some("opus"), None))).unwrap();
    assert_eq!(second.paths.picks("alice"), (None, None));
    second.paths.keep_picks(std::iter::once(("alice", Some("sonnet"), None))).unwrap();
    assert_eq!(first.paths.picks("alice").0.as_deref(), Some("opus"));

    drop(first);
    assert!(!first_root.exists());
    assert_eq!(second.paths.picks("alice").0.as_deref(), Some("sonnet"));
    drop(second);
    assert!(!second_root.exists());
}

#[test]
fn ctrl_d_confirms_before_closing_and_escape_goes_back() {
    let mut app = app();
    app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(!app.quit);
    // not over a message being written
    app.input.set("half a thought".into());
    app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(!app.quit);
    app.input.set(String::new());
    app.agents[0].status = Status::Working;
    app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(!app.quit && !app.hub.is_stopping() && app.close_screen.confirming);
    app.key(KeyEvent { repeat: true, ..KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL) });
    assert!(!app.quit && app.close_screen.confirming);
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.quit && !app.close_screen.confirming);
    assert!(app.agents[0].status == Status::Working && !app.hub.is_stopping());
    app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(app.quit);
}

#[test]
fn the_close_question_leaves_no_cut_row_beside_its_frame() {
    let app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| {
        f.render_widget(ratatui::widgets::Paragraph::new(vec!["x".repeat(100).into(); 30]), f.area());
        app.draw_close_question(f);
    })
    .unwrap();
    let buffer = term.backend().buffer();
    let rows: Vec<String> = (0..30).map(|y| (0..100).map(|x| buffer[(x, y)].symbol()).collect()).collect();
    let (question, stream): (Vec<_>, Vec<_>) = rows.iter().partition(|row| !row.starts_with('x'));
    assert!(question.len() > 4 && question.iter().all(|row| !row.contains('x')), "{rows:#?}");
    assert!(stream.len() > 10 && stream.iter().all(|row| **row == "x".repeat(100)), "{rows:#?}");
}

#[test]
fn close_confirmation_leaves_queued_posts_and_composer_alone() {
    let mut app = app();
    app.agents[0].status = Status::Working;
    app.sent.push("an earlier message".into());
    let body = "@alice wait, not that";
    let id = app.hub.post("robin", "say", body).unwrap();
    app.posted(Posted { id, author: "robin".into(), kind: "say".into(), body: body.into(), mentions: vec!["alice".into()], about: Default::default() });
    assert!(app.cancellable(id));
    let key = |code, modifiers| Ev::Key(KeyEvent::new(code, modifiers));
    app.handle(key(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(app.close_screen.confirming);
    for modifiers in [KeyModifiers::ALT, KeyModifiers::NONE] {
        app.handle(key(KeyCode::Up, modifiers));
        assert!(app.input.is_empty());
        assert!(app.cancellable(id));
    }
    app.handle(key(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.close_screen.confirming && !app.quit);
    assert!(app.input.is_empty());
    assert!(app.cancellable(id));
}

/// collab's close (and a restart, which closes the same way) keeps a
/// native member's running job stopped, with what it reads after, and
/// ends the job's group: none of it is left, and a forced exit after the
/// close began finds it kept.
#[cfg(unix)]
#[test]
fn close_keeps_a_native_member_s_job_stopped_and_ends_its_group() {
    let mut app = app();
    app.agents[0].harness = harness::Kind::OpenAi;
    let (hub, server) = server::start(&app.paths).unwrap();
    app.hub = hub;
    let dsn = app.paths.dsn.clone();
    let store = || crate::store::Session::new(stoolap::Database::open(&dsn).unwrap()).unwrap();
    let work = tempfile::tempdir().unwrap();
    let (tx, _events) = mpsc::channel();
    let jobs = harness::native::jobs::Jobs::new(0, tx, store(), "s1", Some(work.path().to_path_buf()));
    let live = Arc::new(harness::native::run::Live::default());
    let _ = live.jobs.set(jobs.clone());
    let (cmds, _cmds) = mpsc::channel();
    let (answers, _answers) = mpsc::channel();
    let flag = || Arc::new(AtomicBool::new(false));
    let handle = harness::native::thread::Handle::new(cmds, answers, flag(), flag(), Arc::default(), live, thread::spawn(|| {}));
    app.agents[0].run_on(Box::new(handle));
    jobs.start("sleep 300 & echo $$ $! > pids; sleep 300", work.path(), Default::default(), Duration::from_secs(300), &AtomicBool::new(false)).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    let pids = loop {
        if let Some((a, b)) = std::fs::read_to_string(work.path().join("pids")).unwrap_or_default().trim().split_once(' ') {
            break [a.parse::<i32>().unwrap(), b.parse::<i32>().unwrap()];
        }
        assert!(Instant::now() < until, "the job never started");
        thread::sleep(Duration::from_millis(20));
    };
    let closing = app.begin_close(server).unwrap();
    closing.result.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    let untold = store().jobs_untold("s1").unwrap();
    assert_eq!(untold.len(), 1);
    assert!(untold[0].1.contains("collab closed or restarted while it ran"), "{untold:?}");
    for (target, what) in [(-pids[0], "group"), (pids[1], "background child")] {
        let until = Instant::now() + Duration::from_secs(3);
        // SAFETY: signal 0 only asks whether the target exists
        while unsafe { libc::kill(target, 0) } == 0 {
            assert!(Instant::now() < until, "the job's {what} lives on");
            thread::sleep(Duration::from_millis(20));
        }
    }
}
