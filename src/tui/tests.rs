use super::startup::StatusMsg;
use super::*;
use agents::TurnRetry::{Never, PlanLimit, ProviderText};
#[test]
fn members_effort_label_preserves_explicit_levels_and_names_the_default() {
    for claude in ["default · Claude Code's own", "default, Claude Code's own"] {
        assert_eq!(members_effort_label(harness::Kind::Claude, "default", claude), claude);
        assert_eq!(members_effort_label(harness::Kind::OpenAi, "default", claude), "default · OpenAI model default");
        for kind in [harness::Kind::Claude, harness::Kind::OpenAi] {
            assert_eq!(members_effort_label(kind, "high", claude), "high");
        }
    }
}

pub(super) fn app() -> App {
    App::offline(&["alice"])
}

fn measure_terminal_frame(app: &App) {
    use std::sync::atomic::Ordering::Relaxed;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let n: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        term.draw(|f| app.draw(f)).unwrap();
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

#[test]
#[ignore = "measure on a quiet core"]
fn brackets_frame_cost() {
    let mut app = app();
    app.entry("alice", Some(0), Kind::Text, "[".repeat(2_000), String::new());
    measure_terminal_frame(&app);
}

#[test]
#[ignore = "measure on a quiet core"]
fn ballots_frame_cost() {
    let mut app = app();
    app.submit("/poll Build? | debug | release");
    app.submit("/poll Tabs? | two | four");
    measure_terminal_frame(&app);
}

/// A probe process opens the database once its lock is free. Under `cargo
/// test`, another test's fork holds a copy of a released lock until it
/// execs. A lock that is never released still fails after 5 s.
fn open_freed(dsn: &str) -> stoolap::Database {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match stoolap::Database::open(dsn) {
            Err(stoolap::Error::DatabaseLocked) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            db => return db.unwrap(),
        }
    }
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
        .args(["--exact", "tui::tests::close_releases_the_disk_lock_before_the_process_exits"])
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
        .args(["--exact", "tui::tests::a_failed_start_closes_the_database_while_the_hub_lives"])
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
    let (hub, server) = server::start(&app.paths).unwrap();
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
    let closing = app
        .begin_close_with(server, move || {
            let mut out = String::new();
            let rows = hub.try_read(|s| s.query(KEPT, 10_000, &mut out).map(|_| out));
            seen_tx.send(rows).unwrap();
        })
        .unwrap();
    closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    holder.join().unwrap();
    let seen = seen.recv().unwrap().map(Result::unwrap).unwrap_or_default();
    assert!(seen.ends_with("\n101 | 100 | 100"), "{seen}");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tui::tests::close_keeps_the_asks_still_queued"])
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
    let (hub, server) = server::start(&app.paths).unwrap();
    app.hub = hub;
    let (entered, at_database) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let closing = app
        .begin_close_with(server, move || {
            stoolap::test_failpoints::after_close_began(move || {
                entered.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(5)).unwrap();
            });
        })
        .unwrap();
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

    let mut app = App::offline(&["alice", "carbon"]);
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

    const TEST: &str = "tui::tests::force_exit_kills_children_and_recovers_commits";
    const ROOT: &str = "COLLAB_TEST_FORCE_ROOT";
    const STAGE: &str = "COLLAB_TEST_FORCE_STAGE";

    if let Some(root) = std::env::var_os(ROOT) {
        let root = std::path::PathBuf::from(root);
        let mut app = app();
        app.paths = Paths::new(root.clone(), root.join("sock"));
        app.paths.dsn.push_str("?sync=full");
        let (hub, server) = server::start(&app.paths).unwrap();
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
        let closing = app
            .begin_close_with(server, move || {
                stoolap::test_failpoints::after_close_began(move || {
                    inside.send(()).unwrap();
                    loop {
                        thread::park();
                    }
                });
            })
            .unwrap();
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
        child.args(["--exact", TEST]).env(ROOT, dir.path()).env(STAGE, stage);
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
                    let state = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
                    if state.stdout.is_empty() || state.stdout.starts_with(b"Z") {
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
    use crate::runtime::agents::{AgentEvent, RequestState};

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
        let flag = Arc::new(AtomicBool::new(false));
        app.commands.side_runs.push(SideWork { name: app.agents[0].name.clone(), stop: flag.clone(), thread: thread::spawn(|| ()) });
        let (tx, rx) = mpsc::channel();
        let (ready, first_frame) = mpsc::channel();
        let stopped = flag.clone();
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
            let sent = Instant::now();
            tx.send(Ev::Paste("/stop @all".into())).unwrap();
            tx.send(Ev::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))).unwrap();
            while !stopped.load(Ordering::Acquire) && sent.elapsed() < Duration::from_secs(5) {
                thread::yield_now();
            }
            let taken = sent.elapsed();
            ticks(25);
            taken
        });
        let viewport = ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 100, 40));
        let backend = ratatui::backend::CrosstermBackend::new(FirstFrame(Some(ready)));
        let mut term = ratatui::Terminal::with_options(backend, ratatui::TerminalOptions { viewport }).unwrap();
        app.run(&mut term, &rx).unwrap();
        let taken = sender.join().unwrap();
        assert!(flag.load(Ordering::Acquire), "amid {amid}: /stop reached the member's work");
        // taken as it came, not at the next 100ms tick
        assert!(taken < Duration::from_millis(100), "amid {amid}: /stop took {taken:?}");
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

/// How long a /stop queued behind an OpenAI member's turn end waits on
/// the UI thread: the end with its receipt's read of the turn's requests,
/// after ROWS kept ones of four sessions, then /stop taken. N times:
/// `ROWS=50000 N=200 taskset -c 2 cargo nextest run --run-ignored only stop_behind_a_turn_end_cost --no-capture`
#[test]
#[ignore = "measure on a quiet core"]
fn stop_behind_a_turn_end_cost() {
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    let env = |k: &str, d: u32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (rows, n) = (env("ROWS", 50_000), env("N", 200));
    let mut app = app();
    app.agents[0].harness = harness::Kind::OpenAi;
    app.agents[0].session = Some("s1".into());
    let usage = Usage::default();
    let ended = Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 1 };
    app.hub
        .write(|s| {
            for i in 0..rows {
                let session = ["s1", "s2", "s3", "s4"][i as usize % 4];
                s.request_add(&Request { name: "alice", session, turn: i64::from(i / 40), seq: 0, kind: "turn", model: "m", effort: None }, &ended)?;
            }
            Ok::<_, stoolap::Error>(())
        })
        .unwrap();
    let flag = Arc::new(AtomicBool::new(false));
    app.commands.side_runs.push(SideWork { name: "alice".into(), stop: flag.clone(), thread: thread::spawn(|| ()) });
    let input = serde_json::json!({ "file_path": "/r/src/tui.rs", "old_string": "a", "new_string": "b" });
    let mut took = Duration::ZERO;
    for k in 0..n {
        app.agents[0].since = Some(Instant::now());
        app.agents[0].turn_from = (app.agents[0].cost(), app.agents[0].tokens_to.as_ref().map_or(0, |t| t.1));
        app.agent_event(0, AgentEvent::ToolUse { id: k.to_string(), name: "Edit".into(), input: input.clone() });
        flag.store(false, Ordering::Release);
        let t = Instant::now();
        app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
        app.handle(Ev::Paste("/stop @all".into()));
        app.handle(Ev::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)));
        took += t.elapsed();
        assert!(flag.load(Ordering::Acquire));
    }
    assert!(app.entries.iter().any(|e| e.topic.starts_with("receipt")));
    println!("{rows} rows: /stop taken {:?} after the turn end came", took / n);
}

#[cfg(unix)]
#[test]
fn a_side_question_running_at_close_ends_with_its_processes() {
    let alive = |pid: &str| std::process::Command::new("kill").args(["-0", pid]).stderr(std::process::Stdio::null()).status().unwrap().success();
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
            while alive(parent) {
                assert!(started.elapsed() < Duration::from_secs(5), "the side question's command did not end");
                thread::sleep(Duration::from_millis(10));
            }
            assert!(alive(grandchild));
        }
        let closing = app.begin_close(server).unwrap();
        closing.result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        // its process and what that started are gone when the close is done
        assert!(app.commands.side_runs.is_empty());
        assert!(!alive(grandchild), "the side question's sleep {grandchild} outlived the close ({wait:?})");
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
fn spend_skips_a_missing_codex_after_the_retry_interval() {
    let mut app = app();
    let (tx, _rx) = mpsc::channel();
    app.tx = Some(tx);
    app.agents[0].harness = harness::Kind::OpenAi;
    app.sign_stamp.2 = true;
    let last = Instant::now() - Duration::from_secs(61);
    app.spend.codex_read = Some(last);
    app.handle(Ev::CodexMissing);
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, Some(last));
}

/// The limits request goes out only with a plan sign-in: a fake codex
/// program counts its starts, 0 signed out or not yet read, 1 signed in.
#[cfg(unix)]
#[test]
fn spend_starts_no_codex_without_a_plan_sign_in() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let starts = dir.path().join("starts");
    let codex = dir.path().join("codex");
    std::fs::write(&codex, format!("#!/bin/sh\necho start >> '{}'\n", starts.display())).unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    let count = || std::fs::read_to_string(&starts).map_or(0, |s| s.lines().count());
    let mut app = app();
    let (tx, _rx) = mpsc::channel();
    app.tx = Some(tx);
    app.spend.codex = codex.display().to_string();
    app.agents[0].harness = harness::Kind::OpenAi;
    // not yet read, then signed out; the once-a-minute stamp is cleared
    // each time so it hides no start
    app.submit("/spend");
    app.spend.codex_read = None;
    app.sign_stamp.2 = true;
    app.signed_out = true;
    app.submit("/spend");
    app.spend.codex_read = None;
    app.signed_out = false;
    app.submit("/spend");
    let until = Instant::now() + Duration::from_secs(10);
    while count() == 0 && Instant::now() < until {
        thread::sleep(Duration::from_millis(20));
    }
    // a start from the signed-out calls would show here as a second one
    thread::sleep(Duration::from_millis(200));
    assert_eq!(count(), 1);
}

/// The codex program's limits reader: /spend asks it only
/// with a plan member in the group, not for one removed; with no codex
/// there is no row and no error; what it reads is its own row.
#[test]
fn spend_asks_the_codex_program_only_for_a_plan_member() {
    let mut app = app();
    let (tx, _rx) = mpsc::channel();
    app.tx = Some(tx);
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, None);
    app.agents[0].harness = harness::Kind::OpenAi;
    // a plan member with no plan sign-in: codex is not started, so no
    // request goes to its own account
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, None);
    app.sign_stamp.2 = true;
    app.spend.codex_missing = true;
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, None);
    assert!(app.limits.is_empty() && !app.entries.iter().any(|e| e.kind == Kind::Error));
    app.spend.codex_missing = false;
    app.agents[0].removed = true;
    app.submit("/spend");
    assert_eq!(app.spend.codex_read, None);
    let week = agents::Limit { name: "codex_seven_day".into(), used: 0.85, resets: 0, status: "allowed".into() };
    app.handle(Ev::CodexLimits(vec![week]));
    assert_eq!(limit_name(&app.limits[0].name), "OpenAI 7-day");
    // Spend shows it alone; with a OpenAI answer's, that one only
    assert_eq!(shown_limits(&app.limits).count(), 1);
    let openai = agents::Limit { name: "openai_seven_day".into(), used: 0.5, resets: 0, status: "allowed".into() };
    app.limits.push(openai);
    assert_eq!(shown_limits(&app.limits).map(|l| l.name.as_str()).collect::<Vec<_>>(), ["openai_seven_day"]);
    // an OpenAI 5-hour hides only the codex 5-hour: the 7-day stays
    let limit = |name: &str| agents::Limit { name: name.into(), used: 0.1, resets: 0, status: "allowed".into() };
    app.limits = vec![limit("openai_five_hour"), limit("codex_five_hour"), limit("codex_seven_day")];
    let shown: Vec<_> = shown_limits(&app.limits).map(|l| limit_name(&l.name)).collect();
    assert_eq!(shown, ["OpenAI 5-hour", "OpenAI 7-day"]);
}

#[test]
fn a_codex_member_s_limits_model_and_spend_are_its_own() {
    // OpenAI's windows are another account's, named apart from Claude's
    assert_eq!((limit_name("seven_day"), limit_name("openai_seven_day")), ("Claude 7-day".into(), "OpenAI 7-day".into()));
    // openai/X is collab's: none with no plan's list
    assert!(!known_model("openai/gpt-6.2-astra") && known_model("opus") && !known_model("openai/") && !known_model("gpt-6"));
    assert!(known_model("anthropic/opus") && !known_model("anthropic/unknown") && !known_model("anthropic/openai/custom"));
    let app = app();
    let mut a = Agent::new("carol", std::env::temp_dir(), None, None);
    assert_eq!(app.usage_detail(&a), "Usage not recorded");
    a.harness = harness::Kind::OpenAi;
    // Task accounting still carries older dollars, but the screen does not.
    a.carry(&[(1.5, 0)], Some(1.5));
    assert_eq!(app.usage_detail(&a), "Usage not recorded");
    use crate::harness::openai::pricing::Total;
    app.hub.api_spend.record("carol", Total::count("fixture", false, 225, [3_412_000, 2_900_000, 41_500], 20_000));
    assert_eq!(app.usage_detail(&a), "3.4M in (84% cached) · 41k out");
    // with no dollars, OpenAI usage still identifies whose plan it consumes
    let mut b = Agent::new("dan", std::env::temp_dir(), None, None);
    (b.harness, b.tokens) = (harness::Kind::OpenAi, [1, 41_200, 38_900, 812]);
    assert_eq!(requests(&b).as_deref(), Some("41K in, 38K cached, 812 out in 1 request"));
    let details = app.member_facts(&b, "", 90).iter().map(|line| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(details.contains("Using ChatGPT plan") && details.contains(harness::openai::MANAGE_USAGE), "{details}");
}

#[test]
fn a_compacted_member_is_told_what_it_holds_and_owes() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    // one collab asked for: a turn of its own
    let compacted = |app: &mut App, i: usize| {
        app.agents[i].compacting = true;
        app.agent_event(i, AgentEvent::Compacted { auto: false, before: 0, after: 0 })
    };
    let mine = app.hub.add_task("lexer", "alice", None, &["a test for tabs"], i64::MAX, &mut String::new()).unwrap().unwrap();
    let theirs = app.hub.add_task("parser", "bob", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    let done = app.hub.add_task("planner", "alice", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    app.hub
        .write(|s| {
            s.claim(mine, "alice", &mut String::new())?;
            s.claim(theirs, "bob", &mut String::new())?;
            s.done(theirs, "bob", Some("n"), Some("alice"), &mut String::new())?;
            s.claim(done, "alice", &mut String::new())?;
            s.done(done, "alice", Some("n"), Some("bob"), &mut String::new()).map(|_| ())
        })
        .unwrap();
    app.agents[0].status = Status::Working;
    // one in the middle of its work: it goes on in that turn, and a note
    // at its end would start another for nothing
    app.agents[0].context = 173_000;
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 0, after: 0 });
    assert!(app.agents[0].queue.is_empty());
    // with no count of what is left (codex), its context is unknown until
    // its next reply: the old size would have a merge compact it again
    assert_eq!(app.agents[0].context, 0);
    assert!(app.entries.last().unwrap().text.contains("it was full"));
    // codex calls every one its own: asked, when collab asked for it
    app.agents[0].compacting = true;
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 0, after: 0 });
    assert!(app.entries.last().unwrap().text.contains("(asked)"));
    app.agents[0].compacting = false;
    app.agents[0].queue.clear();
    // a review whose check still runs is not owed yet
    app.hub.check_start(theirs, "c1");
    compacted(&mut app, 0);
    assert!(!app.agents[0].queue.last().expect("no note").1.contains("waits on your review"));
    app.agents[0].queue.clear();
    app.hub.check_end(theirs, "c1");
    compacted(&mut app, 0);
    let note = &app.agents[0].queue.last().expect("no note").1;
    assert_eq!(
        note,
        &format!(
            "[collab] Your context was compacted, and its summary may have dropped some of this; the board says:\
                 \n- task {mine} is yours: lexer\n  - accept: a test for tabs\
                 \n- task {theirs} by @bob waits on your review: parser\
                 \n- task {done} is yours, in review by @bob: planner\
                 \n\nCall `read` for the group's news, then go on."
        )
    );
    // With a read, omit only collab's final instruction, not a quote in a task or message.
    let board = note.strip_suffix(agents::COMPACTED_READ).unwrap();
    let message = "User text: Call `read` for the group's news, then go on.";
    let read = format!("New messages:\n#7 robin [say] {message}");
    let wake = (7, format!("[collab] #7 @robin wrote to {}:\n{message}{}{}", agents::FOR_PLAN, agents::PLAN_IT, agents::READ_FIRST));
    let prefix = format!("[collab] #7 @robin wrote to {}.{}\n\n", agents::FOR_PLAN, agents::PLAN_IT);
    let supplied = format!("\n\nYour read, done for you (no need to call read now):\n{read}");
    assert_eq!(agents::woken(&[wake.clone(), (0, note.clone())], &read), format!("{prefix}{board}{supplied}"));
    let board_with_quote = board.replacen("a test for tabs", message, 1);
    let note_with_quote = format!("{board_with_quote}{}", agents::COMPACTED_READ);
    assert_eq!(agents::woken(&[wake, (0, note_with_quote)], &read), format!("{prefix}{board_with_quote}{supplied}"));
    // a member that holds and owes nothing is told nothing, nor one with
    // only its own in review: it has nothing to do; nor one not running,
    // which this would start
    app.agents[2].status = Status::Working;
    compacted(&mut app, 2);
    assert!(app.agents[2].queue.is_empty());
    let docs = app.hub.add_task("docs", "carol", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    app.hub
        .write(|s| {
            s.claim(docs, "carol", &mut String::new())?;
            s.done(docs, "carol", Some("n"), Some("bob"), &mut String::new()).map(|_| ())
        })
        .unwrap();
    compacted(&mut app, 2);
    assert!(app.agents[2].queue.is_empty());
    app.agents[0].status = Status::Exited;
    app.agents[0].queue.clear();
    compacted(&mut app, 0);
    assert!(app.agents[0].queue.is_empty());
}

#[test]
fn a_side_question_answers_as_the_member_marked_btw() {
    let mut app = app();
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    app.submit("/btw @alice");
    assert!(last(&app).starts_with("/btw @name QUESTION"));
    // no conversation yet to fork
    app.submit("/btw @alice why so slow?");
    assert_eq!(last(&app), "@alice has no conversation yet to ask aside");
    // its answer: alice's, marked, then what it cost and that it is aside
    let r = serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": "The planner reads each key twice.",
            "total_cost_usd": 0.031, "usage": {"cache_read_input_tokens": 120400}});
    let answer = harness::claude::side_answer;
    app.btw_answer("alice", "why so slow?".into(), Ok(answer(&serde_json::to_vec(&r).unwrap()).unwrap()));
    let n = app.entries.len();
    let answer = &app.entries[n - 2];
    assert!(answer.kind == Kind::Text && answer.agent == Some(0) && answer.text == "**btw** The planner reads each key twice.");
    assert_eq!(last(&app), "@alice's side answer: $0.03, 120k tokens read from its cache; not in its conversation");
    // it joins her side thread, which the next one carries
    assert_eq!(app.agents[0].side, [("why so slow?".to_owned(), "The planner reads each key twice.".to_owned())]);
    // it reached for a tool, so one turn ended it with no answer, which
    // the thread does not keep
    let r = serde_json::json!({"type": "result", "subtype": "error_max_turns", "is_error": true});
    app.btw_answer("alice", "and the lexer?".into(), Ok(harness::claude::side_answer(&serde_json::to_vec(&r).unwrap()).unwrap()));
    assert_eq!(last(&app), "@alice gave no side answer (error_max_turns)");
    assert_eq!(app.agents[0].side.len(), 1);
    // /btw @alice alone forgets the thread
    app.submit("/btw @alice");
    assert_eq!(last(&app), "@alice's side questions are forgotten: the next /btw starts afresh");
    assert!(app.agents[0].side.is_empty());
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
    app.key(KeyEvent::new_with_kind(KeyCode::Char('d'), KeyModifiers::CONTROL, KeyEventKind::Repeat));
    assert!(!app.quit && app.close_screen.confirming);
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.quit && !app.close_screen.confirming);
    assert!(app.agents[0].status == Status::Working && !app.hub.is_stopping());
    app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    app.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(app.quit);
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

/// What one keystroke costs: the key, then a whole frame, with a
/// stream like a working group's. `cargo test --release keystroke -- --ignored --nocapture`
#[test]
#[ignore]
fn keystroke_cost() {
    let mut app = app();
    let post = "**Task 22** is ready for review. The commit is on master: `dbc8d22`.\n\n            - `done` moves the task to **review**; the reviewer is the member other than its owner with the least work.\n            - A new tool, `review(id, approve, note, findings)`: anyone but the owner can review.\n            - `/quit` and `/restart` keep the claims; on start, a member holding a task is woken.";
    for i in 0..400 {
        app.posted(Posted { id: i, author: "bob".into(), kind: "review".into(), body: post.into(), mentions: Vec::new(), about: Default::default() });
        tool(&mut app, &format!("t{i}"), "cargo test 2>&1 | grep -E 'test result' | head -3");
        app.agent_event(0, AgentEvent::Text(post.into()));
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 45)).unwrap();
    let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    let n = 300;
    let t = Instant::now();
    for _ in 0..n {
        app.key(key('a'));
        term.draw(|f| app.draw(f)).unwrap();
    }
    let frame = t.elapsed() / n;
    let t = Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.stream_lines(40, 160));
    }
    let stream = t.elapsed() / n;
    let t = Instant::now();
    for _ in 0..n {
        app.publish();
    }
    let publish = t.elapsed() / n;
    let t = Instant::now();
    let s = stale(&std::env::current_dir().unwrap());
    let stale_t = t.elapsed();
    eprintln!("key + frame {frame:?}, of it stream_lines {stream:?}, publish {publish:?}; stale() {stale_t:?} ({s:?})");
    // a member's long answers on screen: each is cut to a few lines
    let long = format!("{post}\n\n").repeat(100);
    for _ in 0..3 {
        app.agent_event(0, AgentEvent::Text(long.clone()));
    }
    let t = Instant::now();
    for _ in 0..n {
        app.key(key('a'));
        term.draw(|f| app.draw(f)).unwrap();
    }
    eprintln!("with three {} KB texts on screen: key + frame {:?}", long.len() >> 10, t.elapsed() / n);
}

#[test]
fn a_text_cut_inside_a_code_block_is_marked() {
    let mut app = app();
    let text = "```\na\nb\nc\nd\ne\nf\ng\n```\nh\ni".to_owned();
    let ix = app.entry("alice", Some(0), Kind::Text, text, String::new());
    let (lines, rest) = app.render_entry(&app.entries[ix], false, false, 6, 80);
    let last: String = lines.last().unwrap().spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(last.ends_with("… 11 lines in all: a click opens them") && rest == Some(lines.len() - 1), "{last:?}");
    // a cut after a paragraph: no blank line before the mark
    let ix = app.entry("alice", Some(0), Kind::Text, "1\n2\n3\n4\n5\n6\n7\n\n9".into(), String::new());
    let (lines, _) = app.render_entry(&app.entries[ix], false, false, 6, 80);
    assert!(lines[lines.len() - 2].to_string().ends_with('7'), "{lines:?}");
}

#[test]
fn enter_opens_an_edit_numbered_in_its_box() {
    let mut app = app();
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let content = (1..=15).map(|n| format!("let x{n} = {n};")).collect::<Vec<_>>().join("\n");
    let input = serde_json::json!({ "file_path": "/x/a.rs", "content": content });
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Write".into(), input });
    let w = app.entries.len() - 1;
    assert!(!text(&app).contains("let x15"));
    // its box: the card's lines, whole, and the call in its title
    app.sel = Some(w);
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let s = text(&app);
    assert!(app.detail == Some((w, 0)) && s.contains(" 1 + let x1 = 1;") && s.contains("15 + let x15 = 15;"), "{s}");
    assert!(s.contains("· Write /x/a.rs · Esc closes") && !s.contains("@@"), "{s}");
    // the wheel is the box's, the selection behind stays; it all
    // fits, so it does not scroll
    app.handle(Ev::Scroll(1));
    assert_eq!((app.detail, app.sel), (Some((w, 0)), Some(w)));
}

#[test]
fn box_shows_a_long_edit_line_whole_and_scrolls_to_its_end() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    // as typed, with a message sent: the arrows are the box's, not the composer's recall
    app.sent = vec!["@alice go".into()];
    let key = |app: &mut App, code| app.handle(Ev::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    // a line wider than the box: the card cuts it, the box goes on
    // under its text, on its green ground
    let long = format!("let s = \"{}END\";", "word ".repeat(30));
    let input = serde_json::json!({ "file_path": "/x/a.rs", "old_string": "a", "new_string": long });
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Edit".into(), input });
    let ix = app.entries.len() - 1;
    term.draw(|f| app.draw(f)).unwrap();
    assert!(!buffer_text(term.backend().buffer(), false).contains("END"));
    app.sel = Some(ix);
    key(&mut app, KeyCode::Enter);
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer();
    let s = buffer_text(buf, false);
    let (y, row) = s.lines().enumerate().find(|(_, l)| l.contains("END")).unwrap_or_else(|| panic!("{s}"));
    assert!(!row.contains('+') && row.contains("word"), "{s}");
    let x = row.chars().position(|c| c == 'E').unwrap() as u16;
    assert_eq!(buf[(x, y as u16)].bg, ADD_BG);
    key(&mut app, KeyCode::Esc);
    // a long box: PgDn and the wheel stop at its last line, one Up moves it
    let content = (1..=80).map(|n| format!("let x{n} = {n};")).collect::<Vec<_>>().join("\n");
    let input = serde_json::json!({ "file_path": "/x/b.rs", "content": content });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Write".into(), input });
    app.sel = Some(app.entries.len() - 1);
    key(&mut app, KeyCode::Enter);
    term.draw(|f| app.draw(f)).unwrap();
    let end = app.layout.detail_end.get();
    assert!(end > 0 && end < 80, "{end}");
    for _ in 0..5 {
        key(&mut app, KeyCode::PageDown);
        app.handle(Ev::Scroll(1));
    }
    assert_eq!(app.detail.unwrap().1, end);
    term.draw(|f| app.draw(f)).unwrap();
    assert!(buffer_text(term.backend().buffer(), false).contains("80 + let x80 = 80;"));
    key(&mut app, KeyCode::Up);
    assert_eq!((app.detail.unwrap().1, app.input.text()), (end - 1, ""));
}

#[test]
fn a_long_edit_line_goes_on_by_cells_in_its_colours() {
    // a wide character takes two cells: no row is wider than the box
    let diff = vec![(Mark::Add, "日本".repeat(20))];
    let (lines, _) = term::edit_lines(&diff, 30, None, usize::MAX, true);
    assert!(lines.len() == 4 && lines.iter().all(|l| l.width() == 30), "{lines:?}");
    // a string a row break cuts keeps its colour on the next row
    let diff = vec![(Mark::Add, format!("let s = \"{}\";", "word ".repeat(10)))];
    let lang = crate::text::syntax::lang("a.rs");
    let (lines, _) = term::edit_lines(&diff, 30, lang, usize::MAX, true);
    let fg = |l: &Line, word: &str| l.spans.iter().find(|s| s.content.contains(word)).and_then(|s| s.style.fg);
    assert!(fg(&lines[0], "word").is_some() && fg(&lines[1], "word") == fg(&lines[0], "word"), "{lines:?}");
    // the card cuts it at its first row
    assert_eq!(term::edit_lines(&diff, 30, lang, usize::MAX, false).0, lines[..1]);
}

#[test]
fn a_text_cut_opens_whole_on_a_click_and_folds_again() {
    let mut app = app();
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let long = (1..=12).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
    let ix = app.entry("alice", Some(0), Kind::Text, long, String::new());
    let short = app.entry("alice", Some(0), Kind::Text, "short".into(), String::new());
    let s = text(&app);
    assert!(s.contains("row 8") && !s.contains("row 9") && s.contains("… 12 lines in all: a click opens them"), "{s}");
    // a click on that line shows the whole in place
    let row = s.lines().position(|l| l.contains("12 lines in all")).unwrap() as u16;
    app.handle(Ev::Click(40, row));
    let s = text(&app);
    assert!(app.opened.contains(&ix) && s.contains("row 12") && !s.contains("lines in all"), "{s}");
    // one on its head folds it again
    let row = s.lines().position(|l| l.contains("row 1")).unwrap() as u16;
    app.handle(Ev::Click(40, row));
    assert!(!app.opened.contains(&ix) && !text(&app).contains("row 12"));
    // a short one is whole already: nothing to click
    assert!(app.entry_lines(short, false, 6, 80).1.is_empty());
}

#[test]
fn wheel_reads_a_tall_answer_from_its_head_and_holds_while_posts_come() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let mut text = |app: &App| -> String {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let rows = |s: &str| s.lines().filter(|l| l.contains("row ")).map(str::to_owned).collect::<Vec<_>>();
    let long = (1..=60).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
    let ix = app.entry("alice", Some(0), Kind::Text, long, String::new());
    app.entry("alice", Some(0), Kind::Text, "short".into(), String::new());
    app.opened.push(ix);
    let s = text(&app);
    assert!(s.contains("row 60") && s.contains("short") && !s.contains("row 30"), "{s}");
    // a step up: three rows higher, not the entry before it
    app.handle(Ev::Scroll(-1));
    let s = text(&app);
    assert!(s.contains("row 58") && !s.contains("row 59") && !s.contains("short"), "{s}");
    assert!(s.contains("↓ more below: Esc returns to the end") && app.sel.is_none(), "{s}");
    // on up to its head, and no further: one step down moves at once
    for _ in 0..30 {
        app.handle(Ev::Scroll(-1));
    }
    let s = text(&app);
    assert!(s.lines().any(|l| l.contains("alice") && l.trim_end().ends_with("row 1")), "{s}");
    let top = app.lift.get();
    app.handle(Ev::Scroll(1));
    text(&app);
    assert_eq!(app.lift.get(), top - 3);
    // a post coming in does not move it; the last row counts it
    let before = text(&app);
    app.entry("bob", Some(1), Kind::Text, "new post".into(), String::new());
    let after = text(&app);
    assert_eq!(rows(&after), rows(&before));
    assert!(after.contains("↓ 1 newer below: Esc returns to the end"), "{after}");
    // Esc returns to the end and keeps what is written; a second clears it
    app.input.insert_str("draft");
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    let s = text(&app);
    assert!(s.contains("new post") && !s.contains("below:") && app.input.text() == "draft", "{s}");
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert_eq!(app.input.text(), "");
    // an entry picked, Esc drops the pick and keeps the draft too
    app.input.insert_str("draft");
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)));
    app.sel = app.sel.or(Some(ix));
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.sel.is_none() && app.input.text() == "draft");
    // an entry's box open over a peek: one Esc closes the box
    app.peek = Some("alice".into());
    app.detail = Some((ix, 0));
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)));
    assert!(app.detail.is_none() && app.peek.is_some());
    // in a draft of two lines ↑ moves the caret to the first, a second
    // ↑ picks in the stream; ↓ comes back down
    app.input.set("one\ntwo".into());
    app.handle(Ev::Key(KeyEvent::from(KeyCode::Up)));
    assert!(app.sel.is_none() && app.input.cursor() == 3);
    app.handle(Ev::Key(KeyEvent::from(KeyCode::Up)));
    assert!(app.sel.is_some() && app.input.cursor() == 3);
    app.sel = None;
    app.handle(Ev::Key(KeyEvent::from(KeyCode::Down)));
    assert_eq!(app.input.cursor(), "one\ntwo".len());
}

#[test]
fn head_lines_keeps_the_first_lines() {
    assert_eq!(head_lines("a\nb\nc", 2), "a\nb");
    assert_eq!(head_lines("a\nb", 5), "a\nb");
    assert_eq!(head_lines("", 3), "");
}

fn tool(app: &mut App, id: &str, cmd: &str) {
    let input = serde_json::json!({ "command": cmd });
    app.agent_event(0, AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input });
}

#[test]
fn a_member_thinks_again_once_its_calls_are_answered() {
    let mut app = app();
    let result = |app: &mut App, id: &str| app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: false, text: "ok".into() });
    tool(&mut app, "1", "ls");
    tool(&mut app, "2", "pwd");
    result(&mut app, "1");
    assert_eq!(app.agents[0].doing.as_deref(), Some("Bash pwd"), "a call still runs");
    result(&mut app, "2");
    assert_eq!(app.agents[0].doing, None);
    // a call cut off with its turn does not hold the next turn's status
    tool(&mut app, "3", "sleep 9");
    app.agents[0].on_turn_end(None, 0);
    tool(&mut app, "4", "ls");
    result(&mut app, "4");
    assert_eq!(app.agents[0].doing, None);
    // a collab call made while one runs: the running one stays named
    tool(&mut app, "5", "cargo build");
    app.agent_event(0, AgentEvent::ToolUse { id: "6".into(), name: "mcp__collab__query".into(), input: serde_json::json!({}) });
    result(&mut app, "6");
    assert_eq!(app.agents[0].doing.as_deref(), Some("Bash cargo build"));
}

fn shown(app: &App) -> Vec<String> {
    app.entries.iter().filter(|e| app.visible(e)).map(|e| e.text.clone()).collect()
}

#[test]
fn a_tool_call_is_terns_card_and_a_click_on_its_head_opens_it() {
    let mut app = app();
    let result = |id: &str, is_error: bool, text: String| AgentEvent::ToolResult { id: id.into(), is_error, text };
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // a member's plan: its items, the count in the head
    let todos = serde_json::json!({ "todos": [
            { "content": "read the code", "status": "completed" },
            { "content": "write the card", "status": "in_progress" },
            { "content": "test it", "status": "pending" },
        ] });
    app.agent_event(0, AgentEvent::ToolUse { id: "t".into(), name: "TodoWrite".into(), input: todos });
    app.agent_event(0, result("t", false, "ok".into()));
    let s = text(&app);
    assert!(s.contains("TodoWrite") && s.contains("1/3 done") && s.contains("✓ read the code") && s.contains("◐ write the card"), "{s}");
    // a failure: its exit as a chip, its last 3 lines under it, folded
    tool(&mut app, "b", "cargo test");
    let out: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    app.agent_event(0, result("b", true, format!("Exit code 101\n{out}")));
    let s = text(&app);
    assert!(s.contains("Bash cargo test") && s.contains(" exit 101 ") && s.contains("▸"), "{s}");
    assert!(s.contains("line 28") && s.contains("line 30") && !s.contains("line 27"), "{s}");
    // a click on its head opens its output's last lines; again, closes it
    let row = s.lines().position(|l| l.contains("Bash cargo test")).unwrap() as u16;
    app.handle(Ev::Click(30, row));
    let s = text(&app);
    assert!(s.contains("▾") && s.contains("line 11") && !s.contains("line 10\n") && s.contains("10 earlier lines"), "{s}");
    app.handle(Ev::Click(30, row));
    assert!(!text(&app).contains("line 11"));
    // a long edit's lines numbered, folded past EDIT_LINES
    let old: String = (0..14).map(|n| format!("a{n}\n")).collect();
    let input = serde_json::json!({ "file_path": "/x/b.rs", "old_string": old, "new_string": "b\n" });
    app.agent_event(0, AgentEvent::ToolUse { id: "e".into(), name: "Edit".into(), input });
    let s = text(&app);
    assert!(s.contains("Edit /x/b.rs") && s.contains("5 more lines"), "{s}");
}

#[test]
fn a_run_is_terns_trace_and_a_test_runs_failures_show_as_its_view() {
    let mut app = app();
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let result = |id: &str, is_error: bool, text: &str| AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() };
    tool(&mut app, "1", "ls");
    app.agent_event(0, result("1", false, "a.rs"));
    tool(&mut app, "2", "git status");
    app.agent_event(0, result("2", false, "clean"));
    tool(&mut app, "3", "cargo test");
    let out = "Exit code 101\nrunning 2 tests\ntest lex::a ... ok\ntest lex::b ... FAILED\n\nfailures:\n\n---- lex::b stdout ----\nboom\n\nfailures:\n    lex::b\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";
    app.agent_event(0, result("3", true, out));
    let s = text(&app);
    // the run is one line, which a click opens to a line per call
    let (row, _) = s.lines().enumerate().find(|(_, l)| l.contains("3 tool calls · Bash")).unwrap_or_else(|| panic!("{s}"));
    assert!(!s.contains("✓ Bash ls"), "{s}");
    app.handle(Ev::Click(30, row as u16));
    let s = text(&app);
    assert!(s.contains("✓ Bash ls") && s.contains("✓ Bash git status") && s.contains("✗ Bash cargo test"), "{s}");
    assert!(s.contains("1 passed, 1 failed") || s.contains("1 failed"), "{s}");
    // under one member alone, the failed test run is a card that shows
    // its counts and the failed test, open
    app.filter = Filter::Agent(0);
    let s = text(&app);
    assert!(s.contains("1 passed") && s.contains("1 failed") && s.contains("lex::b"), "{s}");
}

#[test]
fn terns_special_rows_are_drawn_as_its_cards_with_their_buttons() {
    let mut app = app();
    let text = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // a task sent back stays a card: its head, the task's title under
    // it, a long note folded past three lines, its facts dim on their own line
    let note = "one\n\ntwo\n\nthree\n\nfour\n\nfive\n· 14m · $1.20";
    app.posted(Posted {
        id: 5,
        author: SYSTEM.into(),
        kind: "review".into(),
        body: format!("@bob sent back task 3 by @alice (Lexer): {note}"),
        mentions: Vec::new(),
        about: Default::default(),
    });
    let back = app.entries.len() - 1;
    let s = text(&app);
    assert!(s.contains("@bob sent back task 3 by @alice") && s.contains("Lexer") && s.contains("14m · $1.20"), "{s}");
    assert!(s.contains("more lines: a click on the head opens them") && !s.contains("five"), "{s}");
    // in the stream, not the toast under the status line
    let row = s.lines().skip(2).position(|l| l.contains("@bob sent back task 3")).unwrap() as u16 + 2;
    app.handle(Ev::Click(40, row));
    assert!(app.opened.contains(&back) && text(&app).contains("five"));
    // the quiet ones in a row are one rail: a line each, joins on one
    // line, a done with its title and a dot; a click opens its note
    for (id, kind, body) in
        [(6, "join", "@carol joined"), (7, "join", "@dan joined"), (8, "done", "@alice finished task 4 (Parser): (tests pass); @bob reviews it")]
    {
        app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body: body.into(), mentions: Vec::new(), about: Default::default() });
    }
    let done = app.entries.len() - 1;
    let s = text(&app);
    assert!(s.contains("┊ · @carol, @dan joined") && s.contains("┊ ○ @alice finished task 4 · Parser ▸"), "{s}");
    let row = s.lines().position(|l| l.contains("finished task 4")).unwrap() as u16;
    app.handle(Ev::Click(40, row));
    assert!(app.opened.contains(&done) && text(&app).contains("tests pass; @bob reviews it"), "{}", text(&app));
    // a member's thoughts in a row: one rail, who once, a line each,
    // in full on a click
    let t = app.entry("alice", Some(0), Kind::Thinking, "the lexer first\nthen the parser".into(), String::new());
    app.entry("alice", Some(0), Kind::Thinking, "tests after".into(), String::new());
    let s = text(&app);
    let at = s.lines().position(|l| l.contains("alice  ∴ the lexer first ▸")).unwrap_or_else(|| panic!("{s}"));
    assert!(s.lines().nth(at + 1).is_some_and(|l| l.trim_start().starts_with("∴ tests after")), "{s}");
    app.handle(Ev::Click(40, at as u16));
    assert!(app.opened.contains(&t) && text(&app).contains("then the parser"));
    // a thought of two parts: its line is the newest title, no bold marks
    app.entry("alice", Some(0), Kind::Thinking, "**Measuring overhead**\n\nOne run.\n\n**Running the suite**".into(), String::new());
    let s = text(&app);
    assert!(s.lines().any(|l| l.contains("∴ Running the suite ▸")) && !s.contains("**"), "{s}");
    // a compaction is a rule across the stream
    let c = app.entry(SYSTEM, Some(0), Kind::Info, "@alice compacted".into(), String::new());
    app.entries[c].topic = "compacted".into();
    assert!(text(&app).lines().any(|l| l.contains("── @alice compacted · ")));
    // a failed turn: why, when collab tries again, and Retry, which tells it to go on
    let f = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed; collab retries at 21:30".into(), "API Error: 529".into());
    app.entries[f].topic = "failed".into();
    let s = text(&app);
    let (row, line) = s.lines().enumerate().find(|(_, l)| l.contains("turn failed")).unwrap();
    assert!(line.contains("API Error: 529") && line.contains("retries at 21:30") && line.contains(" Retry"), "{s}");
    let x = line[..line.find(" Retry").unwrap()].chars().count() as u16 + 2;
    app.handle(Ev::Click(x, row as u16));
    assert_eq!(app.entries[f].topic, "retried");
    assert!(text(&app).contains("retried"));
    // a long why is cut, Retry stays on the line and clicks
    let f = app.entry("alice", Some(0), Kind::Info, "@alice's turn failed".into(), format!("API Error: 500 {}", "the server said more ".repeat(10)));
    app.entries[f].topic = "failed".into();
    let s = text(&app);
    let (row, line) = s.lines().enumerate().find(|(_, l)| l.contains("API Error: 500")).unwrap();
    assert!(line.contains("…") && line.trim_end().ends_with(" Retry"), "{s}");
    let x = line[..line.find(" Retry").unwrap()].chars().count() as u16 + 2;
    app.handle(Ev::Click(x, row as u16));
    assert_eq!(app.entries[f].topic, "retried");
}

#[test]
fn thought_lines_keep_names_and_markdown_muted_without_bold() {
    use ratatui::style::{Color, Modifier};

    let mut app = app();
    let i = app.entry("alice", Some(0), Kind::Thinking, "A thought\n\n**A heading**\nBody with `code`.".into(), String::new());
    for open in [false, true] {
        if open {
            app.opened.push(i);
        }
        let (lines, _) = app.thought_lines(&[i], None, 5, 80);
        let spans: Vec<_> = lines.iter().flat_map(|line| &line.spans).filter(|span| !span.content.trim().is_empty()).collect();
        assert!(spans.iter().any(|span| span.content == "alice"));
        assert!(spans.iter().any(|span| span.content == "A heading"));
        assert_eq!(spans.iter().any(|span| span.content.trim() == "code"), open);
        for span in spans {
            assert_eq!(span.style.fg, Some(Color::DarkGray), "{span:?}");
            assert!(!span.style.add_modifier.contains(Modifier::BOLD), "{span:?}");
        }
    }
    // a shut thought is one row; cut to it, or of more lines, it ends in ▸,
    // which says a click opens it; one that fits whole has none
    let long = "I am checking whether the diff card can fold a long hunk behind a click before I answer";
    for (text, mark) in [(long.to_owned(), true), (format!("{long}\nmore"), true), ("short and whole".to_owned(), false)] {
        let j = app.entry("alice", Some(0), Kind::Thinking, text.clone(), String::new());
        let (lines, buttons) = app.thought_lines(&[j], None, 5, 40);
        let rows: Vec<String> = lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(rows[0].chars().count() <= 14 + 40, "{rows:?}");
        assert_eq!(rows[0].ends_with(" ▸"), mark, "{text}: {rows:?}");
        assert_eq!(rows[0].contains('…'), text.starts_with(long), "{rows:?}");
        assert!(matches!(buttons[..], [(0, _, _, super::tsp::Msg::Unfold(i, true))] if i == j), "{buttons:?}");
    }
}

#[test]
fn a_member_s_text_grows_as_it_is_written_and_comes_once() {
    let mut app = app();
    let delta = |app: &mut App, d: &str| app.agent_event(0, AgentEvent::Delta(d.into()));
    delta(&mut app, "\n");
    assert!(app.entries.is_empty());
    delta(&mut app, "Rivers car");
    delta(&mut app, "ry water.");
    assert_eq!(shown(&app), ["Rivers carry water."]);
    // the whole text replaces what was written, in the same entry
    app.agent_event(0, AgentEvent::Text("Rivers carry water.".into()));
    assert_eq!(shown(&app), ["Rivers carry water."]);
    assert_eq!(app.turns[0].1, Some(0));
    // the next text is a new entry; one cut short ends with the turn
    delta(&mut app, "Next");
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never });
    delta(&mut app, "Later");
    assert_eq!(shown(&app), ["Rivers carry water.", "Next", "@alice's turn ended early (interrupted or failed)", "Later"]);
}

#[test]
fn reported_usd_survives_missing_reports_and_clear_but_not_a_harness_change() {
    let mut app = app();
    let end = |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost, window: 0, error: String::new(), retry: Never });
    let reload = |app: &App| super::kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, "alice").0;
    let reported_before = |app: &App| app.hub.read(|s| s.turn_cost("alice", Some("claude"))).unwrap().1;
    end(&mut app, None);
    assert_eq!(reported_before(&app), None);
    end(&mut app, Some(0.0));
    assert_eq!(reload(&app).reported_usd, Some(0.0));

    for (report, total) in [(Some(0.5), 0.5), (None, 0.5)] {
        end(&mut app, report);
        assert_eq!(reported_before(&app), Some(total));
        assert_eq!(app.agents[0].cost(), total);
    }
    assert_eq!(app.spent_since_merge(), 0.5);
    app.agents[0] = reload(&app);
    end(&mut app, Some(0.7));
    assert!((app.spent_since_merge() - 0.2).abs() < 1e-12);
    assert_eq!(app.agents[0].cost(), 0.7);
    assert_eq!(reported_before(&app), Some(0.7));

    assert!(app.agents[0].clear());
    assert_eq!(app.agents[0].reported_usd, Some(0.7));
    assert_eq!(reload(&app).reported_usd, Some(0.7));
    app.agents[0].set_model(Some("openai/gpt-5.4".into()), None).unwrap();
    assert_eq!(app.agents[0].cost(), 0.7);
    assert_eq!(app.agents[0].reported_usd, None);
    assert_eq!(app.spent_since_merge(), 0.0);
    app.paths.keep_picks([("alice", Some("openai/gpt-5.4"), None)].into_iter()).unwrap();
    assert_eq!(reload(&app).reported_usd, None);
}

#[test]
fn a_turns_spend_is_added_to_today_without_reading_the_days_again() {
    let mut app = app();
    app.read_days();
    let end = |app: &mut App, cost: f64| {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    };
    let today = |app: &App| app.days.last().map(|d| d.1);
    // the first turn counts none, the next its spend over the first
    end(&mut app, 1.0);
    end(&mut app, 2.5);
    assert_eq!(today(&app), Some(1.5));
    // a turn three days on moves the window in memory: the days skipped
    // are $0, the $1.50 stays on its own day, the turn's $0.50 is today's
    let now = chrono::Local::now().date_naive();
    let back = |n: u64| now - chrono::Days::new(n);
    app.days = (3..DAYS as u64 + 3).rev().map(|n| (back(n), 0.0)).collect();
    app.days.last_mut().unwrap().1 = 1.5;
    end(&mut app, 3.0);
    assert_eq!(app.days.len(), DAYS);
    assert_eq!(app.days[DAYS - 4..], [(back(3), 1.5), (back(2), 0.0), (back(1), 0.0), (now, 0.5)]);
}

#[test]
fn a_members_context_is_asked_on_its_own_once() {
    let mut app = app();
    app.tern = true;
    for _ in 0..2 {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    }
    // asked after the first turn (here it cannot be reached), not again
    assert!(app.events.context_auto.contains("alice"));
    assert_eq!(shown(&app).iter().filter(|t| t.starts_with("could not reach @alice")).count(), 1);
}

#[test]
fn codex_context_is_not_requested_after_a_turn_or_from_the_picker() {
    let mut app = app();
    app.tern = true;
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.submit("/context @alice");
    assert!(!app.events.context_auto.contains("alice"));
    assert!(!app.agents[0].context_waits());
    assert!(!shown(&app).iter().any(|t| t.contains("could not reach @alice")));
}

#[test]
fn a_context_reply_goes_to_its_sheet_not_the_stream() {
    // as Claude Code 2.1 wrote it, its later tables cut short
    let reply = "## Context Usage\n\n**Model:** claude-opus-5-5  \n**Tokens:** 14.6k / 1m (1%)\n\n### Estimated usage by category\n\n\
            | Category | Tokens | Percentage |\n|----------|--------|------------|\n| System prompt | 2.7k | 0.3% |\n| Custom agents | 85 | 0.0% |\n\
            | Messages | 10 | 0.0% |\n| Free space | 952.4k | 95.2% |\n| Autocompact buffer | 33k | 3.3% |\n\n### Custom Agents\n\n\
            | Agent Type | Source | Tokens |\n|------------|--------|--------|\n| codex:codex-rescue | Plugin | 85 |\n";
    let u = usage(reply).expect("read");
    assert_eq!((u.model.as_str(), u.used, u.window), ("claude-opus-5-5", 14_600, 1_000_000));
    let rows: Vec<_> = u.rows.iter().map(|(c, n, s)| (c.as_str(), *n, *s)).collect();
    assert_eq!(
        rows,
        [("System prompt", 2700, 0.3), ("Custom agents", 85, 0.0), ("Messages", 10, 0.0), ("Free space", 952_400, 95.2), ("Autocompact buffer", 33_000, 3.3)]
    );
    assert!(usage("## Context\nsomething else").is_none());
    // a member's own text that only looks like it stays in the stream
    let mut own = app();
    own.tern = true;
    own.agent_event(0, AgentEvent::Text(reply.into()));
    assert_eq!(own.entries.len(), 1);
    assert!(own.usages.is_empty());
    // asked mid-turn: the picker opens at once on it, asked once
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    app.tern = true;
    app.agents[0].status = Status::Working;
    app.submit("/context @alice");
    assert!(app.panel == Some((Panel::Context, 0)) && app.context_pick == "alice");
    assert!(app.agents[0].context_waits());
    app.panel = None;
    // its turn ends: the /context goes, and its reply fills the
    // picker without opening it, the stream has nothing
    app.agents[0].status = Status::Idle;
    app.agents[0].context_asked = true;
    app.agent_event(0, AgentEvent::Delta("## Context".into()));
    app.agent_event(0, AgentEvent::Text(reply.into()));
    assert!(app.entries.is_empty());
    assert!(app.panel.is_none());
    assert_eq!(app.usages.get("alice"), Some(&u));
    // kept in collab's data: a restart has it at once, bob has none
    let kept = kept_usages(&app.paths, &["alice".into(), "bob".into()]);
    assert!(kept.len() == 1 && kept.get("alice") == Some(&u), "{kept:?}");
    // its turn's end ends the asking
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(!app.agents[0].context_asked);
    // no name, or one not in the group: how to use it
    app.submit("/context @nobody");
    assert!(shown(&app).last().is_some_and(|t| t.starts_with("/context @name")));
    // a Codex member's program says no categories: not "could not reach" it
    app.tern = false;
    app.agents[0].harness = crate::harness::Kind::OpenAi;
    app.submit("/context @alice");
    assert_eq!(shown(&app).last().map(String::as_str), Some("@alice's program does not say what fills its context, only how much: see its facts"));
}

#[test]
fn tokens_are_written_as_claude_codes_context_writes_them() {
    let said: Vec<String> = [0, 823, 1_000, 14_600, 129_549, 129_550, 400_000, 999_960, 1_000_000, 1_400_000].into_iter().map(super::k).collect();
    assert_eq!(said, ["0", "823", "1k", "14.6k", "129.5k", "129.6k", "400k", "1000k", "1m", "1.4m"]);
}

/// A member's /context reply, of `model`, 129.5k used of `window` ("400k").
pub(super) fn context_table(model: &str, window: &str) -> String {
    format!(
        "## Context Usage\n\n**Model:** {model}  \n**Tokens:** 129.5k / {window} (32%)\n\n### Estimated usage by category\n\n\
        | Category | Tokens | Percentage |\n|----------|--------|------------|\n| Messages | 114.3k | 28.6% |\n| Free space | 237.5k | 59.4% |\n"
    )
}

/// The list said a turn's end's size (the model's largest),
/// the table its own /context's, and a table of the model before a
/// /model stayed: the list, the card and the table now say one size, of
/// the model it runs, in one form; the terminal's Context panel here,
/// tern's in tsp's tests.
#[test]
fn a_members_context_size_is_its_own_context_tables_for_the_model_it_runs() {
    let init = |model: &str| AgentEvent::Init(crate::runtime::agents::Init { model: model.into(), ..Default::default() });
    let end = |app: &mut App, window| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window, error: String::new(), retry: Never });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let dir = tempfile::tempdir().unwrap();
    // a turn's end says 1m for each; its context 0 (unknown) takes the table's
    for (model, window, said, context) in
        [("claude-fable-5-2", 1_000_000, "1m", 0), ("claude-opus-5-5", 400_000, "400k", 129_500), ("claude-sonnet-5-5", 200_000, "200k", 129_500)]
    {
        let mut app = app();
        app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        app.agent_event(0, init(model));
        end(&mut app, 1_000_000);
        app.agents[0].context = context;
        app.agents[0].context_asked = true;
        app.agent_event(0, AgentEvent::Text(context_table(model, said)));
        end(&mut app, 1_000_000);
        let size = format!("129.5k of {said}");
        assert_eq!((app.agents[0].window, super::of_window(&app.agents[0])), (window, size.clone()), "{model}");
        assert!(super::context_words(&app.agents[0]).contains(&format!("({size} tokens)")), "{model}");
        app.submit("/context");
        let s = draw(&mut app);
        assert!(s.contains(&format!("@alice  {size}")) && s.contains(&format!("{size}  {model}")), "{model}: {s}");
    }
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    app.agent_event(0, init("claude-opus-5-5"));
    app.agents[0].context_asked = true;
    app.agent_event(0, AgentEvent::Text(context_table("claude-opus-5-5", "400k")));
    // a restart has it from the kept table once the model is known
    let kept = kept_usages(&app.paths, &["alice".into()]);
    assert_eq!(kept.len(), 1);
    // /model: the table of the model before is not shown, nor kept, and the
    // size is unknown, not the model before's, until a turn's end gives it
    app.agent_event(0, AgentEvent::Model("claude-fable-5-2".into()));
    assert!(app.usages.is_empty() && kept_usages(&app.paths, &["alice".into()]).is_empty());
    assert_eq!(app.agents[0].window, 0);
    app.submit("/context");
    let s = draw(&mut app);
    assert!(!s.contains("400k") && !s.contains("claude-opus-5-5"), "{s}");
    end(&mut app, 1_000_000);
    assert_eq!(app.agents[0].window, 1_000_000);
    // after a restart: the kept table of its model gives the size, one of
    // another model goes ("[1m]" is the same model, an init with no model
    // is no other)
    for (model, window, has) in [("claude-opus-5-5[1m]", 400_000, true), ("", 400_000, true), ("claude-fable-5-2", 0, false)] {
        let mut app = super::tests::app();
        app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
        std::fs::write(context_file(&app.paths, "alice"), context_table("claude-opus-5-5", "400k")).unwrap();
        app.usages = kept.clone();
        app.agent_event(0, init(model));
        assert_eq!((app.agents[0].window, app.usages.contains_key("alice")), (window, has), "{model}");
    }
}

#[test]
fn a_turn_the_member_starts_itself_shows_it_working_until_its_end() {
    let mut app = app();
    app.agents[0].status = Status::Idle;
    // Claude Code's own turn on a background shell's end: no send started it
    app.agent_event(0, AgentEvent::Thinking("The tests ended.".into()));
    assert!(app.agents[0].status == Status::Working && app.agents[0].since.is_some());
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].status == Status::Idle);
}

#[test]
fn uses_lists_the_commands_used_most_first_then_those_never_used() {
    let mut app = app();
    app.submit("/context @nobody");
    app.submit("/context @nobody");
    // a message and an unknown word are not commands
    app.submit("hello all");
    app.submit("/nosuch");
    app.submit("/uses");
    let said = shown(&app).last().cloned().unwrap_or_default();
    let (used, never) = said.split_once("\nNever used: ").unwrap();
    assert_eq!(used, "Used: /context 2 · /uses 1");
    assert!(never.starts_with("/task, /assign, "), "{never}");
    assert!(!never.contains("/context") && !never.contains("/uses"), "{never}");
}

#[test]
fn the_same_call_with_the_same_result_three_times_is_a_loop_its_hook_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    let call = |app: &mut App, id: &str, cmd: &str, out: &str| {
        tool(app, id, cmd);
        app.agent_event(0, AgentEvent::ToolResult { id: id.into(), is_error: true, text: out.into() });
    };
    let event = serde_json::json!({ "tool_name": "Bash", "tool_input": { "command": "cargo test" } }).to_string();
    let refused = |app: &App| crate::rules::hook(&app.paths.data, Some("alice"), &event).is_some();
    call(&mut app, "1", "cargo test", "FAILED");
    call(&mut app, "2", "cargo test", "FAILED");
    // collab's own tools neither count nor break the run
    app.agent_event(0, AgentEvent::ToolUse { id: "q".into(), name: "mcp__collab__read".into(), input: serde_json::json!({}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "q".into(), is_error: false, text: "news".into() });
    assert!(!app.agents[0].looping() && !refused(&app));
    call(&mut app, "3", "cargo test", "FAILED");
    assert!(app.agents[0].looping() && refused(&app));
    assert!(shown(&app).iter().any(|s| s.starts_with("@alice made the same Bash call 3 times")));
    // the refusal is another result: the loop is forgotten
    call(&mut app, "4", "cargo test", "collab's rule: you made this Bash call 3 times");
    assert!(!app.agents[0].looping() && !refused(&app));
    // the same call with another result is no loop; other digits are no other result
    call(&mut app, "5", "cargo test", "FAILED");
    call(&mut app, "6", "cargo test", "FAILED");
    call(&mut app, "7", "cargo test", "ok");
    assert!(!app.agents[0].looping());
    call(&mut app, "8", "cargo test", "FAILED in 0.41s");
    call(&mut app, "9", "cargo test", "FAILED in 0.38s");
    call(&mut app, "10", "cargo test", "FAILED in 0.40s");
    assert!(app.agents[0].looping() && refused(&app));
    // a loop kept by an earlier run of collab: its refusal forgets it
    let mut app = super::tests::app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    assert!(refused(&app));
    call(&mut app, "1", "cargo test", "collab's rule: you made this Bash call 3 times");
    assert!(!refused(&app));
}

#[test]
fn split_credentials_are_hidden_before_text_and_after_interruption() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice", "bob"]);
    app.paths.data = dir.path().to_path_buf();
    for (member, piece) in [(0, "before gh"), (0, "p_fixture"), (1, "other member"), (0, "0123456789abcdef"), (0, " after")] {
        app.agent_event(member, AgentEvent::Delta(piece.into()));
        assert!(app.entries.iter().all(|e| !e.text.contains("fixture") && !e.detail.contains("fixture")));
        app.keep().unwrap();
        assert!(!std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap().contains("fixture"));
    }
    app.agent_event(0, AgentEvent::Delta(" and Bearer somepartial".into()));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.entries.iter().any(|e| e.text == "before ghp_…[secret] after and Bearer …[secret]" && e.text == e.detail));
    assert!(app.entries.iter().any(|e| e.text == "other member"));
    app.keep().unwrap();
    let saved = std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap();
    assert!(saved.contains(secrets::HIDDEN) && !saved.contains("fixture") && !saved.contains("somepartial"));
}

#[test]
fn the_final_text_cannot_restore_a_credentials_interrupted_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    // ACP flushes the whole text before it reports the interrupted turn.
    for event in [
        AgentEvent::Delta("before and Bear".into()),
        AgentEvent::Delta("er somepartial".into()),
        AgentEvent::Text("before and Bearer somepartial".into()),
        AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never },
    ] {
        app.agent_event(0, event);
        assert!(app.entries.iter().all(|e| !e.text.contains("somepartial") && !e.detail.contains("somepartial")));
        app.keep().unwrap();
        assert!(!std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap().contains("somepartial"));
    }
    assert!(app.entries.iter().any(|e| e.text == "before and Bearer …[secret]" && e.text == e.detail));
}

#[test]
fn a_discarded_attempt_cannot_carry_mask_state_into_a_retry() {
    use agents::ApiAttempt::{Begin, Commit, Discard};
    let mut app = app();
    app.agent_event(0, AgentEvent::ApiAttempt(Begin));
    app.agent_event(0, AgentEvent::Delta("key ghp_fixture".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(Discard(None)));
    app.agent_event(0, AgentEvent::ApiAttempt(Begin));
    app.agent_event(0, AgentEvent::Delta("retry0123456789 succeeded".into()));
    assert_eq!(app.entries.last().unwrap().text, "retry0123456789 succeeded");
    app.agent_event(0, AgentEvent::Text("retry0123456789 succeeded".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(Commit));
    assert!(app.entries.iter().all(|e| !e.text.contains("fixture") && !e.detail.contains("fixture")));
}

#[test]
fn a_key_in_a_call_its_result_or_a_members_text_is_hidden_on_screen() {
    let key = "ghp_0123456789abcdefABCDEF0123456789abcd";
    let mut app = app();
    tool(&mut app, "1", &format!("GH_TOKEN={key} gh pr list"));
    // what it does, on its tray card and the bar
    assert_eq!(app.agents[0].doing.as_deref(), Some("Bash GH_TOKEN=ghp_…[secret] gh pr list"));
    app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: false, text: format!("token: {key}") });
    let e = app.entries.last().unwrap();
    assert!(e.text.contains("GH_TOKEN=ghp_…[secret]") && !e.detail.contains(key), "{} {}", e.text, e.detail);
    assert!(e.detail.ends_with("token: ghp_…[secret]"), "{}", e.detail);
    // a member's text: its deltas, then the whole, which hides it
    app.agent_event(0, AgentEvent::Delta(format!("it is {key}")));
    app.agent_event(0, AgentEvent::Text(format!("it is {key}")));
    let e = app.entries.last().unwrap();
    assert_eq!((e.text.as_str(), e.detail.as_str()), ("it is ghp_…[secret]", "it is ghp_…[secret]"));
    // a key a member writes into a file: its diff's lines
    let dir = tempfile::tempdir().unwrap();
    let input = serde_json::json!({ "file_path": dir.path().join(".env").to_str().unwrap(), "content": format!("A=1\nGH_TOKEN={key}\n") });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Write".into(), input });
    let e = app.entries.last().unwrap();
    assert!(e.diff.iter().any(|(_, l)| l == "GH_TOKEN=ghp_…[secret]") && e.diff.iter().all(|(_, l)| !l.contains(key)), "{:?}", e.diff);
    // the person's own message keeps its detail, for taking it back
    let ix = app.entry("you", None, Kind::Mine, format!("@bob use {key}"), format!("@bob use {key}"));
    assert_eq!((app.entries[ix].text.as_str(), app.entries[ix].detail.contains(key)), ("@bob use ghp_…[secret]", true));
}

/// A part its member works on, from its spend in all at `since`.
fn working(who: &str, since: f64, paid: (Paid, u32)) -> Part {
    let mut part = Part::new(who, since, paid, 0);
    part.waits = None;
    part
}

/// A login answer queued before its process ended (stopped, killed,
/// replaced) does not change the member's route; its live process's does.
#[test]
fn an_ended_process_s_login_answer_changes_nothing() {
    use std::sync::{Arc, atomic::AtomicBool};
    let mut app = app();
    app.agent_event(0, AgentEvent::Login(Paid::Plan, Arc::new(AtomicBool::new(true))));
    assert_eq!(app.agents[0].login, Paid::Unknown);
    app.agent_event(0, AgentEvent::Login(Paid::Api, Arc::new(AtomicBool::new(false))));
    assert_eq!(app.agents[0].login, Paid::Api);
    app.agent_event(0, AgentEvent::Login(Paid::Plan, Arc::new(AtomicBool::new(true))));
    assert_eq!(app.agents[0].login, Paid::Api);
}

#[test]
fn a_held_task_past_three_times_the_median_cost_tells_its_owner_once() {
    let mut app = app();
    for n in 1..=6 {
        app.hub.add_task(&format!("t{n}"), "bob", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    app.hub.write(|s| s.claim(6, "alice", &mut String::new())).unwrap();
    // on a plan, as the tasks weighed
    app.agents[0].init = Some(agents::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = Paid::Plan;
    app.delivery.claims.insert(6, Claim { owner: Some(working("alice", 0.5, (Paid::Plan, 0))), ..Claim::default() });
    let end =
        |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    let told = |app: &App| {
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
        out.lines().skip(1).map(str::to_owned).collect::<Vec<_>>()
    };
    // four finished tasks are too few to know a median
    for id in 1..=4 {
        app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, Some("plan")).unwrap();
    }
    end(&mut app, 9.0);
    assert!(told(&app).is_empty());
    app.hub.add_metric(5, SYSTEM, "cost", 2.0, Some("$"), None, Some("plan")).unwrap();
    // $2.50 since the claim is under 3 × $1
    end(&mut app, 3.0);
    assert!(told(&app).is_empty() && app.agents[0].over.is_empty());
    end(&mut app, 4.0);
    end(&mut app, 5.0);
    let told = told(&app);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("@alice: task 6 has cost $3.50, more than 3 times a finished task's median ($1.00)"), "{told:?}");
    // what the tray card says: its last cost
    assert_eq!(app.agents[0].over, [(6, 4.5)]);
}

/// A task's cost row and card say how its owner paid, as at its claim
/// and at each turn end after: a change on the way is mixed.
#[test]
fn a_task_s_cost_says_how_it_was_paid() {
    let (plan, key) = (Some("none"), Some("ANTHROPIC_API_KEY"));
    // a retention cut after the claim: none, one that folded no request of
    // alice's, one that folded hers from before the claim, one that folded
    // a request of hers in the span; only the last takes the tokens, never
    // the dollars, which are the turns' spend
    let (none, others, hers, openai) = (0, 1, 2, 3);
    for (ways, note, words, cut) in [
        (&[plan, plan][..], "plan", false, none),
        (&[key, key], "api", false, none),
        (&[plan, key], "mixed", true, none),
        (&[plan, key, plan], "mixed", true, none),
        // a Claude member before its init: not known, no note
        (&[None, plan], "NULL", false, none),
        (&[plan, plan], "plan", false, others),
        (&[plan, plan], "plan", false, hers),
        (&[key, key], "api", false, hers),
        (&[plan, key], "mixed", true, hers),
        (&[plan, plan], "plan", false, openai),
        (&[plan, key], "mixed", true, openai),
    ] {
        let mut app = App::offline(&["alice"]);
        app.hub.add_task("t", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
        // "none" with a subscription's login
        let pays = |app: &mut App, way: Option<&str>| {
            app.agents[0].init = way.map(|s| agents::Init { key_source: s.into(), ..Default::default() });
            app.agents[0].login = Paid::Plan;
        };
        let end =
            |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
        let notice = |app: &mut App, kind: &str| {
            let body = format!("@alice {kind} task 1");
            let id = app.hub.notice_to(kind, &body, None, About::of("alice", Some(1), None)).unwrap();
            app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about: About::of("alice", Some(1), None) });
        };
        pays(&mut app, ways[0]);
        end(&mut app, 1.0);
        notice(&mut app, "claim");
        for (n, &way) in ways[1..].iter().enumerate() {
            pays(&mut app, way);
            end(&mut app, 2.0 + n as f64);
        }
        if cut != none {
            app.hub.write(|s| s.exec("INSERT INTO openai_retention_state VALUES (1, 1, NOW())")).unwrap();
            let name = if cut == others { "bob" } else { "alice" };
            let last = if cut == openai { "NOW()" } else { "NOW() - INTERVAL '1 day'" };
            let row = format!("INSERT INTO openai_spend_summary VALUES ('b', '{name}', 'm', false, false, 1, 1, 1, 1, {last})");
            app.hub.write(|s| s.exec(&row)).unwrap();
            app.hub.load_api_spend().unwrap();
        }
        notice(&mut app, "done");
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT note FROM metrics WHERE name = 'cost'", 10_000, &mut out)).unwrap();
        assert_eq!(out.lines().nth(1).unwrap_or_default().trim(), note, "{ways:?} {cut}: {out}");
        let card = &app.entries.last().unwrap().text;
        assert!(card.contains(" · $"), "{ways:?} {cut}: {card}");
        assert_eq!(card.contains(" · plan + API"), words, "{ways:?}: {card}");
        assert!(!card.contains("mixed"), "{card}");
        assert_eq!(card.ends_with(" · tokens unknown"), cut == openai, "{ways:?} {cut}: {card}");
        if cut == openai {
            let mut out = String::new();
            app.hub.read(|s| s.query("SELECT name FROM metrics WHERE name LIKE 'tokens_%' OR name = 'requests'", 10_000, &mut out)).unwrap();
            assert_eq!(out.lines().count(), 1, "{ways:?}: {out}");
        }
    }
}

/// A member's spend is weighed by the median of the tasks paid as it
/// pays now: not the rows from before collab kept that, not a member's
/// own `cost` metric, and nothing while how it pays is not known.
#[test]
fn a_budget_weighs_a_member_by_the_tasks_paid_as_it_pays() {
    let mut app = App::offline(&["alice"]);
    for n in 1..=21 {
        app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    for id in 1..=5 {
        app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, None).unwrap();
        app.hub.add_metric(id + 5, SYSTEM, "cost", 1.0, Some("$"), None, Some("plan")).unwrap();
        app.hub.add_metric(id + 10, "bob", "cost", 1.0, Some("$"), None, Some("api")).unwrap();
    }
    for id in 16..=19 {
        app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, Some("api")).unwrap();
    }
    app.hub.write(|s| s.claim(21, "alice", &mut String::new())).unwrap();
    let end =
        |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    let told = |app: &App| {
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
        out.lines().count() - 1
    };
    // not known how it pays: no median
    end(&mut app, 10.0);
    assert_eq!(told(&app), 0);
    // on a key, as at its claim: four of collab's rows paid so are too few
    app.agents[0].init = Some(agents::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
    let paid = app.paid_now("alice");
    app.delivery.claims.insert(21, Claim { owner: Some(working("alice", 0.0, paid)), ..Claim::default() });
    end(&mut app, 10.5);
    assert_eq!(told(&app), 0);
    app.hub.add_metric(20, SYSTEM, "cost", 1.0, Some("$"), None, Some("api")).unwrap();
    end(&mut app, 11.0);
    assert_eq!(told(&app), 1);
}

/// A held task with a part paid another way than its owner pays now is
/// weighed by no median: a plan's $10 estimate and a key's $0.10 are no
/// one sum. Its owner moved in it, or took it from one on a
/// plan.
#[test]
fn a_held_task_paid_two_ways_is_over_no_budget() {
    for (moved, earlier, told) in [(true, None, 0), (false, Some(Paid::Plan), 0), (false, Some(Paid::Api), 1)] {
        let mut app = App::offline(&["alice"]);
        for n in 1..=6 {
            app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
        }
        for id in 1..=5 {
            app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, Some("api")).unwrap();
        }
        app.hub.write(|s| s.claim(6, "alice", &mut String::new())).unwrap();
        let pays = |app: &mut App, s: &str| app.agents[0].init = Some(agents::Init { key_source: s.into(), ..Default::default() });
        let end =
            |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
        // how it pays at its claim
        pays(&mut app, if moved { "none" } else { "ANTHROPIC_API_KEY" });
        end(&mut app, 0.0);
        let at = app.delivery.paying["alice"];
        let earlier_cost = if earlier.is_some() { 10.0 } else { 0.0 };
        app.delivery.claims.insert(6, Claim { owner: Some(working("alice", 0.0, at)), earlier: earlier_cost, paid: earlier, ..Claim::default() });
        // on a key now, $10.10 in all past 3 × $1
        pays(&mut app, "ANTHROPIC_API_KEY");
        end(&mut app, if moved { 10.1 } else { 0.1 });
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
        assert_eq!(out.lines().count() - 1, told, "moved {moved}, earlier {earlier:?}: {out}");
    }
}

/// A finished task's route is collab's last cost row's, warm and read
/// again: one with no route known after one on a key is in no median; a
/// member's own row changes nothing.
#[test]
fn a_task_s_route_is_collab_s_last_cost_row_s() {
    let app = App::offline(&["alice"]);
    app.hub.add_task("t", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    let paid = |app: &App| {
        let warm = app.hub.measured(|all| all.iter().find(|m| m.name == "cost").and_then(|m| m.paid)).unwrap();
        let mut all = Vec::new();
        app.hub.read(|s| s.metrics(&mut all)).unwrap();
        let read = all.iter().find(|m| m.name == "cost").and_then(|m| m.paid);
        assert_eq!(warm, read);
        warm
    };
    app.hub.add_metric(1, SYSTEM, "cost", 1.0, Some("$"), None, Some("api")).unwrap();
    assert_eq!(paid(&app), Some((Paid::Api, 1.0)));
    app.hub.add_metric(1, "bob", "cost", 9.0, Some("$"), None, Some("plan")).unwrap();
    assert_eq!(paid(&app), Some((Paid::Api, 1.0)));
    app.hub.add_metric(1, SYSTEM, "cost", 2.0, Some("$"), None, None).unwrap();
    assert_eq!(paid(&app), None);
    app.hub.add_metric(1, "bob", "cost", 9.0, Some("$"), None, Some("api")).unwrap();
    assert_eq!(paid(&app), None);
}

/// A Claude member's API dollars are its turns' that paid the API as they
/// started and as they ended, apart from the rest, and outlive a restart
/// and a turn on another provider: a turn whose route is not known as it
/// starts, or changes in it, adds none; a new session's spend after a
/// restart adds only what it spent.
#[test]
fn a_claude_member_s_api_dollars_are_kept_apart_across_a_restart() {
    use std::sync::{Arc, atomic::AtomicBool};
    let init = |app: &mut App, s: &str| app.agent_event(0, AgentEvent::Init(agents::Init { key_source: s.into(), ..Default::default() }));
    let login = |app: &mut App, paid| app.agent_event(0, AgentEvent::Login(paid, Arc::new(AtomicBool::new(false))));
    let start = |app: &mut App| {
        app.agents[0].status = Status::Idle;
        app.tell(0, 0, "[collab] go on".into());
    };
    let end =
        |app: &mut App, cost| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    let shown = |app: &App| {
        let members: Vec<&Agent> = app.agents.iter().collect();
        (app.spend_member_value(&app.agents[0]), claude_api_line(&members))
    };
    let mut app = App::offline(&["alice"]);
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    // its first turn starts before its init: no route known
    start(&mut app);
    init(&mut app, "none");
    end(&mut app, 1.0);
    // its login check says the API late, in its next turn: that turn
    // started Unknown and adds none
    start(&mut app);
    login(&mut app, Paid::Api);
    end(&mut app, 2.0);
    // newly on the API: its $2.00 from before are not the API's
    assert_eq!(shown(&app), ("$0.00 API".into(), "Claude API · $0.00".into()));
    // the API as it starts and ends: its $1.50
    start(&mut app);
    end(&mut app, 3.5);
    let before = shown(&app);
    assert_eq!(before, ("$1.50 API".into(), "Claude API · $1.50".into()));
    // the plan and the API again in one turn: none
    start(&mut app);
    login(&mut app, Paid::Plan);
    login(&mut app, Paid::Api);
    end(&mut app, 4.0);
    assert_eq!(shown(&app), ("$1.50 API".into(), "Claude API · $1.50".into()));
    // a turn on another provider writes NULL, and the Claude total holds
    app.agents[0].harness = harness::Kind::OpenAi;
    start(&mut app);
    end(&mut app, 4.0);
    app.agents[0].harness = harness::Kind::Claude;
    assert_eq!(app.hub.write(|s| s.turn_api("alice")).unwrap(), 1.5);
    // a turn from before the column has NULL, which counts 0
    app.hub.write(|s| s.add_turn("bob", 9.0, 0.0, 0, [0; 4], None, None, None, false)).unwrap();
    assert_eq!(app.hub.write(|s| s.turn_api("bob")).unwrap(), 0.0);
    // all of it on the API: the API's alone
    let mut all = Agent::new("carol", app.paths.root.clone(), None, None);
    all.carry(&[(4.0, 0)], Some(0.0));
    all.api_spent = 4.0;
    all.reported_usd = Some(4.0);
    all.init = Some(agents::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() });
    assert_eq!(app.spend_member_value(&all), "$4.00 API");
    // collab starts again, as its start reads a member back; its resumed
    // session reports from the session's start, the $4.00 included
    let hub = app.hub.clone();
    let mut app = App::offline(&["alice"]);
    app.hub = hub;
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    let (turns, base, api) =
        app.hub.write(|s| stoolap::Result::Ok((s.turns("alice", agents::CONTEXTS)?, s.turn_cost("alice", None)?.0, s.turn_api("alice")?))).unwrap();
    app.agents[0].carry(&turns, base);
    app.agents[0].api_spent = api;
    // its route not known yet: no API dollars on its row
    assert_eq!(shown(&app), ("login not known".into(), "Claude API · usage not reported".into()));
    // its new process's first turn starts before its init: none, though
    // its end starts the compaction asked in it, on the key; the next turn
    // on its key adds its $1.00
    start(&mut app);
    init(&mut app, "ANTHROPIC_API_KEY");
    app.agents[0].compact().unwrap();
    end(&mut app, 5.0);
    assert!(app.agents[0].compacting);
    assert_eq!(shown(&app), ("$1.50 API".into(), "Claude API · $1.50".into()));
    end(&mut app, 5.0);
    start(&mut app);
    end(&mut app, 6.0);
    assert_eq!(shown(&app), ("$2.50 API".into(), "Claude API · $2.50".into()));
    // back on the plan between turns: the plan's turn adds none
    init(&mut app, "none");
    login(&mut app, Paid::Plan);
    start(&mut app);
    end(&mut app, 7.0);
    // on the plan its row names the plan and no dollars
    assert_eq!(shown(&app), ("Claude plan".into(), "Claude API · $2.50".into()));
    // on the API again: the kept dollars come back
    init(&mut app, "ANTHROPIC_API_KEY");
    assert_eq!(shown(&app), ("$2.50 API".into(), "Claude API · $2.50".into()));
    // a wrapper pick is not a Claude member: no route, no dollars
    app.agents[0].harness = harness::Kind::Wrapper;
    assert_eq!(app.spend_member_value(&app.agents[0]), "login not known");
}

/// The Claude recaps' cost is a line of its own in Spend's Claude section
/// on the API, as Spend opens; on a plan, the plan's, as a member's is.
#[test]
fn spend_shows_the_claude_recaps_on_the_api_alone() {
    use std::sync::{Arc, atomic::AtomicBool};
    let lines = |app: &App| {
        let members: Vec<&Agent> = app.agents.iter().collect();
        let [_, (_, claude), _] = app.spend_sections(&members);
        claude.into_iter().map(|l| if let SpendLine::Text { key, text, .. } = l { format!("{key}: {text}") } else { String::new() }).collect::<Vec<_>>()
    };
    let mut app = App::offline(&["alice"]);
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    app.agent_event(0, AgentEvent::Init(agents::Init { key_source: "ANTHROPIC_API_KEY".into(), ..Default::default() }));
    app.open_spend();
    assert!(!lines(&app).iter().any(|l| l.starts_with("claude-recaps")), "{:?}", lines(&app));
    // a recap on the plan first: none of its cost is the API's
    app.hub.write(|s| s.add_recap(0.5, [1, 1_100, 0, 40], Some(false), harness::Kind::Claude.provider())).unwrap();
    app.panel = None;
    app.open_spend();
    assert!(!lines(&app).iter().any(|l| l.starts_with("claude-recaps")), "{:?}", lines(&app));
    app.hub.write(|s| s.add_recap(0.001, [1, 1_100, 0, 40], Some(true), harness::Kind::Claude.provider())).unwrap();
    app.panel = None;
    app.open_spend();
    assert!(lines(&app).contains(&"claude-recaps: Recaps · <$0.01".to_owned()), "{:?}", lines(&app));
    app.hub.write(|s| s.add_recap(0.03, [1, 1_100, 0, 40], Some(true), harness::Kind::Claude.provider())).unwrap();
    app.hub.write(|s| s.add_recap(0.02, [1, 1_100, 0, 40], Some(true), harness::Kind::Claude.provider())).unwrap();
    // read as Spend opens
    app.panel = None;
    app.open_spend();
    assert!(lines(&app).contains(&"claude-recaps: Recaps · $0.05".to_owned()), "{:?}", lines(&app));
    // on the plan: no dollars
    app.agent_event(0, AgentEvent::Init(agents::Init { key_source: "none".into(), ..Default::default() }));
    app.agent_event(0, AgentEvent::Login(Paid::Plan, Arc::new(AtomicBool::new(false))));
    assert!(!lines(&app).iter().any(|l| l.starts_with("claude-recaps")), "{:?}", lines(&app));
}

/// When a task's earlier owner's part ends, in a_task_given_back_* .
#[derive(Clone, Copy, Debug, PartialEq)]
enum Handoff {
    /// It gives the task back between turns.
    Idle,
    /// It gives it back in a turn that ends before the new owner's claim.
    InTurn,
    /// Its turn ends after the new owner's done turn.
    Late,
    /// collab restarts before its turn ends.
    Restart,
    /// It is removed before its turn ends.
    Removed,
    /// Its process ends after the new owner's done turn, with no turn end.
    Exited,
    /// It is on a plan with no dollars for its part.
    Plan,
}

/// alice holds task 6 for $1 and gives it back; bob, who spent $300 on
/// other work, claims it and finishes it for $1.50; alice then spends
/// $48 on other work. `restart` restarts collab after the give-back
/// (1) or after bob's claim (2). Returns the done card's last line, the
/// task's cost rows and the budget notices.
fn handoff(how: Handoff, restart: u8) -> (String, Vec<f64>, usize) {
    let mut app = App::offline(&["alice", "bob"]);
    for n in 1..=6 {
        app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    for id in 1..=5 {
        app.hub.add_metric(id, SYSTEM, "cost", 1.0, Some("$"), None, None).unwrap();
    }
    // a member's own measurement of the name collab keeps parts by: no
    // part of the task's cost, at a start either
    app.hub.add_metric(6, "alice", "cost_part", 50.0, Some("$"), None, None).unwrap();
    if how == Handoff::Plan {
        app.agents[0].harness = harness::Kind::OpenAi;
    }
    let end = |app: &mut App, i: usize, cost| {
        app.agents[i].status = Status::Idle;
        app.agent_event(i, AgentEvent::TurnEnd { is_error: false, cost: Some(cost), window: 0, error: String::new(), retry: Never });
    };
    // kept, as the server does, and shown; apart in time from the turns
    let notice = |app: &mut App, kind: &str, who: &str| {
        let body = format!("@{who} {kind} task 6");
        thread::sleep(Duration::from_millis(5));
        let id = app.hub.notice_to(kind, &body, None, About::of(who, Some(6), None)).unwrap();
        app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about: About::of(who, Some(6), None) });
        thread::sleep(Duration::from_millis(5));
    };
    let restarted = |app: &mut App| {
        (app.delivery.claims, app.delivery.given, app.delivery.due) = Default::default();
        app.reclaim();
    };
    let alice = if how == Handoff::Plan { 1.0 } else { 2.0 };
    end(&mut app, 0, 1.0);
    end(&mut app, 1, 300.0);
    app.hub.write(|s| s.claim(6, "alice", &mut String::new())).unwrap();
    notice(&mut app, "claim", "alice");
    if how == Handoff::Idle {
        end(&mut app, 0, alice);
    } else {
        app.agents[0].status = Status::Working;
    }
    app.hub.write(|s| s.hand_off(6, "alice", "handoff", &mut String::new())).unwrap();
    notice(&mut app, "drop", "alice");
    match how {
        Handoff::InTurn | Handoff::Plan => end(&mut app, 0, alice),
        Handoff::Restart => restarted(&mut app),
        Handoff::Removed => app.remove("alice"),
        Handoff::Idle | Handoff::Late | Handoff::Exited => {}
    }
    if restart == 1 {
        restarted(&mut app);
    }
    app.hub.write(|s| s.claim(6, "bob", &mut String::new())).unwrap();
    notice(&mut app, "claim", "bob");
    if restart == 2 {
        restarted(&mut app);
    }
    app.agents[1].status = Status::Working;
    notice(&mut app, "done", "bob");
    end(&mut app, 1, 301.5);
    if matches!(how, Handoff::Late | Handoff::Exited) {
        // the done waits for alice's part
        assert!(!app.entries.last().unwrap().text.contains('$'), "{}", app.entries.last().unwrap().text);
        if how == Handoff::Late {
            end(&mut app, 0, alice);
        } else {
            app.agent_event(0, AgentEvent::Exited);
        }
    }
    // alice's spend after it is not the task's
    end(&mut app, 0, 50.0);
    // nothing waits for ever
    assert!(app.delivery.given.is_empty() && app.delivery.due.is_empty(), "{how:?} {restart}");
    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT body FROM messages WHERE kind = 'budget'", 10_000, &mut out)).unwrap();
    let card = app.entries.last().unwrap().text.lines().last().unwrap_or_default().to_owned();
    let cost = app.hub.measured(|all| all.iter().filter(|m| m.name == "cost" && m.task == 6).flat_map(|m| m.values.clone()).collect()).unwrap();
    (card, cost, out.lines().count() - 1)
}

#[test]
fn a_task_given_back_and_taken_by_another_costs_each_owners_part() {
    for how in [Handoff::Idle, Handoff::InTurn, Handoff::Late] {
        // no restart, one before bob's claim, one while bob holds it
        for restart in [0, 1, 2] {
            if how == Handoff::Late && restart > 0 {
                // a restart before alice's turn end is Handoff::Restart
                continue;
            }
            let (card, cost, budget) = handoff(how, restart);
            // $1 of alice's and $1.50 of bob's: not the $301.50 less $1 of
            // their totals, and under 3 × $1
            assert!(card.ends_with(" · $2.50"), "{how:?} {restart}: {card}");
            assert_eq!((cost, budget), (vec![2.5], 0), "{how:?} {restart}");
        }
    }
}

#[test]
fn a_task_given_back_with_no_price_for_its_part_has_no_cost() {
    for how in [Handoff::Restart, Handoff::Removed, Handoff::Plan, Handoff::Exited] {
        for restart in [0, 2] {
            let (card, cost, budget) = handoff(how, restart);
            assert!(!card.contains('$'), "{how:?} {restart}: {card}");
            assert_eq!((cost, budget), (vec![], 0), "{how:?} {restart}");
        }
    }
}

#[test]
fn antigravity_sign_in_help_does_not_open_an_oauth_window() {
    let mut app = app();
    app.submit("/login");
    let entry = app.entries.last().unwrap();
    for platform in ["antigravity", "claude", "openai"] {
        assert!(entry.text.contains(&format!("/login {platform}")));
    }
    app.submit("/login antigravity");
    assert!(app.sign_in.is_none());
    let hint = &app.entries.last().unwrap().text;
    assert!(hint.contains("`agy login`"));
}

#[test]
fn antigravity_model_picker_uses_the_cached_catalog_and_current_mode() {
    let mut app = app();
    let model = "google/gemini-4-hydrogen";
    app.agents[0].harness = harness::Kind::Antigravity;
    app.agents[0].model = Some(model.into());
    app.opts.permission_mode = Some("bypassPermissions".into());
    let job = Arc::new(AtomicBool::new(false));
    app.picker.external_job = Some(job.clone());
    app.handle(Ev::ExternalModels(job, Ok(vec![model.into()])));
    app.panel = Some((Panel::Model(0), app.picker_at(model)));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    for _ in 0..2 {
        term.draw(|f| app.draw(f)).unwrap();
        assert_eq!(app.picker_models().filter(|(m, _)| m == model).count(), 1);
        assert!(app.picker.external_job.is_none());
        assert!(rx.try_recv().is_err());
    }
    assert!(app.model_picker_hint(0).contains("permissions: default"));
    app.opts.permission_mode = Some("acceptEdits".into());
    assert!(app.model_picker_hint(0).contains("permissions: accept-edits"));
    let job = Arc::new(AtomicBool::new(false));
    app.picker.external_job = Some(job.clone());
    app.interrupt(&["all".into()]);
    assert!(job.load(Ordering::Acquire));
    app.handle(Ev::ExternalModels(job, Ok(vec![model.into()])));
    assert!(app.picker_models().any(|(m, label)| m == model_picker::EXTERNAL_STATUS && label.ends_with("stopped")));
}

#[test]
fn antigravity_catalog_completion_keeps_the_terminal_selection_by_model() {
    let current = "google/fixture-current";
    let next = "google/fixture-next";
    for panel in [Panel::Model(0), Panel::Members] {
        for keep in [true, false] {
            let mut app = app();
            app.agents[0].harness = harness::Kind::Antigravity;
            app.agents[0].model = Some(current.into());
            app.picker.external_models = Some(vec![current.into(), next.into()]);
            let job = Arc::new(AtomicBool::new(false));
            app.picker.external_job = Some(job.clone());
            app.panel = Some((panel, app.picker_at(current)));
            app.key(KeyEvent::from(KeyCode::Down));
            assert!(app.panel == Some((panel, app.picker_at(next))));
            let mut refreshed = vec!["google/fixture-added".into(), current.into()];
            if keep {
                refreshed.insert(0, next.into());
            }
            app.handle(Ev::ExternalModels(job, Ok(refreshed)));
            let expected = if keep { next } else { current };
            assert!(app.panel == Some((panel, app.picker_at(expected))));
            app.key(KeyEvent::from(KeyCode::Enter));
            assert_eq!(app.agents[0].model.as_deref(), Some(expected));
        }
    }
}

#[cfg(not(windows))]
#[test]
fn antigravity_unchanged_and_failed_refreshes_keep_rows_and_selection() {
    let first = "google/gemini-4-hydrogen";
    let second = "google/fixture-pro";
    for panel in [Panel::Model(0), Panel::Members] {
        let mut app = app();
        app.picker.external_models = Some(vec![first.into(), second.into()]);
        let job = Arc::new(AtomicBool::new(false));
        app.picker.external_job = Some(job.clone());
        app.panel = Some((panel, app.picker_at(second)));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
        let before = term.draw(|f| app.draw(f)).unwrap().buffer.clone();
        assert!(!app.picker_models().any(|(m, _)| m == model_picker::EXTERNAL_STATUS));

        // An unchanged refresh moves zero cells and keeps the selected row.
        app.handle(Ev::ExternalModels(job, Ok(vec![first.into(), second.into()])));
        let after = term.draw(|f| app.draw(f)).unwrap().buffer.clone();
        assert_eq!(before, after);
        assert!(app.panel == Some((panel, app.picker_at(second))));

        // A timed-out or failed refresh keeps the previous models and selection while adding the error row.
        for err in ["Antigravity: model query timed out", "Antigravity: agy could not list models"] {
            let job = Arc::new(AtomicBool::new(false));
            app.picker.external_job = Some(job.clone());
            app.handle(Ev::ExternalModels(job, Err(err)));
            let rows: Vec<_> = app.picker_models().collect();
            assert!(rows.iter().any(|(m, _)| m == first) && rows.iter().any(|(m, _)| m == second), "{rows:?}");
            assert!(rows.contains(&(model_picker::EXTERNAL_STATUS.into(), err.into())), "{rows:?}");
            assert!(app.panel == Some((panel, app.picker_at(second))));
        }

        // A later successful refresh clears the error row again.
        let job = Arc::new(AtomicBool::new(false));
        app.picker.external_job = Some(job.clone());
        app.handle(Ev::ExternalModels(job, Ok(vec![first.into(), second.into()])));
        assert!(!app.picker_models().any(|(m, _)| m == model_picker::EXTERNAL_STATUS));
    }
}

#[cfg(unix)]
#[test]
fn startup_preloads_antigravity_catalog_without_blocking_and_obeys_stop_and_close() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let write_script = |name: &str, body: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    };

    // Missing agy is silent on the stream and shows the exact status row in the picker.
    let mut missing = app();
    let (tx, rx) = mpsc::channel();
    missing.tx = Some(tx);
    let entries_before = missing.entries.len();
    missing.query_external_models_with(dir.path().join("missing-agy").into_os_string().into());
    let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    missing.handle(ev);
    assert_eq!(missing.entries.len(), entries_before);
    assert!(missing.picker_models().any(|(m, l)| m == model_picker::EXTERNAL_STATUS && l == "Antigravity: agy is not installed"));

    // A slow startup query does not block, shows "reading models…" if opened early, and stops on begin_close.
    let marker = dir.path().join("running");
    let slow = write_script("agy-slow", &format!("#!/bin/sh\ntouch '{}'\nexec sleep 60\n", marker.display()));
    let mut early = app();
    let (hub, server) = crate::runtime::server::start(&early.paths).unwrap();
    early.hub = hub;
    let (tx, rx) = mpsc::channel();
    early.tx = Some(tx);
    early.query_external_models_with(slow.into_os_string().into());
    let startup_job = early.picker.external_job.clone().unwrap();
    early.model("@alice");
    assert!(Arc::ptr_eq(early.picker.external_job.as_ref().unwrap(), &startup_job));
    assert!(early.picker_models().any(|(m, l)| m == model_picker::EXTERNAL_STATUS && l == "Antigravity: reading models…"));
    let until = Instant::now() + Duration::from_secs(3);
    while !marker.is_file() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
    let closing = early.begin_close(server).unwrap();
    assert!(startup_job.load(Ordering::Acquire));
    closing.wait().unwrap();
    let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    early.handle(ev);

    // Preloaded at startup: the very first picker frame has the Google rows even while a refresh runs.
    let fast = write_script("agy-fast", &format!("#!/bin/sh\ncat <<'EOF'\n{}EOF\n", include_str!("../../tests/fixtures/agy-models.tsv")));
    let mut ready = app();
    let (tx, rx) = mpsc::channel();
    ready.tx = Some(tx);
    ready.query_external_models_with(fast.into_os_string().into());
    ready.handle(rx.recv_timeout(Duration::from_secs(2)).unwrap());
    assert!(ready.panel.is_none());

    // Replace with a slow refresh and open /model: frame 0 already renders the preloaded Google rows.
    let marker2 = dir.path().join("refreshing");
    let slow_refresh = write_script("agy-refresh", &format!("#!/bin/sh\ntouch '{}'\nexec sleep 60\n", marker2.display()));
    ready.query_external_models_with(slow_refresh.into_os_string().into());
    ready.panel = Some((Panel::Model(0), 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
    let first_frame = buffer_text(term.draw(|f| ready.draw(f)).unwrap().buffer, false);
    assert!(first_frame.contains("google/gemini-4-hydrogen") && first_frame.contains("google/fixture-pro"), "{first_frame}");
    assert!(!first_frame.contains("reading models"), "{first_frame}");

    // /stop cancels the in-flight refresh without wiping the preloaded Google list.
    ready.stop_named(&["all".into()]);
    ready.handle(rx.recv_timeout(Duration::from_secs(2)).unwrap());
    let rows: Vec<_> = ready.picker_models().collect();
    assert!(rows.iter().any(|(m, _)| m == "google/gemini-4-hydrogen") && rows.iter().any(|(m, _)| m == "google/fixture-pro"));
    assert!(rows.contains(&(model_picker::EXTERNAL_STATUS.into(), "Antigravity: model query stopped".into())));
}

/// Model-picker row projection, before and after dynamic catalog rows.
/// N=0 gives the setup alone for `perf stat`. Both paths get the same app.
#[test]
#[ignore]
fn model_picker_rows_cost() {
    use std::hint::black_box;
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    app.picker.external_models = Some(vec!["google/gemini-4-hydrogen".to_owned()]);
    let before = std::env::var_os("BASE").is_some();
    let n = std::env::var("N").ok().and_then(|n| n.parse::<u32>().ok()).unwrap_or(100_000);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        if before {
            let ready = app.sign_stamp.2;
            let api = app.picker.api_catalog.as_ref();
            let catalog: Vec<_> = api.into_iter().flatten().map(|m| (format!("openai/{m}"), String::new())).collect();
            let use_plan = ready && api.is_none();
            for row in model_rows(true)
                .filter(move |(m, _)| use_plan || harness::sign_in::Provider::for_model(m).is_none())
                .chain(catalog)
                .chain(app.sign_in_rows().map(|p| (format!("login:{}", p.id()), p.button().to_owned())))
            {
                black_box(row);
            }
        } else {
            for row in app.picker_models() {
                black_box(row);
            }
        }
    }
    let ended = start.elapsed() / n.max(1);
    let count = u64::from(n.max(1));
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / count, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / count);
    println!("rows: {ended:?}, {allocs} allocations, {bytes} bytes per pass");
}

/// What a shut thought's lines cost a frame: `thought_lines` of one long
/// thought (a title of WORDS words, then more) at W columns, N times.
/// N=0 gives the setup alone, for `perf stat`.
/// `cargo test --release --lib thought_line_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn thought_line_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|n| n.parse().ok()).unwrap_or(d);
    let mut app = app();
    let head = vec!["checking"; env("WORDS", 40) as usize].join(" ");
    let i = app.entry("alice", Some(0), Kind::Thinking, format!("{head}\nmore"), String::new());
    let (n, w) = (env("N", 100_000), env("W", 100) as usize);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        std::hint::black_box(app.thought_lines(&[i], None, 5, w));
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("thought_lines: {allocs} allocations, {bytes} bytes, {took:?} per call");
}

/// What scrolling an open box costs: ↓ or ↑ moves it a row, then the
/// frame after it (its buttons, its last line), 160×45. N=0 gives the
/// setup alone, for `perf stat`.
#[test]
#[ignore]
fn scroll_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = app();
    let content = (1..=400).map(|n| format!("let x{n} = {n};")).collect::<Vec<_>>().join("\n");
    let input = serde_json::json!({ "file_path": "/x/b.rs", "content": content });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Write".into(), input });
    app.sel = Some(app.entries.len() - 1);
    let key = |app: &mut App, code| app.handle(Ev::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    key(&mut app, KeyCode::Enter);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 45)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    // each ↓ moves the box a row, each ↑ back
    key(&mut app, KeyCode::Down);
    assert_eq!(app.detail.unwrap().1, 1);
    key(&mut app, KeyCode::Up);
    let n: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for i in 0..n {
        key(&mut app, if i % 2 == 0 { KeyCode::Down } else { KeyCode::Up });
        term.draw(|f| app.draw(f)).unwrap();
    }
    let took = start.elapsed() / n.max(1);
    let n = u64::from(n.max(1));
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n, (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n);
    println!("scroll: {allocs} allocations, {bytes} bytes, {took:?} per key and frame");
}

/// What a turn end's cost check costs: `costed` with CLAIMS
/// tasks claimed, none done; PENDING=1 has another member's give-back
/// wait for its turn end. N=0 gives the setup alone, for `perf stat`.
#[test]
#[ignore]
fn costed_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|n| n.parse().ok()).unwrap_or(d);
    let mut app = App::offline(&["alice", "bob"]);
    let notice = |app: &mut App, kind: &str, who: &str, task: i64| {
        let body = format!("@{who} {kind} task {task}");
        let id = app.hub.notice_to(kind, &body, None, About::of(who, Some(task), None)).unwrap();
        app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about: About::of(who, Some(task), None) });
    };
    for task in 1..=env("CLAIMS", 200) as i64 {
        notice(&mut app, "claim", if task == 1 { "bob" } else { "alice" }, task);
    }
    if env("PENDING", 0) == 1 {
        app.agents[1].status = Status::Working;
        notice(&mut app, "drop", "bob", 1);
    }
    let n = env("N", 2000);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        app.costed("alice");
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("costed: {allocs} allocations, {bytes} bytes, {took:?} per turn end");
}

/// What the metrics table costs the budget: ROWS rows, a
/// fifth of them collab's `cost` with a route; a read of them all, and
/// a turn end's budget check of a member holding a task. N=0 gives the
/// setup alone, for `perf stat`; PART picks `load` or `budget`.
#[test]
#[ignore]
fn budget_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|n| n.parse().ok()).unwrap_or(d);
    let mut app = App::offline(&["alice"]);
    let rows = env("ROWS", 100_000) as i64;
    app.hub
        .write(|s| {
            (0..rows).try_for_each(|r| {
                let (name, note) = match r % 5 {
                    0 => ("cost", Some(if r % 10 == 0 { "api" } else { "plan" })),
                    n => (["", "q6", "rows", "size", "ms"][n as usize], None),
                };
                s.add_metric(r / 5 + 1, SYSTEM, name, 1.0, Some("$"), None, note).map(drop)
            })
        })
        .unwrap();
    app.hub.add_task("t", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut String::new())).unwrap();
    app.agents[0].init = Some(agents::Init { key_source: "none".into(), ..Default::default() });
    app.agents[0].login = Paid::Plan;
    app.delivery.claims.insert(1, Claim { owner: Some(working("alice", 0.0, (Paid::Plan, 0))), ..Claim::default() });
    let n = env("N", 20);
    let load = std::env::var("PART").as_deref() == Ok("load");
    let mut all = Vec::new();
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        if load {
            all.clear();
            app.hub.read(|s| s.metrics(&mut all)).unwrap();
        } else {
            app.over_budget(0);
        }
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("{}: {allocs} allocations, {bytes} bytes, {took:?} per call", if load { "load" } else { "budget" });
}

/// Two members, alice and bob, and their tasks, for the tests of a task's
/// cost: the notices of the one acting (`me`, alice at first) kept as the
/// server keeps them and shown, apart in time from its turns.
struct Works {
    app: App,
    /// The member acting: 0 alice, 1 bob.
    me: usize,
    /// alice's spend in all.
    spent: f64,
    /// bob's.
    bob: f64,
    /// alice's spend at its first claim.
    first: Option<f64>,
}

impl Works {
    fn new(tasks: i64) -> Self {
        let app = App::offline(&["alice", "bob"]);
        for n in 1..=tasks {
            app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
        }
        Works { app, me: 0, spent: 0.0, bob: 0.0, first: None }
    }

    /// A notice of `kind` about task `id` of the one acting, kept and
    /// shown; "back" is carol's send-back, "fail" a rebase's failed check,
    /// "noop" a failed check that gave nothing back.
    fn notice(&mut self, kind: &str, id: i64) {
        let p = self.keep(kind, id);
        self.show(p);
    }

    /// The notice kept, not shown yet: it is shown after its turn ends.
    fn keep(&mut self, kind: &str, id: i64) -> Posted {
        thread::sleep(Duration::from_millis(3));
        let me = self.app.agents[self.me].name.clone();
        let (kind, about) = match kind {
            "back" => ("review", About { whom: Some(me.clone()), ..About::of("carol", Some(id), Some("review.back")) }),
            "fail" => ("check", About::of(&me, Some(id), Some("check.back"))),
            "noop" => ("check", About::of(&me, Some(id), Some("check.fail"))),
            _ => (kind, About::of(&me, Some(id), None)),
        };
        if kind == "claim" && self.me == 0 {
            self.first.get_or_insert(self.spent);
        }
        let body = format!("{kind} task {id}");
        let id = self.app.hub.notice_to(kind, &body, None, about.clone()).unwrap();
        thread::sleep(Duration::from_millis(3));
        Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about }
    }

    fn show(&mut self, p: Posted) {
        self.app.posted(p);
    }

    /// The user's /assign of task `id` to the one acting, kept and shown;
    /// `false` when it was refused and nothing was posted.
    fn assign(&mut self, id: i64) -> bool {
        self.keep_assign(id).map(|p| self.show(p)).is_some()
    }

    /// The user's /assign, kept and not shown yet; none when refused.
    fn keep_assign(&mut self, id: i64) -> Option<Posted> {
        thread::sleep(Duration::from_millis(3));
        let me = self.app.agents[self.me].name.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.app.hub.set_listener(tx);
        self.app.assign(&format!("{id} @{me}"));
        let p = rx.try_recv().ok()?;
        if self.me == 0 {
            self.first.get_or_insert(self.spent);
        }
        thread::sleep(Duration::from_millis(3));
        Some(p)
    }

    /// The `cost` kept with task `id` at its done.
    fn cost(&self, id: i64) -> Option<f64> {
        self.app.hub.measured(|all| all.iter().find(|m| m.task == id && m.name == "cost").map(|m| m.last)).unwrap()
    }

    /// Its turn starts: notices come in it.
    fn turn(&mut self) {
        self.app.agents[self.me].status = Status::Working;
    }

    /// Its turn ends with `cost` more spent and one request.
    fn end(&mut self, cost: f64) {
        let spent = if self.me == 0 { &mut self.spent } else { &mut self.bob };
        *spent += cost;
        let spent = *spent;
        self.app.agents[self.me].status = Status::Idle;
        self.app.agent_event(self.me, AgentEvent::Used([1, 10, 0, 1]));
        self.app.agent_event(self.me, AgentEvent::TurnEnd { is_error: false, cost: Some(spent), window: 0, error: String::new(), retry: Never });
    }

    /// collab starts again: it reads the parts back.
    fn restart(&mut self) {
        (
            self.app.delivery.claims,
            self.app.delivery.given,
            self.app.delivery.due,
            self.app.delivery.leaving,
            self.app.delivery.assigned,
            self.app.delivery.ended,
        ) = Default::default();
        self.app.reclaim();
    }

    /// What each task alice or bob holds or held has cost so far.
    fn costs(&self) -> Vec<(i64, f64)> {
        let spent = |p: &Part| p.spent(if p.who == "alice" { self.spent } else { self.bob });
        let given = |id| self.app.delivery.given.iter().filter(|g| g.0 == id).map(|g| spent(&g.1)).sum::<f64>();
        let mut out: Vec<_> = self.app.delivery.claims.iter().map(|(&id, c)| (id, c.earlier + c.owner.as_ref().map_or(0.0, spent) + given(id))).collect();
        out.sort_by_key(|c| c.0);
        out
    }

    /// The sum of its tasks' costs is not more than it spent since its
    /// first claim.
    fn check(&self, at: &str) {
        let sum: f64 = self.costs().iter().map(|c| c.1).sum();
        assert!(sum <= self.spent - self.first.unwrap_or(self.spent) + 1e-9, "{at}: {sum} of {} since {:?}: {:?}", self.spent, self.first, self.costs());
    }

    /// The requests in the turns each task was worked on so far.
    fn spans(&self) -> Vec<(i64, u64)> {
        let now = chrono::Utc::now();
        let mut out: Vec<_> = self
            .app
            .delivery
            .claims
            .iter()
            .map(|(&id, c)| {
                let given = self.app.delivery.given.iter().filter(|g| g.0 == id).flat_map(|g| g.1.spans_to(now));
                let all = c.spans.iter().cloned().chain(c.owner.iter().flat_map(|o| o.spans_to(now))).chain(given);
                let n = all.map(|(who, from, to)| self.app.hub.read(|s| s.turns_between(&who, from, to)).unwrap()[0]).sum::<u64>();
                (id, n)
            })
            .collect();
        out.sort_by_key(|c| c.0);
        out
    }

    /// The tasks' costs, then the same read back by a start, and the
    /// same turns of each.
    fn read_back(&mut self) -> Vec<(i64, f64)> {
        let (live, turns) = (self.costs(), self.spans());
        self.restart();
        assert_eq!(self.costs(), live.iter().copied().filter(|c| c.1 > 0.0 || self.app.delivery.claims.contains_key(&c.0)).collect::<Vec<_>>());
        assert_eq!(self.spans(), turns.iter().copied().filter(|c| c.1 > 0 || self.app.delivery.claims.contains_key(&c.0)).collect::<Vec<_>>());
        live
    }

    /// A finished task's requests, as kept with its done.
    fn requests(&self, id: i64) -> Option<f64> {
        self.app.hub.measured(|all| all.iter().find(|m| m.task == id && m.name == "requests").map(|m| m.last)).unwrap()
    }
}

/// A member holding a parent and its parts: each turn goes to the one it
/// works on, the one it claimed last not in review, and its tokens with
/// it.
#[test]
fn a_turn_goes_to_the_one_task_its_member_works_on() {
    let mut w = Works::new(3);
    for (id, cost) in [(1, 1.0), (2, 2.0), (3, 4.0)] {
        w.turn();
        w.notice("claim", id);
        w.end(cost);
        w.check("claim");
    }
    // the turn of a done is its task's; the part claimed before is next
    w.turn();
    w.notice("done", 3);
    w.end(1.0);
    w.end(3.0);
    w.turn();
    w.notice("done", 2);
    w.end(1.0);
    // then the parent
    w.end(2.0);
    w.check("parent");
    assert_eq!(w.read_back(), [(1, 3.0), (2, 6.0), (3, 5.0)]);
    // its tokens are the turns its dollars are: the claim's and the done's
    assert_eq!((w.requests(3), w.requests(2)), (Some(2.0), Some(3.0)));
}

/// A task in review takes no turn: not one with no task, not one on
/// another task; sent back, it is the one worked on again, the turn it
/// comes in too.
#[test]
fn a_task_in_review_takes_no_turn_until_it_is_sent_back() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("done", 1);
    w.end(2.0);
    // an answer, with no task worked on
    w.end(5.0);
    assert_eq!(w.costs(), [(1, 3.0)]);
    w.turn();
    w.notice("claim", 2);
    w.end(1.0);
    // sent back in a turn on task 2: that turn is task 1's
    w.turn();
    w.notice("back", 1);
    w.end(2.0);
    assert_eq!(w.costs(), [(1, 5.0), (2, 1.0)]);
    w.turn();
    w.notice("done", 1);
    w.end(1.0);
    w.end(4.0);
    w.check("review");
    assert_eq!(w.read_back(), [(1, 6.0), (2, 5.0)]);
}

/// A done and a claim in one turn: the turn is the done's, the claim's
/// task starts at its end.
#[test]
fn a_claim_in_a_done_s_turn_starts_at_its_end() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("done", 1);
    w.notice("claim", 2);
    w.end(3.0);
    assert_eq!(w.costs(), [(1, 4.0), (2, 0.0)]);
    w.end(2.0);
    assert_eq!(w.read_back(), [(1, 4.0), (2, 2.0)]);
}

/// A task given back and taken by another: its tokens are both owners'
/// turns on it, as its dollars are; read back by a start, and with the
/// new owner done before the give-back's turn ends.
#[test]
fn a_task_handed_over_keeps_each_owner_s_tokens() {
    for (restart, early) in [(false, false), (true, false), (false, true)] {
        let mut w = Works::new(1);
        w.turn();
        w.notice("claim", 1);
        w.end(1.0);
        w.turn();
        w.notice("drop", 1);
        if !early {
            w.end(2.0);
        }
        w.me = 1;
        w.turn();
        w.notice("claim", 1);
        w.end(4.0);
        if restart {
            assert_eq!(w.read_back(), [(1, 7.0)]);
        }
        w.turn();
        w.notice("done", 1);
        w.end(1.0);
        if early {
            // alice's part is not ended: no cost and no tokens yet
            assert_eq!(w.requests(1), None);
            w.me = 0;
            w.end(2.0);
        }
        // alice's claim and give-back turns, bob's claim and done turns
        assert_eq!(w.requests(1), Some(4.0), "restart {restart}, early {early}");
        let cost = w.app.hub.measured(|all| all.iter().find(|m| m.task == 1 && m.name == "cost").map(|m| m.last)).unwrap();
        assert_eq!(cost, Some(8.0));
    }
}

/// A give-back shown after its turn ended, as when the turn end comes
/// first: the task it worked on before goes on from that turn's end,
/// live and read back by a start alike.
#[test]
fn a_give_back_shown_after_its_turn_is_that_turn_s() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("claim", 2);
    w.end(2.0);
    w.turn();
    let drop = w.keep("drop", 2);
    w.end(4.0);
    w.show(drop);
    w.turn();
    w.end(8.0);
    assert_eq!(w.costs(), [(1, 9.0), (2, 6.0)]);
    assert_eq!(w.read_back(), [(1, 9.0), (2, 6.0)]);
}

/// A rebase's failed check gives a finished task back to its owner as a
/// send-back does: the one worked on, read back by a start alike.
#[test]
fn a_failed_check_makes_its_task_the_one_worked_on() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("done", 1);
    w.notice("claim", 2);
    w.end(2.0);
    w.end(4.0);
    w.notice("fail", 1);
    w.end(8.0);
    assert_eq!(w.costs(), [(1, 11.0), (2, 4.0)]);
    assert_eq!(w.read_back(), [(1, 11.0), (2, 4.0)]);
}

/// A failed check that gave its task nothing back, as its review could
/// not send it back, leaves the task worked on as it was.
#[test]
fn a_failed_check_that_gave_nothing_back_changes_no_task() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    w.notice("done", 1);
    w.notice("claim", 2);
    w.end(2.0);
    w.end(4.0);
    w.notice("noop", 1);
    w.end(8.0);
    assert_eq!(w.costs(), [(1, 3.0), (2, 12.0)]);
    assert_eq!(w.read_back(), [(1, 3.0), (2, 12.0)]);
}

/// A task the user gives a member with /assign costs as one it claimed:
/// its done card has its dollars and its `cost` is kept, also when
/// collab started again in between.
#[test]
fn an_assigned_task_costs_as_a_claimed_one() {
    for restart in [false, true] {
        let mut w = Works::new(1);
        w.end(1.0);
        // between turns: its next turn is the task's
        assert!(w.assign(1));
        w.turn();
        w.end(2.0);
        if restart {
            w.restart();
        }
        w.turn();
        w.notice("done", 1);
        w.end(3.0);
        assert_eq!(w.cost(1), Some(5.0), "restart: {restart}");
        let card = w.app.entries.iter().rev().find(|e| e.topic == "done").unwrap();
        assert!(card.text.contains("$5.00"), "restart: {restart}: {}", card.text);
        assert_eq!(w.read_back(), [(1, 5.0)]);
    }
}

/// An /assign that comes in a member's turn: that turn stays with the
/// task it had, and the one assigned is the one it works on from its
/// next turn, the same after a start.
#[test]
fn an_assign_in_a_turn_leaves_that_turn_to_the_task_it_had() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    assert!(w.assign(2));
    w.end(4.0);
    assert_eq!(w.costs(), [(1, 5.0), (2, 0.0)]);
    w.turn();
    w.end(2.0);
    assert_eq!(w.read_back(), [(1, 5.0), (2, 2.0)]);
}

/// The same when the /assign's notice is shown only after the turn it
/// came in ended: the next turn is the assigned task's.
#[test]
fn an_assign_shown_after_its_turn_ended_gives_the_next_turn_to_its_task() {
    let mut w = Works::new(2);
    w.turn();
    w.notice("claim", 1);
    w.end(1.0);
    w.turn();
    let p = w.keep_assign(2).unwrap();
    w.end(4.0);
    w.show(p);
    w.turn();
    w.end(2.0);
    assert_eq!(w.costs(), [(1, 5.0), (2, 2.0)]);
    assert_eq!(w.read_back(), [(1, 5.0), (2, 2.0)]);
}

/// /assign of a task held already, by another or by the member itself,
/// is refused: no part opens, and the owner's part stays.
#[test]
fn an_assign_of_a_held_task_opens_no_part() {
    let mut w = Works::new(2);
    let claim = |w: &mut Works, id: i64, who: &str| {
        w.app.hub.write(|s| s.claim(id, who, &mut String::new())).unwrap();
        w.notice("claim", id);
    };
    w.turn();
    claim(&mut w, 1, "alice");
    w.end(1.0);
    w.me = 1;
    w.turn();
    claim(&mut w, 2, "bob");
    w.end(2.0);
    // alice is given bob's task, and bob its own
    w.me = 0;
    assert!(!w.assign(2));
    w.me = 1;
    assert!(!w.assign(2));
    w.turn();
    w.end(4.0);
    assert_eq!(w.read_back(), [(1, 1.0), (2, 6.0)]);
}

/// Any order of claims, dones, send-backs, give-backs and turn ends:
/// alice's tasks never cost more than it spent, and a start reads back
/// what each cost.
#[test]
fn a_member_s_tasks_never_cost_more_than_it_spent() {
    for seed in 1..=16u64 {
        let mut w = Works::new(8);
        let mut r = seed;
        let mut next = |n: u64| {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (r >> 33) % n
        };
        let (mut claimed, mut review, mut free): (Vec<i64>, Vec<i64>, Vec<i64>) = (Vec::new(), Vec::new(), (1..=8).collect());
        for step in 0..40 {
            let pick = |v: &mut Vec<i64>, k: u64| v.remove(k as usize % v.len());
            // its own claim, done and give-back are tool calls in its
            // turn, a give-back's notice shown in it or after its end; a
            // send-back or a failed check comes in a turn or between
            match next(9) {
                0 if !free.is_empty() => {
                    let id = pick(&mut free, next(8));
                    w.turn();
                    w.notice("claim", id);
                    claimed.push(id);
                }
                1 if !claimed.is_empty() => {
                    let id = pick(&mut claimed, next(8));
                    w.turn();
                    w.notice("done", id);
                    review.push(id);
                }
                k @ (2 | 4) if !review.is_empty() => {
                    let id = pick(&mut review, next(8));
                    if next(2) == 0 {
                        w.turn();
                    }
                    w.notice(if k == 2 { "back" } else { "fail" }, id);
                    claimed.push(id);
                }
                3 if !claimed.is_empty() => {
                    let id = pick(&mut claimed, next(8));
                    w.turn();
                    w.notice("drop", id);
                }
                5 if !claimed.is_empty() => {
                    let id = pick(&mut claimed, next(8));
                    w.turn();
                    let drop = w.keep("drop", id);
                    w.end(1.0 + next(4) as f64);
                    w.show(drop);
                }
                // a failed check that gave nothing back: still in review
                6 if !review.is_empty() => {
                    let id = review[next(8) as usize % review.len()];
                    w.notice("noop", id);
                }
                _ => w.end(1.0 + next(4) as f64),
            }
            w.check(&format!("seed {seed} step {step}"));
            if step % 10 == 9 {
                w.end(1.0);
                w.read_back();
                w.check(&format!("seed {seed} step {step}, read back"));
            }
        }
    }
}

#[test]
fn a_part_given_back_is_kept_but_is_no_measurement() {
    let app = App::offline(&["alice"]);
    app.hub.add_task("t", "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub.add_metric(1, SYSTEM, "cost", 1.0, Some("$"), None, None).unwrap();
    let names = |all: &[crate::store::Measured]| all.iter().map(|m| (m.name.clone(), m.first, m.n, m.values.clone())).collect::<Vec<_>>();
    // the measurements read, kept warm through the writes
    app.hub.measured(names).unwrap();
    app.hub.add_cost_part(1, 50.0, Paid::Api).unwrap();
    // a member's own measurement of the name, as one from before collab
    // kept parts: a measurement as any, its first and count its own, and
    // no part of the task's cost
    assert_eq!(app.hub.add_metric(1, "alice", "cost_part", 7.0, Some("$"), None, None).unwrap(), (7.0, 1));
    assert_eq!(app.hub.add_metric(1, "alice", "cost_part", 9.0, Some("$"), None, None).unwrap(), (7.0, 2));
    // neither the measurements read nor a fresh read of the table has
    // collab's part
    let said = [("cost".to_owned(), 1.0, 1, vec![1.0]), ("cost_part".to_owned(), 7.0, 2, vec![7.0, 9.0])];
    assert_eq!(app.hub.measured(names).unwrap(), said);
    let fresh = app
        .hub
        .read(|s| {
            let mut all = Vec::new();
            s.metrics(&mut all).map(|()| all)
        })
        .unwrap();
    assert_eq!(names(&fresh), said);
    // a start adds up collab's part alone
    let (_, parts) = app.hub.read(|s| s.held_claims()).unwrap();
    assert_eq!(parts, [(1, 50.0, Paid::Api)]);
}

#[test]
fn a_run_of_tool_calls_shows_as_its_latest() {
    let mut app = app();
    tool(&mut app, "1", "ls");
    tool(&mut app, "2", "cargo build");
    app.agent_event(0, AgentEvent::ToolResult { id: "2".into(), is_error: true, text: "boom".into() });
    tool(&mut app, "3", "cargo test");
    // the failure stays, the call before it folds into the run
    assert_eq!(shown(&app), ["Bash cargo build → boom", "Bash cargo test"]);
    // a failure starts a new run
    assert_eq!(app.entries[2].run, 0);
    assert_eq!(app.entries[1].run, 1);
    // text ends the run
    app.agent_event(0, AgentEvent::Text("done".into()));
    tool(&mut app, "4", "git status");
    assert_eq!(shown(&app).len(), 4);
    // one member's stream shows every call
    app.filter = Filter::Agent(0);
    assert_eq!(shown(&app).len(), 5);
}

#[test]
fn a_light_terminal_gets_light_diff_grounds() {
    // xterm's answers, BEL or ST ended, in 4, 2 and 1 hex digits
    assert!(is_light("\x1b]11;rgb:ffff/ffff/ffff\x07"));
    assert!(is_light("\x1b]11;rgb:fa/f8/f5\x1b\\"));
    assert!(!is_light("\x1b]11;rgb:1e1e/1e1e/2e2e\x07"));
    assert!(!is_light("\x1b]11;rgb:0/0/0\x07"));
    // no answer, or one collab cannot read: the dark grounds
    assert!(!is_light(""));
    assert!(!is_light("\x1b]11;rgb:zz/ff\x07"));
    assert_eq!((grounds_for(false), grounds_for(true)), ((ADD_BG, DEL_BG), (LIGHT_ADD_BG, LIGHT_DEL_BG)));
}

#[test]
fn an_edit_shows_only_the_lines_it_changes() {
    use Mark::*;
    let input = serde_json::json!({ "old_string": "a\nb\nc\nd", "new_string": "a\nB\nB2\nd" });
    let d = edit_diff("Edit", &input);
    assert_eq!(d, [(Del, "b".into()), (Del, "c".into()), (Add, "B".into()), (Add, "B2".into())]);
    let input = serde_json::json!({ "edits": [{ "old_string": "x", "new_string": "y" }, { "old_string": "", "new_string": "z" }] });
    assert_eq!(edit_diff("MultiEdit", &input), [(Del, "x".into()), (Add, "y".into()), (Add, "z".into())]);
    assert_eq!(edit_diff("Write", &serde_json::json!({ "content": "1\n2" })).len(), 3);
    assert!(edit_diff("Bash", &serde_json::json!({ "command": "ls" })).is_empty());
    // as Claude Code draws it: a changed line on its ground across the width, the sign coloured
    let l = diff_line(Mark::of('-'), "x".into(), 20, None);
    assert_eq!((l.width(), l.spans[0].style.fg, l.spans[1].style.bg), (20, Some(Color::Red), Some(Color::Rgb(72, 24, 28))));
    let l = diff_line(Mark::of('+'), "x".into(), 20, None);
    assert_eq!((l.width(), l.spans[0].style.fg, l.spans[1].style.bg), (20, Some(Color::Green), Some(Color::Rgb(22, 62, 34))));
    let l = diff_line(Mark::of(' '), "x".into(), 20, None);
    assert_eq!((l.width(), l.spans[1].style.bg), (3, None));
    // a hunk's head as a dim gap, its function kept; a file's counts without a zero side
    assert_eq!(hunk_head("@@ -10,6 +10,7 @@ fn lex()").to_string(), "⋯ fn lex()");
    assert_eq!(hunk_head("@@ -1 +1 @@").to_string(), "⋯");
    let s = stat_spans("+3 −0");
    assert_eq!((s.len(), s[0].content.as_ref(), s[0].style.fg), (1, " +3", Some(Color::Green)));
    assert_eq!(stat_spans("+0 −2")[0].style.fg, Some(Color::Red));
    // a context line of known code in its colours too, on no ground
    let l = diff_line(Mark::of(' '), "let x".into(), 20, crate::text::syntax::lang("a.rs"));
    let word = l.spans.iter().find(|s| s.content == "let").unwrap_or_else(|| panic!("{l:?}"));
    assert_eq!((word.style.fg, word.style.bg), (Some(Color::LightMagenta), None));
    // a wide character takes two cells: the ground still ends at the width
    assert_eq!(diff_line(Mark::of('+'), "日本".into(), 20, None).width(), 20);
    // in a language collab knows, its colours on the same ground, as wide
    let l = diff_line(Mark::of('+'), "let x".into(), 20, crate::text::syntax::lang("a.rs"));
    let word = l.spans.iter().find(|s| s.content == "let").unwrap();
    assert_eq!((l.width(), word.style.fg, word.style.bg), (20, Some(Color::LightMagenta), Some(ADD_BG)));
}

#[test]
fn an_edit_shows_where_it_is_with_the_lines_around_it() {
    use Mark::*;
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("a.rs");
    std::fs::write(&f, "1\n2\n3\nfn a() {\n    old();\n}\n7\n8\n9\n").unwrap();
    let input = serde_json::json!({ "file_path": f, "old_string": "fn a() {\n    old();\n}", "new_string": "fn a() {\n    new();\n}" });
    let want = [
        (At, "@@ line 5".into()),
        (Same, "3".into()),
        (Same, "fn a() {".into()),
        (Del, "    old();".into()),
        (Add, "    new();".into()),
        (Same, "}".into()),
        (Same, "7".into()),
    ];
    assert_eq!(edit_diff("Edit", &input), want);
    // the edit ran before its call reached the screen: the new text is found
    std::fs::write(&f, "1\n2\n3\nfn a() {\n    new();\n}\n7\n8\n9\n").unwrap();
    assert_eq!(edit_diff("Edit", &input), want);
    // neither is in the file: the change alone
    std::fs::write(&f, "other\n").unwrap();
    let d = edit_diff("Edit", &input);
    assert_eq!(d.iter().map(|(m, _)| *m).collect::<Vec<_>>(), [Del, Add]);
    // a Write is all new: the file from its line 1, no context
    std::fs::write(&f, "x\ny\n").unwrap();
    let d = edit_diff("Write", &serde_json::json!({ "file_path": f, "content": "x\ny" }));
    assert_eq!(d, [(At, "@@ line 1".into()), (Add, "x".into()), (Add, "y".into())]);
}

#[test]
fn a_failed_bash_call_shows_its_exit_code_and_error() {
    assert_eq!(failure("Exit code 101\n   Compiling x\nerror[E0425]: cannot find value `y`\n"), "exit 101: error[E0425]: cannot find value `y`");
    assert_eq!(failure("Exit code 1\nfirst\nlast"), "exit 1: last");
    assert_eq!(failure("Exit code 2"), "exit 2");
    assert_eq!(failure("\nFile not found: /x\nmore"), "File not found: /x");
    assert_eq!(took(std::time::Duration::from_millis(300)), None);
    assert_eq!(took(std::time::Duration::from_millis(5120)).as_deref(), Some("5.1s"));
    assert_eq!(took(std::time::Duration::from_secs(125)).as_deref(), Some("2m05s"));
}

#[test]
fn an_edit_stays_out_of_runs_and_shows_its_diff() {
    let mut app = app();
    tool(&mut app, "1", "ls");
    let input = serde_json::json!({ "file_path": "/x/a.rs", "old_string": "a", "new_string": "let b" });
    app.agent_event(0, AgentEvent::ToolUse { id: "2".into(), name: "Edit".into(), input });
    tool(&mut app, "3", "cargo test");
    assert_eq!(shown(&app), ["Bash ls", "Edit /x/a.rs  +1 −1", "Bash cargo test"]);
    let (lines, _) = app.render_entry(&app.entries[1], false, false, 6, 80);
    assert_eq!(lines.len(), 3, "the call, then - a and + let b");
    // a Rust file's code in its colours, on the added line's green ground
    let word = lines[2].spans.iter().find(|s| s.content == "let").unwrap_or_else(|| panic!("{:?}", lines[2]));
    assert_eq!((word.style.fg, word.style.bg), (Some(Color::LightMagenta), Some(ADD_BG)));
    // a Write: its count without "−0", its head without ":1", its numbers one digit wide
    let input = serde_json::json!({ "file_path": "/x/new.rs", "content": "a\nb" });
    app.agent_event(0, AgentEvent::ToolUse { id: "4".into(), name: "Write".into(), input });
    assert_eq!(shown(&app).last().map(String::as_str), Some("Write /x/new.rs  +2"));
    let ix = app.entries.len() - 1;
    let text: Vec<String> = app.tool_lines(ix, &app.entries[ix], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
    assert!(text[0].contains("Write /x/new.rs  +2") && !text[0].contains("rs:1"), "{text:?}");
    assert!(text[1].starts_with(&format!("{}1 + a", " ".repeat(15))), "{text:?}");
    // an edit that only removes: "−1", not "+0 −1", its target whole
    let input = serde_json::json!({ "file_path": "/x/b.rs", "old_string": "gone", "new_string": "" });
    app.agent_event(0, AgentEvent::ToolUse { id: "5".into(), name: "Edit".into(), input });
    assert_eq!(shown(&app).last().map(String::as_str), Some("Edit /x/b.rs  −1"));
    let ix = app.entries.len() - 1;
    let head = app.tool_lines(ix, &app.entries[ix], ToolState::Ok, false, 6, 80)[0].to_string();
    assert!(head.contains("Edit /x/b.rs  −1"), "{head}");
    // a git diff's lines numbered as an edit's, a ⋯ between two hunks
    let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -9,2 +9,2 @@\n-a\n+b\n c\n@@ -20 +20 @@\n-d\n+e\n";
    app.entries[0].diffs = gitdiff::read(patch);
    app.opened.push(0);
    let text: Vec<String> = app.tool_lines(0, &app.entries[0], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
    let body: Vec<&str> = text.iter().skip_while(|l| !l.contains("x.rs")).skip(1).map(|l| l.trim()).collect();
    assert_eq!(&body[..6], ["9 - a", "9 + b", "10   c", "⋯", "20 - d", "20 + e"], "{text:?}");
    // the column as wide as the largest number shown: 98 is two digits,
    // though the hunk at 95 has five lines
    let at = text.iter().find(|l| l.contains(" 9 - a")).map(|l| l.find(" 9 - a"));
    let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -95,3 +95,4 @@\n a\n-b\n+c\n+d\n e\n";
    app.entries[0].diffs = gitdiff::read(patch);
    let text: Vec<String> = app.tool_lines(0, &app.entries[0], ToolState::Ok, false, 6, 80).iter().map(|l| l.to_string()).collect();
    assert_eq!(text.iter().find(|l| l.contains("95   a")).map(|l| l.find("95   a")), at, "{text:?}");
}

#[test]
fn a_codex_member_s_plan_mode_call_makes_its_next_turn_a_plan_mode_one() {
    let mut app = App::offline(&["alice", "bob"]);
    let call = |id: &str| AgentEvent::ToolUse { id: id.into(), name: "mcp__collab__plan_mode".into(), input: serde_json::json!({}) };
    // a Claude member has EnterPlanMode: the call does nothing to it
    app.agent_event(1, call("c0"));
    assert!(!app.agents[1].planning && app.agents[1].queue.is_empty());
    let result = |id: &str, is_error: bool| AgentEvent::ToolResult { id: id.into(), is_error, text: String::new() };
    app.agent_event(1, result("c0", false));
    assert!(!app.agents[1].planning && app.agents[1].queue.is_empty());
    app.agents[0].harness = harness::Kind::OpenAi;
    // a call collab refused (it could not keep the mode) leaves it as it was
    app.agent_event(0, call("c1"));
    assert!(!app.agents[0].planning);
    app.agent_event(0, result("c1", true));
    assert!(!app.agents[0].planning && app.agents[0].queue.is_empty());
    // a call that succeeds makes its next turn a plan mode one
    app.agent_event(0, call("c2"));
    app.agent_event(0, result("c2", false));
    assert!(app.agents[0].planning);
    assert_eq!(app.agents[0].queue, vec![(0, agents::PLAN_TURN.to_owned())]);
    // a second call queues no second turn
    app.agent_event(0, call("c3"));
    app.agent_event(0, result("c3", false));
    assert_eq!(app.agents[0].queue.len(), 1);
    // an OpenAI member's call comes by the same name
    app.agents[1].harness = harness::Kind::OpenAi;
    app.agent_event(1, AgentEvent::ToolUse { id: "c4".into(), name: "mcp__collab__plan_mode".into(), input: serde_json::json!({}) });
    app.agent_event(1, result("c4", false));
    assert!(app.agents[1].planning);
    assert_eq!(app.agents[1].queue, vec![(0, agents::PLAN_TURN.to_owned())]);
}

#[test]
fn antigravity_starts_a_plan_from_the_marker_and_keeps_it_after_stop() {
    for stopped in [false, true] {
        let mut app = App::offline(&["alice"]);
        app.hub.set_person("robin");
        app.agents[0].harness = harness::Kind::Antigravity;
        app.agents[0].status = Status::Working;
        app.paused = true; // keep the next wake for inspection
        let call = AgentEvent::ToolUse { id: "1".into(), name: "mcp__collab__plan_mode".into(), input: serde_json::json!({}) };
        app.agent_event(0, call);
        app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: false, text: String::new() });
        assert!(!app.agents[0].planning, "ACP tool reports must not enter plan mode");
        let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
        std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
        std::fs::write(&marker, "").unwrap();
        app.agents[0].stopped = stopped;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: stopped, cost: None, window: 0, error: String::new(), retry: Never });
        assert!(app.agents[0].planning);
        if stopped {
            assert!(app.held.is_empty());
        } else {
            let [(who, _, wake)] = app.held.as_slice() else { panic!("expected one plan turn: {:?}", app.held) };
            assert_eq!(who, "alice");
            assert_ne!(wake, agents::PLAN_TURN);
            assert!(wake.contains("Submit the plan with `post` kind `plan`. End the turn"), "{wake}");
        }
        assert!(kept_planning(&app.paths, &app.hub, "alice"));
        crate::runtime::server::plan(&app.hub, "alice", "Split the parser. Test the split.").unwrap();
        let last = app.hub.write(|s| s.last_ids()).unwrap().0;
        let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).unwrap();
        assert_eq!(app.plan_settled(id, true), Some(true));
        assert!(!app.agents[0].planning && !marker.exists() && !kept_planning(&app.paths, &app.hub, "alice"));
    }
}

#[test]
fn a_restart_between_the_plan_mode_call_and_the_plan_post_keeps_plan_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    paths.make_data().unwrap();
    let db = stoolap::Database::open(&paths.dsn).unwrap();
    crate::store::init_schema(&db).unwrap();
    let hub = Arc::new(Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
    let mut ann = crate::runtime::server::Local::join(hub.clone(), &paths, "ann").unwrap();
    let (text, err) = ann.call("plan_mode", None, "c1", &std::sync::atomic::AtomicBool::new(false));
    assert!(!err, "{text}");
    drop(ann);
    // collab stops before the screen sees the call: the next start finds
    // ann in plan mode, though no plan of hers waits
    assert!(!hub.write(|s| s.planning("ann")).unwrap());
    assert!(kept_planning(&paths, &hub, "ann"));
    // a rename takes the mode with it
    paths.rename_kept("ann", "bea").unwrap();
    assert!(!kept_planning(&paths, &hub, "ann") && kept_planning(&paths, &hub, "bea"));
    // her plan approved, the next start finds her out of it
    let mut app = App::offline(&["bea"]);
    app.hub = hub.clone();
    app.paths = paths;
    crate::runtime::server::plan(&app.hub, "bea", "1. split the parser").unwrap();
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
    // a marker that cannot be removed keeps the plan waiting: no approval
    // is kept that the next start would not see
    let marker = crate::platform::paths::planning_file(&app.paths.data, "bea");
    // a directory in its place: no remove_file takes it, on any platform
    std::fs::remove_file(&marker).unwrap();
    std::fs::create_dir(&marker).unwrap();
    assert_eq!(app.plan_settled(id, true), None);
    assert!(app.hub.write(|s| s.planning("bea")).unwrap());
    std::fs::remove_dir(&marker).unwrap();
    // a stop after the marker went and before the approval was kept: the
    // plan still waits, so the next start finds her in plan mode
    assert!(kept_planning(&app.paths, &app.hub, "bea"));
    assert_eq!(app.plan_settled(id, true), Some(true));
    assert!(!kept_planning(&app.paths, &app.hub, "bea"));
}

#[test]
fn the_terminal_does_not_delegate_plan_approval_to_a_lone_member() {
    let mut app = App::offline(&["alice"]);
    app.hub.set_person("robin");
    let root = app.hub.add_task("Parser", "robin", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    app.submit(&format!("/plan-delegate {root}"));
    assert!(!app.hub.read(|s| s.plan_delegation(root)).unwrap());
    assert!(app.entries.iter().any(|e| e.text.contains("Delegation does not replace user approval in a one-member group.")));
}

#[test]
fn a_member_verdict_uses_the_common_plan_exit_live_and_after_restart() {
    use crate::runtime::hub::MemberPlanVerdict;

    for provider in [harness::Kind::Claude, harness::Kind::OpenAi, harness::Kind::Antigravity] {
        for recover in [false, true] {
            let mut app = App::offline(&["alice", "bob"]);
            app.hub.set_person("robin");
            let task = app.hub.add_task("Parser", "robin", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
            app.hub.write(|s| assert!(s.claim(task, "alice", &mut String::new()).unwrap().is_none()));
            app.submit(&format!("/plan-delegate {task}"));
            assert!(app.hub.read(|s| s.plan_scope(task, "alice")).unwrap().is_some());

            let about = crate::store::About { task: Some(task), step: Some("plan.review".into()), whom: Some("bob".into()), ..Default::default() };
            let post = app.hub.post_about("alice", "plan", &format!("Task: {task}\n\nSplit the parser."), &about).unwrap();
            let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
            if provider == harness::Kind::Antigravity {
                std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
                std::fs::write(&marker, "").unwrap();
            }
            app.agents[0].harness = provider;
            app.agents[0].planning = true;
            app.paused = true;
            let (tx, rx) = mpsc::channel();
            app.hub.set_listener(tx);
            assert!(matches!(app.hub.approve_member_plan(post, "bob", ": Checks pass.", || false).unwrap(), MemberPlanVerdict::Approved));
            assert!(app.agents[0].planning);
            let notice = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let mut told = Vec::new();
            if recover {
                // The approval was committed before Collab could dispatch it.
                app.agents[0].planning = kept_planning(&app.paths, &app.hub, "alice");
                app.recover_member_plans(&mut told);
                assert_eq!(told.len(), 1);
            } else {
                app.posted(notice);
                assert!(app.held.iter().any(|(name, _, text)| name == "alice" && text.contains("Collab took you out of plan mode.")));
            }
            assert!(app.unread.is_empty());
            assert!(!app.agents[0].planning && !marker.exists() && !kept_planning(&app.paths, &app.hub, "alice"), "{provider:?}");
            let count = told.len();
            app.recover_member_plans(&mut told);
            assert_eq!(told.len(), count);
        }
    }
}

#[test]
fn a_plan_mode_exit_is_a_plan_post_and_the_persons_approval_ends_plan_mode() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    // no plan in it: refused, and no plan mode held for it
    let input = serde_json::json!({ "plan": " " });
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null, why: String::new() },
    );
    assert!(!app.agents[0].planning);
    let input = serde_json::json!({ "plan": "1. split the parser" });
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null, why: String::new() },
    );
    // no card: the plan went to the group, and alice waits in plan mode
    assert!(app.asks.is_empty());
    assert!(app.agents[0].planning);
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
    // no group joined here, so no reviewer: it waits for the person;
    // collab notes it, and no member posts them a second message
    assert_eq!(app.hub.write(|s| s.plan(id)).unwrap(), Some(("alice".into(), "plan.user".into(), None)));
    let mut told = Vec::new();
    app.hub.write(|s| s.recent(1, &mut told)).unwrap();
    let body = format!("@alice's plan #{id} waits for the user's approval; its author stays in plan mode until then.");
    assert_eq!((told[0].author.as_str(), told[0].body.as_str(), told[0].about.step.as_deref()), (SYSTEM, &*body, Some("plan.user")));
    // that notice makes the plan itself the person's:
    // replayed, it is in My messages; posted, unread too
    let plan = app.entry("alice", None, Kind::Post { to_me: false }, "[plan] 1. split the parser".into(), "1. split the parser".into());
    app.entries[plan].post = id;
    let notice = told.pop().unwrap();
    let about = notice.about.clone();
    app.replayed(notice);
    assert!(app.entries[plan].kind == Kind::Post { to_me: true } && !app.unread.contains(&plan));
    assert!(app.inbox().iter().any(|r| r.0 == plan));
    app.entries[plan].kind = Kind::Post { to_me: false };
    let posted = crate::runtime::hub::Posted { id: id + 1, author: SYSTEM.into(), kind: "review".into(), body, mentions: Vec::new(), about };
    app.posted(posted);
    assert!(app.entries[plan].kind == Kind::Post { to_me: true } && app.unread.contains(&plan));
    // a reviewer's approval of it does the same; its send-back does not
    app.entries[plan].kind = Kind::Post { to_me: false };
    let waits = crate::store::About { step: Some("plan.user".into()), ..Default::default() };
    assert_eq!(app.plan_waits(&format!("@bob sent back plan #{id} by @alice: no"), &Default::default()), None);
    assert_eq!(app.plan_waits(&format!("@bob approved plan #{id} by @alice: sound"), &waits), Some(plan));
    // sent back she stays in it; approved she leaves it, once
    assert_eq!(app.plan_settled(id, false), Some(false));
    assert!(app.agents[0].planning && app.hub.write(|s| s.planning("alice")).unwrap());
    assert_eq!(app.plan_settled(id, true), Some(true));
    assert!(!app.agents[0].planning && !app.hub.write(|s| s.planning("alice")).unwrap());
    assert_eq!(app.plan_settled(id, true), None);
    assert_eq!(app.plan_settled(id - 1, true), None, "not a plan");
}

#[test]
fn review_answers_a_plan_waiting_for_the_person_and_its_notice_opens_it() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.set_person("robin");
    let input = serde_json::json!({ "plan": "1. split the parser" });
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "r".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null, why: String::new() },
    );
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
    // the notice opens the plan, as its own card does
    let plan = app.entry("alice", None, Kind::Post { to_me: false }, "[plan] 1. split the parser".into(), "1. split the parser".into());
    app.entries[plan].post = id;
    app.review.formal_plans.insert(id, true);
    let text = format!("[review] @robin re://{id} alice's plan #{id} waits for your approval: Approve on it, Review to note its rows");
    let notice = app.entry("alice", None, Kind::Post { to_me: true }, text.clone(), text);
    assert_eq!(app.approval_plan(&app.entries[notice]), Some(plan));
    // it answers the plan, so Ctrl+R on it in My messages opens it too
    app.entries[notice].post = id + 100;
    assert_eq!(app.plan_in(notice), Some(plan));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert_eq!(s.matches(" Review   approve it, or send it back").count(), 2, "{s}");
    app.sel = Some(notice);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel == Some((Panel::Plan, 0)) && app.plan.as_ref().is_some_and(|p| p.0 == plan));
    app.panel = None;
    // sent back by number, '#' or not, a note needed; then approved
    app.submit(&format!("/review #{id} back"));
    assert!(app.agents[0].planning);
    app.submit(&format!("/review #{id} back tests first"));
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert!(recent[0].body.starts_with(&format!("@alice re://{id} sent back: tests first\n\nYou stay in plan mode")), "{}", recent[0].body);
    assert!(app.agents[0].planning);
    // one sent back no longer waits: its number is a task's again
    app.submit(&format!("/review {id} ok go"));
    assert!(app.agents[0].planning);
    // the plan changed is a new one, approved by its number
    let input = serde_json::json!({ "plan": "1. tests first\n2. split the parser" });
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "r2".into(), tool: "ExitPlanMode".into(), input, suggestions: serde_json::Value::Null, why: String::new() },
    );
    let last = app.hub.write(|s| s.last_ids()).unwrap().0;
    let id = (1..=last).rev().find(|&id| app.hub.write(|s| s.plan(id)).unwrap().is_some()).expect("no plan posted");
    app.submit(&format!("/review {id} ok go"));
    recent.clear();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert!(recent[0].body.starts_with(&format!("@alice re://{id} approved: go\n\ncollab took you out")), "{}", recent[0].body);
    assert!(!app.agents[0].planning);
}

/// A restart cut a Claude member's MCP call: the word about it is kept as
/// told only once it was written to the member. A turn that runs, or a
/// write that fails, leaves it to tell; a second flush tells nothing.
#[cfg(unix)]
#[test]
fn a_cut_mcp_call_is_told_once_written() {
    use std::process::{Command, Stdio};
    const FULL: &str = "fixture__fixture_echo";
    let mut app = App::offline(&["alice"]);
    let session = crate::store::mcp_calls("alice");
    app.hub.write(|s| s.call_started(&session, "toolu_1", FULL)).unwrap();
    let state = |app: &App| app.hub.read(|s| s.call_of(&session, "toolu_1")).unwrap();
    app.forwarded_news(0);
    // in a turn: it waits, and is no queued message
    app.agents[0].status = Status::Working;
    app.flush_member(0);
    assert!(app.agents[0].queue.is_empty());
    // no process: the write fails
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    assert!(matches!(state(&app), Some(crate::store::Call::Started(_))), "not told yet");
    // a process that reads nothing: the word waits behind more than a pipe
    // holds, then its process is killed and the write fails
    let mut child = Command::new("sleep").arg("30").stdin(Stdio::piped()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(child, stdin, "alice").unwrap()));
    app.agents[0].status = Status::Idle;
    app.agents[0].queue.push((0, "x".repeat(1 << 20)));
    app.flush_member(0);
    thread::sleep(Duration::from_millis(100));
    assert!(matches!(state(&app), Some(crate::store::Call::Started(_))), "queued is not told");
    app.agents[0].kill();
    thread::sleep(Duration::from_millis(100));
    assert!(matches!(state(&app), Some(crate::store::Call::Started(_))), "a failed write is not told");
    // the next process's start finds it open again, and is told
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("stdin");
    let mut child = Command::new("sh").args(["-c", "cat > \"$1\"", "sh"]).arg(&file).stdin(Stdio::piped()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(child, stdin, "alice").unwrap()));
    app.forwarded_news(0);
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    let told = crate::runtime::forward::unknown(FULL);
    let start = Instant::now();
    while state(&app) != Some(crate::store::Call::Done { text: told.clone(), is_error: true }) {
        assert!(start.elapsed() < Duration::from_secs(5), "a written word was not kept as told: {:?}", state(&app));
        thread::sleep(Duration::from_millis(5));
    }
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    // a last message after the second flush: once the reader wrote it,
    // all before it is in the file too
    app.agents[0].queue.push((0, "the end".into()));
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    let start = Instant::now();
    let sent = loop {
        let sent = std::fs::read_to_string(&file).unwrap_or_default();
        if sent.contains("the end") {
            break sent;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "the reader did not write the last message: {sent}");
        thread::sleep(Duration::from_millis(5));
    };
    app.agents[0].kill();
    assert_eq!(sent.lines().count(), 2, "{sent}");
    let words = serde_json::to_string(&format!("[collab] {told}")).unwrap();
    assert_eq!(sent.matches(words.trim_matches('"')).count(), 1, "{sent}");
}

#[test]
fn a_claude_member_s_move_lines_call_is_allowed_once_as_its_mode_says() {
    use std::process::{Command, Stdio};
    // allowed calls are kept per member name in the process: a name of
    // its own, so a parallel test's turn end for alice revokes none here
    let mut app = App::offline(&["mover"]);
    // a program that reads its stdin to the end, as Claude Code does
    let mut reader = if cfg!(windows) { Command::new("findstr") } else { Command::new("cat") };
    if cfg!(windows) {
        reader.arg("x");
    }
    let mut child = reader.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(child, stdin, "mover").unwrap()));
    let input = serde_json::json!({"source": "a.rs", "target": "b.rs"});
    // Claude Code 2.1.340's request, as a probe got it
    // the hook's mode comes in decision_reason (rules::MOVE_ASK)
    let ask = |app: &mut App, request: &str, call: &str, hook: &str| {
        let m = serde_json::json!({"type": "control_request", "request_id": request, "request": {
            "subtype": "can_use_tool", "tool_name": "mcp__collab__move_lines", "mcp_server": {"name": "collab", "source": "dynamic"},
            "display_name": "Move Lines", "input": input, "decision_reason": format!("{}{hook}", crate::rules::MOVE_ASK),
            "decision_reason_type": "hook", "decision_reason_hook_event": "PreToolUse", "tool_use_id": call}});
        let name = app.agents[0].name.clone();
        for e in crate::harness::claude::member_events(&name, None, m) {
            app.agent_event(0, e);
        }
    };
    // an allowed call goes on to its arguments, which are short here
    let data = tempfile::tempdir().unwrap();
    let db = stoolap::Database::open_in_memory().unwrap();
    crate::store::init_schema(&db).unwrap();
    let store = crate::store::Session::new(db).unwrap();
    let allowed = |call: &str, input: &serde_json::Value| {
        let said = crate::runtime::move_lines::call_allowed(&store, data.path(), "mover", call, input, &input.to_string()).unwrap_err();
        said.starts_with("Bad arguments for move_lines")
    };
    // auto: no card, allowed once, for that input only
    ask(&mut app, "q1", "toolu_tui_1", "auto");
    assert!(app.asks.is_empty());
    assert!(!allowed("toolu_tui_1", &serde_json::json!({"source": "a.rs", "target": "c.rs"})));
    ask(&mut app, "q2", "toolu_tui_2", "acceptEdits");
    assert!(allowed("toolu_tui_2", &input) && !allowed("toolu_tui_2", &input));
    // plan in collab or in the hook, or a mode not known: refused, nothing kept
    app.agents[0].planning = true;
    ask(&mut app, "q3", "toolu_tui_3", "auto");
    app.agents[0].planning = false;
    ask(&mut app, "q3b", "toolu_tui_3b", "plan");
    ask(&mut app, "q3c", "toolu_tui_3c", "bypassPermissions");
    assert!(app.asks.is_empty());
    assert!(["toolu_tui_3", "toolu_tui_3b", "toolu_tui_3c"].iter().all(|c| !allowed(c, &input)));
    // default in the hook while collab says auto: the card
    ask(&mut app, "q4", "toolu_tui_4", "default");
    assert_eq!(app.asks.len(), 1);
    assert!(!allowed("toolu_tui_4", &input));
    app.answer(false, false);
    // default in collab while the hook says auto: the card, and the person's answer
    app.opts.permission_mode = Some("default".into());
    ask(&mut app, "q5", "toolu_tui_5", "auto");
    assert_eq!(app.asks.len(), 1);
    app.answer(true, false);
    assert!(!allowed("toolu_tui_4", &input) && allowed("toolu_tui_5", &input));
    // a /stop ends an allowed call not yet run
    app.opts.permission_mode = None;
    ask(&mut app, "q6", "toolu_tui_6", "auto");
    app.agents[0].status = agents::Status::Working;
    app.agents[0].interrupt().unwrap();
    assert!(!allowed("toolu_tui_6", &input));
    // so does a mode change
    ask(&mut app, "q7", "toolu_tui_7", "auto");
    app.agents[0].leave_plan(&app.opts).unwrap();
    assert!(!allowed("toolu_tui_7", &input));
    // an answer that comes after a /stop allows nothing
    app.opts.permission_mode = Some("default".into());
    ask(&mut app, "q8", "toolu_tui_8", "default");
    app.agents[0].status = agents::Status::Working;
    app.agents[0].interrupt().unwrap();
    app.answer(true, false);
    assert!(!allowed("toolu_tui_8", &input));
    // nor does one of a turn that ended
    app.opts.permission_mode = None;
    ask(&mut app, "q9", "toolu_tui_9", "auto");
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(!allowed("toolu_tui_9", &input));
    // nor one Claude Code never got
    let mut ends = if cfg!(windows) { Command::new("cmd") } else { Command::new("true") };
    if cfg!(windows) {
        ends.args(["/C", "exit 0"]);
    }
    let mut gone = ends.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let mut stdin = gone.stdin.take().unwrap();
    gone.wait().unwrap();
    // a parallel test's fork holds a copy of the pipe's read end until it
    // execs: wait until no reader is left, so the answer's write fails;
    // at most 100 bytes, far below the pipe's capacity, so no write blocks
    let closed = (0..100).any(|_| match std::io::Write::write_all(&mut stdin, b"\n") {
        Ok(()) => {
            std::thread::sleep(Duration::from_millis(1));
            false
        }
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => true,
        Err(e) => panic!("writing to the exited process: {e}"),
    });
    assert!(closed, "the exited process's pipe still had a reader after 100 ms");
    app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(gone, stdin, "mover").unwrap()));
    ask(&mut app, "q10", "toolu_tui_10", "auto");
    // the answer goes on Claude's stdin thread: its failed write withdraws
    // the allowance there, after ask returns
    let start = std::time::Instant::now();
    while crate::runtime::move_lines::allowed("mover", "toolu_tui_10") {
        assert!(start.elapsed() < Duration::from_secs(5), "the failed answer kept its allowance");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!allowed("toolu_tui_10", &input));
}

/// A member's program that keeps each answer it is given.
struct Answers(Arc<std::sync::Mutex<Vec<String>>>);

impl harness::Harness for Answers {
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
    fn answer(&mut self, request_id: &str, answer: harness::Answer) -> io::Result<()> {
        self.0.lock().unwrap().push(match answer {
            harness::Answer::Allow { always, .. } => format!("{request_id} allow {always}"),
            harness::Answer::Deny(why) => format!("{request_id} deny {why}"),
        });
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

/// Claude Code 2.1.346 asks of collab's own tools in plan mode, its
/// --allowedTools aside (#21191): collab answers with no card and keeps
/// no ask; `ready` and `restart` wait for the plan's approval.
#[test]
fn a_claude_member_in_plan_mode_calls_collab_s_own_tools_with_no_card() {
    let mut app = App::offline(&["planner"]);
    let answers = Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Answers(answers.clone())));
    // the request as a loopback probe of Claude Code 2.1.346 in plan mode
    // got it: decision_reason_type "mode", no decision_reason
    let asked = |app: &mut App, request: &str, tool: &str, reason: Value| {
        let mut m = serde_json::json!({"type": "control_request", "request_id": request, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "mcp_server": {"name": "collab", "source": "dynamic"},
            "display_name": "Post", "input": {"text": "hi"}, "tool_use_id": format!("toolu_{request}")}});
        for (k, v) in reason.as_object().unwrap() {
            m["request"][k] = v.clone();
        }
        for e in crate::harness::claude::member_events("planner", None, m) {
            app.agent_event(0, e);
        }
    };
    let ask = |app: &mut App, request: &str, tool: &str| asked(app, request, tool, serde_json::json!({"decision_reason_type": "mode"}));
    let taken = |answers: &Arc<std::sync::Mutex<Vec<String>>>| std::mem::take(&mut *answers.lock().unwrap());
    app.agents[0].planning = true;
    ask(&mut app, "p1", "mcp__collab__post");
    ask(&mut app, "p2", "mcp__collab__done");
    assert!(app.asks.is_empty());
    assert_eq!(taken(&answers), ["p1 allow false", "p2 allow false"]);
    ask(&mut app, "p3", "mcp__collab__ready");
    ask(&mut app, "p4", "mcp__collab__restart");
    ask(&mut app, "p5", "mcp__collab__move_lines");
    assert!(app.asks.is_empty());
    assert_eq!(
        taken(&answers),
        [
            format!("p3 deny `ready` {}", events::PLAN_WAITS),
            format!("p4 deny `restart` {}", events::PLAN_WAITS),
            // Move Lines' own refusal, unchanged: no hook's mode comes here
            "p5 deny Move Lines cannot verify the edit permission mode.".into(),
        ]
    );
    assert_eq!(events::PLAN_WAITS, "cannot run in plan mode. The plan's approval ends plan mode. Call it after the approval.");
    // a person's MCP tool that collab forwards is refused as before
    ask(&mut app, "p6", "mcp__collab__fixture__echo");
    assert_eq!(taken(&answers), ["p6 deny mcp__collab__fixture__echo refused: this member has no MCP server settings."]);
    // the reason's type decides, not its words: "mode" with words is
    // answered; the words "mode" with no type, or a rule's ask, are cards
    asked(&mut app, "p10", "mcp__collab__post", serde_json::json!({"decision_reason_type": "mode", "decision_reason": "plan mode"}));
    assert_eq!(taken(&answers), ["p10 allow false"]);
    asked(&mut app, "p11", "mcp__collab__post", serde_json::json!({"decision_reason": "mode"}));
    let rule = serde_json::json!({"decision_reason_type": "hook", "decision_reason": format!("{}not yours", crate::rules::RULE_ASK)});
    asked(&mut app, "p12", "mcp__collab__post", rule);
    assert!(taken(&answers).is_empty());
    assert_eq!(app.asks.len(), 2);
    // out of plan mode, another tool, or after a /stop: the card, no answer
    app.agents[0].planning = false;
    ask(&mut app, "p7", "mcp__collab__post");
    app.agents[0].planning = true;
    ask(&mut app, "p8", "Bash");
    app.agents[0].status = agents::Status::Working;
    app.agents[0].interrupt().unwrap();
    ask(&mut app, "p9", "mcp__collab__post");
    assert!(taken(&answers).is_empty());
    assert_eq!(app.asks.len(), 5);
}

#[test]
fn a_permission_request_is_not_repeated_in_the_stream() {
    let mut app = app();
    tool(&mut app, "1", "rm x");
    let input = serde_json::json!({ "command": "rm x" });
    app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null, why: String::new() });
    assert_eq!(app.asks.len(), 1);
    assert_eq!(shown(&app), ["Bash rm x"]);
}

#[test]
fn antigravity_permission_headings_show_the_action_not_raw_input() {
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    for (tool, input, text) in [
        ("read_file", serde_json::json!({"Path":"../main/src/lib.rs","EndLine":160}), "Read a file\n../main/src/lib.rs"),
        (
            "run_command",
            serde_json::json!({"CommandLine":"git status --short","toolSummary":"Inspect status","WaitMsBeforeAsync":1000}),
            "Run a command\ngit status --short",
        ),
    ] {
        app.agent_event(0, AgentEvent::Ask { request_id: tool.into(), tool: tool.into(), input: input.clone(), suggestions: Value::Null, why: String::new() });
        let ask = &app.entries[*app.asks.back().unwrap()];
        assert_eq!(ask.text, text);
        assert_eq!(ask.ask.as_ref().unwrap().input, input);
    }
    assert!(app.entries[*app.asks.back().unwrap()].detail.contains("git status --short"));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let frame = buffer_text(term.backend().buffer(), false);
    assert!(frame.contains("Read a file") && frame.contains("../main/src/lib.rs"), "{frame}");
    assert!(!frame.contains("EndLine"), "{frame}");
}

#[test]
fn antigravity_tool_runs_show_the_same_readable_actions() {
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    for (tool, input, label) in [
        ("run_command", serde_json::json!({"CommandLine":"git status","WaitMsBeforeAsync":10,"toolSummary":"Status"}), "run_command git status"),
        ("write_file", serde_json::json!({"Path":"notes.txt","Content":"New note"}), "write_file notes.txt"),
        ("edit_file", serde_json::json!({"Path":"notes.txt"}), "edit_file notes.txt"),
        ("call_mcp_tool", serde_json::json!({"ServerName":"collab","ToolName":"post","Arguments":{"body":"A note"}}), "post"),
        ("read_file", serde_json::json!({"Path":"notes.txt","StartLine":3,"EndLine":8}), "read_file notes.txt:3-8"),
    ] {
        app.agent_event(0, AgentEvent::ToolUse { id: tool.into(), name: tool.into(), input });
        assert_eq!(app.agents[0].doing.as_deref(), Some(label));
        assert_eq!(app.entries.last().unwrap().text, label);
        app.agent_event(0, AgentEvent::ToolResult { id: tool.into(), is_error: false, text: String::new() });
    }
    let last = app.entries.last().unwrap();
    assert_eq!(last.run + 1, 5);
    assert!(!last.hidden);
}

#[test]
fn a_pending_ask_outlives_the_streams_cut() {
    let mut app = app();
    while app.entries.len() < 100 {
        app.info("x".into());
    }
    let input = serde_json::json!({ "command": "rm x" });
    app.agent_event(0, AgentEvent::Ask { request_id: "r".into(), tool: "Bash".into(), input, suggestions: serde_json::Value::Null, why: String::new() });
    // the stream grows past its bound: it is cut up to the ask, not past it
    while app.entries.len() < MAX_ENTRIES {
        app.info("x".into());
    }
    app.info("x".into());
    assert_eq!(app.asks.iter().copied().collect::<Vec<_>>(), [0]);
    assert!(matches!(app.entries[0].kind, Kind::Ask(AskState::Pending)) && app.entries[0].ask.is_some());
    // and once answered, the next cut drops it with the oldest half
    app.asks.pop_front();
    app.settle(0, AskState::Allowed);
    while app.entries.len() < MAX_ENTRIES {
        app.info("x".into());
    }
    app.info("x".into());
    assert!(app.asks.is_empty() && app.entries.len() == MAX_ENTRIES / 2 + 1);
}

#[test]
fn a_full_stream_keeps_pending_asks_and_moves_open_messages() {
    let mut app = app();
    for request_id in ["first", "second"] {
        app.agent_event(
            0,
            AgentEvent::Ask {
                request_id: request_id.into(),
                tool: "Bash".into(),
                input: serde_json::json!({"command": "ls"}),
                suggestions: serde_json::Value::Null,
                why: String::new(),
            },
        );
        app.info("after ask".into());
    }
    let expired = app.entry("bob", None, Kind::Post { to_me: true }, "expired".into(), String::new());
    app.unread.push(expired);
    for _ in 0..2 {
        while app.entries.len() < MAX_ENTRIES - 1 {
            app.info("ordinary entry".into());
        }
        let open = app.entry("bob", None, Kind::Post { to_me: true }, "open message".into(), String::new());
        app.unread.push(open);
        app.reading = Some(open);
        app.info("newest".into());

        assert_eq!(app.entries.len(), MAX_ENTRIES / 2 + 1);
        assert_eq!(app.asks.iter().copied().collect::<Vec<_>>(), [0, 1]);
        assert_eq!(app.unread, [MAX_ENTRIES / 2 - 1]);
        assert_eq!(app.reading, app.unread.first().copied());
        assert_eq!(app.entries[app.unread[0]].text, "open message");
    }
    for request_id in ["first", "second"] {
        let i = app.asks.pop_front().unwrap();
        assert_eq!(app.entries[i].ask.as_ref().unwrap().request_id, request_id);
        app.settle(i, AskState::Denied);
        assert!(matches!(app.entries[i].kind, Kind::Ask(AskState::Denied)));
    }
}

/// Each card shown leaves one asks row with its source, reason and answer,
/// and `query` reads it; a card never shown leaves none.
#[test]
fn each_card_shown_leaves_one_asks_row_with_its_answer() {
    let mut app = app();
    let ask = |id: &str, tool: &str, why: &str| AgentEvent::Ask {
        request_id: id.into(),
        tool: tool.into(),
        input: serde_json::json!({"command": "git push origin main", "file_path": "src/a.rs"}),
        suggestions: Value::Null,
        why: why.into(),
    };
    // a plan goes to the group, not a card: not counted twice
    app.agent_event(0, ask("plan", "ExitPlanMode", ""));
    app.agent_event(0, ask("p1", "Bash", "classifier: pushes to the default branch"));
    app.answer(true, false);
    app.agent_event(0, ask("p2", "Bash", "classifier: pushes to the default branch"));
    app.answer(true, true);
    app.agent_event(
        0,
        AgentEvent::RuleAsk {
            request_id: "r1".into(),
            tool: "Write".into(),
            input: serde_json::json!({"file_path": "/home/x/.zshrc", "content": "x"}),
            rule: "collab's rule: not yours".into(),
        },
    );
    app.answer(false, false);
    app.agent_event(0, AgentEvent::FileChangeAsk { request_id: "f1".into(), tool: "apply_patch".into(), input: Value::Null, target: "src/a.rs".into() });
    app.answer(false, false);
    app.agent_event(0, AgentEvent::GroupCommandAsk { request_id: "c1".into(), tool: "run_command".into(), input: serde_json::json!({"CommandLine": "ls"}) });
    app.agent_event(0, AgentEvent::AskWithdrawn { request_id: "c1".into() });
    app.agent_event(
        0,
        AgentEvent::McpAsk {
            request_id: "m1".into(),
            tool: "mcp__docs__search".into(),
            input: serde_json::json!({"text": "token sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}),
            server: "docs".into(),
            target: crate::mcp_tools::sent_at("docs", "https://mcp.example.invalid/v1", "search"),
            name: "search".into(),
            warning: false,
        },
    );
    app.answer(true, false);
    // a Move Lines call in default mode is the one that shows a card
    crate::runtime::move_lines::asked("alice", "v1", "toolu_v1", Some("default"));
    app.agent_event(0, ask("v1", "mcp__collab__move_lines", "hook: move"));
    // drawn more than once: still one row each (Tern: tsp's
    // a_tern_card_drawn_again_keeps_one_asks_row)
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    for _ in 0..2 {
        term.draw(|f| app.draw(f)).unwrap();
    }
    app.ask_log.flush();
    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT member, tool, source, reason, outcome, answered_at IS NULL FROM asks ORDER BY id", 10_000, &mut out)).unwrap();
    let rows: Vec<&str> = out.lines().skip(1).collect();
    assert_eq!(
        rows,
        [
            "alice | Bash | provider | classifier: pushes to the default branch | allowed | false",
            "alice | Bash | provider | classifier: pushes to the default branch | always | false",
            "alice | Write | rule | collab's rule: not yours | denied | false",
            "alice | apply_patch | files |  | denied | false",
            "alice | run_command | commands |  | withdrawn | false",
            "alice | mcp__docs__search | mcp |  | allowed | false",
            "alice | mcp__collab__move_lines | move | hook: move | NULL | true",
        ],
        "{out}"
    );
    // the card's line only, masked: no argument the card hides
    out.clear();
    app.hub.read(|s| s.query("SELECT input FROM asks WHERE source = 'provider'", 10_000, &mut out)).unwrap();
    assert!(out.contains("git push origin main") && !out.contains("src/a.rs"), "{out}");
    // a provider's reason is masked as the card is
    app.agent_event(0, ask("s1", "Bash", "classifier: sends sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"));
    app.ask_log.flush();
    out.clear();
    app.hub.read(|s| s.query("SELECT reason FROM asks WHERE id = (SELECT MAX(id) FROM asks)", 10_000, &mut out)).unwrap();
    assert!(out.contains("classifier: sends") && !out.contains("AAAAAAAAAAAAAAAA"), "{out}");
    app.answer(false, false);
    // a URL's query and fragment stay out of both columns: a sign-in
    // return's code and state, an access token
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "w1".into(),
            tool: "WebFetch".into(),
            input: serde_json::json!({"url": "http://localhost:1455/auth/callback?code=FAKECODE123&state=FAKESTATE456", "prompt": "read it"}),
            suggestions: Value::Null,
            why: "classifier: opens https://example.invalid/cb#access_token=FAKETOKEN789".into(),
        },
    );
    app.answer(false, false);
    app.ask_log.flush();
    out.clear();
    app.hub.read(|s| s.query("SELECT input, reason FROM asks WHERE tool = 'WebFetch'", 10_000, &mut out)).unwrap();
    assert!(out.contains("localhost:1455/auth/callback…") && out.contains("example.invalid/cb…"), "{out}");
    assert!(!["FAKECODE123", "FAKESTATE456", "FAKETOKEN789"].iter().any(|v| out.contains(v)), "{out}");

    // a restart answers nothing: the open card is withdrawn on the screen,
    // its row stays without an answer
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = app.paths.data.clone();
    next.hub = app.hub.clone();
    assert!(next.restore());
    next.ask_log.flush();
    out.clear();
    next.hub.read(|s| s.query("SELECT COUNT(*) FROM asks WHERE outcome IS NULL", 10_000, &mut out)).unwrap();
    assert_eq!(out, "COUNT(*)\n1");
}

/// A row collab cannot write neither hides the card nor holds its answer.
#[test]
fn a_card_shows_and_answers_when_its_row_cannot_be_written() {
    let mut app = app();
    app.hub.write(|s| s.exec("DROP TABLE asks")).unwrap();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let ix = *app.asks.front().expect("the card is shown");
    app.answer(true, false);
    assert!(app.asks.is_empty() && matches!(app.entries[ix].kind, Kind::Ask(AskState::Allowed)));
    // the writer goes on after the failed row
    app.ask_log.flush();
}

/// While another holds the group's lock, a card opens and its answer goes
/// on; its row is written once the lock is free.
#[test]
fn a_card_opens_and_answers_while_the_group_lock_is_held() {
    use std::sync::mpsc;
    let mut app = app();
    let (held_tx, held) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let hub = app.hub.clone();
    let holder = std::thread::spawn(move || {
        hub.read(|_| {
            held_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        })
    });
    held.recv().unwrap();
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r".into(),
            tool: "Bash".into(),
            input: serde_json::json!({"command": "ls"}),
            suggestions: Value::Null,
            why: "classifier: lists".into(),
        },
    );
    let ix = *app.asks.front().expect("the card is shown under the lock");
    app.answer(true, false);
    assert!(app.asks.is_empty() && matches!(app.entries[ix].kind, Kind::Ask(AskState::Allowed)));
    release.send(()).unwrap();
    holder.join().unwrap();
    app.ask_log.flush();
    let mut out = String::new();
    app.hub.read(|s| s.query("SELECT tool, reason, outcome FROM asks", 10_000, &mut out)).unwrap();
    assert_eq!(out, "tool | reason | outcome\nBash | classifier: lists | allowed");
}

#[test]
fn a_collab_permission_and_status_name_the_action_without_json() {
    let mut app = app();
    let input = serde_json::json!({"id": 952, "reopen": true, "note": "A different writer takes it"});
    app.agent_event(0, AgentEvent::ToolUse { id: "c1".into(), name: "mcp__collab__drop".into(), input: input.clone() });
    assert_eq!(app.agents[0].doing.as_deref(), Some("Return task 952: A different writer takes it"));
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "c1".into(), tool: "mcp__collab__drop".into(), input: input.clone(), suggestions: Value::Null, why: String::new() },
    );
    let ask = &app.entries[*app.asks.front().unwrap()];
    assert_eq!((ask.text.as_str(), ask.detail.as_str()), ("Return task 952: A different writer takes it", "Return task 952: A different writer takes it"));
    assert_eq!(ask.ask.as_ref().unwrap().input, input, "the approval keeps the original input");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = buffer_text(term.backend().buffer(), false);
    assert!(
        terminal.contains("Return task 952: A different writer takes it") && !terminal.contains("mcp__collab__") && !terminal.contains("{\""),
        "{terminal}"
    );
}

#[test]
fn a_move_lines_call_shows_in_the_stream_with_its_paths_and_range_not_its_guards() {
    let mut app = app();
    app.opts.permission_mode = Some("default".into());
    let input = serde_json::json!({"source": "src/a.rs", "first": 3, "last": 9, "first_text": "fn secret_guard() {", "last_text": "}", "target": "src/b.rs", "at": "end"});
    app.agent_event(0, AgentEvent::ToolUse { id: "m1".into(), name: "mcp__collab__move_lines".into(), input: input.clone() });
    let line = "Move 7 lines: src/a.rs:3–9 to src/b.rs";
    let call = app.entries.iter().find(|e| matches!(e.kind, Kind::Tool(_))).expect("a Move Lines call is no quiet collab call");
    assert_eq!((call.text.as_str(), call.detail.as_str()), (line, ""));
    // the hook saw default too (claude::member_events keeps it so)
    crate::runtime::move_lines::asked(&app.agents[0].name, "m1", "toolu_card_1", Some("default"));
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "m1".into(), tool: "mcp__collab__move_lines".into(), input, suggestions: Value::Null, why: String::new() },
    );
    let ask = &app.entries[*app.asks.front().unwrap()];
    assert_eq!((ask.text.as_str(), ask.detail.as_str()), (line, line));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let terminal = buffer_text(term.backend().buffer(), false);
    assert!(terminal.contains(line) && !terminal.contains("secret_guard"), "{terminal}");
    // a range out of bounds or reversed draws, as no lines
    let dir = std::path::Path::new(".");
    let huge = serde_json::json!({"source": "a", "first": 1, "last": u64::MAX, "target": "b"});
    assert_eq!(agents::summary("mcp__collab__move_lines", &huge, dir), format!("Move {} lines: a:1–{} to b", u64::MAX - 1, u64::MAX));
    let back = serde_json::json!({"source": "a", "first": 9, "last": 3, "target": "b", "at": "end"});
    assert_eq!(agents::summary("mcp__collab__move_lines", &back, dir), "Move 0 lines: a:9–3 to b");
}

#[test]
fn collab_permissions_distinguish_opposite_verdicts_and_show_full_post() {
    let dir = std::path::Path::new(".");
    let call = |name, input| agents::summary(name, &input, dir);
    let approve = serde_json::json!({"id": 9, "approve": true, "plan": false, "note": "looks good"});
    let reject = serde_json::json!({"id": 9, "approve": false, "plan": true, "note": "looks good"});
    assert_eq!(call("mcp__collab__review", approve), "Approve task 9: looks good");
    assert_eq!(call("mcp__collab__review", reject), "Send back plan 9: looks good");
    assert_eq!(call("mcp__collab__vote", serde_json::json!({"id": 3, "option": "No", "reason": "not safe"})), "Vote in poll 3 for No: not safe");
    assert_eq!(
        call("mcp__collab__metric", serde_json::json!({"task": 4, "name": "speed", "value": 12.5, "unit": "ms"})),
        "Record task 4 metric speed: 12.5 ms"
    );

    let mut app = app();
    let input = serde_json::json!({"kind": "finding", "body": "First line\nSecond line with the reason"});
    app.agent_event(
        0,
        AgentEvent::Ask { request_id: "p1".into(), tool: "mcp__collab__post".into(), input: input.clone(), suggestions: Value::Null, why: String::new() },
    );
    let ask = &app.entries[*app.asks.front().unwrap()];
    assert_eq!(ask.text, "Post finding: First line");
    assert_eq!(ask.detail, "Post finding: First line\n\nFirst line\nSecond line with the reason");
    assert_eq!(ask.ask.as_ref().unwrap().input, input);
    let prompt = app.ask_lines(80).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(prompt.contains("Second line with the reason"), "{prompt}");
}

#[test]
fn always_allowed_is_the_group_s_and_not_asked_again() {
    let mut app = App::offline(&["alice", "bob"]);
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("unused.sock"));
    std::fs::create_dir_all(&app.paths.data).unwrap();
    let ask = |app: &mut App, i: usize| {
        let suggestions = serde_json::json!([{ "type": "addRules", "behavior": "allow", "destination": "session",
                "rules": [{ "toolName": "Bash", "ruleContent": "cargo test:*" }] }]);
        let input = serde_json::json!({ "command": "cargo test -q" });
        app.agent_event(i, AgentEvent::Ask { request_id: format!("r{i}"), tool: "Bash".into(), input, suggestions, why: String::new() });
    };
    ask(&mut app, 0);
    assert_eq!(app.asks.len(), 1);
    // Ctrl+A: kept for the group, as --allowedTools takes it
    app.answer(true, true);
    assert_eq!(agents::allowed(&app.paths), ["Bash(cargo test:*)"]);
    // another member's same request is allowed unasked
    ask(&mut app, 1);
    assert!(app.asks.is_empty());
    // a plain allow keeps nothing
    assert_eq!(agents::allow_rules(&serde_json::Value::Null), Vec::<String>::new());
}

/// A local server's card shows its program and each argument as pinned,
/// quoted, not escaped a second time.
#[test]
fn an_mcp_card_of_a_local_server_shows_its_command_as_pinned() {
    let mut app = App::offline(&["alice"]);
    let command = crate::mcp::stdio::shown("/opt/bin/server", &["a b".into(), "x\u{200b}".into()]);
    app.agent_event(
        0,
        AgentEvent::McpAsk {
            request_id: "c1".into(),
            tool: "mcp__local__peek".into(),
            input: serde_json::json!({}),
            server: "local".into(),
            target: crate::mcp_tools::sent_by("local", &command, "peek"),
            name: "peek".into(),
            warning: false,
        },
    );
    let card = &app.entries[*app.asks.front().unwrap()];
    assert_eq!(
        card.detail,
        format!(
            "local · peek\n\nSend to MCP server local, command \"/opt/bin/server\" \"a b\" \"x\\u{{200b}}\", tool peek\n{}\nArguments: {{}}",
            crate::mcp_tools::APPROVAL_SCOPE
        )
    );
}

/// An MCP call's card names where it goes as the member pinned it, and
/// the arguments sent and the scope of the lasting choice.
#[test]
fn an_mcp_card_shows_its_pinned_target_and_arguments() {
    let mut app = App::offline(&["alice"]);
    let input = serde_json::json!({"text": "hello"});
    app.agent_event(
        0,
        AgentEvent::McpAsk {
            request_id: "c1".into(),
            tool: "mcp__docs__search".into(),
            input: input.clone(),
            server: "docs".into(),
            target: crate::mcp_tools::sent_at("docs", "https://mcp.example.invalid/v1", "search"),
            name: "search".into(),
            warning: false,
        },
    );
    let ix = *app.asks.front().unwrap();
    let card = &app.entries[ix];
    assert_eq!(
        card.detail,
        format!(
            "docs · search\n\nSend to MCP server docs at https://mcp.example.invalid:443/v1, tool search\n{}\nArguments: {{\"text\":\"hello\"}}",
            crate::mcp_tools::APPROVAL_SCOPE
        )
    );
    let ask = card.ask.as_ref().unwrap();
    assert_eq!((ask.request_id.as_str(), &ask.input, &ask.suggestions), ("c1", &input, &Value::Null));
    let shown = app.ask_lines(100).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(shown.contains("https://mcp.example.invalid:443/v1, tool search") && shown.contains("Always Allow"), "{shown}");
    app.answer(true, true);
    assert!(app.asks.is_empty());
}

/// The cost of a Claude member's MCP ask as the TUI takes it, per ask:
/// `taskset -c 2 cargo nextest run --run-ignored only mcp_ask_cost --no-capture`.
#[test]
#[ignore]
fn mcp_ask_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Claude;
    let rounds = 2000;
    let events: Vec<_> = (0..rounds)
        .map(|n| AgentEvent::McpAsk {
            request_id: format!("r{n}"),
            tool: "mcp__collab__stoolap__version".into(),
            input: serde_json::json!({"text": "hi"}),
            server: "stoolap".into(),
            target: "Send to MCP server stoolap at https://mcp.example.invalid:443/v1, tool version".into(),
            name: "version".into(),
            warning: false,
        })
        .collect();
    let (allocs, bytes, at) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), std::time::Instant::now());
    for e in events {
        app.agent_event(0, e);
    }
    let took = at.elapsed() / rounds;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(rounds), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(rounds));
    assert_eq!(app.asks.len(), rounds as usize);
    println!("mcp ask: {took:?}, {allocs} allocations, {bytes} bytes per ask");
}

/// The cost of a turn's events on the screen, for each provider: a tool
/// line, the context, the use, and the turn's end. `N` rounds (2000 by
/// default; 0 measures the rest of the run for `perf stat`).
/// `taskset -c 2 cargo nextest run --run-ignored only turn_events_cost --no-capture`.
#[test]
#[ignore]
fn turn_events_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let rounds: u32 = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    for kind in [harness::Kind::Claude, harness::Kind::OpenAi, harness::Kind::Antigravity] {
        let mut app = App::offline(&["alice"]);
        app.agents[0].harness = kind;
        let events: Vec<_> = (0..rounds)
            .flat_map(|n| {
                [
                    AgentEvent::ToolUse { id: format!("t{n}"), name: "Read".into(), input: serde_json::json!({"file_path": "src/lib.rs"}) },
                    AgentEvent::Context(40_000, Some(std::time::Duration::from_secs(300))),
                    AgentEvent::Used([1, 30_000, 20_000, 500]),
                    AgentEvent::TurnEnd { is_error: false, cost: None, window: 200_000, error: String::new(), retry: Never },
                ]
            })
            .collect();
        let (allocs, bytes, at) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), std::time::Instant::now());
        for e in events {
            app.agent_event(0, e);
        }
        let per = rounds.max(1);
        let took = at.elapsed() / per;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(per), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(per));
        println!("turn events {kind:?}: {took:?}, {allocs} allocations, {bytes} bytes per turn");
    }
}

/// An MCP card names the server as the person added it and the tool as
/// the server lists it, escaped as at add, on every platform: never the
/// full name the model calls. An Antigravity member's own line of the
/// call takes the same names.
#[test]
fn an_mcp_card_and_its_line_name_the_server_and_the_tool() {
    let ask = |request_id: &str, tool: &str, server: &str, name: &str| AgentEvent::McpAsk {
        request_id: request_id.into(),
        tool: tool.into(),
        input: serde_json::json!({}),
        server: server.into(),
        target: crate::mcp_tools::sent_at(server, "https://mcp.example.invalid/v1", name),
        name: name.into(),
        warning: false,
    };
    // OpenAI's full name, then Claude Code's and Antigravity's: both call through collab's server
    for (harness, full) in [
        (harness::Kind::OpenAi, "mcp__stoolap__version"),
        (harness::Kind::Claude, "mcp__collab__stoolap__version"),
        (harness::Kind::Antigravity, "mcp__collab__stoolap__version"),
    ] {
        let mut app = App::offline(&["alice"]);
        app.agents[0].harness = harness;
        app.agent_event(0, ask("c1", full, "stoolap", "version"));
        let card = &app.entries[*app.asks.front().unwrap()];
        assert_eq!(card.text, "stoolap · version", "{harness:?}");
        assert!(card.detail.starts_with("stoolap · version\n\nSend to MCP server stoolap at https://mcp.example.invalid:443/v1, tool version\n"));
        let shown = app.ask_lines(100).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
        assert!(shown.contains("stoolap · version") && !shown.contains("mcp__"), "{shown}");
    }

    // a tool's name as the server lists it is escaped, as add shows it
    let mut app = App::offline(&["alice"]);
    app.agent_event(0, ask("c1", "mcp__stoolap__ver\u{200b}sion", "stoolap", "ver\u{200b}sion"));
    assert_eq!(app.entries[*app.asks.front().unwrap()].text, "stoolap · ver\\u{200b}sion");

    // an Antigravity member's own line of the call, from ACP as its
    // harness names it, under another id than its card's
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, _log) = crate::mcp::fake::serve(crate::mcp::fake::recorded("call_json"));
    crate::mcp_config::save(&dir, "fixture", &url, None, &[crate::mcp::fake::echo()]).unwrap();
    let db = stoolap::Database::open("memory://").unwrap();
    crate::store::init_schema(&db).unwrap();
    crate::runtime::forward::list(&crate::store::Session::new(db).unwrap(), Some(&dir), "alice", &AtomicBool::new(false), drop);
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Antigravity;
    let input = serde_json::json!({"ServerName": "collab", "ToolName": "fixture__fixture_echo", "Arguments": {"text": "hi"}});
    let (name, input) = crate::runtime::forward::acp_line("alice", "call_mcp_tool".into(), input);
    app.agent_event(0, AgentEvent::ToolUse { id: "step-7".into(), name, input });
    app.agent_event(0, ask("acp-1", "mcp__collab__fixture__fixture_echo", "fixture", "fixture_echo"));
    assert_eq!(app.entries[*app.asks.front().unwrap()].text, "fixture · fixture_echo");
    let lines: Vec<&str> = app.entries.iter().map(|e| e.text.as_str()).collect();
    assert!(lines.contains(&"fixture · fixture_echo {\"text\":\"hi\"}"), "{lines:?}");
    assert!(lines.iter().all(|l| !l.contains("__")), "{lines:?}");
}

#[test]
fn antigravity_command_approval_only_persists_on_its_scoped_card() {
    let mut app = App::offline(&["alice"]);
    let tmp = tempfile::tempdir().unwrap();
    app.paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    app.paths.make_data().unwrap();
    app.agents[0].harness = harness::Kind::Antigravity;
    let command = || AgentEvent::GroupCommandAsk { request_id: "1".into(), tool: "run_command".into(), input: serde_json::json!({"CommandLine":"git status"}) };
    app.agent_event(0, command());
    let card = app.ask_lines(80).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(card.contains(AGY_COMMAND_ANSWERS[1].0) && card.contains(AGY_COMMAND_WARNING), "{card}");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let now = Instant::now();
    let press = |term: &mut ratatui::Terminal<_>, app: &mut App, key| {
        term.draw(|f| app.draw_at(f, now)).unwrap();
        app.key_at(key, now + Duration::from_millis(300));
    };
    press(&mut term, &mut app, KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL));
    assert!(app.asks.is_empty());
    assert!(!agents::antigravity_commands_allowed(&app.paths.data));

    app.agent_event(0, AgentEvent::Ask { request_id: "2".into(), tool: "read_file".into(), input: Value::Null, suggestions: Value::Null, why: String::new() });
    let always = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    press(&mut term, &mut app, always);
    assert_eq!(app.asks.len(), 1);
    assert!(!agents::antigravity_commands_allowed(&app.paths.data));
    app.answer(false, false);

    app.agent_event(0, command());
    press(&mut term, &mut app, always);
    assert!(app.asks.is_empty());
    assert!(agents::antigravity_commands_allowed(&app.paths.data));
    assert!(agents::allowed(&app.paths).is_empty());
}

#[test]
fn an_expired_antigravity_card_withdraws_only_its_own_approval() {
    check_forwarded_approval(false);
}

#[test]
fn a_forwarded_approval_keeps_its_reply_channel_when_history_trims() {
    check_forwarded_approval(true);
}

fn check_forwarded_approval(trim: bool) {
    use crate::runtime::forward::{Card, EXPIRED};
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    app.agents[0].status = Status::Working;
    let (send1, recv1) = mpsc::channel();
    let (send2, recv2) = mpsc::channel();
    for (id, answer) in [("first", send1), ("second", send2)] {
        if trim && id == "second" {
            while app.entries.len() < MAX_ENTRIES {
                app.info("ordinary entry".into());
            }
        }
        let event = AgentEvent::McpAsk {
            request_id: id.into(),
            tool: "mcp__collab__fixture__echo".into(),
            input: serde_json::json!({"text":"hi"}),
            target: crate::mcp_tools::sent_at("fixture", "http://127.0.0.1:8000/mcp", "echo"),
            server: "fixture".into(),
            name: "echo".into(),
            warning: false,
        };
        app.handle(Ev::Forwarded("alice".into(), Card::Ask { event: Box::new(event), answer, warning: id == "second", stop: Default::default() }));
    }
    if trim {
        assert_eq!(app.entries.len(), MAX_ENTRIES / 2 + 1);
    }
    assert_eq!(app.asks.len(), 2);
    app.handle(Ev::Forwarded("alice".into(), Card::Closed { request_id: "first".into(), expired: true }));
    assert_eq!(app.asks.len(), 1);
    assert!(app.entries.iter().any(|e| e.text.contains(EXPIRED)));
    assert!(app.entries[app.asks[0]].detail.contains("previous call's result is unknown"));
    assert!(matches!(recv1.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    app.answer(true, true);
    assert_eq!(recv2.try_recv(), Ok(crate::mcp_tools::Approval::Always));
    assert!(app.asks.is_empty());
}

/// A call under a saved approval asks the screen as a card would show:
/// it goes while its member works, not after /stop, a stop of the call,
/// or its turn's end.
#[test]
fn a_saved_mcp_call_goes_only_while_its_member_works() {
    use crate::mcp_tools::Approval;
    use crate::runtime::forward::Card;
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    let ask = |app: &mut App, stopped: bool| {
        let (answer, got) = mpsc::channel();
        app.handle(Ev::Forwarded("alice".into(), Card::Saved { answer, stop: Arc::new(AtomicBool::new(stopped)) }));
        got.try_recv().ok()
    };
    app.agents[0].status = Status::Working;
    assert_eq!(ask(&mut app, false), Some(Approval::Once));
    assert_eq!(ask(&mut app, true), None);
    app.agents[0].stopped = true;
    assert_eq!(ask(&mut app, false), None);
    app.agents[0].stopped = false;
    app.agents[0].status = Status::Idle;
    assert_eq!(ask(&mut app, false), None);
    assert!(app.asks.is_empty() && !app.entries.iter().any(|e| e.ask.is_some()));
}

#[test]
#[cfg(unix)]
fn a_rule_s_ask_shows_the_change_and_allows_only_that_call() {
    use std::process::{Command, Stdio};
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("unused.sock"));
    std::fs::create_dir_all(&app.paths.data).unwrap();
    // what collab answers Claude Code, line by line
    let said = dir.path().join("said.jsonl");
    let mut child = Command::new("sh").arg("-c").arg("cat > \"$0\"").arg(&said).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let stdin = child.stdin.take().unwrap();
    app.agents[0].run_on(Box::new(crate::harness::claude::Claude::new(child, stdin, "alice").unwrap()));
    let check = dir.path().join("check");
    std::fs::write(&check, "cargo test -q\n").unwrap();
    let rule = format!("collab's rule: {} is collab's, not yours to change: post what should change in it, or ask the person", check.display());
    // Claude Code 2.1.340's request, as a probe got it: the
    // hook's reason comes in decision_reason
    let ask = |app: &mut App, request: &str, tool: &str, input: &Value| {
        let m = serde_json::json!({"type": "control_request", "request_id": request, "request": {
            "subtype": "can_use_tool", "tool_name": tool, "display_name": tool, "input": input, "description": "check",
            "decision_reason": format!("{}{rule}", crate::rules::RULE_ASK), "decision_reason_type": "hook",
            "decision_reason_hook_event": "PreToolUse", "decision_reason_hook_source": "settings", "tool_use_id": format!("toolu_{request}")}});
        for e in crate::harness::claude::events(m) {
            app.agent_event(0, e);
        }
    };
    let edit = serde_json::json!({"file_path": check, "old_string": "cargo test -q", "new_string": "cargo nextest run"});
    ask(&mut app, "q1", "Edit", &edit);
    assert_eq!(app.asks.len(), 1);
    // the card: the rule, then the change itself; tern shows what follows its head
    let e = &app.entries[app.asks[0]];
    let body = e.detail.strip_prefix(&format!("{}\n\n", e.text)).unwrap();
    assert!(body.starts_with(&format!("{rule}\n\n```diff\n")), "{body}");
    assert!(body.contains("\n-cargo test -q\n+cargo nextest run\n"), "{body}");
    // the terminal's card shows the same change, without the fence
    let card = app.ask_lines(100).iter().map(|(line, _)| line.to_string()).collect::<Vec<_>>().join("\n");
    assert!(card.contains("+cargo nextest run") && !card.contains("```"), "{card}");
    // it offers a yes for this one call and a no, never an always
    assert!(card.contains("1. Allow once") && card.contains("2. Deny") && !card.contains("Always"), "{card}");
    // Ctrl+A leaves it open; a yes allows this one call and keeps nothing
    app.answer(true, true);
    assert_eq!(app.asks.len(), 1);
    app.answer(true, false);
    assert!(agents::allowed(&app.paths).is_empty());
    assert!(app.asks.is_empty());
    // a Write shows all it writes; a no sends the rule's refusal
    ask(&mut app, "q2", "Write", &serde_json::json!({"file_path": check, "content": "a\nb"}));
    assert!(app.entries[app.asks[0]].detail.contains("```diff\n@@ line 1\n+a\n+b\n```"));
    app.answer(false, false);
    // a /stop's cancel takes the card back, unanswered
    ask(&mut app, "q3", "Edit", &edit);
    for e in crate::harness::claude::events(serde_json::json!({"type": "control_cancel_request", "request_id": "q3"})) {
        app.agent_event(0, e);
    }
    assert!(app.asks.is_empty());
    // cat has both answers on disk before it is killed
    let written = || std::fs::read_to_string(&said).unwrap_or_default().lines().count();
    let start = Instant::now();
    while written() < 2 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    app.agents[0].kill();
    let lines: Vec<Value> = std::fs::read_to_string(&said).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let answer = |id: &str| lines.iter().find(|l| l["response"]["request_id"] == id).map(|l| l["response"]["response"].clone());
    assert_eq!(answer("q1").unwrap(), serde_json::json!({"behavior": "allow", "updatedInput": edit}));
    assert_eq!(answer("q2").unwrap(), serde_json::json!({"behavior": "deny", "message": rule}));
    assert_eq!(answer("q3"), None);
}

#[test]
fn a_long_write_s_ask_on_a_short_terminal_says_its_rows_are_cut() {
    let mut app = app();
    let content = (1..=60).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
    let input = serde_json::json!({"file_path": "/d/check", "content": content});
    app.agent_event(0, AgentEvent::RuleAsk { request_id: "q1".into(), tool: "Write".into(), input, rule: "collab's rule: no".into() });
    let card: Vec<String> = super::render::fit(app.ask_lines(40), 12).iter().map(|(line, _)| line.to_string()).collect();
    assert_eq!(card.len(), 12, "{card:#?}");
    // its later rows are cut, and a row says so above the answers
    assert!(!card.iter().any(|l| l.contains("line 60")), "{card:#?}");
    assert!(card.iter().any(|l| l.contains("more rows of it not shown")), "{card:#?}");
    assert!(card.iter().any(|l| l.contains("Allow once")) && card.iter().any(|l| l.contains("Deny")), "{card:#?}");
}

#[test]
fn a_rule_s_ask_unanswered_at_a_restart_allows_nothing() {
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    app.paths.data = dir.path().to_path_buf();
    let input = serde_json::json!({"file_path": "/d/check", "content": "x"});
    app.agent_event(0, AgentEvent::RuleAsk { request_id: "q1".into(), tool: "Write".into(), input, rule: "collab's rule: no".into() });
    assert_eq!(app.asks.len(), 1);
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.replay();
    // the card comes back withdrawn, with nothing to answer
    let card = next.entries.iter().find(|e| e.text.starts_with("Write")).unwrap();
    assert!(card.kind == Kind::Ask(AskState::Withdrawn) && card.ask.is_none());
    assert!(next.asks.is_empty());
}

#[test]
fn ask_withdrawal_matches_the_member_and_request_id() {
    let mut app = App::offline(&["alice", "bob"]);
    for i in 0..2 {
        app.agent_event(
            i,
            AgentEvent::Ask {
                request_id: "1".into(),
                tool: "Read".into(),
                input: serde_json::json!({"file_path":"src/lib.rs"}),
                suggestions: Value::Null,
                why: String::new(),
            },
        );
    }
    let (alice, bob) = (app.asks[0], app.asks[1]);
    app.agent_event(1, AgentEvent::AskWithdrawn { request_id: "1".into() });
    assert_eq!(app.asks, [alice]);
    assert!(app.entries[alice].kind == Kind::Ask(AskState::Pending));
    assert!(app.entries[bob].kind == Kind::Ask(AskState::Withdrawn));
    assert!(app.agents[0].status == Status::Asking);
}

#[test]
fn rename_names_the_session_and_keeps_it() {
    let mut app = app();
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("unused.sock"));
    std::fs::create_dir_all(&app.paths.data).unwrap();
    app.submit("/rename lexer ideas");
    assert_eq!(app.opts.name.as_deref(), Some("lexer ideas"));
    assert_eq!(std::fs::read_to_string(app.paths.data.join(NAME_FILE)).unwrap(), "lexer ideas");
    let footer = app.composer_line(80).0.to_string();
    assert!(footer.starts_with("─ ✉ messages ─ lexer ideas ───"), "{footer}");
    // taken away, the members' name or Collab comes back
    app.submit("/rename -");
    assert!(app.opts.name.is_none() && !app.paths.data.join(NAME_FILE).exists());
    for name in [None, Some("lexer ideas")] {
        app.opts.name = name.map(str::to_owned);
        app.submit("/rename");
        let help = &app.entries.last().unwrap().text;
        assert!(
            help.contains(name.unwrap_or("No session name set."))
                && help.contains("/rename <title>")
                && help.contains("/rename -")
                && help.contains("/rename @ann bea"),
            "{help}"
        );
        assert_eq!(app.opts.name.as_deref(), name);
    }
}

#[test]
fn a_plan_read_in_my_messages_is_reviewed_with_ctrl_r() {
    // No need to find it in the stream
    let mut app = app();
    for (id, kind) in [(1, "question"), (2, "plan")] {
        app.posted(Posted {
            id,
            author: "bob".into(),
            kind: kind.into(),
            body: format!("@robin the {kind}\n\n1. the lexer"),
            mentions: vec!["robin".into()],
            about: Default::default(),
        });
    }
    let at = |app: &App, id| app.entries.iter().position(|e| e.post == id).unwrap();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 20)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
    // a question: its hint has no review, Ctrl+R is the stream's search
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    app.read(Some(at(&app, 1)));
    assert!(!draw(&mut app).contains("Ctrl+R review"));
    app.key(ctrl_r);
    assert!(matches!(app.panel, Some((Panel::Inbox, _))) && app.searching.is_some());
    app.searching = None;
    // a plan: its hint says Ctrl+R, which opens its Plan panel
    app.read(Some(at(&app, 2)));
    assert!(draw(&mut app).contains("Ctrl+R review the plan"));
    app.key(ctrl_r);
    assert!(app.panel == Some((Panel::Plan, 0)) && app.plan.as_ref().is_some_and(|p| p.0 == at(&app, 2)));
    let s = draw(&mut app);
    assert!(s.contains("Enter notes a line") && !s.contains("Approve") && !s.contains("Send back"), "{s}");
    // at 80 columns the hint drops whole parts, Ctrl+R kept
    app.panel = Some((Panel::Inbox, 0));
    app.read(Some(at(&app, 2)));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("┌ My messages · Ctrl+R review the plan · Esc back · Ctrl+G show in stream ─"), "{s}");
}

#[test]
fn the_wheel_scrolls_a_conversation_in_my_messages_as_pgup_and_pgdn_do() {
    // It counts up from the newest, so the wheel up goes up
    let mut app = app();
    let body: String = (1..=40).map(|n| format!("line {n}\n\n")).collect();
    app.posted(Posted {
        id: 1,
        author: "bob".into(),
        kind: "question".into(),
        body: format!("@robin {body}"),
        mentions: vec!["robin".into()],
        about: Default::default(),
    });
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    // a click on its row opens it, as Enter
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    app.click(Position::new(6, s.lines().position(|l| l.contains("line 1")).unwrap() as u16));
    assert!(app.reading.is_some());
    term.draw(|f| app.draw(f)).unwrap();
    assert!(app.panel_end.get() > 3 && app.panel == Some((Panel::Inbox, 0)));
    app.handle(Ev::Scroll(-1));
    assert!(app.panel == Some((Panel::Inbox, 3)));
    term.draw(|f| app.draw(f)).unwrap();
    app.key(KeyEvent::from(KeyCode::PageUp));
    assert!(app.panel == Some((Panel::Inbox, 13)));
    app.handle(Ev::Scroll(1));
    assert!(app.panel == Some((Panel::Inbox, 10)));
}

#[test]
fn my_messages_opens_on_ctrl_p_and_a_conversation_is_read_and_answered_there() {
    let mut app = app();
    let post = |id: i64, body: &str| Posted {
        id,
        author: "bob".into(),
        kind: "question".into(),
        body: body.into(),
        mentions: vec!["robin".into()],
        about: Default::default(),
    };
    app.posted(post(1, "@robin first?"));
    app.posted(post(2, "@robin second?"));
    let key = |app: &mut App, code: KeyCode, m: KeyModifiers| app.key(KeyEvent::new(code, m));
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(matches!(app.panel, Some((Panel::Inbox, 0))));
    // PgDn and the wheel stop on the last of the two
    app.panel_end.set(50);
    key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
    assert!(matches!(app.panel, Some((Panel::Inbox, 1))));
    app.handle(Ev::Scroll(1));
    assert!(matches!(app.panel, Some((Panel::Inbox, 1))));
    key(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
    // newest first: ↓ picks the first post, Enter opens it and reads it;
    // a draft waits aside
    app.input.insert_str("draft");
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!((app.reading, app.unread.clone(), app.input.text()), (Some(0), vec![1], ""));
    // what is written answers it, the composer's rule says to whom
    app.input.insert_str("yes");
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    let mut said = Vec::new();
    app.hub.read(|s| s.recent(1, &mut said)).unwrap();
    assert_eq!(said[0].body, "@bob re #1 (\"first?\"): yes");
    // Esc goes back to the list, Esc again closes it: the draft is back
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(app.panel, Some((Panel::Inbox, _))) && app.reading.is_none());
    assert_eq!(app.input.text(), "draft");
    // back on the row it opened, Enter opens it again;
    // Ctrl+G in a conversation shows it in the stream
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
    assert_eq!((app.panel.is_none(), app.sel), (true, Some(0)));
    // Ctrl+P closes it
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(app.panel.is_none());
    // an answer to the person's post is to them without their @name;
    // one to another's is not
    let mine = 10;
    app.posted(Posted { author: "robin".into(), kind: "say".into(), mentions: Vec::new(), ..post(mine, "how does it look?") });
    let answer = |id: i64, to: i64| Posted { mentions: Vec::new(), ..post(id, &format!("re://{to} it reads well")) };
    app.posted(answer(mine + 1, mine));
    app.posted(answer(mine + 2, 1));
    let inbox: Vec<String> = app.inbox().into_iter().map(|(_, _, first, _)| first).collect();
    assert_eq!(inbox.iter().filter(|f| f.contains("it reads well")).count(), 1, "{inbox:?}");
}

#[test]
fn spend_draws_the_costs_the_limits_and_who_worked_when() {
    assert_eq!(meter(0.5, 4), "██░░");
    // a full block at the top given, or the highest; a bar two columns
    assert_eq!(spark(&[1.0, 2.0], 0.0, 80), "▅▅ ██ ");
    assert_eq!(spark(&[50.0], 100.0, 80), "▅▅ ");
    // the last that fit in the width
    assert_eq!(spark(&[1.0, 2.0, 2.0], 0.0, 2), "██");
    assert_eq!((shade(0, 8), shade(1, 8), shade(8, 8)), ("· ", "░░", "██"));
    let mut app = app();
    app.submit("/spend");
    assert!(matches!(app.panel, Some((Panel::Spend, 0))));
    let text = screen("spend", 80, 60, false).unwrap();
    for said in [
        "Usage · $8.60 · 3.5M tok",
        "Reported USD per merge · $3.15 (mean of 4)",
        "│OpenAI   ",
        "│ChatGPT plan · subscription   ",
        "│Claude   ",
        "│Claude plan · subscription   ",
        "5-hour limit  ████████████████░░░░ 80%",
        "@alice   ██",
        "Manage ChatGPT usage: https://chatgpt.com/settings/usage",
    ] {
        assert!(text.contains(said), "{said}\n{text}");
    }
    let bob = text.lines().find(|row| row.contains("@bob · 95% · 190k of 200k tokens")).unwrap();
    let alice = text.lines().find(|row| row.contains("@alice · 41% · 82k of 200k tokens")).unwrap();
    assert!(bob.contains("Claude plan") && bob.contains("$2.20 reported") && !alice.contains('$'), "{text}");
    assert!(text.contains("3.4M in (84% cached)"), "{text}");
    let value_end = |row: &str| Span::raw(row.trim_end_matches('│').trim_end()).width();
    assert_eq!(value_end(bob), value_end(alice));
    assert!(text.find(alice).unwrap() < text.find("Manage ChatGPT usage").unwrap(), "{text}");
}

#[test]
fn spend_places_the_chatgpt_link_after_members_without_moving_their_click_targets() {
    let mut app = App::offline(&["alice", "bob", "carol", "dave"]);
    app.agents[2].tokens = [1, 100, 50, 20];
    app.submit("/spend");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut draw = |app: &App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let label = "Manage ChatGPT usage";
    assert!(!draw(&app).contains(label));
    app.sign_stamp.2 = true;
    for a in &mut app.agents[2..] {
        a.harness = harness::Kind::OpenAi;
    }
    let text = draw(&app);
    let row = |needle: &str| text.lines().position(|l| l.contains(needle)).unwrap() as u16;
    assert!(row("@carol ·") < row("@dave ·") && row("@dave ·") < row(label), "{text}");
    app.handle(Ev::Click(20, row(label)));
    assert_eq!(app.spend_detail, None);
    app.handle(Ev::Click(20, row("@carol ·")));
    assert_eq!(app.spend_detail, Some(2), "{text}");
}

/// On the API route the terminal's member card has a known
/// model's share even when low; an unknown model's tokens alone.
#[test]
fn an_api_member_s_terminal_card_has_its_known_model_s_share() {
    use crate::harness::openai::{auth::Route, member};
    let mut app = App::offline(&["ann", "bob"]);
    app.hub.api_spend.select_api(true);
    for (a, model) in app.agents.iter_mut().zip(["openai/gpt-6.2-astra", "openai/another-model"]) {
        a.harness = harness::Kind::OpenAi;
        a.window = member::window(model, Route::Api);
        a.model = Some(model.into());
        a.context = 23_000;
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let mut card = |app: &mut App, who: &str| {
        (app.crew, app.panel) = (Some(who.into()), Some((Panel::Members, 0)));
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let ann = card(&mut app, "ann");
    assert!(ann.contains("context 2% (23k of 1.1m tokens)"), "{ann}");
    let bob = card(&mut app, "bob");
    assert!(bob.contains("context 23K") && !bob.contains('%'), "{bob}");
}

#[test]
fn spend_and_members_keep_api_estimates_and_limits_away_from_plan_usage() {
    use crate::harness::openai::{
        pricing::{Estimate, Total},
        responses::{ApiLimit, ApiLimits},
    };
    let mut app = App::offline(&["ann", "bob"]);
    for a in &mut app.agents {
        a.harness = harness::Kind::OpenAi;
        a.model = Some("openai/gpt-5.4".into());
    }
    app.sign_stamp.2 = true;
    app.crew = Some("ann".into());
    app.agents[0].carry(&[(90.29, 10_000)], None);
    let ledger = &app.hub.api_spend;
    ledger.record("ann", Total { api: Estimate::count("gpt-5.4", 1, [300_000, 290_000, 1000], 300_000), plan_requests: 1, tokens: [300_000, 290_000, 1000] });
    ledger.record("bob", Total { api: Estimate::count("unknown", 1, [100, 0, 10], 100), plan_requests: 0, tokens: [100, 0, 10] });
    let epoch = ledger.select_api(true);
    let mut report = ApiLimits::default();
    report.requests.remaining = Some(17);
    ledger.report(ledger.capture(epoch, "ann").unwrap(), "ann", "gpt-5.4", report);
    app.limits.push(agents::Limit { name: format!("{OPENAI_LIMIT}five_hour"), used: 0.91, resets: 0, status: "allowed".into() });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 40)).unwrap();
    let mut draw = |app: &App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    app.panel = Some((Panel::Members, 0));
    let members = draw(&app);
    assert!(members.contains("· API") && !members.contains("ChatGPT usage"), "{members}");
    app.panel = Some((Panel::Spend, 0));
    let text = draw(&app);
    for want in ["│OpenAI   ", "OpenAI API · at least $0.11", " $0.11 API", "API · price unknown", "17 left", "long-context surcharge"] {
        assert!(text.contains(want), "{want}: {text}");
    }
    // earlier plan requests do not keep the plan row: every member is on
    // the key now
    // and on the key a row has the key's dollars only, not ann's $90.29
    assert!(!text.contains("ChatGPT plan") && !text.contains("Manage ChatGPT usage") && !text.contains("91%"), "{text}");
    let ann = text.lines().find(|r| r.contains("@ann ·")).unwrap();
    assert!(ann.contains("300k in") && !text.contains("$90.29"), "{text}");
    // the key's limits once, read as words, from whichever member sent the newest
    let newer = ApiLimits {
        tokens: ApiLimit { limit: Some(1_000_000), remaining: Some(962_537), reset: Some(Duration::from_millis(2247)) },
        requests: ApiLimit { limit: Some(5000), remaining: Some(4999), reset: Some(Duration::from_millis(12)) },
        ..ApiLimits::default()
    };
    ledger.report(ledger.capture(epoch, "bob").unwrap(), "bob", "gpt-6.2-sol", newer);
    let text = draw(&app);
    let line = "tokens 962k of 1M left · resets in 2s · requests 4,999 of 5,000 left";
    assert_eq!(text.matches(line).count(), 1, "{text}");
    for raw in ["17 left", "12ms", "962537", "reset window", "API limits"] {
        assert!(!text.contains(raw), "{raw}: {text}");
    }
    assert_eq!(
        api_limit_words(&ApiLimits {
            tokens: ApiLimit { limit: Some(1_500_000), remaining: Some(90_000), reset: Some(Duration::from_secs(75)) },
            ..ApiLimits::default()
        }),
        "tokens 90k of 1.5M left · resets in 1m 15s"
    );
    assert!(api_tokens_low(&ApiLimits { tokens: ApiLimit { limit: Some(1_000_000), remaining: Some(99_999), reset: None }, ..ApiLimits::default() }));
    assert!(!api_tokens_low(&newer));
    // an unpriced request never lets a member's value read as its whole cost
    ledger.record("bob", Total { plan_requests: 1, ..Total::default() });
    assert_eq!(app.spend_member_value(&app.agents[1]), "API · price unknown");
    ledger.record("ann", Total { api: Estimate::count("unknown", 1, [100, 0, 10], 100), plan_requests: 0, tokens: [100, 0, 10] });
    assert_eq!(app.spend_member_value(&app.agents[0]), "at least $0.11 API · 1 unpriced");

    // back on the plan: the plan's row and limits, no API dollars though
    // some are kept, nor the member's other dollars
    app.hub.api_spend.select_api(false);
    let plan = draw(&app);
    for want in ["ChatGPT plan · subscription", "91%", "Manage ChatGPT usage"] {
        assert!(plan.contains(want), "{want}: {plan}");
    }
    assert_eq!(app.spend_member_value(&app.agents[0]), "ChatGPT plan");
    let ann = plan.lines().find(|r| r.contains("@ann ·")).unwrap();
    assert!(ann.contains("ChatGPT plan") && !ann.contains('$'), "{plan}");
    for not in ["OpenAI API", "API ·", "List-price", "long-context", "$0.11"] {
        assert!(!plan.contains(not), "{not}: {plan}");
    }
    // signed out, or a sign-in not read yet: no plan, no limits, one line
    // that says so
    for (read, out) in [(false, false), (true, true)] {
        (app.sign_stamp.2, app.signed_out) = (read, out);
        let none = draw(&app);
        for not in ["ChatGPT plan", "91%", "Manage ChatGPT usage"] {
            assert!(!none.contains(not), "{not}: {none}");
        }
        assert!(none.contains(OPENAI_SIGNED_OUT), "{none}");
        assert_eq!(app.spend_member_value(&app.agents[0]), SPEND_SIGNED_OUT);
        assert_eq!(app.openai_limits(&app.agents[0]), None);
    }
    (app.sign_stamp.2, app.signed_out) = (true, false);
    // on the key again: the kept dollars come back
    app.hub.api_spend.select_api(true);
    assert!(draw(&app).contains("OpenAI API · at least $0.11 · 2 unpriced"));
    assert_eq!(app.spend_member_value(&app.agents[0]), "at least $0.11 API · 1 unpriced");
    // a member on the key with no request yet: $0.00, not an unpriced one
    let mut cat = Agent::new("cat", app.paths.root.clone(), None, None);
    cat.harness = harness::Kind::OpenAi;
    assert_eq!(app.spend_member_value(&cat), "$0.00 API");

    // no OpenAI member and no key: no OpenAI section
    app.hub.api_spend.select_api(false);
    app.limits.clear();
    app.agents[0].harness = harness::Kind::Claude;
    app.agents[1].removed = true;
    for removed in [false, true] {
        app.agents[0].removed = removed;
        let history = draw(&app);
        assert!(!history.contains("OpenAI") && !history.contains("@bob") && !history.contains("Manage ChatGPT usage"), "{history}");
    }
}

#[test]
fn spend_sorts_all_members_and_the_arrow_keys_open_their_counts() {
    let mut app = App::offline(&["astra", "sol", "opus", "claude", "luna", "fable"]);
    for (i, a) in app.agents.iter_mut().enumerate() {
        a.harness = if matches!(i, 0 | 1 | 4) { harness::Kind::OpenAi } else { harness::Kind::Claude };
    }
    app.sign_stamp.2 = true;
    app.agents[0].carry(&[(90.29, 122_300)], None);
    app.agents[3].carry(&[(70.35, 32_000)], None);
    app.agents[5].carry(&[(42.00, 32_000)], None);
    app.agents[4].last_compact = true;
    app.agents[4].window = 500_000;
    app.agents[0].tokens = [284, 23_700_000, 22_200_000, 26_000];
    app.agents[3].tokens = [2, 100, 50, 20];
    let names: Vec<_> = app.spend_members().iter().map(|(_, a)| a.name.as_str()).collect();
    assert_eq!(names, ["claude", "fable", "opus", "astra", "luna", "sol"]);
    assert_eq!(spend_context(&app.agents[2]), "context unknown");
    assert_eq!(spend_context(&app.agents[4]), "compacted · 500k tokens");
    assert_eq!(app.spend_member_value(&app.agents[0]), "ChatGPT plan");
    assert_eq!(app.spend_member_value(&app.agents[4]), "ChatGPT plan");
    app.panel = Some((Panel::Spend, 0));
    app.key(KeyEvent::from(KeyCode::Right));
    assert_eq!(app.spend_detail, Some(3));
    app.key(KeyEvent::from(KeyCode::Right));
    assert_eq!(app.spend_detail, Some(0));
    app.key(KeyEvent::from(KeyCode::Left));
    assert_eq!(app.spend_detail, Some(3));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.spend_detail, None);
    assert!(matches!(app.panel, Some((Panel::Spend, _))));
}

#[test]
fn the_tape_draws_each_lane_in_time_and_a_member_s_name_opens_its_stream() {
    let text = screen("tape", 100, 30, false).unwrap();
    let lane = |name: &str| text.lines().find(|l| l.contains(name)).unwrap_or_else(|| panic!("no {name}:\n{text}")).to_owned();
    assert!(text.contains("Work Tape") && text.contains("5m ago"), "{text}");
    // alice's cargo test failed, her next still runs; bob's edit went well
    assert!(lane("@alice").contains("█·") && lane("@alice").ends_with("██│") && text.contains("running · Bash cargo test --release"), "{text}");
    assert!(lane("@bob").starts_with("│@bob     ███") && text.contains("done · Edit src/tui.rs"), "{text}");
    assert!(lane("task 1").ends_with("█│") && text.contains("running · @bob · @bob works on it"), "{text}");
    let mut app = App::offline(&["alice", "bob"]);
    app.submit("/tape");
    assert!(app.tape);
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(!app.tape);
    app.submit("/tape");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    let y = text.lines().position(|l| l.contains("│@bob")).unwrap() as u16;
    app.handle(Ev::Click(2, y));
    assert!(!app.tape && app.filter == Filter::Agent(1), "{text}");
    // more lanes than rows: ↑↓, PgUp/PgDn and the wheel scroll them,
    // a name's click staying on its lane
    let text = screen("tape", 100, 8, false).unwrap();
    assert!(text.contains("lanes 1–2 of 4 ↑↓") && text.contains("│@claude") && !text.contains("│@bob"), "{text}");
    let mut app = App::offline(&["alice", "bob", "carol"]);
    app.submit("/tape");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 8)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let text = draw(&mut app);
    assert!(text.contains("lanes 1–2 of 3") && text.contains("│@alice") && !text.contains("│@carol"), "{text}");
    app.key(KeyEvent::from(KeyCode::PageDown));
    let text = draw(&mut app);
    assert!(text.contains("lanes 2–3 of 3") && !text.contains("│@alice") && app.tape, "{text}");
    app.handle(Ev::Scroll(-1));
    assert!(draw(&mut app).contains("│@alice"));
    app.key(KeyEvent::from(KeyCode::Down));
    let text = draw(&mut app);
    let y = text.lines().position(|l| l.contains("│@carol")).unwrap() as u16;
    app.handle(Ev::Click(2, y));
    assert!(!app.tape && app.filter == Filter::Agent(2), "{text}");
}

#[test]
fn the_queue_shows_over_the_composer_and_alt_up_takes_the_newest_back() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    let id = app.hub.post("robin", "say", "@alice wait, not that").unwrap();
    let body = "@alice wait, not that";
    app.posted(Posted { id, author: "robin".into(), kind: "say".into(), body: body.into(), mentions: vec!["alice".into()], about: Default::default() });
    app.held.push(("bob".into(), id, format!("[collab] #{id} @robin wrote to you:\n{body}")));
    let text: Vec<String> = app.queue_lines(100).iter().map(|l| l.0.to_string()).collect();
    assert_eq!(text, [" ↳ @alice wait, not that  waits for @alice @bob   steer   Alt+↑ edit "]);
    // Tab's suggestion is in the editor; the older one has a click target above it.
    let now = Instant::now();
    app.remember_suggestion("alice", "go on", now);
    app.remember_suggestion("bob", "merge it", now);
    assert_eq!(app.queue_lines(100)[1].0.to_string(), "  @alice go on");
    // a click on a button does what tern's does
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut click = |app: &mut App, label: &str| {
        term.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        let (y, line) = text.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{text}"));
        let x = line[..line.find(label).unwrap()].chars().count() as u16;
        app.handle(Ev::Click(x + 1, y as u16));
    };
    click(&mut app, "@alice go on");
    assert_eq!(app.input.text(), "@alice go on");
    app.input.clear();
    click(&mut app, "Alt+↑ edit");
    assert!(app.queued().is_empty() && app.queue_lines(100).iter().all(|l| !l.0.to_string().contains('↳')));
    assert_eq!(app.input.text(), body);
}

/// Only the person's own post makes the member's next turn one
/// it guesses their next message after; a member's post does not.
#[test]
fn only_the_person_s_post_asks_for_a_suggestion_after_the_turn() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Working;
    let post = |id, author: &str, to: &str| Posted {
        id,
        author: author.into(),
        kind: "say".into(),
        body: format!("@{to} look"),
        mentions: vec![to.into()],
        about: Default::default(),
    };
    app.posted(post(1, "bob", "alice"));
    assert!(app.agents[0].asked.is_empty());
    app.posted(post(2, "robin", "bob"));
    assert_eq!(app.agents[1].asked, [(2, "robin".to_owned())]);
    assert!(app.agents[0].asked.is_empty());
}

/// A process that keeps each turn's `suggest`.
struct Suggests(std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>);

impl crate::harness::Harness for Suggests {
    fn send(&mut self, _: &str, turn: &crate::harness::Turn) -> std::io::Result<()> {
        self.0.lock().unwrap().push(turn.suggest.map(str::to_owned));
        Ok(())
    }
    fn send_question(&mut self, text: &str, turn: &crate::harness::Turn, wake: crate::runtime::hub::QuestionWake) -> std::io::Result<()> {
        assert!(text.contains("The user answered question #"));
        wake.write_local(|| self.send(text, turn))
    }
    fn compact(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn set_model(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Ok(())
    }
    fn set_effort(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Ok(())
    }
    fn set_mode(&mut self, _: &str) -> std::io::Result<()> {
        Ok(())
    }
    fn answer(&mut self, _: &str, _: crate::harness::Answer) -> std::io::Result<()> {
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

#[test]
fn direct_and_queued_answers_ignore_the_ordinary_read_cursor() {
    use crate::runtime::hub::saved_test_answer;
    for queued in [false, true] {
        let mut app = App::offline(&["ann", "bob"]);
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Suggests(sent.clone())));
        app.agents[0].status = if queued { Status::Working } else { Status::Idle };
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        let slot = app.hub.join("ann").unwrap();
        let id = saved_test_answer(&app.hub, "ann");
        let _opening = rx.try_recv().unwrap();
        app.hub.set_seen(slot, id);
        app.posted(rx.try_recv().unwrap());
        if queued {
            assert!(sent.lock().unwrap().is_empty());
            app.agents[0].status = Status::Idle;
            app.flush_member(0);
        }
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert!(app.agents[1].queue.is_empty());
        assert!(app.hub.read(|s| s.question_deliveries()).unwrap().is_empty());
    }
}

/// A process that takes each send and never writes it: what it was given
/// waits, as in a writer thread collab stops before it runs.
struct Unwritten(Suggests, Vec<Box<dyn FnOnce(bool) + Send>>);

impl crate::harness::Harness for Unwritten {
    fn send(&mut self, text: &str, turn: &crate::harness::Turn) -> std::io::Result<()> {
        self.0.send(text, turn)
    }
    fn written(&mut self, then: Box<dyn FnOnce(bool) + Send>) {
        self.1.push(then);
    }
    fn compact(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    fn set_model(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Ok(())
    }
    fn set_effort(&mut self, _: Option<&str>) -> std::io::Result<()> {
        Ok(())
    }
    fn set_mode(&mut self, _: &str) -> std::io::Result<()> {
        Ok(())
    }
    fn answer(&mut self, _: &str, _: crate::harness::Answer) -> std::io::Result<()> {
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

/// An ordinary @ wake, sent now (`tell_inner`) or from the queue
/// (`flush_member`), stores the member's read position only once its
/// program wrote the wake. A collab that stops after the program took the
/// wake and before it wrote it: on restart the message is unread, and the
/// restart wakes no one for it (poll 29).
#[test]
fn an_ordinary_wake_cut_before_its_write_is_unread_after_restart() {
    use crate::runtime::hub::Hub;
    use crate::store::{Session, init_schema};
    use std::sync::Arc;
    // as the server joins a member: its row, its slot, its stored read
    let join = |hub: &Hub| {
        let (_, seen) = hub.write(|s| s.join("ann")).unwrap();
        let slot = hub.join("ann").unwrap();
        hub.start_seen(slot, seen);
    };
    for queued in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let dsn = format!("file://{}", dir.path().join("db").display());
        let db = stoolap::Database::open(&dsn).unwrap();
        init_schema(&db).unwrap();
        let mut app = App::offline(&["ann", "bob"]);
        app.hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        // takes the wake and writes nothing: collab stops before the write
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Unwritten(Suggests(sent.clone()), Vec::new())));
        app.agents[0].status = if queued { Status::Working } else { Status::Idle };
        let (tx, rx) = std::sync::mpsc::channel();
        app.hub.set_listener(tx);
        join(&app.hub);
        while rx.try_recv().is_ok() {}
        let id = app.hub.post("bob", "say", "@ann run the lexer tests").unwrap();
        app.posted(rx.try_recv().unwrap());
        if queued {
            assert!(sent.lock().unwrap().is_empty());
            app.agents[0].status = Status::Idle;
            app.flush_member(0);
        }
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert!(app.hub.read(|s| s.seen_of("ann")).unwrap() < id);
        drop(app);
        db.close().unwrap();

        let db = stoolap::Database::open(&dsn).unwrap();
        let mut app = App::offline(&["ann", "bob"]);
        app.hub = Arc::new(Hub::new(Session::new(db.clone()).unwrap()).unwrap());
        assert!(app.hub.read(|s| s.seen_of("ann")).unwrap() < id);
        app.agents[0].status = Status::Idle;
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Suggests(sent.clone())));
        app.resume_held(Some(""), &[]);
        // no task to take: the restart wakes nobody for the cut message
        assert!(sent.lock().unwrap().is_empty());
        join(&app.hub);
        let (read, mark) = crate::runtime::server::read_for(&app.hub, "ann", false).unwrap();
        assert!(read.contains("run the lexer tests"), "{read}");
        // written now: a further restart has it read
        mark.written(true);
        assert!(app.hub.read(|s| s.seen_of("ann")).unwrap() >= id);
        drop(app);
        db.close().unwrap();
    }
}

#[test]
fn stop_all_remains_clickable_beside_a_pending_question() {
    let mut app = staged("question").unwrap();
    let id = app.questions[0].id;
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    app.agents[0].status = Status::Working;
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    assert!(buffer_text(term.backend().buffer(), false).contains("■ Stop all"));
    let stop = app.layout.hits.borrow().iter().find(|(_, msg)| matches!(msg, tsp::Msg::StopAll)).unwrap().0;
    app.handle(Ev::Click(stop.x, stop.y));
    assert!(app.agents[0].stopped);
    app.refresh_questions();
    assert_eq!(app.questions[0].id, id);
}

#[test]
fn unfinished_tool_bands_close_at_the_end_of_work() {
    for end in ["turn", "exit", "stop"] {
        let mut app = App::offline(&["alice", "bob"]);
        app.agents[0].run_on(Box::new(Suggests(Default::default())));
        app.agents[0].status = Status::Working;
        let call = |id: &str, name: &str| AgentEvent::ToolUse { id: id.into(), name: name.into(), input: serde_json::json!({"command":"ls"}) };
        app.agent_event(0, call("a", "Bash"));
        app.agent_event(1, call("b", "Bash"));
        app.agent_event(0, call("background", "Agent"));
        app.agent_event(0, AgentEvent::ToolResult { id: "background".into(), is_error: false, text: "Async agent launched successfully.\nagentId: a1".into() });
        app.agent_event(0, AgentEvent::Step { parent: "background".into(), event: Box::new(call("child", "Bash")) });
        let [tool, other, sub, child] = ["a", "b", "background", "child"].map(|id| app.tools[id]);
        app.entries[tool].since -= Duration::from_secs(3);
        let span_width = |app: &App, ix| {
            let span = app.tape_lanes().2.into_iter().flat_map(|l| l.spans).find(|s| s.key == ix).unwrap();
            span.t1.map(|t1| t1 - span.t0)
        };
        assert!(span_width(&app, tool).is_none());
        match end {
            "turn" => app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }),
            "exit" => app.agent_event(0, AgentEvent::Exited),
            _ => app.stop_named(&["alice".into()]),
        }
        let ended = span_width(&app, tool).unwrap_or_else(|| panic!("{end} left the tool band open"));
        assert!(ended >= 3000 && app.entries[tool].kind == Kind::Tool(ToolState::Interrupted));
        let lane = |app: &App| app.tape_lanes().2.into_iter().find(|lane| lane.key == "alice").unwrap();
        let closed = lane(&app);
        // A process crash is a lane failure, unlike a turn ending or a stop.
        assert_eq!(closed.status == "failed", end == "exit");
        let span = closed.spans.iter().find(|s| s.key == tool).unwrap();
        assert!(span.label.ends_with(" · interrupted") && span.state == "ok");
        assert!(span_width(&app, other).is_none());
        for ix in [sub, child] {
            assert_eq!(span_width(&app, ix).is_some(), end == "exit", "{end}: wrong state for background work");
            let expected = if end == "exit" { ToolState::Interrupted } else { ToolState::Running };
            assert!(app.entries[ix].kind == Kind::Tool(expected), "{end}: wrong result for background work");
        }
        assert!(closed.spans.iter().all(|s| s.state != "err"));
        assert_eq!(app.subs().count(), usize::from(end != "exit"));
        let check_card = |app: &App, ix| {
            let e = &app.entries[ix];
            let term = app.tool_lines(ix, e, ToolState::Interrupted, false, 8, 80)[0].to_string();
            assert!(term.contains("■") && term.contains(&took(e.took.unwrap()).unwrap()), "{term}");
            let tern = app.transcript_node(ix, false, false, true).to_json();
            assert_eq!(tern["p"]["status"], "cancelled");
            assert_eq!(tern["p"]["took"], ended);
            assert!(["at", "age"].iter().all(|p| tern["p"].get(p).is_none()));
        };
        // A delayed tool result can fill the card, but cannot move the end.
        if end == "stop" {
            let since = app.entries[tool].since;
            app.entries[tool].since -= Duration::from_secs(30);
            check_card(&app, tool);
            app.agent_event(0, AgentEvent::ToolResult { id: "a".into(), is_error: false, text: "late result".into() });
            app.entries[tool].since = since;
            assert_eq!(span_width(&app, tool), Some(ended));
            assert!(app.entries[tool].kind == Kind::Tool(ToolState::Ok));
            assert!(app.entries[tool].detail.contains("late result"));
            let after = lane(&app);
            let span = after.spans.iter().find(|s| s.key == tool).unwrap();
            assert!(!span.label.contains("interrupted") && span.state == "ok");
        } else if end == "turn" {
            app.keep().unwrap();
            let path = app.paths.data.join(STREAM_FILE);
            let saved = std::fs::read_to_string(&path).unwrap();
            assert!(!saved.contains("Interrupted"));
            app.entries.clear();
            assert!(app.restore());
            let restored = app.entries.iter().position(|e| e.agent == Some(0) && e.text.starts_with("Bash ") && e.under.is_empty()).unwrap();
            assert_eq!(span_width(&app, restored), Some(ended));
            check_card(&app, restored);
            assert!(app.entries.iter().any(|e| e.agent == Some(1) && e.kind == Kind::Tool(ToolState::Interrupted) && e.took.is_none()));
        }
    }
}

#[test]
fn a_subagent_report_keeps_real_results_and_interrupts_unanswered_steps() {
    let mut app = App::offline(&["alice"]);
    let call = |id: &str, name: &str| AgentEvent::ToolUse { id: id.into(), name: name.into(), input: serde_json::json!({"command":"ls"}) };
    app.agent_event(0, call("sub", "Agent"));
    for id in ["answered", "missing"] {
        app.agent_event(0, AgentEvent::Step { parent: "sub".into(), event: Box::new(call(id, "Bash")) });
    }
    let [sub, answered, missing] = ["sub", "answered", "missing"].map(|id| app.tools[id]);
    let result = |id: &str, is_error| AgentEvent::Step {
        parent: "sub".into(),
        event: Box::new(AgentEvent::ToolResult { id: id.into(), is_error, text: "actual result".into() }),
    };
    app.agent_event(0, result("answered", true));
    app.agent_event(0, AgentEvent::SubAgentDone { id: "sub".into(), is_error: false, report: "finished".into() });
    assert!(app.entries[sub].kind == Kind::Tool(ToolState::Ok));
    assert!(app.entries[answered].kind == Kind::Tool(ToolState::Failed));
    assert!(app.entries[missing].kind == Kind::Tool(ToolState::Interrupted));
    let ended = app.entries[missing].took.unwrap();
    app.entries[missing].since -= Duration::from_secs(30);
    app.agent_event(0, result("missing", false));
    assert!(app.entries[missing].kind == Kind::Tool(ToolState::Ok));
    assert_eq!(app.entries[missing].took, Some(ended));
}

#[test]
fn antigravity_keeps_the_session_and_usage_but_does_not_retry_failed_startup() {
    let mut app = app();
    app.agents[0].harness = harness::Kind::Antigravity;
    app.handle(Ev::Agent(0, AgentEvent::Session("agy-fixture".into())));
    app.handle(Ev::Agent(0, AgentEvent::Context(701, None)));
    app.handle(Ev::Agent(0, AgentEvent::Used([0, 2_409, 1_305, 88])));
    app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
    assert_eq!(app.hub.read(|s| s.turns_between("alice", chrono::DateTime::UNIX_EPOCH, chrono::Utc::now())).unwrap(), [0, 2_409, 1_305, 88]);
    assert_eq!(app.hub.read(|s| s.turns("alice", 1)).unwrap(), [(0.0, 701)]);

    app.agents[0].queue.push((0, "wait for a successful startup".into()));
    app.handle(Ev::Agent(0, AgentEvent::LaunchFailed("the hook was not verified".into())));
    assert!(app.agents[0].status == Status::Exited);
    assert_eq!(app.agents[0].session.as_deref(), Some("agy-fixture"));
    assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), Some(("agy-fixture".into(), None)));
    assert_eq!(app.agents[0].queue.len(), 1);
    assert!(app.entries.iter().any(|e| e.text.contains("the hook was not verified")));
}

#[test]
fn antigravity_stop_during_join_does_not_send_a_late_wake() {
    let mut app = app();
    let at = Instant::now();
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    app.agents[0].harness = harness::Kind::Antigravity;
    app.agents[0].status = Status::Idle;
    app.agents[0].joining = Some(at);
    app.agents[0].queue.push((0, "a queued user wake".into()));
    app.stop_named(&["alice".into()]);
    app.handle(Ev::Joined(0, at));
    app.handle(Ev::Agent(0, AgentEvent::Exited));
    assert!(turns.lock().unwrap().is_empty());
    assert_eq!(app.agents[0].queue.len(), 1);
}

#[test]
fn both_screens_deliver_one_report_through_the_member_turn() {
    for tern in [false, true] {
        let mut app = app();
        app.tern = tern;
        app.hub.set_person(&app.opts.human);
        app.hub.set_role("alice", Some(Role::Advisor));
        let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        app.agents[0].run_on(Box::new(Suggests(turns.clone())));
        app.agents[0].status = Status::Idle;
        app.events.context_auto.insert("alice".into());
        let (tx, rx) = mpsc::channel();
        app.tx = Some(tx);
        app.hub.write(|s| {
            s.add_task(1, "A finished task", "alice", None, None).unwrap();
            let mut title = String::new();
            assert!(s.claim(1, "alice", &mut title).unwrap().is_none());
            assert!(s.done(1, "alice", None, None, &mut title).unwrap().is_none());
        });

        app.prepare_report(tern);
        let mut finished = String::new();
        assert_eq!(app.take_finished_status(&mut finished), tern);
        if tern {
            assert_eq!(finished, "\x1b]7501;state=done:app=collab:msg=QWxsIHdvcmsgZmluaXNoZWQgwrcgMSB0YXNr\x1b\\");
        }
        let wake = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(&wake, Ev::Report(w) if w.text.contains("A finished task")));
        app.handle(wake);
        assert_eq!(*turns.lock().unwrap(), [None]);
        assert!(app.agents[0].status == Status::Working);
        app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never }));
        app.prepare_report(tern);
        assert!(!app.take_finished_status(&mut finished));
        assert!(app.hub.read(|s| s.report_batch().unwrap().is_none()));
        assert_eq!(*turns.lock().unwrap(), [None]);
    }
}

#[test]
fn a_report_plan_limit_holds_user_wakes_until_manual_retry() {
    let mut app = app();
    app.hub.set_person(&app.opts.human);
    app.hub.set_role("alice", Some(Role::Advisor));
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    app.agents[0].status = Status::Idle;
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    let hub = app.hub.clone();
    let finish_task = |id| {
        hub.write(|s| {
            s.add_task(id, "A finished task", "alice", None, None).unwrap();
            let mut title = String::new();
            assert!(s.claim(id, "alice", &mut title).unwrap().is_none());
            assert!(s.done(id, "alice", None, None, &mut title).unwrap().is_none());
        });
    };
    finish_task(1);
    app.prepare_report(false);
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    app.tell(0, 0, "A queued user wake".into());
    let error = "HTTP 429: the ChatGPT plan's usage is used up (subscription_sharing_usage_limit_exceeded)";
    app.handle(Ev::Agent(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: PlanLimit }));
    assert!(app.agents[0].limited);
    assert!(!app.events.retries.contains_key("alice"));
    let card = app.entries.iter().rposition(|e| e.text.contains("nothing until you choose Retry")).unwrap();
    let (_, buttons) = app.special_lines(card, &app.entries[card], false, 8, 100).unwrap();
    assert!(buttons.iter().any(|(_, _, _, msg)| matches!(*msg, tsp::Msg::Retry(ix) if ix == card)));
    finish_task(2);
    hub.report_changed();
    app.handle(Ev::Retry("alice".into(), 1));
    assert!(hub.prepare_report(&app.agents, None).unwrap().is_none());
    assert_eq!(turns.lock().unwrap().len(), 1);
    assert_eq!(app.agents[0].queue.len(), 1);

    app.retry(card);
    app.retry(card);
    assert!(!app.agents[0].limited);
    assert_eq!(turns.lock().unwrap().len(), 2);
    assert!(app.agents[0].queue.is_empty());
    let end = || Ev::Agent(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    app.handle(end());
    app.prepare_report(false);
    app.handle(rx.recv_timeout(Duration::from_secs(5)).unwrap());
    assert_eq!(turns.lock().unwrap().len(), 3);
    app.handle(end());
    app.prepare_report(false);
    assert!(hub.read(|s| s.report_batch().unwrap().is_none()));
    assert_eq!(turns.lock().unwrap().len(), 3);
}

/// Held through /pause, a member's notice and then
/// the person's post go as two turns; only the person's one guesses.
#[test]
fn the_turn_that_carries_the_person_s_post_is_the_one_that_guesses() {
    let mut app = App::offline(&["alice"]);
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    app.agents[0].status = Status::Idle;
    app.pause(true);
    for (id, author) in [(1, "bob"), (2, "robin")] {
        app.posted(Posted {
            id,
            author: author.into(),
            kind: "say".into(),
            body: "@alice look".into(),
            mentions: vec!["alice".into()],
            about: Default::default(),
        });
    }
    app.pause(false);
    // the notice's turn runs; the person's post waits for its end
    assert_eq!(*turns.lock().unwrap(), [None]);
    app.agents[0].status = Status::Idle;
    app.agents[0].flush(0, || None).unwrap();
    assert_eq!(*turns.lock().unwrap(), [None, Some("robin".to_owned())]);
    assert!(app.agents[0].asked.is_empty());
}

#[test]
fn the_dock_says_who_works_and_no_toast_says_again_what_came() {
    let text = screen("group", 120, 30, false).unwrap();
    // what each busy member does, after a spinner and the time since the first began
    let spun = |l: &str| l.chars().skip(1).take(2).filter(|c| ('\u{2800}'..='\u{28ff}').contains(c)).count() == 2;
    assert!(text.lines().any(|l| spun(l) && l.get(7..).is_some_and(|r| r.starts_with(" 2m | @claude asks you · @alice Bash cargo test --release"))), "{text}");
    // a message for the person shows in the stream and the footer counts
    // it new; no toast under the status line says it again
    let rows: Vec<&str> = text.lines().collect();
    assert!(rows[1].trim().is_empty() && !text.contains("wrote to you"), "{text}");
    assert!(text.contains("task 31 is ready") && text.contains("messages · 1 new"), "{text}");
    let mut app = App::offline(&["alice"]);
    app.posted(Posted {
        id: 1,
        author: "alice".into(),
        kind: "say".into(),
        body: "@robin ok?".into(),
        mentions: vec!["robin".into()],
        about: About::default(),
    });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    let now = Instant::now();
    let mut draw = |app: &App| {
        term.draw(|f| app.draw_at(f, now)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let text = draw(&app);
    assert!(text.contains("@robin ok?") && !text.contains("@alice wrote to you"), "{text}");
    // a permission ask as Claude Code's: its call, then
    // the answers numbered, ❯ on the first
    let ask = |app: &mut App, command: &str| {
        let input = serde_json::json!({ "command": command });
        app.agent_event(0, AgentEvent::Ask { request_id: command.into(), tool: "Bash".into(), input, suggestions: Value::Null, why: String::new() });
    };
    ask(&mut app, "ls");
    ask(&mut app, "pwd");
    // with nothing written, a card in the composer's place
    let text = draw(&app);
    assert!(
            text.contains("@alice asks (+1 more)\n Run a command\n ls\n\n ❯ 1. Allow\n   2. Always allow, every member\n   3. Deny\n\n ↑↓ or 1–3 move · Enter or a click answers · Esc denies\n─"),
            "{text}"
        );
    assert!(!text.lines().any(|l| l.starts_with('>')), "{text}");
    // a click on an answer's row answers with it
    let y = text.lines().position(|l| l.contains("3. Deny")).unwrap_or_else(|| panic!("{text}"));
    app.handle(Ev::Click(40, y as u16));
    assert_eq!(app.asks.len(), 1);
    assert!(app.entries.iter().any(|e| e.text == "Run a command\nls" && e.kind == Kind::Ask(AskState::Denied)));
    // ↓ and a number move the ❯ and do not answer; Enter answers with it
    let press = |app: &mut App, code| app.key_at(KeyEvent::from(code), now + Duration::from_millis(300));
    draw(&app);
    press(&mut app, KeyCode::Down);
    assert!(draw(&app).contains(" ❯ 2. Always allow"));
    press(&mut app, KeyCode::Char('3'));
    assert!(draw(&app).contains(" ❯ 3. Deny") && app.asks.len() == 1 && app.input.is_empty());
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Enter);
    assert!(app.asks.is_empty() && app.entries.iter().any(|e| e.text == "Run a command\npwd" && e.kind == Kind::Ask(AskState::Allowed)));
    // Esc denies; but with the stream lifted or an entry picked it
    // returns the stream to its end first
    ask(&mut app, "date");
    draw(&app);
    app.lift.set(3);
    press(&mut app, KeyCode::Esc);
    app.sel = Some(0);
    press(&mut app, KeyCode::Esc);
    assert!(app.asks.len() == 1 && app.lift.get() == 0 && app.sel.is_none());
    press(&mut app, KeyCode::Esc);
    assert!(app.asks.is_empty() && app.entries.iter().any(|e| e.text == "Run a command\ndate" && e.kind == Kind::Ask(AskState::Denied)));
    // with something written the keys are the message's, Ctrl's answer
    ask(&mut app, "id");
    press(&mut app, KeyCode::Char('h'));
    press(&mut app, KeyCode::Char('1'));
    press(&mut app, KeyCode::Down);
    // and the composer is back under the ask
    let text = draw(&app);
    assert!(app.input.text() == "h1" && app.asks.len() == 1 && text.contains(" Ctrl+Y allows · Ctrl+A always · Ctrl+N denies"), "{text}");
    assert!(text.lines().any(|l| l.starts_with("> h1")), "{text}");
    app.key_at(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL), now + Duration::from_millis(300));
    assert!(app.asks.is_empty() && app.input.text() == "h1");
    // under a panel, which has the keys till Esc, only a click is named,
    // and it answers
    app.input = Prompt::default();
    ask(&mut app, "whoami");
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    let text = draw(&app);
    assert!(app.panel.is_some() && text.contains(" a click answers · the keys after Esc") && !text.contains("↑↓ or 1–3"), "{text}");
    let y = text.lines().position(|l| l.contains("3. Deny")).unwrap_or_else(|| panic!("{text}"));
    app.handle(Ev::Click(40, y as u16));
    assert!(app.asks.is_empty() && app.panel.is_some());
}

#[test]
fn a_post_for_the_user_waits_until_seen() {
    let mut app = app();
    let post = |id: i64, to: &str| Posted {
        id,
        author: "bob".into(),
        kind: "question".into(),
        body: format!("@{to} ok?"),
        mentions: vec![to.into()],
        about: Default::default(),
    };
    // a full head: "for you" ends the post's last line, not cut at the edge
    {
        let mut a = App::offline(&["ann"]);
        let body = "@robin re #: No: with the last byte read, the end is the file's length already. The clamp goes, and its test turns into one for a file with no newline.";
        a.posted(Posted { id: 9, author: "ann".into(), kind: "answer".into(), body: body.into(), mentions: vec!["robin".into()], about: Default::default() });
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 4)).unwrap();
        term.draw(|f| a.draw_stream(f, f.area())).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        let rows: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
        assert!(rows[0].ends_with("already. The") && rows[1].ends_with("newline.  for you"), "{text}");
    }
    app.posted(post(1, "robin"));
    app.posted(post(2, "carol"));
    app.posted(post(3, "robin"));
    assert_eq!(app.unread, [0, 2]);
    let (lines, _) = app.render_entry(&app.entries[0], false, false, 6, 80);
    let mark = lines[0].spans[2].style;
    assert!(mark.fg == Some(Color::Yellow) && mark.add_modifier.contains(Modifier::BOLD) && mark.bg.is_none());
    // Ctrl+G goes to the oldest, then the next
    app.filter = Filter::Agent(0);
    app.key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
    assert_eq!((app.sel, app.filter == Filter::All, app.unread.clone()), (Some(0), true, vec![2]));
    // selecting it with the arrows reads it too
    app.select(1);
    app.select(1);
    assert!(app.unread.is_empty());
    app.posted(post(4, "robin"));
    // answering reads everything
    app.input.insert_str("@bob yes");
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.unread.is_empty());
}

#[test]
fn each_ones_turn_reads_apart_and_the_selected_entry_stands_out() {
    let mut app = app();
    app.entry("bob", Some(1), Kind::Text, "one".into(), String::new());
    app.entry("bob", Some(1), Kind::Text, "two".into(), String::new());
    app.entry("alice", Some(0), Kind::Text, "three".into(), String::new());
    let text: Vec<String> = app.stream_lines(10, 40).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    let at = text.iter().position(|l| l.ends_with("two")).unwrap_or_else(|| panic!("{text:?}"));
    // none between bob's two, one before alice's
    assert!(text[at - 1].ends_with("one") && text[at + 1].is_empty() && text[at + 2].ends_with("three"), "{text:?}");
    app.sel = Some(1);
    let lines = app.stream_lines(10, 40);
    let two = lines.iter().find(|l| l.spans.iter().any(|s| s.content == "two")).unwrap();
    assert_eq!((two.width(), two.style.bg), (40, Some(SELECTED)));
    // a click on an entry selects it; Enter opens it, the box as tall as it
    let draw = |app: &App| -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 20)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let s = draw(&app);
    let row = s.lines().position(|l| l.ends_with("one")).unwrap_or_else(|| panic!("{s}"));
    app.handle(Ev::Click(30, row as u16));
    assert_eq!(app.sel, Some(0));
    app.key(KeyEvent::from(KeyCode::Enter));
    let s = draw(&app);
    // a blank row between the status line and its top border
    assert!(s.lines().nth(1).is_some_and(|l| l.trim().is_empty()) && s.lines().nth(4).is_some_and(|l| l.contains('└')), "{s}");
    // in a full stream a click selects in place: nothing moves
    app.key(KeyEvent::from(KeyCode::Esc));
    app.key(KeyEvent::from(KeyCode::Esc));
    for n in 0..30 {
        app.entry(["bob", "alice"][n % 2], Some(n % 2), Kind::Text, format!("line {n}"), String::new());
    }
    let before = draw(&app);
    let row = before.lines().position(|l| l.ends_with("line 25")).unwrap_or_else(|| panic!("{before}"));
    app.handle(Ev::Click(30, row as u16));
    assert_eq!(app.entries[app.sel.unwrap()].text, "line 25");
    assert_eq!(draw(&app), before);
}

#[test]
fn a_selected_post_stays_in_view_above_the_newer_line() {
    let mut app = app();
    for n in 0..10 {
        app.info(format!("line {n}"));
    }
    app.sel = Some(4);
    let text: Vec<String> = app.stream_lines(5, 80).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    assert_eq!(text.len(), 5);
    // padded to the width, so its background spans it
    assert!(text[3].trim_end().ends_with("line 4"), "{text:?}");
    assert!(text[4].contains("↓ 5 newer"), "{text:?}");
    // at the end there is no newer line
    app.sel = None;
    let text: Vec<String> = app.stream_lines(5, 80).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    assert!(text[4].ends_with("line 9"), "{text:?}");
}

#[test]
fn the_composer_and_status_bars_are_terns_and_their_segs_click() {
    let mut app = App::offline(&["alice", "bob"]);
    app.info("first".into());
    app.input.insert_str("@bob see task://3");
    let (bar, _) = app.composer_line(80);
    let text = bar.to_string();
    assert!(text.starts_with("─ ✉ messages ─ → @bob ─ task 3 ───") && text.ends_with("─ Help ─ ⏎ Send") && text.chars().count() == 80, "{bar}");
    // My Messages first, its ✉ in color
    assert!(bar.spans.iter().any(|s| s.content == "✉ messages" && s.style.fg == Some(Color::Cyan)), "{bar:?}");
    // a narrow bar drops its last left segs, not Send
    let narrow = app.composer_line(32).0.to_string();
    assert!(narrow.starts_with("─ ✉ messages ─") && !narrow.contains("@bob") && narrow.ends_with("─ ⏎ Send") && narrow.chars().count() == 32, "{narrow}");
    // the reference picked in a task's yellow, in the bar and in the message line
    assert!(bar.spans.iter().any(|s| s.content.contains('3') && s.style.fg == Some(Color::Yellow)), "{bar:?}");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer().clone();
    let y = (0..20).find(|&y| buf[(0, y)].symbol() == ">").unwrap();
    assert!((0..80).any(|x| buf[(x, y)].symbol() == "3" && buf[(x, y)].fg == Color::Yellow));
    let mut click = |app: &mut App, label: &str| {
        term.draw(|f| app.draw(f)).unwrap();
        let text = buffer_text(term.backend().buffer(), false);
        let (y, line) = text.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{text}"));
        let x = line[..line.find(label).unwrap()].chars().count() as u16;
        app.handle(Ev::Click(x + 1, y as u16));
    };
    // the members and the spend are the status line's, at the top
    click(&mut app, "Ctrl+O members");
    assert!(matches!(app.panel, Some((Panel::Members, _))));
    app.panel = None;
    app.agents[0].on_turn_end(Some(1.75), 0);
    click(&mut app, "spend");
    assert!(matches!(app.panel, Some((Panel::Spend, _))));
    app.panel = None;
    click(&mut app, "✉ messages");
    assert!(matches!(app.panel, Some((Panel::Inbox, _))));
    app.panel = None;
    click(&mut app, "Help");
    assert!(matches!(app.panel, Some((Panel::Keys, _))));
    app.panel = None;
    // a narrowed stream says so; a click shows everything again
    app.filter = Filter::Agent(1);
    click(&mut app, "@bob only · click for all");
    assert!(app.filter == Filter::All);
}

#[test]
fn blank_rows_and_rules_part_the_screen() {
    let mut app = app();
    app.info("first".into());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 12)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let buf = term.backend().buffer();
    let row = |y: u16| (0..60).map(|x| buf[(x, y)].symbol()).collect::<String>();
    assert!(row(0).contains("alice"), "{}", row(0));
    assert_eq!(row(1).trim(), "");
    assert!(row(2).contains("first"), "{}", row(2));
    // at the bottom: a blank row, no board with nothing on it, the
    // rule, the message line, tern's composer bar with its status bar
    // on it, the screen's last line
    assert_eq!(row(8).trim(), "", "{}", row(8));
    assert!(row(9).starts_with('─'), "{}", row(9));
    assert!(row(10).starts_with('>'), "{}", row(10));
    assert!(row(11).starts_with("─ ✉ messages ─") && row(11).ends_with("─ Help ─ ⏎ Send"), "{}", row(11));
}

#[test]
fn at_lists_the_members_and_tab_completes() {
    let mut app = app();
    app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    app.input.insert_str("look @");
    let names: Vec<String> = app.mentions().into_iter().map(|(m, _)| m).collect();
    assert_eq!(names, ["@alice", "@bob", "@all"]);
    app.input.insert_str("b");
    assert_eq!(app.mentions()[0], ("@bob".into(), "not started".into()));
    app.key(tab);
    assert_eq!(app.input.text(), "look @bob ");
    // an urgent mention keeps its !
    app.input.set("!@al".into());
    app.key(tab);
    assert_eq!(app.input.text(), "!@alice ");
    // @all, and nothing for an address or an unknown name
    app.input.set("cc @a".into());
    assert_eq!(app.mentions().len(), 2);
    app.input.set("cc @all".into());
    app.key(tab);
    assert_eq!(app.input.text(), "cc @all ");
    app.input.set("mail a@b".into());
    assert!(app.mentions().is_empty());
    app.input.set("@zed".into());
    assert!(app.mentions().is_empty());
    // a command still comes first
    app.input.set("/me".into());
    assert!(app.mentions().is_empty() && !app.commands().is_empty());
}

#[test]
fn hash_lists_tasks_and_pull_requests_and_tab_writes_them() {
    let mut app = app();
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    app.hub.add_task("Release notes", "robin", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.gh_refs.borrow_mut().refs =
        vec![refs::GhRef { kind: "PR", number: 1364, state: "merged".into(), title: "Read a key row".into(), author: "ann".into(), updated: 0 }];
    app.input.insert_str("see #");
    let listed: Vec<String> = app.list().into_iter().map(|(i, _)| i).collect();
    assert_eq!(listed, ["task://1", "pr://1364"]);
    // a pull request shows with its glyph, and is sent as members' brief
    // reads it, not as a message's #N
    app.input.insert_str("key");
    app.key(tab);
    assert_eq!(app.input.text(), "see ⇄\u{a0}1364 ");
    assert_eq!(refs::written(app.input.text()), "see pr://1364 ");
    app.input.set("#rel".into());
    app.key(tab);
    assert_eq!(app.input.text(), "☑\u{a0}1 ");
    // after "re ", a message first, and re://2841 takes the "re " in
    let ix = app.entry("bob", None, Kind::Post { to_me: false }, "[finding] the index plan".into(), String::new());
    app.entries[ix].post = 2841;
    app.input.set("ok, re #".into());
    assert_eq!(app.list()[0], ("re://2841".into(), "@bob · the index plan".into()));
    app.key(tab);
    assert_eq!(app.input.text(), "ok, ↩\u{a0}2841 ");
    app.input.set("more #".into());
    assert_eq!(app.list()[0].0, "task://1");
    // a message number written whole that the list has not: Enter sends
    // it, not the PR its digits start
    app.input.set("re #136".into());
    assert_eq!(app.list()[0].0, "pr://1364");
    assert!(!app.complete(true));
    assert_eq!(app.input.text(), "re #136");
    // offline, no gh read was started; nothing for a word without #
    assert!(!app.gh_refs.borrow().reading);
    app.input.set("issue".into());
    assert!(app.list().is_empty());
    // one Backspace takes a reference whole, here as in tern
    app.input.set("ğ see pr://1364".into());
    app.key(KeyEvent::from(KeyCode::Backspace));
    assert_eq!(app.input.text(), "ğ see ");
    app.key(KeyEvent::from(KeyCode::Backspace));
    assert_eq!(app.input.text(), "ğ see");
    app.input.set("ğ see ⇄\u{a0}1364".into());
    app.key(KeyEvent::from(KeyCode::Backspace));
    assert_eq!(app.input.text(), "ğ see ");
}

#[test]
fn arrows_pick_in_the_lists_and_enter_completes() {
    let mut app = app();
    app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
    let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
    // @: ↓ picks bob, ↑ wraps to @all, Enter completes without sending
    app.input.insert_str("look @");
    app.key(key(KeyCode::Down));
    assert_eq!(app.pick, 1);
    app.key(key(KeyCode::Up));
    app.key(key(KeyCode::Up));
    assert_eq!(app.pick, 2);
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    assert_eq!(app.input.text(), "look @bob ");
    // typing starts the pick over
    app.input.set("@".into());
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Char('b')));
    assert_eq!(app.pick, 0);
    // a name written whole is sent by Enter
    app.input.set("hi @bob".into());
    app.key(key(KeyCode::Enter));
    assert!(app.input.is_empty());
    // /: Enter on a command that takes an argument completes it
    app.input.set("/".into());
    let i = app.commands().iter().position(|(c, _)| c.starts_with("/merge")).unwrap();
    for _ in 0..i {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
    assert_eq!(app.input.text(), "/merge ");
    // one that takes nothing runs
    app.input.set("/hel".into());
    app.key(key(KeyCode::Enter));
    assert!(app.input.is_empty());
}

#[test]
fn a_click_on_the_terminal_screen_does_what_terns_does() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    app.input.set("/re".into());
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    // the / list's second item, clicked: taken as Tab takes it
    let (row, line) = text.lines().enumerate().filter(|(_, l)| l.contains("/re")).nth(1).unwrap();
    let name = line.split_whitespace().find(|w| w.starts_with("/re")).unwrap().to_owned();
    app.handle(Ev::Click(10, row as u16));
    assert_eq!(app.input.text().trim_end(), name, "{text}");
    // where nothing was drawn to click, nothing happens
    app.handle(Ev::Click(0, 0));
    assert_eq!(app.input.text().trim_end(), name);
}

#[test]
fn help_is_terns_keys_panel_in_the_terminal_too() {
    assert_eq!((keycap("ctrl+r"), keycap("alt+up"), keycap("enter")), ("Ctrl+R".into(), "Alt+↑".into(), "Enter".into()));
    let mut app = app();
    app.submit("/help");
    assert!(app.panel == Some((Panel::Keys, 0)));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(150, 80)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    // tern's groups, the terminal's own, the rules, and the commands two a row
    for want in ["Writing", "Ctrl+R ", "A member asks", "In a terminal", "Shift+↑ ↓", "Rules", "Bash | git stash pop", "/login [platform]"] {
        assert!(s.contains(want), "{want}: {s}");
    }
    assert!(s.contains("always allow, if the card offers it") && s.contains("Antigravity has no category"), "{s}");
    assert!(s.lines().any(|l| l.contains("/task title") && l.contains("/spawn name")), "{s}");
    // a long one wraps under its words, not under its key
    assert!(s.lines().any(|l| l.contains(&format!("│{}all members voted", " ".repeat(23)))), "{s}");
    // longer than the screen, it ends over the composer, never on it
    term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    let rows: Vec<&str> = s.lines().collect();
    let prompt = rows.iter().rposition(|l| l.starts_with('>')).unwrap();
    assert!(rows[prompt - 2].contains('┘') && !rows[prompt].contains('│') && !rows[prompt - 1].contains('│'), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn up_walks_what_was_sent_and_shift_up_picks_an_entry() {
    let mut app = app();
    app.entry("bob", None, Kind::Info, "a line".into(), String::new());
    app.sent = vec!["run the tests".into()];
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE)));
    assert_eq!(app.input.text(), "run the tests");
    assert!(app.sel.is_none());
    app.handle(Ev::Key(KeyEvent::new(KeyCode::Up, KeyModifiers::SHIFT)));
    assert!(app.sel.is_some());
}

#[test]
fn task_at_a_time_is_scheduled_for_a_member() {
    use chrono::TimeZone;
    let now = chrono::Local.with_ymd_and_hms(2026, 12, 7, 20, 0, 0).unwrap();
    let at = |d, h| chrono::Local.with_ymd_and_hms(2026, 12, d, h, 0, 0).unwrap().timestamp();
    assert_eq!(scheduled("Lexer at noon", now), Ok(None));
    assert_eq!(scheduled("at 18:00 @alice measure it", now), Ok(Some((at(8, 18), Some("alice"), "measure it"))));
    assert_eq!(scheduled("at 2026-12-09 10:00 look again", now), Ok(Some((at(9, 10), None, "look again"))));
    assert_eq!(scheduled("at +2h look", now), Ok(Some((at(7, 22), None, "look"))));
    for bad in ["at 18:00", "at 18:00 @alice", "at 2026-12-01 10:00 past"] {
        assert!(scheduled(bad, now).is_err(), "{bad}");
    }
    // a title may start with "at": no time follows
    assert_eq!(scheduled("at least one test", now), Ok(None));
    assert_eq!(scheduled("at soon look", now), Ok(None));
    assert!(scheduled("at 18;00 x", now).is_err());
    // from the screen: off the board until then, held for alice
    let mut app = app();
    app.submit("/task at +1h @alice measure it");
    app.submit("/task at +1h @nobody x");
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains("task 1 (scheduled for ") && board.contains(", @alice) measure it") && !board.contains("task 2"), "{board}");
}

#[test]
fn a_done_waiting_on_review_opens_its_diff_to_note_and_answer() {
    let mut app = app();
    app.submit("/task Lexer");
    let mut t = String::new();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    app.posted(Posted {
        id: 9,
        author: SYSTEM.into(),
        kind: "done".into(),
        body: "@alice finished task 1 (x); @bob reviews it".into(),
        mentions: Vec::new(),
        about: Default::default(),
    });
    let ix = app.entries.len() - 1;
    app.reviews = vec![(1, "c1".into(), "lex.rs +2 −1".into())];
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let s = draw(&mut app);
    assert!(s.contains("lex.rs +2 −1 ·   Diff    Approve    Send back"), "{s}");
    // its owner works in the root: approving merges nothing, and the card says so
    assert!(s.contains("Its change is already in this directory: Approve closes the task, nothing merges."), "{s}");
    // in a worktree of its own it does not
    app.agents[0].dir = app.paths.data.join("worktrees/alice");
    assert!(!draw(&mut app).contains("already in this directory"));
    // Enter on the notice opens the Diff panel, not its detail
    app.sel = Some(ix);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel == Some((Panel::Diff, 0)) && app.detail.is_none());
    let patch = "diff --git a/src/lex.rs b/src/lex.rs\n@@ -10,2 +10,3 @@\n-let a = 1;\n+let a = 2;\n+let b = 3;\n";
    let files = vec![("src/lex.rs".to_owned(), patch.to_owned(), "+2 −1".to_owned()), ("README.md".to_owned(), String::new(), "+1 −0".to_owned())];
    app.diff = Some((Some(1), "task 1".into(), files, 0));
    let s = draw(&mut app);
    assert!(s.contains("task 1 · 2 files") && s.contains("src/lex.rs +2 −1") && s.contains("10 + let a = 2;") && s.contains("a Approve   b Send back"), "{s}");
    // the wheel moves the line as ↓↑ do, to the change's last line, not
    // where another panel's end was left
    app.panel_end.set(0);
    app.handle(Ev::Scroll(1));
    assert!(app.panel == Some((Panel::Diff, 3)));
    app.handle(Ev::Scroll(1));
    assert!(app.panel == Some((Panel::Diff, 3)));
    app.handle(Ev::Scroll(-1));
    assert!(app.panel == Some((Panel::Diff, 0)));
    // ↓ to a line, Enter writes a note on it, Enter adds it
    app.input.set("my draft".into());
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.noting.as_ref().is_some_and(|n| n.0 == 2) && app.input.is_empty());
    for c in "why 2?".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    assert!(draw(&mut app).contains("✎ src/lex.rs:10: why 2?"));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.notes.len(), app.input.text()), (1, "my draft"));
    let s = draw(&mut app);
    assert!(s.contains("✎ why 2?") && s.contains("a Approve · 1 note   b Send back · 1 note"), "{s}");
    // a click on a file shows it from its first line, as → does
    app.key(KeyEvent::from(KeyCode::Down));
    app.click(Position::new(3, s.lines().position(|l| l.contains("README.md +1")).unwrap() as u16));
    assert!(app.panel == Some((Panel::Diff, 0)) && app.diff.as_ref().is_some_and(|d| d.3 == 1));
    app.key(KeyEvent::from(KeyCode::Left));
    // → the next file, from its first line; b writes the verdict
    app.key(KeyEvent::from(KeyCode::Right));
    assert!(app.panel == Some((Panel::Diff, 0)) && app.diff.as_ref().is_some_and(|d| d.3 == 1));
    app.key(KeyEvent::from(KeyCode::Char('b')));
    assert_eq!((app.input.text(), app.panel.is_none()), ("/review 1 back ", true));
    assert!(draw(&mut app).contains("Task 1 is not sent back yet. Write what to fix, then press Enter."));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(!draw(&mut app).contains("Task 1 is not sent back yet."));

    app.panel = Some((Panel::Diff, 0));
    app.key(KeyEvent::from(KeyCode::Char('a')));
    assert_eq!((app.input.text(), app.panel.is_none()), ("/review 1 ok ", true));
    assert!(draw(&mut app).contains("Task 1 is not approved yet. Add a note, then press Enter."));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.hub.write(|s| s.task(1)).unwrap().unwrap().0, "review");
    assert!(!draw(&mut app).contains("Task 1 is not approved yet."));

    // The terminal's card buttons also put the verdict into the composer.
    app.on_msg(tsp::Msg::Review(1, "ok".into()));
    assert!(draw(&mut app).contains("Task 1 is not approved yet."));
    app.input.set("/review 1 ok Reviewed the change.".into());
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_ne!(app.hub.write(|s| s.task(1)).unwrap().unwrap().0, "review");
    assert!(!draw(&mut app).contains("Task 1 is not approved yet."));
}

#[test]
fn widths_count_cells_and_a_long_path_keeps_its_file_name() {
    // A wide character takes two cells
    assert_eq!((cut("abcdef", 3), cut("abc", 3), cut("長い題名です", 5)), ("abc…".to_owned(), "abc".to_owned(), "長い…".to_owned()));
    let mut app = app();
    let patch = "diff --git a/x b/x\n@@ -1 +1 @@\n-a\n+b\n";
    let path = "src/a/very/long/directory/for/the/test/lexer_tokens.rs";
    app.diff = Some((None, "h1".into(), vec![(path.into(), patch.into(), "+1 −1".into())], 0));
    app.panel = Some((Panel::Diff, 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.lines().any(|l| l.contains("│…") && l.contains("lexer_tokens.rs +1 −1│")), "{s}");
}

#[test]
fn a_plan_post_opens_to_note_its_rows_and_answer_in_one_post() {
    let mut app = app();
    let body = "Two parts:\n\n1. the lexer\n2. the parser";
    let plan = app.entry("bob", None, Kind::Post { to_me: true }, format!("[plan] @robin {body}"), body.into());
    app.entries[plan].post = 7;
    app.review.formal_plans.insert(7, true);
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let now = Instant::now();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw_at(f, now)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let press = |app: &mut App, code| app.key_at(KeyEvent::from(code), now + Duration::from_millis(300));
    assert!(draw(&mut app).contains(" Review   approve it, or send it back and say why"));
    app.sel = Some(plan);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel == Some((Panel::Plan, 0)) && app.detail.is_none());
    // a draft written meanwhile comes back after the note
    app.input.set("my draft".into());
    let s = draw(&mut app);
    assert!(
        s.contains("Plan · @bob · #7") && s.contains("1. the lexer") && s.contains("a Approve   b Send back (asks why)   Enter notes a line (optional)"),
        "{s}"
    );
    // b opens the field for why; empty, Enter sends nothing; Esc gives up
    press(&mut app, KeyCode::Char('b'));
    let s = draw(&mut app);
    assert!(s.contains("✎ why it goes back: ▏") && s.contains("Enter sends it back · Esc cancels"), "{s}");
    press(&mut app, KeyCode::Enter);
    assert!(app.panel.is_some() && app.plan.is_some() && app.noting.is_some());
    app.key(KeyEvent::from(KeyCode::Esc));
    assert_eq!((app.input.text(), app.noting.is_none()), ("my draft", true));
    // ↓ to a row, Enter writes a note on it, Enter adds it
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Down));
    app.key(KeyEvent::from(KeyCode::Enter));
    for c in "tests first".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    assert!(draw(&mut app).contains("✎ line 3: tests first"));
    app.key(KeyEvent::from(KeyCode::Enter));
    let s = draw(&mut app);
    assert!(s.contains("✎ tests first") && s.contains("b Send back · 1 note"), "{s}");
    // b, why typed, Enter: one post, the why before the lines' notes
    press(&mut app, KeyCode::Char('b'));
    for c in "smaller".chars() {
        app.key(KeyEvent::from(KeyCode::Char(c)));
    }
    // the why shows once, in the field: the composer sends nothing to the
    // group meanwhile, and the panel's Esc closes is not said
    let s = draw(&mut app);
    assert_eq!(s.matches("smaller").count(), 1, "{s}");
    assert!(!s.contains("⏎ Send") && !s.contains("everyone") && !s.contains("Esc closes"), "{s}");
    press(&mut app, KeyCode::Enter);
    let mut recent = Vec::new();
    app.hub.write(|s| s.recent(1, &mut recent)).unwrap();
    assert_eq!(recent[0].body, "@bob re://7\n\nsmaller\n\n> 2. the parser\ntests first");
    assert!(app.panel.is_none() && app.input.text() == "my draft");
    // rows that wrap: the picked one is still on screen, whole
    let long = (1..=12).map(|n| format!("{n}. {}", "word ".repeat(40))).collect::<Vec<_>>().join("\n");
    let plan = app.entry("bob", None, Kind::Post { to_me: false }, format!("[plan] {long}"), long.clone());
    app.entries[plan].post = 8;
    app.open_plan(plan);
    for _ in 0..10 {
        app.key(KeyEvent::from(KeyCode::Down));
    }
    let s = draw(&mut app);
    assert!(s.contains("11. word") && !s.contains(" 1. word"), "{s}");
}

#[test]
fn a_poll_not_voted_on_stands_in_the_composers_place_and_votes_at_once() {
    let mut app = app();
    app.submit("/poll Sub-agents? | yes | no");
    app.submit("/poll Tabs? | two | four");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let now = Instant::now();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw_at(f, now)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let open = |app: &App, id| {
        let mut options = Vec::new();
        app.hub.ballot(id, &app.opts.human, &mut options).unwrap()
    };
    // as Claude Code's question, in the composer's place: the polls as
    // tabs, the question, the options and the keys
    let s = draw(&mut app);
    assert!(
            s.contains(
                "  ☐ poll 1  0/0 voted   ☐ poll 2\n Sub-agents?\n\n ❯ 1. yes\n   2. no\n   3. None of these\n\n Enter or 1–3 votes · ↑↓ move · ←→ polls · Esc to write"
            ),
            "{s}"
        );
    assert!(!s.contains("\n> "), "{s}");
    // under a panel, which has the keys, only a click is named
    app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
    let s = draw(&mut app);
    assert!(app.panel.is_some() && s.contains(" a click on an option votes · the keys after Esc") && !s.contains("Enter or 1–3"), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
    draw(&mut app);
    // ↓ moves the ❯; a letter goes nowhere; ↑ moves it back, not
    // recalling what was sent, as the terminal's keys go recall first
    app.sent.push("sent before".into());
    let press = |app: &mut App, code| {
        let k = KeyEvent::from(code);
        if !app.recall(&k) {
            app.key_at(k, now + Duration::from_millis(300))
        }
    };
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char('x'));
    assert!(app.input.is_empty() && draw(&mut app).contains(" ❯ 2. no"));
    press(&mut app, KeyCode::Up);
    assert!(app.input.is_empty() && draw(&mut app).contains(" ❯ 1. yes"));
    press(&mut app, KeyCode::Down);
    // → the next poll, ← back
    press(&mut app, KeyCode::Right);
    assert!(draw(&mut app).contains(" Tabs?\n\n ❯ 1. two"));
    press(&mut app, KeyCode::Left);
    assert!(draw(&mut app).contains(" Sub-agents?"));
    // a member's ask does not hide it: the poll is under the ask
    app.agent_event(
        0,
        AgentEvent::Ask {
            request_id: "r1".into(),
            tool: "Bash".into(),
            input: serde_json::json!({ "command": "ls" }),
            suggestions: Value::Null,
            why: String::new(),
        },
    );
    let s = draw(&mut app);
    assert!(s.contains("3. Deny") && s.contains(" Sub-agents?"), "{s}");
    // the ask takes the keys first: ↓ moves its ❯, not the poll's, and
    // Esc denies it; answered, the poll's are the poll's again
    press(&mut app, KeyCode::Down);
    assert!(draw(&mut app).contains(" ❯ 2. Always allow") && app.input.is_empty());
    press(&mut app, KeyCode::Up);
    assert!(draw(&mut app).contains(" ❯ 1. Allow") && app.input.is_empty());
    // a letter the ask leaves starts a message, the poll under it not
    // swallowing it
    press(&mut app, KeyCode::Char('h'));
    assert_eq!(app.input.text(), "h");
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Esc);
    assert!(app.asks.is_empty() && draw(&mut app).contains(" Sub-agents?"));
    // None of these takes its why in its row, and votes only with one
    press(&mut app, KeyCode::Char('3'));
    let s = draw(&mut app);
    assert!(s.contains(" ❯ 3. None of these · why?\n\n write why · Enter votes · Esc back"), "{s}");
    press(&mut app, KeyCode::Enter);
    assert!(open(&app, 1));
    for c in "later?".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    press(&mut app, KeyCode::Backspace);
    assert!(draw(&mut app).contains("None of these · why? later\n") && app.input.is_empty());
    // Esc, the options again
    press(&mut app, KeyCode::Esc);
    assert!(draw(&mut app).contains(" ❯ 3. None of these\n\n Enter or 1–3"));
    // Enter votes the one the ❯ is on, at once, no why asked
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Enter);
    assert!(!open(&app, 1) && app.input.is_empty());
    // voted, the other shows, alone
    let s = draw(&mut app);
    assert!(s.contains("  ☐ poll 2  0/0 voted\n Tabs?") && !s.contains("←→"), "{s}");
    // Esc puts it off; /vote alone, or with its id, brings it back from
    // the keyboard
    press(&mut app, KeyCode::Esc);
    assert!(!draw(&mut app).contains("0/0 voted"));
    app.submit("/vote");
    assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
    press(&mut app, KeyCode::Esc);
    app.submit("/vote 2");
    assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
    // and a message sent, what Esc was for, brings it back too
    press(&mut app, KeyCode::Esc);
    app.submit("@claude hi");
    assert!(draw(&mut app).contains("☐ poll 2  0/0 voted\n Tabs?"));
    // Esc again, and the composer is the person's; its seg on the dock
    // brings it back
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('h'));
    assert_eq!(app.input.text(), "h");
    let s = draw(&mut app);
    assert!(!s.contains("0/0 voted"), "{s}");
    let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(" poll 2 ")).unwrap_or_else(|| panic!("{s}"));
    app.click(Position::new(line[..line.find(" poll 2 ").unwrap()].chars().count() as u16 + 2, y as u16));
    // with something written the card is over the composer, a click
    // on an option votes it
    let s = draw(&mut app);
    assert!(s.contains("☐ poll 2  0/0 voted\n Tabs?") && s.contains(" a click on an option votes") && s.contains("\n> h"), "{s}");
    let y = s.lines().position(|l| l.contains("2. four")).unwrap_or_else(|| panic!("{s}"));
    app.click(Position::new(40, y as u16));
    assert!(!open(&app, 2) && app.input.text() == "h");
}

#[test]
fn a_replaced_poll_or_plan_does_not_take_the_previous_cards_keys() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    let now = Instant::now();
    app.submit("/poll First? | yes | no");
    app.submit("/poll Second? | yes | no");
    term.draw(|f| app.draw_at(f, now)).unwrap();
    app.submit("/poll close 1");
    let second = now + Duration::from_secs(1);
    let enter = KeyEvent::from(KeyCode::Enter);
    let has_poll = |app: &App| app.hub.ballot(2, &app.opts.human, &mut Vec::new()).unwrap();
    app.key_at(enter, second);
    assert!(has_poll(&app));
    term.draw(|f| app.draw_at(f, second)).unwrap();
    app.key_at(enter, second + Duration::from_millis(299));
    assert!(has_poll(&app));
    app.key_at(KeyEvent::from(KeyCode::Down), second + Duration::from_millis(299));
    assert_eq!(app.poll_at, (2, 1));
    assert!(has_poll(&app));
    app.key_at(enter, second + Duration::from_millis(300));
    assert!(!has_poll(&app));

    let plan = |app: &mut App, id| {
        let i = app.entry("bob", None, Kind::Post { to_me: true }, "[plan] @robin a change".into(), "a change".into());
        app.entries[i].post = id;
        app.review.formal_plans.insert(id, true);
        i
    };
    let a = plan(&mut app, 7);
    let b = plan(&mut app, 8);
    app.open_plan(a);
    term.draw(|f| app.draw_at(f, now)).unwrap();
    app.open_plan(b);
    let back = KeyEvent::from(KeyCode::Char('b'));
    app.key_at(back, second);
    assert!(app.noting.is_none());
    term.draw(|f| app.draw_at(f, second)).unwrap();
    app.key_at(back, second + Duration::from_millis(299));
    assert!(app.noting.is_none());
    app.key_at(back, second + Duration::from_millis(300));
    assert!(app.noting.as_ref().is_some_and(|note| note.0 == App::PLAN_BACK));
}

#[test]
fn a_poll_with_long_options_has_each_written_whole() {
    let mut app = app();
    let long = "the top line counts only the members, ".repeat(4);
    app.submit(&format!("/poll {long}? | {long}end | short"));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 30)).unwrap();
    let now = Instant::now();
    term.draw(|f| app.draw_at(f, now)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    // the option wrapped under its label, not cut
    assert!(s.contains(" ❯ 1. the top line") && s.contains("\n      members, the top") && s.contains("\n      the members, end\n   2. short"), "{s}");
    // on a short terminal its keys stay, the options cut around the ❯
    let mut short = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 15)).unwrap();
    short.draw(|f| app.draw(f)).unwrap();
    let cut = buffer_text(short.backend().buffer(), false);
    assert!(cut.contains(" ❯ 1. the top line") && cut.contains("more rows below, ↑↓ to see them") && cut.contains("Enter or 1–3 votes"), "{cut}");
    app.key_at(KeyEvent::from(KeyCode::Down), now + Duration::from_millis(300));
    short.draw(|f| app.draw(f)).unwrap();
    let cut = buffer_text(short.backend().buffer(), false);
    assert!(cut.contains(" ❯ 2. short") && !cut.contains("1. the top line") && cut.contains("Enter or 1–3 votes"), "{cut}");
    assert!(cut.contains("3 more rows above, 1 below"), "{cut}");
    // on the last, the cut rows are all above the ❯, and the row says so
    // over it
    app.key_at(KeyEvent::from(KeyCode::Down), now + Duration::from_millis(300));
    short.draw(|f| app.draw(f)).unwrap();
    let cut = buffer_text(short.backend().buffer(), false);
    let above = cut.find("4 more rows above").unwrap_or_else(|| panic!("{cut}"));
    assert!(above < cut.find(" ❯ 3. None of these").unwrap(), "{cut}");
    app.key_at(KeyEvent::from(KeyCode::Up), now + Duration::from_millis(300));
    // at 10 rows the blank rows, the question's later row and the rule
    // go; its head, ❯, "… more" and keys stay
    let mut tiny = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 10)).unwrap();
    tiny.draw(|f| app.draw(f)).unwrap();
    let cut = buffer_text(tiny.backend().buffer(), false);
    assert!(cut.contains("☐ poll 1") && cut.contains(" ❯ 2. short\n") && cut.contains("more rows") && cut.contains("Enter or 1–3 votes"), "{cut}");
    // its tab's hit is on the head's row, the first now
    let y = cut.lines().position(|l| l.contains("☐ poll 1")).unwrap() as u16;
    assert!(app.layout.hits.borrow().iter().any(|(r, m)| r.y == y && matches!(m, tsp::Msg::Ballot(1))));
    term.draw(|f| app.draw(f)).unwrap();
    let y = s.lines().position(|l| l.contains("2. short")).unwrap_or_else(|| panic!("{s}"));
    app.click(Position::new(3, y as u16));
    let mut options = Vec::new();
    assert!(!app.hub.ballot(1, &app.opts.human, &mut options).unwrap());
}

#[test]
fn the_branch_panel_lists_branches_commits_and_prs_and_shows_the_picked_change() {
    let mut app = app();
    let now = chrono::Utc::now().timestamp();
    let commits: Vec<Commit> =
        (1..=6).rev().map(|n| [format!("h{n}"), "@bob".into(), (now - 300).to_string(), format!("Cards (bob #9, task 5{n}): change {n}")]).collect();
    app.log = Some((commits, HashMap::from([("alice".to_owned(), 2)]), "main · even with origin/main".into()));
    app.branches.insert("alice".into(), (1, 0));
    app.review.prs = vec![["12".into(), "alice".into(), "https://github.com/o/r/pull/12".into(), now.to_string()]];
    app.review.pr_seen.insert("https://github.com/o/r/pull/12".into(), ("Lexer (alice)".into(), "OPEN".into()));
    app.panel = Some((Panel::Branch, 0));
    app.branch_pick = "m:alice".into();
    let patch = "diff --git a/src/lex.rs b/src/lex.rs\n@@ -1 +1 @@\n-let a = 1;\n+let a = 2;\n";
    app.diff = Some((None, "m:alice".into(), vec![("src/lex.rs".into(), patch.into(), "+1 −1".into())], 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let s = draw(&mut app);
    for want in [
        "main · even with origin/main",
        "Members (1)",
        "@alice  no task  ↑1  2 edited",
        "Recent commits (6)",
        "Cards: change 6  @bob · task 56  5m",
        "1 more",
        "Pull requests (1)",
        "#12 Lexer  open  @alice  now",
        "src/lex.rs  +1 −1",
        // each line its number, as the Diff panel's
        "1 - let a = 1;",
        "1 + let a = 2;",
    ] {
        assert!(s.contains(want), "{want:?} missing:\n{s}");
    }
    // a click picks a row, the change from its top
    app.panel = Some((Panel::Branch, 5));
    let y = s.lines().position(|l| l.contains("Cards: change 4")).unwrap();
    app.click(Position::new(4, y as u16));
    assert!(app.branch_pick == "c:h4" && app.panel == Some((Panel::Branch, 0)), "{}", app.branch_pick);
    app.click(Position::new(4, s.lines().position(|l| l.contains("@alice  no task")).unwrap() as u16));
    assert_eq!(app.branch_pick, "m:alice");
    draw(&mut app);
    // ↓ the first commit; down to "N more", Enter lists the rest and
    // picks the first of them
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.branch_pick, "c:h6");
    for _ in 0..5 {
        app.key(KeyEvent::from(KeyCode::Down));
    }
    assert_eq!(app.branch_pick, "c:more");
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.review.branch_all && app.branch_pick == "c:h1");
    assert!(draw(&mut app).contains("Cards: change 1"));
    // a title too long for the column ends in "…": who and when stay
    app.log.as_mut().unwrap().0[0][3] = format!("Cards (bob #9, task 56): {}", "a long title ".repeat(8));
    let s = draw(&mut app);
    let row = s.lines().find(|l| l.contains("a long title")).unwrap();
    assert!(row.contains("…  @bob · task 56  5m"), "{s}");
    // wide characters too: the row keeps to its column
    app.log.as_mut().unwrap().0[0][3] = format!("Cards (bob #9, task 56): {}", "長い題名".repeat(12));
    let s = draw(&mut app);
    let row = s.lines().find(|l| l.contains('長')).unwrap();
    assert!(row.contains("…  @bob · task 56  5m"), "{s}");
    // the pull request's summary
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.branch_pick, "p:12");
    assert!(draw(&mut app).contains("https://github.com/o/r/pull/12"));
    // m merges only a branch that waits; Ctrl+B closes it, as Esc does
    app.key(KeyEvent::from(KeyCode::Char('m')));
    assert!(app.panel.is_some());
    app.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
    assert!(app.panel.is_none());
}

#[test]
fn the_branch_panels_change_scrolls_by_the_wheel_to_its_last_line() {
    // The wheel did nothing, as it stopped at the end
    // another panel had left
    let mut app = app();
    app.branches.insert("alice".into(), (1, 0));
    app.panel = Some((Panel::Branch, 0));
    app.branch_pick = "m:alice".into();
    let patch: String = (1..=60).map(|n| format!("+let a{n} = {n};\n")).collect();
    let patch = format!("diff --git a/src/lex.rs b/src/lex.rs\n@@ -0,0 +1,60 @@\n{patch}");
    app.diff = Some((None, "m:alice".into(), vec![("src/lex.rs".into(), patch, "+60".into())], 0));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    assert!(!draw(&mut app).contains("let a40 "));
    for _ in 0..10 {
        app.handle(Ev::Scroll(1));
    }
    let s = draw(&mut app);
    assert!(s.contains("let a40 ") && !s.contains("let a1 "), "{s}");
    // PgDn past the end stops at the last line, and the wheel back up
    // moves at once
    for _ in 0..5 {
        app.key(KeyEvent::from(KeyCode::PageDown));
    }
    let end = app.panel_end.get();
    assert!(end > 0 && app.panel == Some((Panel::Branch, end)), "{end}");
    assert!(draw(&mut app).contains("let a60 "));
    app.handle(Ev::Scroll(-1));
    assert!(app.panel == Some((Panel::Branch, end - 3)));
}

#[test]
fn copy_lists_the_latest_messages_and_their_pieces_and_enter_copies_one() {
    let mut app = app();
    let text = "Merged at 22786fe, see https://github.com/stoolap/collab/pull/12.\n```\ncargo test\n```";
    app.entry("bob", Some(0), Kind::Post { to_me: false }, format!("[finding] {text}"), String::new());
    let input = serde_json::to_string_pretty(&serde_json::json!({ "command": "cd x &&\ncargo test" })).unwrap();
    app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Bash cd x &&".into(), format!("{input}\n\n── result ──\nok"));
    app.submit("/copy");
    assert!(app.panel == Some((Panel::Copy, 0)));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // newest first: the command whole in the preview; the post, then
    // what is in it under it
    let s = draw(&mut app);
    assert!(
        s.contains("  $ cd x &&") && !s.contains("$ $") && s.contains("◆ @bob: Merged at 22786fe") && s.contains("  · 22786fe") && s.contains("cargo test"),
        "{s}"
    );
    // a click picks a row
    app.click(Position::new(4, s.lines().position(|l| l.contains("◆ @bob")).unwrap() as u16));
    assert_eq!(app.copy_pick, "0");
    // a short preview: PgDn does not scroll it past its last line
    app.key(KeyEvent::from(KeyCode::PageDown));
    assert!(app.panel == Some((Panel::Copy, 0)));
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.copy_pick, "0.0");
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.surface.copied.as_ref().map(|c| c.1.as_str()), Some("22786fe"));
    assert!(app.panel.is_none());
}

#[test]
fn role_sets_a_members_role_as_the_members_window_does() {
    let mut app = app();
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    app.submit("/role @alice reviewer");
    assert_eq!((app.hub.role("alice"), last(&app)), (Some(Role::Reviewer), "@alice is a reviewer now".to_owned()));
    // kept for the next start, as r keeps it
    assert_eq!(app.paths.roles(), [("alice".into(), "reviewer".into())]);
    // a wrong role, no role, no member: the choices, nothing changed
    app.submit("/role @alice boss");
    assert_eq!(last(&app), "/role @alice boss: not one of writer, reviewer, advisor, none");
    app.submit("/role @alice");
    assert_eq!(last(&app), "@alice is reviewer: /role @alice ROLE, one of writer, reviewer, advisor, none");
    app.submit("/role @nobody writer");
    assert_eq!(last(&app), "/role @name ROLE: one of writer, reviewer, advisor, none");
    assert_eq!(app.hub.role("alice"), Some(Role::Reviewer));
    // none takes it away
    app.submit("/role @alice none");
    assert_eq!((app.hub.role("alice"), last(&app)), (None, "@alice has no role now".to_owned()));
    assert!(app.paths.roles().is_empty());
    // listed when / is typed, and in /help
    assert!(COMMANDS.iter().any(|(c, what)| c.starts_with("/role ") && what.contains("Members window")));
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("@alice has no role now"), "{s}");
}

#[test]
fn model_effort_and_rewind_with_no_choice_are_pickers() {
    let mut app = app();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // the models, on the one it runs on; ↑ and Enter switch it
    app.submit("/model @alice");
    assert!(app.panel == Some((Panel::Model(0), 4)));
    let s = draw(&mut app);
    assert!(s.contains("Model · @alice") && s.contains("✓ default") && s.contains("Claude Code's own · now") && s.contains("  anthropic/haiku"), "{s}");
    // not the codex wrapper's: its models run on OpenAI
    assert!(!s.contains("openai/"), "{s}");
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.agents[0].model.as_deref() == Some("haiku") && app.panel.is_none());
    // the levels with a bar of their depth
    app.submit("/effort @alice");
    assert!(app.panel == Some((Panel::Effort(0), 5)));
    let s = draw(&mut app);
    assert!(s.contains("Effort · @alice") && s.contains("  max       ▮▮▮▮▮▮▮▮") && s.contains("  low       ▮ "), "{s}");
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.agents[0].effort.as_deref(), Some("max"));
    // the messages it was sent, newest first, the picked one whole
    for t in ["first ask", "second ask\nin two lines"] {
        app.agents[0].turns.push(agents::Turn { at: "12:00".into(), text: t.into(), seen: 0, uuid: format!("u-{t}") });
    }
    app.submit("/rewind @alice");
    assert!(app.panel == Some((Panel::Rewind(0), 0)));
    let s = draw(&mut app);
    assert!(s.contains("Rewind @alice") && s.contains("12:00 second ask") && s.contains("in two lines"), "{s}");
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.rewind_pick, "0");
    assert!(draw(&mut app).contains("first ask"));
    // Enter asks first, with what goes; Esc keeps the conversation and the picker
    app.key(KeyEvent::from(KeyCode::Enter));
    let s = draw(&mut app);
    assert!(s.contains("It forgets 2 messages: this one and the 1 after it.") && s.contains("Enter rewinds · Esc keeps it"), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel == Some((Panel::Rewind(0), 1)) && app.rewind_ask.is_none() && app.agents[0].turns.len() == 2);
    // a move closes the question; the newest asks for itself alone
    app.key(KeyEvent::from(KeyCode::Enter));
    app.key(KeyEvent::from(KeyCode::Up));
    assert!(app.rewind_ask.is_none() && app.agents[0].turns.len() == 2);
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(draw(&mut app).contains("It forgets this one message."));
    // a message in between: the next Enter asks again, about the same one
    app.agents[0].turns.push(agents::Turn { at: "12:01".into(), text: "third ask".into(), seen: 0, uuid: "u-3".into() });
    // the preview stays on the one asked about, not the new one
    assert!(draw(&mut app).contains("in two lines"));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(app.agents[0].turns.len(), 3);
    let s = draw(&mut app);
    assert!(s.contains("It forgets 2 messages: this one and the 1 after it.") && s.contains("in two lines"), "{s}");
    // the second Enter goes back to before the picked one
    app.key(KeyEvent::from(KeyCode::Enter));
    assert!(app.panel.is_none());
    assert_eq!(app.agents[0].turns.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["first ask"]);
    app.submit("/rewind @alice");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn the_members_window_switches_a_members_model_and_effort() {
    let mut app = App::offline(&["alice", "bob"]);
    for n in 0..30 {
        app.entry("bob", Some(1), Kind::Text, format!("bob says {n}"), String::new());
    }
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    // on the model it runs on
    assert!(app.panel == Some((Panel::Members, 4)));
    // as high as its lines, on a screen of its own: nothing of the
    // stream beside or under it, nor a click on it
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    let rows: Vec<&str> = s.lines().collect();
    let bottom = rows.iter().position(|l| l.contains("Esc closes")).unwrap();
    assert!(bottom == 15 && s.contains("Continue with ChatGPT") && !s.contains("bob says"), "{s}");
    assert!(rows[bottom + 1..].iter().take(8).all(|l| l.trim().is_empty()), "{s}");
    assert!(
        app.layout
            .hits
            .borrow()
            .iter()
            .all(|(r, m)| r.y < 2 || r.y > 20 || matches!(m, tsp::Msg::SetEffort(..) | tsp::Msg::SetRole(..) | tsp::Msg::Crew(_) | tsp::Msg::SetModel(..)))
    );
    // Tab the next member; ↑ and Enter switch its model, → its effort
    app.key(KeyEvent::from(KeyCode::Tab));
    assert_eq!(app.crew.as_deref(), Some("bob"));
    app.key(KeyEvent::from(KeyCode::Up));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!((app.agents[1].model.as_deref(), app.agents[0].model.as_deref()), (Some("fable"), None));
    // effort runs low .. max, default: ← from default is max
    app.key(KeyEvent::from(KeyCode::Left));
    assert_eq!(app.agents[1].effort.as_deref(), Some("max"));
    // its bar full; a click on high's name sets high, its bar three fifths
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("Effort  max") && s.contains(&format!("│ {} ", "━".repeat(40))), "{s}");
    let high = app.layout.hits.borrow().iter().find(|(_, m)| matches!(m, tsp::Msg::SetEffort(1, e) if e == "high")).map(|(r, _)| *r).unwrap();
    app.click(Position { x: high.x + 1, y: high.y + 1 });
    assert_eq!(app.agents[1].effort.as_deref(), Some("high"));
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains(&format!("│ {}{} ", "━".repeat(24), "─".repeat(16))), "{s}");
    // r gives it the next role, a click on one that role; kept for the
    // next start, and none by default
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    assert_eq!(app.hub.role("bob"), None);
    assert!(s.contains("Role    none  writer  reviewer  advisor"), "{s}");
    app.key(KeyEvent::from(KeyCode::Char('r')));
    assert_eq!(app.hub.role("bob"), Some(Role::Writer));
    let advisor = app.layout.hits.borrow().iter().find(|(_, m)| matches!(m, tsp::Msg::SetRole(1, Some(Role::Advisor)))).map(|(r, _)| *r).unwrap();
    app.click(Position { x: advisor.x, y: advisor.y });
    assert_eq!(app.hub.role("bob"), Some(Role::Advisor));
    // the rail says it, dim after the name
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("@bob advisor │"), "{s}");
    assert_eq!(app.paths.roles(), [("bob".into(), "advisor".into())]);
    app.key(KeyEvent::from(KeyCode::Char('r')));
    assert_eq!(app.hub.role("bob"), None);
    assert!(app.paths.roles().is_empty());
    // a role not kept is not set: a restart would change it back
    std::fs::create_dir_all(dir.path().join(".collab/roles.new")).unwrap();
    app.key(KeyEvent::from(KeyCode::Char('r')));
    assert_eq!(app.hub.role("bob"), None);
    assert!(app.entries.last().unwrap().text.contains("could not keep @bob's role"), "{}", app.entries.last().unwrap().text);
    std::fs::remove_dir(dir.path().join(".collab/roles.new")).unwrap();
    // back on alice, on her own model
    app.key(KeyEvent::from(KeyCode::BackTab));
    assert!(app.crew.as_deref() == Some("alice") && app.panel == Some((Panel::Members, 4)));
    // a click on bob in the rail picks him, on his model;
    // one on a model row switches him to it
    let at = |app: &mut App, term: &mut ratatui::Terminal<ratatui::backend::TestBackend>, text: &str| {
        term.draw(|f| app.draw(f)).unwrap();
        let s = buffer_text(term.backend().buffer(), false);
        let y = s.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("{text:?}:\n{s}"));
        let x = s.lines().nth(y).unwrap().split(text).next().unwrap().chars().count();
        Position::new(x as u16, y as u16)
    };
    let bob = at(&mut app, &mut term, "@bob");
    app.click(bob);
    assert!(app.crew.as_deref() == Some("bob") && app.panel == Some((Panel::Members, 3)), "{:?}", app.crew);
    let opus = at(&mut app, &mut term, "opus ");
    app.click(opus);
    assert!(app.agents[1].model.as_deref() == Some("opus") && app.panel == Some((Panel::Members, model_ids().position(|m| m == "opus").unwrap() as u16)));
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    assert!(app.panel.is_none());
    // the status line's Members click opens it on the model too: alice's
    // default, not the first row
    app.crew = Some("alice".into());
    app.on_msg(tsp::Msg::Members);
    assert!(app.panel == Some((Panel::Members, 4)));
}

#[test]
fn a_click_on_a_member_in_the_status_line_peeks_and_open_opens_its_sheet() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[1].status = Status::Working;
    app.agents[1].since = Some(Instant::now());
    app.agents[1].init = Some(agents::Init {
        model: "claude-opus-5-5".into(),
        version: "2.1".into(),
        mode: "auto".into(),
        servers: vec![("collab".into(), "connected".into()), ("docs".into(), "failed".into())],
        ..agents::Init::default()
    });
    for n in 0..30 {
        app.entry("bob", Some(1), Kind::Text, format!("bob says {n}"), String::new());
    }
    let call = app.entry("bob", Some(1), Kind::Tool(ToolState::Ok), "Bash cargo test".into(), String::new());
    app.entries[call].took = Some(Duration::from_secs(5));
    app.entry("alice", Some(0), Kind::Text, "alice says hi".into(), String::new());
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    // a click on what `label` says, on the first line that says it
    let click = |app: &mut App, s: &str, label: &str| {
        let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{s}"));
        let x = line[..line.find(label).unwrap()].chars().count() as u16;
        app.handle(Ev::Click(x + 1, y as u16));
    };
    let s = draw(&mut app);
    click(&mut app, &s, "bob");
    assert_eq!(app.peek.as_deref(), Some("bob"));
    // the peek: its state, buttons, facts and last calls timed
    let s = draw(&mut app);
    for said in ["@bob", " Open    Steer    Stop turn    × ", "1 tool call", "✓ Bash cargo test  5s"] {
        assert!(s.contains(said), "{said}\n{s}");
    }
    // Esc closes it, as a second click on the member does
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.peek.is_none());
    let s = draw(&mut app);
    click(&mut app, &s, "bob");
    let s = draw(&mut app);
    click(&mut app, &s, "bob");
    assert!(app.peek.is_none());
    let s = draw(&mut app);
    click(&mut app, &s, "bob");
    let s = draw(&mut app);
    click(&mut app, &s, " Open ");
    assert!(app.panel == Some((Panel::Member(1), 0)));
    // its row, its session, then its newest entries, none of alice's
    let s = draw(&mut app);
    for said in ["@bob", "Usage not recorded", "claude-opus-5-5 · v2.1 · auto  collab  docs failed", "bob says 29"] {
        assert!(s.contains(said), "{said}\n{s}");
    }
    assert!(!s.contains("alice says hi") && !s.contains("bob says 0 "), "{s}");
    // ↑ goes back from the newest, ↓ forth again
    app.key(KeyEvent::from(KeyCode::PageUp));
    let s = draw(&mut app);
    assert!(s.contains("bob says 0") && !s.contains("bob says 29"), "{s}");
    app.key(KeyEvent::from(KeyCode::PageDown));
    assert!(draw(&mut app).contains("bob says 29"));
    // its thoughts in a row are one rail, as in the stream
    app.entry("bob", Some(1), Kind::Thinking, "the lexer first\nthen the parser".into(), String::new());
    app.entry("bob", Some(1), Kind::Thinking, "tests after".into(), String::new());
    let s = draw(&mut app);
    let at = s.lines().position(|l| l.contains("bob ∴ the lexer first ▸")).unwrap_or_else(|| panic!("{s}"));
    assert!(s.lines().nth(at + 1).is_some_and(|l| l.contains("   ∴ tests after") && !l.contains("bob")), "{s}");
    // a card's head opens it, as in the stream
    click(&mut app, &s, "Bash cargo test");
    assert!(app.opened.contains(&call), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn a_background_shell_and_subagent_are_in_the_status_line_to_peek_and_open() {
    let mut app = App::offline(&["alice", "bob"]);
    let out = std::env::temp_dir().join(format!("collab-shell-{}.out", std::process::id()));
    std::fs::write(&out, "building\nstep 2 of 3\n").unwrap();
    app.agents[0].jobs.push(agents::Job { id: "b1".into(), what: "cargo build".into(), since: Instant::now(), out: Some(out.clone()) });
    // a subagent sent to the background, with a step under it
    let sub = app.entry("bob", Some(1), Kind::Tool(ToolState::Running), "Agent Find the parser".into(), String::new());
    app.entries[sub].call = "t1".into();
    app.entries[sub].bg = Some("task1".into());
    app.tools.insert("t1".into(), sub);
    let step = app.entry("bob", Some(1), Kind::Text, "It is in tui.rs.".into(), String::new());
    app.entries[step].under = "t1".into();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let click = |app: &mut App, s: &str, label: &str| {
        let (y, line) = s.lines().enumerate().find(|(_, l)| l.contains(label)).unwrap_or_else(|| panic!("no {label:?}:\n{s}"));
        let x = line[..line.find(label).unwrap()].chars().count() as u16;
        app.handle(Ev::Click(x + 1, y as u16));
    };
    let s = draw(&mut app);
    let status = s.lines().next().unwrap();
    assert!(status.contains("⚙ cargo build @alice 0s") && status.contains("⚙ Find the parser @bob 0s"), "{s}");
    // the shell's peek: its head, Stop, its last lines
    click(&mut app, &s, "cargo build");
    let s = draw(&mut app);
    assert!(s.contains("cargo build  @alice · b1") && s.contains(" Stop ") && s.contains("step 2 of 3"), "{s}");
    // the subagent's opens its steps
    click(&mut app, &s, "Find the parser");
    assert!(app.panel == Some((Panel::Steps, 0)));
    let s = draw(&mut app);
    assert!(s.contains("@bob · Find the parser") && s.contains("It is in tui.rs."), "{s}");
    let _ = std::fs::remove_file(out);
}

#[test]
fn a_context_not_counted_since_its_compaction_is_unknown_not_0k() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].status = Status::Working;
    app.agents[0].window = 200_000;
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 160_000, after: 0 });
    app.submit("/context");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    let s = draw(&mut app);
    assert!(s.contains("@alice  ? of 200k") && s.contains("? of 200k tokens; its table") && !s.contains(" 0 of"), "{s}");
    // its next reply counts it
    app.agent_event(0, AgentEvent::Context(97_000, None));
    let s = draw(&mut app);
    assert!(s.contains("@alice  97k of 200k") && s.contains("97k of 200k tokens; its table"), "{s}");
}

#[test]
fn context_with_no_one_named_is_a_picker_with_the_picked_ones_table() {
    let mut app = App::offline(&["alice", "bob"]);
    app.submit("/context");
    assert!(app.panel == Some((Panel::Context, 0)) && app.context_pick == "alice");
    let rows = vec![("Messages".to_owned(), 30_000, 15.0), ("Free space".to_owned(), 150_000, 75.0)];
    app.usages.insert("bob".into(), Usage { model: "opus".into(), used: 50_000, window: 200_000, rows, request_cache: None });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    assert!(draw(&mut app).contains("@alice is not running: it has no context"));
    // ↓ the next member: one with a table kept is not asked again
    app.key(KeyEvent::from(KeyCode::Down));
    assert_eq!(app.context_pick, "bob");
    let s = draw(&mut app);
    assert!(s.contains("50k of 200k  opus") && s.contains("Messages                  30k  15.0%  █") && s.contains("Free space"), "{s}");
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn antigravity_context_shows_only_the_total_and_why() {
    let mut app = App::offline(&["alice"]);
    let a = &mut app.agents[0];
    (a.harness, a.status) = (harness::Kind::Antigravity, Status::Working);
    (a.context, a.window) = (326_600, 1_000_000);
    let rows = vec![("Stale category".into(), 30_000, 15.0)];
    app.usages.insert("alice".into(), Usage { model: "opus".into(), used: 50_000, window: 200_000, rows, request_cache: None });
    app.submit("/context");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    assert!(s.contains("326.6k of 1m tokens. Antigravity does not") && s.contains("report context by category."), "{s}");
    assert!(!s.contains("comes once") && !s.contains("Stale category"), "{s}");
}

#[test]
fn openai_context_heading_fits_at_eighty_columns() {
    let mut app = App::offline(&["alice"]);
    let a = &mut app.agents[0];
    (a.harness, a.model, a.status) = (harness::Kind::OpenAi, Some("openai/gpt-daybreak-blue-latest".into()), Status::Idle);
    (a.context, a.window, a.last) = (54_700, 272_000, [54_681, 52_000, 19, 0]);
    app.submit("/context");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    let mut lines = s.lines();
    assert!(lines.any(|line| line.contains("54.7k of 272k  gpt-daybreak-blue-latest")), "{s}");
    assert!(lines.next().is_some_and(|line| line.contains("last request · cached 52K · new 2K")), "{s}");
}

#[test]
fn a_panel_scrolls_no_further_than_its_last_line() {
    let mut app = app();
    // twelve tasks whose titles wrap: more than the screen holds
    for n in 1..=12 {
        app.hub.add_task(&format!("number {n} {}", "word ".repeat(40)), "robin", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
    let mut draw = |app: &mut App| {
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    draw(&mut app);
    for _ in 0..100 {
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    }
    let end = app.panel.unwrap().1;
    assert!(end > 0 && end == app.panel_end.get(), "{end}");
    // the last task (the oldest: newest first) at the bottom, above its
    // blank line and the border, over the composer
    let text = draw(&mut app);
    let lines: Vec<&str> = text.lines().collect();
    let prompt = lines.iter().rposition(|l| l.starts_with('>')).unwrap();
    assert!(text.contains("○ 1 · number 1 ") && lines[prompt - 4].contains("word") && lines[prompt - 2].contains("└"), "{text}");
    app.key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    assert_eq!(app.panel.unwrap().1, end);
    app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.panel.is_none());
}

#[test]
fn a_pasted_path_is_sent_and_a_wrong_command_is_not() {
    let mut app = app();
    app.submit("/hlep");
    assert!(app.entries.last().is_some_and(|e| e.text.starts_with("unknown command /hlep")));
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    app.submit("/tmp/shots/Screenshot\\ 1.png bu ne?");
    assert!(rx.try_recv().is_ok_and(|p| p.body.starts_with("/tmp/shots/Screenshot")));
}

#[test]
fn a_turn_ending_with_no_task_under_way_compacts_a_big_context() {
    let mut app = App::offline(&["alice"]);
    // here no process takes the /compact: trying it is the error
    let tried = |app: &App| app.entries.iter().any(|e| e.text.contains("could not reach @alice"));
    let end = |app: &mut App, context| {
        app.agents[0].status = Status::Working;
        app.agents[0].context = context;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    };
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    // a task under way: its context stays whole
    end(&mut app, 150_000);
    assert!(!tried(&app));
    // its task in review: a boundary, but under 150k a context stays,
    // though a merge would compact it
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    end(&mut app, 149_999);
    assert!(!tried(&app));
    // and a big one is compacted
    end(&mut app, 150_000);
    assert!(tried(&app));
    // its compaction's numbers are its context at once, so a merge before
    // its next reply sees the summary, not the 150k
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 150_000, after: 12_000 });
    assert_eq!(app.agents[0].context, 12_000);
    assert!(!compacts(app.agents[0].context, 1_000_000, COMPACT_AT));
}

#[test]
fn antigravity_compacts_at_the_same_thresholds_but_not_for_a_stale_prompt() {
    let mut app = App::offline(&["alice", "bob"]);
    let a = &mut app.agents[0];
    a.harness = harness::Kind::Antigravity;
    a.status = Status::Working;
    // a session begun under another brief: its /compact does not attest
    // the new one, so a small context is not compacted for it
    a.context = 149_999;
    a.prompt_stale = true;
    let start = app.entries.len();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    assert_eq!(app.entries.len(), start);
    // past 150k at a turn's end with no task under way it is, as any
    // member (no process takes it here: trying is the error)
    app.agents[0].status = Status::Working;
    app.agents[0].context = 150_000;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    assert!(app.entries[start..].iter().any(|e| e.text == "could not reach @alice: not running"));
    let start = app.entries.len();

    // If a request does reach one of these idle members, the missing process
    // causes a real connection error, even for the Antigravity member.
    app.agents[1].status = Status::Idle;
    app.submit("/compact @all");
    for member in ["alice", "bob"] {
        assert!(app.entries[start..].iter().any(|e| e.text == format!("could not reach @{member}: not running")));
    }
}

#[test]
fn an_unadvertised_antigravity_compaction_is_not_a_failed_or_billable_turn() {
    let mut app = App::offline(&["alice"]);
    let a = &mut app.agents[0];
    a.harness = harness::Kind::Antigravity;
    a.status = Status::Working;
    a.compacting = true;
    app.agent_event(0, AgentEvent::CompactUnavailable);
    assert!(app.entries.iter().any(|e| e.text.contains("did not advertise /compact. Try again after its next turn")));
    assert!(!app.entries.iter().any(|e| e.text.contains("could not reach")));
    assert!(app.hub.read(|s| s.turns("alice", 1)).unwrap().is_empty());
    assert!(app.agents[0].status == Status::Idle);
    assert!(!app.agents[0].compacting);

    // collab's own compaction of a session that cannot take it: no word
    let start = app.entries.len();
    let a = &mut app.agents[0];
    // sent: no longer waiting for a turn's end
    a.status = Status::Working;
    (a.compact_auto, a.compacting) = (true, true);
    app.agent_event(0, AgentEvent::CompactUnavailable);
    assert_eq!(app.entries.len(), start, "{:?}", app.entries[start..].iter().map(|e| &e.text).collect::<Vec<_>>());
    assert!(app.agents[0].status == Status::Idle && !app.agents[0].compacting);
    // the person's own /compact after it still says why
    app.agents[0].status = Status::Working;
    app.agents[0].compact().unwrap();
    assert!(!app.agents[0].compact_auto);
}

#[test]
fn antigravity_compaction_keeps_usage_without_marking_the_current_prompt_as_taken() {
    let mut app = App::offline(&["alice"]);
    let a = &mut app.agents[0];
    a.harness = harness::Kind::Antigravity;
    a.status = Status::Working;
    a.compacting = true;
    a.prompt_stale = true;
    app.agent_event(0, AgentEvent::Used([0, 2_409, 1_305, 88]));
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0 });
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].prompt_stale);
    assert_eq!(app.hub.read(|s| s.turns_between("alice", chrono::DateTime::UNIX_EPOCH, chrono::Utc::now())).unwrap(), [0, 2_409, 1_305, 88]);
}

#[test]
fn antigravity_compaction_without_usage_does_not_record_zero_tokens() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].harness = harness::Kind::Antigravity;
    let end = |app: &mut App, usage| {
        app.agents[0].status = Status::Working;
        app.agents[0].compacting = true;
        if let Some(usage) = usage {
            app.agent_event(0, AgentEvent::Used(usage));
        }
        app.agent_event(0, AgentEvent::Compacted { auto: false, before: 0, after: 0 });
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
        assert!(app.agents[0].status == Status::Idle);
    };
    end(&mut app, None);
    assert!(app.hub.read(|s| s.turns("alice", 2)).unwrap().is_empty());
    end(&mut app, Some([0; 4]));
    end(&mut app, None);
    assert_eq!(app.hub.read(|s| s.turns("alice", 2)).unwrap().len(), 1);
}

/// An others member's counted use is kept with each of its turns and shown
/// in Spend, also after a restart; an Antigravity member of the same name
/// keeps its own totals.
#[test]
fn an_others_member_s_use_is_kept_by_its_turns_apart_from_antigravity_s() {
    let mut app = App::offline(&["alice"]);
    let shown = |app: &App| match app.member_usage(&app.agents[0]) {
        Some(super::spend::MemberUsage::Tokens(t)) => Some(t),
        _ => None,
    };
    let turn = |app: &mut App, used| {
        app.agents[0].status = Status::Working;
        app.agent_event(0, AgentEvent::Used(used));
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    };
    // alice ran on Antigravity first
    app.agents[0].harness = harness::Kind::Antigravity;
    turn(&mut app, [0, 500, 100, 50]);
    let antigravity = app.hub.read(|s| s.kept_tokens("alice")).unwrap();
    app.agents[0].harness = harness::Kind::Others;
    app.agents[0].tokens = [0; 4];
    app.agent_event(0, AgentEvent::Provider("others/a".into()));
    app.agent_event(0, AgentEvent::Session("others-1".into()));
    assert_eq!(shown(&app), None);
    turn(&mut app, [1, 1_000, 200, 30]);
    // a /model to endpoint b while a turn on a runs: the turn is a's
    app.agents[0].model = Some("others/b/m".into());
    turn(&mut app, [2, 3_000, 900, 70]);
    assert_eq!(shown(&app), Some([4_000, 1_100, 100]));
    // the next turn starts on b: its own sum
    app.agent_event(0, AgentEvent::Provider("others/b".into()));
    assert_eq!(shown(&app), None);
    turn(&mut app, [1, 5_000, 0, 10]);
    assert_eq!(shown(&app), Some([5_000, 0, 10]));
    // a restart reads each endpoint's kept turns again, with no endpoint file
    app.agents[0].tokens = [0; 4];
    app.agents[0].turn_provider = None;
    app.agent_event(0, AgentEvent::Provider("others/a".into()));
    app.agent_event(0, AgentEvent::Session("others-2".into()));
    assert_eq!(shown(&app), Some([4_000, 1_100, 100]));
    app.agent_event(0, AgentEvent::Provider("others/b".into()));
    assert_eq!(shown(&app), Some([5_000, 0, 10]));
    assert_eq!(app.hub.read(|s| s.turns_used("alice", "others/a")).unwrap(), [3, 4_000, 1_100, 100]);
    assert_eq!(app.hub.read(|s| s.turns_used("alice", "others/b")).unwrap(), [1, 5_000, 0, 10]);
    assert_eq!(app.hub.read(|s| s.kept_tokens("alice")).unwrap(), antigravity);
    assert_eq!(antigravity, [0, 500, 100, 50]);
}

/// An API member's known window is for its
/// card alone; its turns compact at 100k as before, the plan's at 150k.
#[test]
fn an_api_member_s_turn_compacts_at_100k_though_its_window_is_known() {
    for api in [false, true] {
        let mut app = App::offline(&["alice"]);
        app.agents[0].harness = harness::Kind::OpenAi;
        app.hub.api_spend.select_api(api);
        let tried = |app: &App| app.entries.iter().any(|e| e.text.contains("could not reach @alice"));
        let end = |app: &mut App, context| {
            app.agents[0].status = Status::Working;
            app.agents[0].context = context;
            app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_050_000, error: String::new(), retry: Never });
        };
        end(&mut app, 99_999);
        assert!(!tried(&app), "api {api}");
        end(&mut app, 100_000);
        assert_eq!(tried(&app), api, "api {api}");
        assert_eq!(app.agents[0].window, 1_050_000, "api {api}");
    }
}

#[test]
fn an_idle_member_is_compacted_before_its_cache_ends_and_a_stale_prompt_at_its_turns_end() {
    let mut app = App::offline(&["alice"]);
    // here no process takes the /compact: trying it is the error
    let tried = |app: &App| app.entries.iter().filter(|e| e.text.contains("could not reach @alice")).count();
    let at = Instant::now();
    app.agents[0].status = Status::Idle;
    app.agents[0].cache = Some((at, Duration::from_secs(3600)));
    // a small context stays: a summary would save little
    app.agents[0].context = IDLE_COMPACT_AT - 1;
    app.handle(Ev::Idle("alice".into(), at));
    assert_eq!(tried(&app), 0);
    // a call since kept the cache warm: that one's timer is the one
    app.agents[0].context = IDLE_COMPACT_AT;
    app.handle(Ev::Idle("alice".into(), at - Duration::from_secs(1)));
    assert_eq!(tried(&app), 0);
    // with a task under way it stays whole, as at a turn's end
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.handle(Ev::Idle("alice".into(), at));
    assert_eq!(tried(&app), 0);
    // at a boundary, idle since, a big one is compacted while warm
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    app.handle(Ev::Idle("alice".into(), at));
    assert_eq!(tried(&app), 1);
    // a session that began with another system prompt is compacted at its
    // turn's end, however small its context
    let end = |app: &mut App| {
        app.agents[0].status = Status::Working;
        app.agents[0].context = 10_000;
        app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 1_000_000, error: String::new(), retry: Never });
    };
    end(&mut app);
    assert_eq!(tried(&app), 1);
    app.agents[0].prompt_stale = true;
    end(&mut app);
    assert_eq!(tried(&app), 2);
    // and once compacted, it has this one's
    app.agent_event(0, AgentEvent::Compacted { auto: false, before: 10_000, after: 8_000 });
    assert!(!app.agents[0].prompt_stale);
}

#[test]
fn a_merge_compacts_a_context_past_100k_or_half_a_small_window() {
    // a 1M window: 100k, not 500k
    assert!(!compacts(99_999, 1_000_000, COMPACT_AT));
    assert!(compacts(100_000, 1_000_000, COMPACT_AT));
    assert!(compacts(220_000, 1_000_000, COMPACT_AT));
    // a window under 200k: its half
    assert!(!compacts(59_999, 120_000, COMPACT_AT) && compacts(60_000, 120_000, COMPACT_AT));
    // no window known yet, as in the first turn after a start: the
    // smallest, 200k
    assert!(!compacts(99_999, 0, COMPACT_AT) && compacts(100_000, 0, COMPACT_AT));
    assert!(compacts(100_000, 0, TURN_COMPACT_AT));
    // a turn with no task: 150k, or half a window under 300k
    assert!(!compacts(149_999, 1_000_000, TURN_COMPACT_AT) && compacts(150_000, 1_000_000, TURN_COMPACT_AT));
    assert!(compacts(100_000, 200_000, TURN_COMPACT_AT));
}

#[test]
fn a_dollar_line_runs_in_the_project_as_the_persons_own_card() {
    let mut app = app();
    let (posts, posted) = std::sync::mpsc::channel();
    app.hub.set_listener(posts);
    let (tx, rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    app.submit("$ echo hi; echo oops >&2; exit 3");
    let ix = app.entries.len() - 1;
    let e = &app.entries[ix];
    assert!(e.kind == Kind::Tool(ToolState::Running));
    assert_eq!((e.who.as_str(), e.agent, e.text.as_str()), (app.opts.human.as_str(), None, "Bash echo hi; echo oops >&2; exit 3"));
    // no member is told
    assert!(posted.try_recv().is_err());
    // it ran in the project: its output in order, its exit code read
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        matches!(&ev, Ev::Shell(_, false, t) if t == "Exit code 3\nhi\noops\n"),
        "{}",
        match &ev {
            Ev::Shell(_, _, t) => t.as_str(),
            _ => "",
        }
    );
    app.handle(ev);
    let e = &app.entries[ix];
    assert!(e.kind == Kind::Tool(ToolState::Failed) && e.text.ends_with("→ exit 3: oops"), "{}", e.text);
    // a test run is read as a member's is
    app.submit("$ printf 'test result: ok. 3 passed; 0 failed; 0 ignored'");
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    app.handle(ev);
    assert!(app.entries.last().unwrap().tests.is_some());
    // the stream grown past its bound while one runs: its card moved
    // down with the rest, and one dropped is let go, nothing else touched
    while app.entries.len() < MAX_ENTRIES / 2 + 10 {
        app.info("x".into());
    }
    app.submit("$ echo late");
    let late = app.entries.len() - 1;
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    while app.entries.len() < MAX_ENTRIES {
        app.info("x".into());
    }
    app.info("x".into());
    let moved = late - MAX_ENTRIES / 2;
    app.handle(ev);
    assert!(app.entries[moved].kind == Kind::Tool(ToolState::Ok) && app.entries[moved].text.starts_with("Bash echo late"));
    app.submit("$ echo gone");
    let ev = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    while !app.tools.is_empty() {
        app.info("x".into());
    }
    app.handle(ev);
    assert!(!app.entries.iter().any(|e| e.text.starts_with("Bash echo gone")));
    // /stop $ ends one that runs on, with what it started
    app.submit("$ sleep 30 & sleep 30");
    let ix = app.entries.len() - 1;
    app.submit("/stop $");
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    app.handle(ev);
    let e = &app.entries[ix];
    assert!(e.kind == Kind::Tool(ToolState::Failed) && e.text.ends_with("→ stopped"), "{}", e.text);
    // and one whose card the stream dropped while it ran
    app.submit("$ sleep 30");
    while !app.tools.is_empty() {
        app.info("x".into());
    }
    app.submit("/stop $");
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(&ev, Ev::Shell(_, false, _)));
    app.handle(ev);
    assert!(app.commands.stopped.is_empty());
    app.submit("/stop $");
    assert!(app.entries.last().unwrap().text.starts_with("no command of yours runs"));
    // "$" alone is a message
    app.submit("$");
    assert!(posted.try_recv().is_ok_and(|p| p.body == "$"));
}

#[test]
fn export_writes_the_stream_or_a_tasks_thread_as_markdown() {
    assert!(names_task("see Task 12, then", 12) && names_task("task://12", 12) && !names_task("task 123", 12) && !names_task("task 1", 12));
    assert!(!names_task("subtask 12", 12) && names_task("(task 12)", 12));
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.path().into(), dir.path().join("unused.sock"));
    app.submit("/task Lexer");
    app.submit("/task Parser");
    app.submit("@alice task 1 needs numbers too, with npm_0123456789abcdefghij");
    app.submit("@bob how is task 2?");
    // the thread: task 1's notice by its column, the post by its words
    app.submit("/export 1");
    let said = app.entries.last().unwrap().text.clone();
    let path = said.strip_prefix("wrote 2 messages to ").unwrap_or_else(|| panic!("{said}"));
    let md = std::fs::read_to_string(path).unwrap();
    assert!(md.starts_with("# Task 1: Lexer\n") && md.contains("added task 1: Lexer") && md.contains("task 1 needs numbers"), "{md}");
    // no key in it
    assert!(md.contains("with npm_…[secret]") && !md.contains("0123456789abcdefghij"), "{md}");
    assert!(!md.contains("Parser") && !md.contains("task 2?"), "{md}");
    // alone, every message
    app.submit("/export");
    let said = app.entries.last().unwrap().text.clone();
    assert!(said.starts_with("wrote 4 messages to ") && said.contains(&format!("exports{}stream-", std::path::MAIN_SEPARATOR)), "{said}");
    app.submit("/export 9");
    assert_eq!(app.entries.last().unwrap().text, "there is no task 9");
}

#[test]
fn a_wake_held_over_a_restart_goes_if_its_member_read_past_it() {
    let app = App::offline(&["alice", "bob"]);
    // bob read to message 10 while the restart waited; alice never joined
    app.hub.write(|s| s.join("bob").and_then(|_| s.set_seen("bob", 10))).unwrap();
    let wake = |name: &str, about: i64| (name.to_owned(), about, format!("{name} {about}"));
    let mut told = vec![wake("bob", 7), wake("bob", 12), wake("bob", 0), wake("alice", 7)];
    app.unread_wakes(&mut told);
    let kept: Vec<&str> = told.iter().map(|t| t.2.as_str()).collect();
    assert_eq!(kept, ["bob 12", "bob 0", "alice 7"]);
}

#[test]
fn after_a_restart_every_member_goes_on() {
    let mut app = App::offline(&["alice", "bob"]);
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    // what they are told is kept, as while a restart waits
    app.waiting = true;
    // a first start wakes only who holds something
    app.resume_held(None, &[]);
    let told: Vec<&str> = app.held.iter().map(|(n, ..)| n.as_str()).collect();
    assert_eq!(told, ["alice"]);
    // after a restart the rest go on too, when something was said and a goal is kept
    let id = app.hub.post("robin", "say", "Goal: collab on Windows").unwrap();
    app.submit(&format!("/keep {id}"));
    app.held.clear();
    app.resume_held(Some("bob"), &[]);
    assert!(app.held[0].2.contains("task 1 is yours"), "{}", app.held[0].2);
    assert_eq!(app.held[1].0, "bob");
    assert!(app.held[1].2.starts_with("[collab] collab restarted (@bob asked for it)"), "{}", app.held[1].2);
    // each goes with its read, not a word asking for one
    assert!(app.agents.iter().all(|a| a.read_due) && !app.held.iter().any(|h| h.2.contains("Call `read`")));
    // one woken anyway for what it was told while the restart waited is not woken twice
    app.held.clear();
    app.resume_held(Some("bob"), &["bob"]);
    let told: Vec<&str> = app.held.iter().map(|(n, ..)| n.as_str()).collect();
    assert_eq!(told, ["alice"]);
}

#[test]
fn after_a_restart_one_with_nothing_goes_toward_what_the_person_keeps() {
    let mut app = App::offline(&["alice"]);
    app.waiting = true;
    let said = |app: &App| app.held.iter().map(|(.., t)| t.clone()).collect::<String>();
    app.hub.post("robin", "say", "hello").unwrap();
    app.resume_held(Some(""), &[]);
    // an empty board and no goal kept: nothing to go on with, so no wake
    assert!(app.held.is_empty(), "{}", said(&app));
    // the person keeps a goal: the wake names it, and no work of its own
    let id = app.hub.post("robin", "say", "Goal: collab on Windows\nfirst the paths").unwrap();
    app.submit(&format!("/keep {id}"));
    app.held.clear();
    app.resume_held(Some(""), &[]);
    let s = said(&app);
    // a kept rule is no goal: the member then goes on as before
    assert!(s.contains(&format!("is a goal, open a task for its next step and invent no other work:\n- #{id}: Goal: collab on Windows\n\nWith no goal among them (a rule is not one), there is nothing.")), "{s}");
    assert!(!s.contains("first the paths"), "{s}");
}

#[test]
fn after_a_restart_as_many_go_on_as_there_is_work_for() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    app.waiting = true;
    let told = |app: &App| app.held.iter().map(|(n, ..)| n.clone()).collect::<Vec<_>>();
    // nothing open and nothing said: no one is woken for nothing
    app.resume_held(Some(""), &[]);
    assert!(told(&app).is_empty());
    // nothing open and no goal kept, though something was said: still no one
    let id = app.hub.post("robin", "say", "Goal: collab on Windows").unwrap();
    app.resume_held(Some(""), &[]);
    assert!(told(&app).is_empty());
    // a goal kept: one goes on, to open its next step
    app.submit(&format!("/keep {id}"));
    app.held.clear();
    app.resume_held(Some(""), &[]);
    assert_eq!(told(&app), ["alice"]);
    // two open tasks to take; the larger one is done through its part
    let mut t = String::new();
    app.hub.add_task("tern", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("logo", "robin", Some(1), &[], i64::MAX, &mut t).unwrap();
    app.hub.add_task("fmt", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.held.clear();
    app.resume_held(Some(""), &[]);
    assert_eq!(told(&app), ["alice", "bob"]);
}

#[test]
fn a_review_whose_check_runs_again_wakes_its_reviewer_by_the_pass() {
    let mut app = App::offline(&["alice", "bob"]);
    app.waiting = true;
    let mut t = String::new();
    app.hub.add_task("parser", "robin", None, &[], i64::MAX, &mut t).unwrap();
    app.hub.write(|s| s.claim(1, "alice", &mut t)).unwrap();
    app.hub.write(|s| s.done(1, "alice", Some("x"), Some("bob"), &mut t)).unwrap();
    app.resume_held(Some(""), &[]);
    assert!(app.held.iter().any(|(n, _, m)| n == "bob" && m.contains("you review task 1")), "{:?}", app.held);
    // its check cut short runs again: the pass wakes bob, not this too
    app.hub.check_start(1, "c0ffee");
    app.held.clear();
    app.resume_held(Some(""), &[]);
    assert!(!app.held.iter().any(|(n, ..)| n == "bob"), "{:?}", app.held);
}

#[test]
fn the_person_opens_votes_on_and_closes_a_poll() {
    let mut app = app();
    app.hub.set_roster(vec!["alice".into()]);
    app.submit("/poll Sub-agents? | yes | no");
    let row: String = app.tasks_line().spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(row.contains(" poll 1 0/1  Sub-agents?"), "{row}");
    // the Ctrl+T panel lists it under the tasks
    app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30));
    let Ok(_) = term.draw(|f| app.draw(f));
    let shown = buffer_text(term.backend().buffer(), false);
    assert!(shown.contains("poll 1  0/1 voted") && shown.contains("  Sub-agents?"), "{shown}");
    app.panel = None;
    app.submit("/vote 1 yes");
    assert!(app.entries.last().is_some_and(|e| e.text.contains("the why too")));
    app.submit("/vote 1 yes big searches");
    assert!(app.entries.last().is_some_and(|e| e.text.starts_with("voted on poll 1 (0 of 1 voters)")), "{}", app.entries.last().unwrap().text);
    app.submit("/poll close 1");
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(!board.contains("poll 1"), "{board}");
    assert_eq!(app.entries.last().map(|e| e.text.as_str()), Some("closed poll 1"));
}

#[test]
fn a_start_shows_the_posts_from_before_then_a_rule() {
    let mut app = App::offline(&["alice"]);
    let first = app.entries.len();
    // a first start: nothing before, no rule, so the intro is said
    assert!(!app.replay());
    assert_eq!(app.entries.len(), first);
    app.hub.post("robin", "say", "hello").unwrap();
    app.hub.post("alice", "question", "@robin tabs?").unwrap();
    app.hub.notice_to("ready", "@alice marked collab/alice ready to merge into master", None, About::default()).unwrap();
    app.hub.notice_to("leave", "@alice left", None, About::default()).unwrap();
    assert!(app.replay());
    let shown: Vec<(&str, &str)> = app.entries[first..].iter().map(|e| (e.text.as_str(), e.topic.as_str())).collect();
    assert_eq!(
        shown,
        [
            ("hello", ""),
            ("[question] @robin tabs?", ""),
            ("@alice marked collab/alice ready to merge into master", "ready"),
            ("collab started again", "restarted")
        ]
    );
    // as posted, a post to the person stands out; nothing is done again
    assert!(app.entries[first].kind == Kind::Mine && app.entries[first + 1].kind == (Kind::Post { to_me: true }));
    assert!(app.unread.is_empty());
    assert_eq!(app.entries[first].at.len(), 5);
}

#[test]
fn a_restart_shows_the_stream_as_it_was_the_members_work_too() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    app.info("collab for /r. Members: @alice.".into());
    let t = app.entry("alice", Some(0), Kind::Tool(ToolState::Ok), "Edit a.rs".into(), "the call".into());
    app.entries[t].diff = vec![(Mark::Del, "old".into()), (Mark::Add, "new".into())];
    app.entries[t].took = Some(Duration::from_millis(1500));
    app.entry("alice", Some(0), Kind::Text, "done".into(), String::new());
    app.entry("alice", Some(0), Kind::Tool(ToolState::Running), "Bash cargo test".into(), String::new());
    app.entry("alice", Some(0), Kind::Ask(AskState::Pending), "Bash git push".into(), String::new());
    let n = app.entry(SYSTEM, None, Kind::Notice, "@alice claimed task 7: the lexer".into(), String::new());
    app.entries[n].topic = "claim".into();
    app.sent = vec!["hi\nall".into(), "/help".into()];
    app.keep().unwrap();
    // the next start: the stream as it was, nothing live, then the rule
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    let first = next.entries.len();
    next.replay();
    // ↑ has what was sent before
    assert_eq!(next.sent, ["hi\nall", "/help"]);
    let shown: Vec<(&str, Option<usize>)> = next.entries[first..].iter().map(|e| (e.text.as_str(), e.agent)).collect();
    assert_eq!(
        shown,
        [
            ("Edit a.rs", Some(0)),
            ("done", Some(0)),
            ("Bash cargo test", Some(0)),
            ("Bash git push", Some(0)),
            ("@alice claimed task 7: the lexer", None),
            ("collab started again", None)
        ]
    );
    let kinds: Vec<Kind> = next.entries[first..].iter().map(|e| e.kind).collect();
    assert!(kinds == [Kind::Tool(ToolState::Ok), Kind::Text, Kind::Tool(ToolState::Interrupted), Kind::Ask(AskState::Withdrawn), Kind::Notice, Kind::Info]);
    let edit = &next.entries[first];
    assert_eq!((edit.diff.len(), edit.took, edit.detail.as_str()), (2, Some(Duration::from_millis(1500)), "the call"));
    assert_eq!(next.titles.get(&7).map(String::as_str), Some("the lexer"));
    // read once: a second start finds none and replays the posts
    assert!(!dir.path().join(STREAM_FILE).exists());
}

#[test]
fn a_restart_keeps_what_is_unread_unread() {
    // After a restart, what was unread showed as read
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let read = app.entry("alice", None, Kind::Post { to_me: true }, "[answer] @robin read".into(), String::new());
    let unread = app.entry("alice", None, Kind::Post { to_me: true }, "[answer] @robin not yet".into(), String::new());
    app.unread = vec![unread];
    assert_ne!(read, unread);
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.replay();
    let shown: Vec<&str> = next.unread.iter().map(|&i| next.entries[i].text.as_str()).collect();
    assert_eq!(shown, ["[answer] @robin not yet"]);
}

#[test]
fn which_failures_collab_retries_and_when() {
    let min = |m: u64| Some(Duration::from_secs(m * 60));
    // a passing fault: 1, 5, 15 minutes, then the person's
    for e in ["API Error: 529 Overloaded", "API Error: 500 Internal server error", "API Error: Connection lost mid-response."] {
        assert_eq!([0, 1, 2, 3].map(|n| retry_after(e, n)), [min(1), min(5), min(15), None], "{e}");
    }
    assert_eq!(retry_after("API Error: The response stopped arriving.", 0), min(1));
    assert_eq!(retry_after("API Error: Can't reach the API server — check your internet or DNS (ENOTFOUND)", 0), min(1));
    // a usage limit: every 30 minutes for 6 hours
    for e in ["Claude AI usage limit reached|1733400000", "You've hit your limit · resets 3pm (Europe/Istanbul)", "API Error: 429 rate_limit_error"] {
        assert_eq!((retry_after(e, 0), retry_after(e, 11), retry_after(e, 12)), (min(30), min(30), None), "{e}");
    }
    // one a retry repeats
    for e in [
        "API Error: 400 Prompt is too long",
        "API Error: 401 authentication_error",
        "Invalid API key · Please run /login",
        "API Error: 400 Connection field is invalid",
    ] {
        assert_eq!(retry_after(e, 0), None, "{e}");
    }
}

#[test]
fn the_openai_retry_budget_ends_without_a_turn_timer() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    app.agents[0].harness = harness::Kind::OpenAi;
    app.agents[0].status = Status::Working;
    app.tx = Some(mpsc::channel().0);
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    // An older pending timer must not retry the new failed turn.
    app.events.retries.insert("alice".into(), 1);
    app.agent_event(
        0,
        AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "Retry limit reached. Choose Retry to continue".into(), retry: Never },
    );
    let card = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
    assert_eq!(app.events.retries.get("alice"), None, "{}", app.entries[card].text);
    let (_, buttons) = app.special_lines(card, &app.entries[card], false, 8, 100).unwrap();
    assert!(buttons.iter().any(|(_, _, _, msg)| matches!(*msg, tsp::Msg::Retry(ix) if ix == card)));
    app.handle(Ev::Retry("alice".into(), 1));
    assert!(turns.lock().unwrap().is_empty());
    assert_eq!(app.entries[card].topic, "failed");

    app.keep().unwrap();
    let mut reopened = App::offline(&["alice"]);
    reopened.paths.data = dir.path().to_path_buf();
    reopened.agents[0].harness = harness::Kind::OpenAi;
    reopened.agents[0].run_on(Box::new(Suggests(turns.clone())));
    assert!(reopened.restore());
    assert!(reopened.entries.iter().any(|e| e.detail.contains("Choose Retry")));
    reopened.handle(Ev::Retry("alice".into(), 1));
    assert!(reopened.events.retries.is_empty() && turns.lock().unwrap().is_empty());

    app.retry(card);
    app.retry(card);
    assert_eq!(*turns.lock().unwrap(), [None]);
}

#[test]
fn a_repeated_openai_policy_refusal_leaves_one_active_retry_and_no_timer() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    app.agents[0].harness = harness::Kind::OpenAi;
    app.tx = Some(mpsc::channel().0);
    let turns = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    app.agents[0].run_on(Box::new(Suggests(turns.clone())));
    let refusal = |app: &mut App| {
        let reason = "OpenAI blocked this request under its cybersecurity policy.";
        app.agents[0].status = Status::Working;
        app.events.retries.insert("alice".into(), 1);
        app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: reason.into(), retry: agents::TurnRetry::Refused(reason) });
        assert!(app.events.retries.is_empty());
        assert!(!app.agents[0].limited);
    };
    refusal(&mut app);
    let first = app.entries.iter().position(|e| e.topic == "failed").unwrap();
    app.retry(first);
    refusal(&mut app);
    assert_eq!(app.entries[first].topic, "retried");
    assert_eq!(app.entries.iter().filter(|e| e.topic == "failed").count(), 1);
    assert_eq!(*turns.lock().unwrap(), [None]);
}

#[test]
fn the_chatgpt_plan_s_usage_limit_holds_the_member_until_retry() {
    let mut app = app();
    let (tx, _rx) = std::sync::mpsc::channel();
    app.tx = Some(tx);
    // a passing failure first: its timer is set
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "API Error: 529 Overloaded".into(), retry: ProviderText });
    assert_eq!(app.events.retries.get("alice"), Some(&1));
    app.agents[0].status = Status::Working;
    let error =
        "HTTP 429: the ChatGPT plan's usage is used up (subscription_sharing_usage_limit_exceeded). Manage ChatGPT usage: https://chatgpt.com/settings/usage";
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: PlanLimit });
    // no timer and no reset time guessed: it waits for the person
    let ix = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
    assert!(app.agents[0].limited && !app.events.retries.contains_key("alice"));
    // the timer of the failure before comes: it ends no hold
    app.handle(Ev::Retry("alice".into(), 1));
    assert!(app.agents[0].limited && app.entries[ix].topic == "failed");
    // nor does a side question go
    app.agents[0].session = Some("s1".into());
    app.submit("/btw @alice what now?");
    assert!(app.entries.last().unwrap().text.contains("no side question goes until then"), "{}", app.entries.last().unwrap().text);
    assert!(app.entries[ix].text.contains("collab sends @alice nothing until you choose Retry") && !app.entries[ix].text.contains("retries at"));
    // a mention and a compaction wait; neither is sent
    app.tell(0, 5, "[collab] @bob wrote to you.".into());
    app.agents[0].compact().unwrap();
    assert_eq!(app.agents[0].queue.len(), 1);
    assert!(app.agents[0].status == Status::Idle);
    // Retry ends the hold
    app.retry(ix);
    assert!(!app.agents[0].limited);
    // a side question the limit refuses holds the member too, with Retry
    app.btw_answer("alice", "what now?".into(), Ok(harness::SideAnswer::PlanLimit(error.into())));
    let ix = app.entries.iter().rposition(|e| e.topic == "btw failed").unwrap();
    assert!(app.agents[0].limited && app.entries[ix].detail.contains("nothing until you choose Retry"));
    // a turn that ends meanwhile leaves the side question's Retry be
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].limited && app.entries[ix].topic == "btw failed");
    // its Retry asks the question again aside: the member's conversation
    // is told nothing
    let queued = app.agents[0].queue.len();
    app.retry(ix);
    assert!(!app.agents[0].limited && app.entries[ix].topic == "btw retried");
    assert_eq!(app.agents[0].queue.len(), queued);
    assert!(app.agents[0].status == Status::Idle);
    assert!(!app.entries.iter().any(|e| e.text.contains("Your last turn failed")));
    assert_eq!(app.entries.last().unwrap().text, "asking @alice aside: what now?");
    // Even the exact display text does not hold an ordinary error.
    app.btw_answer("alice", "what now?".into(), Err(error.into()));
    assert!(!app.agents[0].limited);
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: error.into(), retry: Never });
    assert!(!app.agents[0].limited && !app.events.retries.contains_key("alice"));
    // a failure that passes holds nothing
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "API Error: 529 Overloaded".into(), retry: ProviderText });
    assert!(!app.agents[0].limited && app.events.retries.contains_key("alice"));
}

#[test]
fn a_restart_keeps_a_subagents_type() {
    use crate::runtime::agents::AgentEvent;
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let input = serde_json::json!({ "description": "Read a file", "subagent_type": "Explore", "prompt": "Read a.txt" });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: "It holds hello.".into() });
    app.agent_event(0, AgentEvent::ToolUse { id: "t2".into(), name: "Bash".into(), input: serde_json::json!({ "command": "ls" }) });
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.replay();
    let sub = |text: &str| next.entries.iter().find(|e| e.text.starts_with(text)).unwrap().sub.clone();
    assert_eq!(sub("Agent Read a file"), Some(("Explore".to_owned(), String::new())));
    assert_eq!(sub("Bash ls"), None);
}

#[test]
fn a_subagents_long_report_gives_way_to_what_it_was_sent_for() {
    use crate::runtime::agents::AgentEvent;
    let mut app = App::offline(&["alice"]);
    let input = serde_json::json!({ "description": "Find where the plan reads a key row", "subagent_type": "general-purpose", "prompt": "Look" });
    app.agent_event(0, AgentEvent::ToolUse { id: "t1".into(), name: "Agent".into(), input });
    let report = format!("The change is right: {}", "the key row is read once per output row ".repeat(4));
    app.agent_event(0, AgentEvent::ToolResult { id: "t1".into(), is_error: false, text: report });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let s = buffer_text(term.backend().buffer(), false);
    let head = s.lines().find(|l| l.contains("Agent ")).unwrap();
    // the description whole, the report cut to the line with its …
    assert!(head.contains("Find where the plan reads a key row  general-purpose ·") && head.contains("…  ▸"), "{s}");
}

#[test]
fn a_cleared_stream_stays_cleared_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    app.info("hello".into());
    app.submit("/clear");
    app.keep().unwrap();
    // the next start: the welcome, not the posts from before the clear
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    next.hub.post("robin", "say", "hello").unwrap();
    let first = next.entries.len();
    assert!(!next.replay());
    assert_eq!(next.entries.len(), first);
}

#[test]
fn api_attempt_receipts_count_only_kept_output() {
    use agents::ApiAttempt;
    for (answered, kept_tool) in [(false, false), (true, false), (true, true)] {
        let mut app = app();
        app.agents[0].works();
        app.agents[0].since = Some(Instant::now());
        app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
        app.agent_event(0, AgentEvent::ToolUse { id: "discard".into(), name: "Bash".into(), input: serde_json::json!({"command":"fixture"}) });
        app.agent_event(0, AgentEvent::Text("discarded partial text".into()));
        app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
        if answered {
            app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
            if kept_tool {
                app.agent_event(0, AgentEvent::ToolUse { id: "keep".into(), name: "web_search".into(), input: serde_json::json!({"query":"fixture"}) });
            }
            app.agent_event(0, AgentEvent::Text("final reply".into()));
            app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
        }
        app.agent_event(0, AgentEvent::TurnEnd { is_error: !answered, cost: None, window: 0, error: String::new(), retry: Never });
        let receipts: Vec<_> = app.entries.iter().filter(|e| e.topic.starts_with("receipt")).collect();
        assert_eq!(receipts.len(), usize::from(kept_tool));
        assert!(receipts.iter().all(|e| e.text.ends_with("1 tool call")));
    }
}

#[test]
fn api_attempt_lines_do_not_survive_a_restart_until_committed() {
    use agents::ApiAttempt;
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice", "bob"]);
    app.paths.data = dir.path().to_path_buf();
    app.agent_event(0, AgentEvent::Text("previous reply".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Thinking("partial thought".into()));
    app.agent_event(0, AgentEvent::ToolUse { id: "ws1".into(), name: "web_search".into(), input: serde_json::json!({"query":"partial query"}) });
    app.agent_event(0, AgentEvent::Delta("partial answer".into()));
    app.agent_event(1, AgentEvent::Text("other member".into()));
    app.filter = Filter::Agent(0);
    assert_eq!(app.entries.iter().filter(|e| app.visible(e) && e.attempt == AttemptLine::Pending).count(), 3);
    for waiting in [false, true] {
        if waiting {
            app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(Some(Instant::now() + Duration::from_secs(59)))));
            assert!(screen_activity(&app.agents[0]).contains("retry in 59s"));
            assert_eq!(app.entries.iter().filter(|e| app.visible(e)).count(), 1);
        }
        app.keep().unwrap();
        let mut next = App::offline(&["alice", "bob"]);
        next.paths.data = dir.path().to_path_buf();
        assert!(next.restore());
        assert!(next.entries.iter().all(|e| !e.text.contains("partial") && !e.detail.contains("partial")));
        assert!(next.entries.iter().any(|e| e.text == "other member"));
        assert!(next.entries.iter().any(|e| e.text == "previous reply"));
    }
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("retry succeeded".into()));
    app.agent_event(0, AgentEvent::Text("retry succeeded".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Commit));
    app.keep().unwrap();
    let saved = std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap();
    assert!(saved.contains("retry succeeded") && !saved.contains("partial"));
}

#[test]
fn api_failed_attempt_does_not_shorten_the_full_saved_stream() {
    use agents::ApiAttempt;
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    for i in 0..KEPT {
        app.agent_event(0, AgentEvent::Text(format!("saved {i}")));
    }
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("partial".into()));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    app.keep().unwrap();
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    assert!(next.restore());
    assert_eq!(next.entries.iter().filter(|e| e.text.starts_with("saved ")).count(), KEPT);
    assert!(next.entries.iter().any(|e| e.text == "saved 0"));
}

/// A whole answer the store then refuses: the turn takes it back, so the
/// screen and the saved stream keep why the turn ended, not the answer.
#[test]
fn an_answer_the_store_refuses_leaves_the_screen_and_the_saved_stream() {
    use agents::ApiAttempt;
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    app.agents[0].works();
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Begin));
    app.agent_event(0, AgentEvent::Delta("Unkept answer".into()));
    app.agent_event(0, AgentEvent::Text("Unkept answer".into()));
    let text = |app: &App| {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
        term.draw(|f| app.draw(f)).unwrap();
        buffer_text(term.backend().buffer(), false)
    };
    assert!(text(&app).contains("Unkept answer"));
    app.agent_event(0, AgentEvent::ApiAttempt(ApiAttempt::Discard(None)));
    let error = "collab cannot keep the conversation: fixture write refused".to_owned();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry: Never });
    let s = text(&app);
    assert!(!s.contains("Unkept answer") && s.contains("collab cannot keep the conversation: fixture write refused"), "{s}");
    app.keep().unwrap();
    let saved = std::fs::read_to_string(dir.path().join(STREAM_FILE)).unwrap();
    assert!(!saved.contains("Unkept answer") && saved.contains("collab cannot keep the conversation"), "{saved}");
}

#[test]
fn a_kept_post_loses_the_old_line_of_whom_it_reached() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths.data = dir.path().to_path_buf();
    let ix = app.entry("robin", None, Kind::Mine, "look\n→ next: this\n→ after their turn: @alice".into(), String::new());
    app.entries[ix].post = 1;
    app.keep().unwrap();
    // the next start shows it as written: the post's own "→" line stays
    let mut next = App::offline(&["alice"]);
    next.paths.data = dir.path().to_path_buf();
    assert!(next.restore());
    assert_eq!(next.entries.last().unwrap().text, "look\n→ next: this");
}

#[test]
fn a_post_has_no_line_of_whom_it_reached_and_a_done_task_says_what_it_took() {
    let mut app = App::offline(&["alice", "bob"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    let post = |id, author: &str, kind: &str, body: &str, mentions: &[&str]| Posted {
        id,
        author: author.into(),
        kind: kind.into(),
        body: body.into(),
        mentions: mentions.iter().map(|m| m.to_string()).collect(),
        about: Default::default(),
    };
    // to a member at work it waits, as the dock's queue row says: no
    // line under it says so again
    app.posted(post(1, "robin", "say", "@alice look", &["alice"]));
    assert!(!app.entries.last().unwrap().text.contains('→') && !app.delivery.reached.contains(&1), "{}", app.entries.last().unwrap().text);
    // a member's post without a mention wakes no one, and says nothing
    app.posted(post(2, "bob", "finding", "noted", &[]));
    assert!(!app.entries.last().unwrap().text.contains('→'));
    app.posted(post(3, SYSTEM, "claim", "@alice claimed task 7: parser", &[]));
    app.agents[0].on_turn_end(Some(1.25), 0);
    app.posted(post(4, SYSTEM, "done", "@alice finished task 7 (x); @bob reviews it", &[]));
    assert!(app.entries.last().unwrap().text.ends_with("\n· 0s · $1.25"), "{}", app.entries.last().unwrap().text);
    // the size of a change, from git's shortstat
    assert_eq!(shortstat(" 3 files changed, 184 insertions(+), 41 deletions(-)").as_deref(), Some("+184 −41"));
    assert_eq!(shortstat(" 1 file changed, 1 insertion(+)").as_deref(), Some("+1 −0"));
    assert_eq!(shortstat(""), None);
    // and the task keeps it, as its cost metric
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    assert!(kept.iter().any(|m| m.task == 7 && m.name == "cost" && m.last == 1.25 && m.unit == "$"), "{}", kept.len());
    // claimed and done in one turn: its cost comes when the turn ends,
    // as Claude Code counts the turn's spend only then
    app.agents[0].status = Status::Working;
    app.posted(post(5, SYSTEM, "claim", "@alice claimed task 8: lexer", &[]));
    app.posted(post(6, SYSTEM, "done", "@alice finished task 8 (y); @bob reviews it", &[]));
    let ix = app.entries.len() - 1;
    assert!(app.entries[ix].text.ends_with("\n· 0s"), "{}", app.entries[ix].text);
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(2.0), window: 0, error: String::new(), retry: Never });
    assert!(app.entries[ix].text.ends_with("\n· 0s · $0.75"), "{}", app.entries[ix].text);
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    assert!(kept.iter().any(|m| m.task == 8 && m.name == "cost" && m.last == 0.75), "{}", kept.len());
    // the notice's member and task are its fields, where it has them
    let about = About::of("alice", Some(9), None);
    app.posted(Posted { about: about.clone(), ..post(7, SYSTEM, "claim", "a claim", &[]) });
    app.posted(Posted { about, ..post(8, SYSTEM, "done", "a done", &[]) });
    assert!(app.entries.last().unwrap().text.ends_with("\n· 0s · $0.00"), "{}", app.entries.last().unwrap().text);
}

#[test]
fn a_done_task_keeps_the_openai_requests_since_its_claim_as_tokens() {
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    let mut app = App::offline(&["alice"]);
    let about = About::of("alice", Some(7), None);
    let usage = Usage { input: 50, cached: 40, output: 7, reasoning: 3 };
    let usage = &usage;
    let row = |session: &'static str| {
        move |s: &crate::store::Session| {
            let r = Request { name: "alice", session, turn: 1, seq: 0, kind: "turn", model: "m", effort: None };
            s.request_add(&r, &Ended { usage, status: Some(200), error: None, tries: 1, ms: 9 }).unwrap();
        }
    };
    let pause = || std::thread::sleep(Duration::from_millis(5));
    for n in 1..=7 {
        app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    // one before the claim, not the task's; two after it
    app.hub.write(row("s"));
    pause();
    app.hub.write(|s| s.post(101, SYSTEM, "claim", "@alice claimed task 7: parser", &about)).unwrap();
    // collab restarted after the claim: this run saw no claim notice
    app.reclaim();
    app.hub.write(row("s"));
    app.hub.write(row("s2"));
    pause();
    let done = "@alice finished task 7 (x)";
    app.hub.write(|s| s.post(102, SYSTEM, "done", done, &about)).unwrap();
    app.posted(Posted { id: 102, author: SYSTEM.into(), kind: "done".into(), body: done.into(), mentions: Vec::new(), about: about.clone() });
    pause();
    // one after the done, not the task's
    app.hub.write(row("s2"));
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    let of = |name: &str| kept.iter().find(|m| m.task == 7 && m.name == name).map(|m| m.last);
    assert_eq!([of("requests"), of("tokens_input"), of("tokens_cached"), of("tokens_output")], [Some(2.0), Some(100.0), Some(80.0), Some(14.0)]);
    // a member's query gives the same per task, from the rows themselves
    let sql = "SELECT c.task, COUNT(*), SUM(r.input), SUM(r.cached), SUM(r.output) FROM openai_requests r \
               JOIN (SELECT task, actor, MIN(at) AS a FROM messages WHERE kind = 'claim' GROUP BY task, actor) c ON r.name = c.actor AND r.at >= c.a \
               JOIN (SELECT task, actor, MAX(at) AS b FROM messages WHERE kind = 'done' GROUP BY task, actor) d ON d.task = c.task AND d.actor = c.actor AND r.at <= d.b \
               GROUP BY c.task";
    let mut out = String::new();
    app.hub.write(|s| s.query(sql, 4096, &mut out)).unwrap();
    assert_eq!(out.lines().nth(1), Some("7 | 2 | 100 | 80 | 14"), "{out}");
    // its card counts its session's, from its start (a restart) and after
    // each turn; a new session (/clear) counts from nothing
    app.agents[0].harness = harness::Kind::OpenAi;
    app.agent_event(0, AgentEvent::Session("s".into()));
    assert_eq!(app.agents[0].tokens, [2, 100, 80, 14]);
    app.agent_event(0, AgentEvent::Session("s2".into()));
    assert_eq!(app.agents[0].tokens, [2, 100, 80, 14]);
    app.hub.write(row("s2"));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!(app.agents[0].tokens, [3, 150, 120, 21]);
    // each request's context brings its count, in the turn too
    app.hub.write(row("s2"));
    app.agent_event(0, AgentEvent::Context(57, None));
    assert_eq!(app.agents[0].tokens, [4, 200, 160, 28]);
    // /clear: none before the new session's first request
    assert!(app.agents[0].clear());
    assert_eq!(app.agents[0].tokens, [0; 4]);
    // a move to Claude leaves the OpenAI session's behind
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    app.agent_event(0, AgentEvent::Session("s2".into()));
    assert_eq!(app.agents[0].tokens, [4, 200, 160, 28]);
    app.set_model(0, "opus");
    assert_eq!((app.agents[0].harness, app.agents[0].tokens), (harness::Kind::Claude, [0; 4]));
    assert_eq!(requests(&app.agents[0]), None);
}

#[test]
fn a_done_task_keeps_a_claude_or_codex_member_s_turns_since_its_claim_as_tokens() {
    let mut app = App::offline(&["alice"]);
    let about = About::of("alice", Some(7), None);
    let pause = || std::thread::sleep(Duration::from_millis(5));
    let end = |app: &mut App| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    for n in 1..=7 {
        app.hub.add_task(&format!("t{n}"), "carol", None, &[], i64::MAX, &mut String::new()).unwrap();
    }
    // a turn before the claim is not the task's
    app.agent_event(0, AgentEvent::Used([1, 1000, 900, 10]));
    end(&mut app);
    pause();
    // collab restarted after the claim: this run saw no claim notice
    app.hub.write(|s| s.post(101, SYSTEM, "claim", "@alice claimed task 7: parser", &about)).unwrap();
    app.reclaim();
    app.agent_event(0, AgentEvent::Used([2, 300, 200, 30]));
    end(&mut app);
    // done in a turn: its last requests come with that turn's end
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::Used([1, 100, 80, 5]));
    let done = "@alice finished task 7 (x)";
    app.hub.write(|s| s.post(102, SYSTEM, "done", done, &about)).unwrap();
    app.posted(Posted { id: 102, author: SYSTEM.into(), kind: "done".into(), body: done.into(), mentions: Vec::new(), about });
    let kept = |app: &App| app.hub.measured(<[_]>::to_vec).unwrap();
    assert!(kept(&app).is_empty());
    app.agent_event(0, AgentEvent::Used([1, 50, 40, 2]));
    end(&mut app);
    let kept = kept(&app);
    let of = |name: &str| kept.iter().find(|m| m.task == 7 && m.name == name).map(|m| m.last);
    assert_eq!([of("requests"), of("tokens_input"), of("tokens_cached"), of("tokens_output")], [Some(4.0), Some(450.0), Some(320.0), Some(37.0)]);
    // its cost: the start read its claim back
    assert_eq!(of("cost"), Some(0.0));
}

#[test]
fn a_task_counts_each_harness_s_requests_once_and_an_ended_process_its_own() {
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    let mut app = App::offline(&["alice"]);
    let pause = || std::thread::sleep(Duration::from_millis(5));
    let end = |app: &mut App| app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    let notice = |app: &mut App, id: i64, kind: &str, task: i64| {
        let about = About::of("alice", Some(task), None);
        let body = format!("@alice {kind} task {task}");
        app.hub.write(|s| s.post(id, SYSTEM, kind, &body, &about)).unwrap();
        app.posted(Posted { id, author: SYSTEM.into(), kind: kind.into(), body, mentions: Vec::new(), about });
    };
    let of = |app: &App, task: i64| {
        let kept = app.hub.measured(<[_]>::to_vec).unwrap();
        ["requests", "tokens_input", "tokens_cached", "tokens_output"].map(|n| kept.iter().find(|m| m.task == task && m.name == n).map(|m| m.last))
    };
    notice(&mut app, 1, "claim", 7);
    pause();
    // OpenAI first: two requests
    let usage = Usage { input: 50, cached: 40, output: 7, reasoning: 0 };
    for _ in 0..2 {
        let r = Request { name: "alice", session: "s", turn: 1, seq: 0, kind: "turn", model: "m", effort: None };
        app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 })).unwrap();
    }
    // then Codex: three requests in one turn
    app.agent_event(0, AgentEvent::Used([3, 300, 200, 30]));
    end(&mut app);
    pause();
    notice(&mut app, 2, "done", 7);
    // one measurement of each: 5 requests, not a 2 and a 3
    assert_eq!(of(&app, 7), [Some(5.0), Some(400.0), Some(280.0), Some(44.0)]);
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    assert_eq!(kept.iter().filter(|m| m.task == 7 && m.name == "requests").count(), 1);
    // its process ends in a turn: what that turn used stays with it
    app.agent_event(0, AgentEvent::Used([1, 900, 800, 9]));
    app.agent_event(0, AgentEvent::Exited);
    assert_eq!(app.agents[0].used, [0; 4]);
    pause();
    // a done in a turn its process ends in, with no TurnEnd: measured at
    // the exit, an OpenAI member's requests with nothing used as well
    for (task, used) in [(5, [2, 20, 10, 2]), (6, [0; 4])] {
        notice(&mut app, 10 + task, "claim", task);
        pause();
        app.agents[0].status = Status::Working;
        if used == [0; 4] {
            let r = Request { name: "alice", session: "s", turn: 2, seq: 0, kind: "turn", model: "m", effort: None };
            app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 })).unwrap();
        } else {
            app.agent_event(0, AgentEvent::Used(used));
        }
        notice(&mut app, 20 + task, "done", task);
        assert_eq!(of(&app, task), [None; 4]);
        app.agent_event(0, AgentEvent::Exited);
        pause();
    }
    let ended = [(5, [Some(2.0), Some(20.0), Some(10.0), Some(2.0)]), (6, [Some(1.0), Some(50.0), Some(40.0), Some(7.0)])];
    assert_eq!(ended.map(|(t, _)| of(&app, t)), ended.map(|(_, m)| m));
    // the next turn changes neither
    app.agent_event(0, AgentEvent::Used([4, 4, 4, 4]));
    end(&mut app);
    assert_eq!(ended.map(|(t, _)| of(&app, t)), ended.map(|(_, m)| m));
    pause();
    notice(&mut app, 3, "claim", 8);
    pause();
    app.agent_event(0, AgentEvent::Used([1, 10, 5, 1]));
    end(&mut app);
    pause();
    notice(&mut app, 4, "done", 8);
    assert_eq!(of(&app, 8), [Some(1.0), Some(10.0), Some(5.0), Some(1.0)]);
}

#[test]
fn a_member_s_design_wakes_only_the_advisor() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    let design = |app: &mut App, author: &str, body: &str, mentions: &[&str]| {
        let id = app.hub.post(author, "design", body).unwrap();
        app.posted(Posted {
            id,
            author: author.into(),
            kind: "design".into(),
            body: body.into(),
            mentions: mentions.iter().map(|m| m.to_string()).collect(),
            about: Default::default(),
        });
        let mut out = Vec::new();
        for a in &mut app.agents {
            out.extend(a.queue.drain(..).map(|(_, t)| format!("{}: {t}", a.name)));
        }
        out
    };
    // no advisor: no one
    assert_eq!(design(&mut app, "alice", "the wire format", &[]), Vec::<String>::new());
    // an advisor: only it, with no plan to make
    app.hub.set_role("bob", Some(Role::Advisor));
    let w = design(&mut app, "alice", "the wire format", &[]);
    assert!(w.len() == 1 && w[0].starts_with("bob: ") && w[0].contains("wrote to you") && !w[0].contains("Plan it"), "{w:?}");
    // the advisor's own: no one
    assert_eq!(design(&mut app, "bob", "the store", &[]), Vec::<String>::new());
    // a mention: as any post
    let w = design(&mut app, "alice", "@carol the prompt", &["carol"]);
    assert!(w.len() == 1 && w[0].starts_with("carol: "), "{w:?}");
    // two advisors: one's own design wakes not the other,
    // and its @name still does
    app.hub.set_role("alice", Some(Role::Advisor));
    assert_eq!(design(&mut app, "alice", "the store", &[]), Vec::<String>::new());
    let w = design(&mut app, "alice", "@bob the store", &["bob"]);
    assert!(w.len() == 1 && w[0].starts_with("bob: "), "{w:?}");
    // no plan mode for its author
    assert!(!app.agents[0].planning && !app.hub.write(|s| s.planning("alice")).unwrap());
}

#[test]
fn a_design_the_advisor_leaves_unanswered_is_told_to_it_once() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    app.hub.set_role("bob", Some(Role::Advisor));
    let post = |app: &mut App, author: &str, kind: &str, body: &str, mentions: &[&str]| {
        let id = app.hub.post(author, kind, body).unwrap();
        let about = About { actor: (author == SYSTEM).then(|| "alice".into()), ..Default::default() };
        app.posted(Posted {
            id,
            author: author.into(),
            kind: kind.into(),
            body: body.into(),
            mentions: mentions.iter().map(|m| m.to_string()).collect(),
            about,
        });
        id
    };
    let designs = |app: &App, i: usize| app.agents[i].designs.iter().map(|(id, by)| (*id, by.clone())).collect::<Vec<_>>();
    // its turn ended: what collab tells it then
    let end = |app: &mut App, i: usize| {
        for a in &mut app.agents {
            a.queue.clear();
        }
        app.unanswered_designs(i);
        app.agents[i].queue.drain(..).map(|(_, t)| t).collect::<Vec<_>>()
    };
    let d1 = post(&mut app, "alice", "design", "the wire format", &[]);
    assert_eq!(designs(&app, 1), [(d1, "alice".to_owned())]);
    // still in its queue: not told
    app.unanswered_designs(1);
    assert_eq!(designs(&app, 1), [(d1, "alice".to_owned())]);
    let told = end(&mut app, 1);
    assert_eq!(
        told,
        [format!(
            "[collab]\n@alice's design #{d1} waits for your answer. Your turn ended with no post to it. Text at the end of a turn \
             wakes no one. Answer it with post and reply_to {d1}."
        )]
    );
    // once: the warning waits for nothing, and its next turn is silent
    assert!(designs(&app, 1).is_empty() && end(&mut app, 1).is_empty());
    // a stopped or failed turn keeps it for the next
    let d2 = post(&mut app, "alice", "design", "the store", &[]);
    app.agents[1].queue.clear();
    app.agent_event(1, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!(designs(&app, 1), [(d2, "alice".to_owned())]);
    // answered by reply: no warning
    let reply = crate::runtime::hub::reply("alice", d2, "the store", "bob", "fine");
    post(&mut app, "bob", "answer", &reply, &["alice"]);
    assert!(end(&mut app, 1).is_empty() && designs(&app, 1).is_empty());
    // the author's newer design takes the old one's place
    post(&mut app, "alice", "design", "one", &[]);
    let d4 = post(&mut app, "alice", "design", "one, again", &[]);
    assert_eq!(designs(&app, 1), [(d4, "alice".to_owned())]);
    // its task ended: no wait
    post(&mut app, SYSTEM, "drop", "@alice dropped task 3", &[]);
    assert!(designs(&app, 1).is_empty());
    // a design to another member, and the advisor's own: no wait
    post(&mut app, "alice", "design", "@carol the prompt", &["carol"]);
    post(&mut app, "bob", "design", "the store", &[]);
    assert!(designs(&app, 1).is_empty());
    // two advisors: one's answer is the other's too
    app.hub.set_role("carol", Some(Role::Advisor));
    let d5 = post(&mut app, "alice", "design", "the cache", &[]);
    assert_eq!((designs(&app, 1), designs(&app, 2)), (vec![(d5, "alice".to_owned())], vec![(d5, "alice".to_owned())]));
    post(&mut app, "carol", "answer", "@alice the cache is fine", &["alice"]);
    assert!(end(&mut app, 1).is_empty() && end(&mut app, 2).is_empty());
}

#[test]
fn a_design_the_advisor_read_in_its_turn_is_told_at_its_end_and_an_unread_one_waits() {
    let mut app = App::offline(&["alice", "bob"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    app.hub.set_role("bob", Some(Role::Advisor));
    let bob = app.hub.join("bob").unwrap();
    let post = |app: &mut App, body: &str| {
        let id = app.hub.post("alice", "design", body).unwrap();
        let p = Posted { id, author: "alice".into(), kind: "design".into(), body: body.into(), mentions: vec![], about: About::default() };
        app.posted(p);
        id
    };
    let d1 = post(&mut app, "the wire format");
    // it read the design with read in its turn: the queued wake goes unsent
    app.hub.set_seen(bob, d1);
    app.unanswered_designs(1);
    assert!(app.agents[1].designs.is_empty());
    assert!(app.agents[1].queue.iter().any(|(about, t)| *about == 0 && t.contains(&format!("design #{d1} waits for your answer"))));
    // one it did not read waits for the turn its wake starts
    let d2 = post(&mut app, "the store");
    app.unanswered_designs(1);
    assert_eq!(app.agents[1].designs, [(d2, "alice".to_owned())]);
    assert_eq!(app.agents[1].queue.iter().filter(|(_, t)| t.contains("waits for your answer")).count(), 1);
}

#[test]
fn the_user_s_message_to_no_one_wakes_the_advisors_first() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    // at work, so each wake waits in its queue
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    // the post as the hub hands it on, its mentions the hub's: it names a
    // message to no one "all"
    app.hub.set_roster(vec!["alice".into(), "bob".into(), "carol".into()]);
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    let say = |app: &mut App, body: &str| {
        let id = app.hub.post("robin", "say", body).unwrap();
        let p = rx.try_recv().unwrap();
        assert_eq!(p.id, id);
        app.posted(p);
        id
    };
    let woken = |app: &mut App| -> Vec<String> {
        let mut out = Vec::new();
        for a in &mut app.agents {
            out.extend(a.queue.drain(..).map(|(_, t)| format!("{}: {t}", a.name)));
        }
        out
    };
    // no advisor: everyone, as before
    say(&mut app, "add a lexer");
    let w = woken(&mut app);
    assert_eq!(w.len(), 3, "{w:?}");
    assert!(w.iter().all(|t| !t.contains("Plan it")), "{w:?}");
    // an advisor: only it, told to plan; the others read it in their next
    // read, as their read stays where it was
    app.hub.set_roles(vec![("bob".into(), Role::Advisor), ("alice".into(), Role::Writer)]);
    let seen = app.hub.seen("alice");
    let id = say(&mut app, "add a parser");
    let w = woken(&mut app);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        w[0].starts_with(&format!(
            "bob: [collab] #{id} @robin wrote to everyone, for you to plan:\nadd a parser\n\nPlan it and add its tasks; the writer claims them.\n\nCall `read`"
        )),
        "{w:?}"
    );
    assert!(app.hub.seen("alice") == seen && seen < id);
    // delivered with its read, the wake is cut to its first line; what it
    // tells the advisor to do stays, as the read does not have it
    let text = w[0].strip_prefix("bob: ").unwrap().to_owned();
    assert_eq!(
        agents::woken(&[(id, text)], "the read"),
        format!(
            "[collab] #{id} @robin wrote to everyone, for you to plan.\n\nPlan it and add its tasks; the writer claims them.\n\nYour read, done for you (no need to call read now):\nthe read"
        )
    );
    // a message that ends with the same words is not told to plan: only
    // collab's first line says so
    let quote = "@alice it said:\n\nPlan it and add its tasks; the writer claims them.";
    let id = say(&mut app, quote);
    let w = woken(&mut app);
    assert!(w.len() == 1 && w[0].starts_with("alice: "), "{w:?}");
    let text = w[0].strip_prefix("alice: ").unwrap().to_owned();
    assert_eq!(agents::woken(&[(id, text)], "r"), format!("[collab] #{id} @robin wrote to you.\n\nYour read, done for you (no need to call read now):\nr"));
    // two advisors: both
    app.hub.set_role("carol", Some(Role::Advisor));
    say(&mut app, "add a checker");
    assert_eq!(woken(&mut app).len(), 2);
    // a mention, or @all: as before, with no plan to make
    say(&mut app, "@alice fix it");
    let w = woken(&mut app);
    assert!(w.len() == 1 && w[0].starts_with("alice: ") && !w[0].contains("Plan it"), "{w:?}");
    say(&mut app, "@all look");
    assert_eq!(woken(&mut app).len(), 3);
    // an advisor not started yet (after a restart, one that holds nothing)
    // is started by it, as by any wake: only it (a waiting restart holds
    // the wake, which starts no process here)
    app.waiting = true;
    app.agents[1].status = Status::NotStarted;
    app.agents[2].status = Status::NotStarted;
    say(&mut app, "add tests");
    let w: Vec<String> = app.held.drain(..).map(|(n, _, t)| format!("{n}: {t}")).collect();
    assert!(w.len() == 2 && w.iter().all(|t| t.contains("Plan it") && !t.starts_with("alice")), "{w:?}");
    // the advisors exited or removed: everyone, as before
    app.agents[1].status = Status::Exited;
    app.agents[2].removed = true;
    say(&mut app, "add docs");
    let mut w = woken(&mut app);
    w.extend(app.held.drain(..).map(|(n, _, t)| format!("{n}: {t}")));
    assert!(w.len() == 2 && w.iter().all(|t| !t.contains("Plan it")), "{w:?}");
    // and the tips say so: the advisor that runs is the one they name
    assert_eq!(app.wakes(), "a message wakes everyone, @name only that member");
    app.agents[1].status = Status::Idle;
    assert_eq!(app.wakes(), "a message wakes the advisor, who plans it; @name only that member");
}

/// A start as it came: the roles from the data's file, as a start loads
/// them, the members not started (a restart) or idle, the post the hub's
/// own. A message to no one wakes the advisor alone, and the tips say so.
#[test]
fn after_a_restart_the_user_s_message_to_no_one_wakes_the_advisor_alone() {
    let mut app = App::offline(&["claude", "astra", "fable", "opus"]);
    app.hub.set_roster(app.agents.iter().map(|a| a.name.clone()).collect());
    app.paths.keep_roles([("claude", "writer"), ("astra", "reviewer"), ("fable", "advisor"), ("opus", "writer")].into_iter()).unwrap();
    assert_eq!(app.wakes(), "a message wakes everyone, @name only that member");
    load_roles(&app.paths, &app.hub);
    assert_eq!(app.wakes(), "a message wakes the advisor, who plans it; @name only that member");
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    // a restart holds the wakes; then the advisor idle, the others not started
    app.waiting = true;
    app.agents[2].status = Status::Idle;
    let id = app.hub.post("robin", "say", "Bu test mesajıdır herkese gitti mi?").unwrap();
    let p = rx.try_recv().unwrap();
    assert_eq!(p.mentions, ["all"], "the hub names it all");
    app.posted(p);
    let w: Vec<String> = app.held.drain(..).map(|(n, _, t)| format!("{n}: {t}")).collect();
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].starts_with(&format!("fable: [collab] #{id} @robin wrote to everyone, for you to plan:")) && w[0].contains("Plan it"), "{w:?}");
    // an @all in a quote, or an @word that is no one, addresses no one too
    for body in ["what does `@all` do?", "ask @allison"] {
        app.hub.post("robin", "say", body).unwrap();
        app.posted(rx.try_recv().unwrap());
        let w: Vec<String> = app.held.drain(..).map(|(n, _, _)| n).collect();
        assert_eq!(w, ["fable"], "{body}");
    }
}

/// What the user's post to no one costs to hand out, with no advisor:
/// `cargo test -q --lib user_post_cost -- --ignored --nocapture`, run
/// alone for the allocations.
#[test]
#[ignore]
fn user_post_cost() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    for a in &mut app.agents {
        a.status = Status::Working;
    }
    // POSTS sets the count: perf stat's instructions at two counts, less
    // one another, are the posts' own
    let n: u32 = std::env::var("POSTS").ok().and_then(|n| n.parse().ok()).unwrap_or(2000);
    let mut took = Duration::ZERO;
    let (mut allocs, mut bytes) = (0, 0);
    for i in 0..n {
        let p = Posted {
            id: i64::from(i) + 1,
            author: "robin".into(),
            kind: "say".into(),
            body: "add a parser".into(),
            // as the hub names a message to no one
            mentions: vec!["all".into()],
            about: Default::default(),
        };
        let start = Instant::now();
        let before = (crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed), crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed));
        app.posted(p);
        allocs += crate::ALLOCS.load(std::sync::atomic::Ordering::Relaxed) - before.0;
        bytes += crate::ALLOC_BYTES.load(std::sync::atomic::Ordering::Relaxed) - before.1;
        took += start.elapsed();
        for a in &mut app.agents {
            a.queue.clear();
        }
        app.entries.clear();
    }
    println!("{:?}, {} allocations, {} bytes per post", took / n, allocs as f64 / f64::from(n), bytes as f64 / f64::from(n));
}

#[test]
fn a_branch_is_counted_ahead_and_behind() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap().status.success(), "{args:?}");
    let commit = |m: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["branch", "collab/alice"]);
    commit("main moves on");
    git(&["checkout", "-q", "collab/alice"]);
    commit("one");
    commit("two");
    git(&["checkout", "-q", "main"]);
    let b = branches(dir.path(), &["alice".into(), "bob".into()]);
    assert_eq!(b.get("alice"), Some(&(2, 1)));
    assert!(!b.contains_key("bob"));
    assert_eq!(ahead_behind(2, 1), "2 ahead, 1 behind");
    assert_eq!(ahead_behind(0, 0), "even with the main checkout");
}

/// The 15 s git read runs on a thread, one at a time; its result comes
/// back as an event.
#[test]
fn the_git_read_runs_off_the_screen_one_at_a_time() {
    let mut app = app();
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.refresh_git();
    assert!(app.review.reading_git);
    // the first still reads: no second
    app.refresh_git();
    let ev = rx.recv_timeout(Duration::from_secs(30)).expect("the git read");
    assert!(matches!(ev, Ev::Git(..)));
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    app.handle(ev);
    assert!(!app.review.reading_git);
}

#[test]
fn a_pasted_image_path_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let shot = dir.path().join("Screenshot at 20.35.png");
    std::fs::write(&shot, b"png").unwrap();
    let p = shot.display().to_string();
    assert_eq!(image_path(&format!("'{p}'")), Some(p.clone()));
    assert_eq!(image_path(&format!("{p}\n")), Some(p.clone()));
    assert_eq!(image_path(&p.replace(".png", ".txt")), None);
    assert_eq!(image_path("/no/such.png"), None);
    assert_eq!(image_path("look at this"), None);
    assert_eq!(attachments("a/b and /no/such.png"), "a/b and /no/such.png");
    let mut app = app();
    let (tx, rx) = std::sync::mpsc::channel();
    app.hub.set_listener(tx);
    // tern's attachment (a Mac terminal, a Unix path): the path in the
    // text, its spaces escaped; as tern sends it: the composer's whole
    // text, then Enter
    #[cfg(unix)]
    {
        let escaped = p.replace(' ', "\\ ");
        assert_eq!(attachments(&format!("{escaped} bu ne?")), format!("[image: {p} (open it with Read)] bu ne?"));
        app.input.set(format!("{escaped} bu ne?"));
        app.key(KeyEvent::from(KeyCode::Enter));
        assert!(rx.try_recv().is_ok_and(|m| m.body.starts_with(&format!("[image: {p} (open it with Read)]"))));
    }
    // pasted on the ratatui screen: wrapped once
    let plain = dir.path().join("a.png");
    std::fs::write(&plain, b"png").unwrap();
    app.handle(Ev::Paste(plain.display().to_string()));
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(rx.try_recv().map(|m| m.body).ok(), Some(format!("[image: {} (open it with Read)]", plain.display())));
    // a long text shows as a mark, the message has it whole
    let long = (1..=17).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
    app.input.insert_str("see ");
    app.handle(Ev::Paste(long.replace('\n', "\r\n")));
    app.handle(Ev::Paste("short".into()));
    assert_eq!(app.input.text(), "see [Pasted text #1 +17 lines]short");
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(rx.try_recv().map(|m| m.body).ok(), Some(format!("see {long}short")));
}

#[test]
fn pasted_images_with_the_same_name_keep_their_own_paths() {
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let paths = dirs.each_ref().map(|dir| dir.path().join("screen.png"));
    let mut app = app();
    for path in [&paths[0], &paths[1], &paths[1]] {
        std::fs::write(path, b"png").unwrap();
        app.handle(Ev::Paste(path.display().to_string()));
        app.handle(Ev::Paste(" ".into()));
    }
    let first = format!("[image: {} (open it with Read)]", paths[0].display());
    let second = format!("[image: {} (open it with Read)]", paths[1].display());
    assert_eq!(app.input.text(), "[image screen.png] [image screen.png #2] [image screen.png #3] ");
    assert_eq!(app.prepare_input(app.input.text()), format!("{first} {second} {second} "));
    assert_eq!(app.prepare_input("[image screen.png #2]"), second);
    assert_eq!(app.prepare_input("[image screen.png] [image screen.png]"), format!("{first} [image screen.png]"));
    assert_eq!(app.prepare_input("[image screen.png #z]"), "[image screen.png #z]");
    app.submit_input(true);
    assert_eq!(app.sent.last().map(String::as_str), Some(format!("{first} {second} {second}").as_str()));
}

#[test]
fn a_pasted_image_does_not_take_an_existing_full_mark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("screen.png");
    std::fs::write(&path, b"png").unwrap();
    let mut app = app();
    app.handle(Ev::Paste(path.display().to_string()));
    app.input.insert_str(" [image screen.png #2] ");
    app.handle(Ev::Paste(path.display().to_string()));
    assert_eq!(app.input.text(), "[image screen.png] [image screen.png #2] [image screen.png #3]");
    let full = format!("[image: {} (open it with Read)]", path.display());
    assert_eq!(app.prepare_input(app.input.text()), format!("{full} [image screen.png #2] {full}"));
}

#[test]
fn wraps_at_spaces_and_splits_long_words() {
    assert_eq!(wrap("one two three", 7), ["one two", "three"]);
    assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
    assert_eq!(wrap("a\n\nb", 10), ["a", "", "b"]);
    assert_eq!(wrap("çok güzel", 4), ["çok", "güze", "l"]);
}

#[test]
fn context_share() {
    assert!(context_span(0, 200_000).is_none());
    assert_eq!(context_span(141_000, 0).unwrap().0, "141K");
    let (t, st) = context_span(82_000, 200_000).unwrap();
    assert_eq!((t.as_str(), st.fg), ("41%", Some(Color::DarkGray)));
    assert_eq!(context_span(150_000, 200_000).unwrap().1.fg, Some(Color::Yellow));
    assert_eq!(context_span(190_000, 200_000).unwrap().1.fg, Some(Color::Red));
}

#[test]
fn the_status_line_has_each_member_short_and_the_panel_the_rest() {
    let mut app = app();
    for name in ["bob", "carol"] {
        app.agents.push(Agent::new(name, std::env::temp_dir(), None, None));
    }
    for (a, ctx) in app.agents.iter_mut().zip([82_000, 150_000, 0]) {
        a.status = Status::Working;
        a.since = Some(std::time::Instant::now() - Duration::from_secs(130));
        a.doing = Some("Bash cargo test --release --all-targets 2>&1 | tail".into());
        (a.context, a.window) = (ctx, 200_000);
    }
    let text: String = app.status_line(Rect::default()).spans.iter().map(|s| s.content.as_ref()).collect();
    // the dot and the name, the context only once it fills up: what
    // each does and for how long is the dock's spinner row (poll 21)
    assert_eq!(text, "⠋ alice   ⠋ bob context 75%   ⠋ carol   spend · Ctrl+O members".replace('⠋', &text[..3]), "{text}");
    // too narrow: the context goes first, then the members are cut; the
    // spend and the key stay whole at the right
    let narrow = |w| -> String { app.status_line(Rect::new(0, 0, w, 1)).spans.iter().map(|s| s.content.as_ref()).collect() };
    assert_eq!(narrow(55), "⠋ alice   ⠋ bob   ⠋ carol   spend · Ctrl+O members".replace('⠋', &text[..3]));
    app.layout.hits.borrow_mut().clear();
    assert_eq!(narrow(39), "⠋ alice   ⠋ b…   spend · Ctrl+O members".replace('⠋', &text[..3]));
    // a click on bob's "b…" peeks at him; carol, cut away, has none
    let peeks: Vec<String> =
        app.layout.hits.borrow().iter().filter(|(_, m)| matches!(m, tsp::Msg::Peek(_))).map(|(r, m)| format!("{}+{} {m:?}", r.x, r.width)).collect();
    assert!(peeks.len() == 2 && peeks[1].starts_with("10+4 ") && peeks[1].contains("bob"), "{peeks:?}");
    // a member's role, dim after its name; too narrow: the
    // role goes first, then the context
    app.hub.set_roles(vec![("bob".into(), Role::Reviewer)]);
    assert_eq!(narrow(0), "⠋ alice   ⠋ bob reviewer context 75%   ⠋ carol   spend · Ctrl+O members".replace('⠋', &text[..3]));
    let role = app.status_line(Rect::default()).spans.into_iter().find(|s| s.content == "reviewer").map(|s| s.style.fg);
    assert_eq!(role, Some(Some(Color::DarkGray)));
    assert_eq!(narrow(68), "⠋ alice   ⠋ bob context 75%   ⠋ carol   spend · Ctrl+O members".replace('⠋', &text[..3]));
    assert_eq!(narrow(55), "⠋ alice   ⠋ bob   ⠋ carol   spend · Ctrl+O members".replace('⠋', &text[..3]));
    app.hub.set_roles(Vec::new());
    // one stopped says so: no other row does
    app.agents[2].status = Status::Exited;
    let text: String = app.status_line(Rect::default()).spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(text.contains("○ carol stopped   spend"), "{text}");
    // Ctrl+O shows the one picked in full, beside its models and
    // efforts; Ctrl+T switches to the tasks, Esc closes
    app.key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
    let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30));
    let Ok(_) = term.draw(|f| app.draw(f));
    let shown = buffer_text(term.backend().buffer(), false);
    for want in [
        "Members · @alice runs on Claude Code's default at default effort",
        "alice  Bash cargo test --release --all-targets 2>&1 | tail  for 2m",
        "context 41% (82k of 200k tokens) · Usage not recorded",
        &format!("✓ {:<21}Claude Code's own", "default"),
        "   anthropic/opus",
        "Effort  default · Claude Code's own",
        "│ ──────────────────────────────────────── ",
        "│ low     medium  high    xhigh   max     default │",
    ] {
        assert!(shown.contains(want), "{want:?} missing:\n{shown}");
    }
    // narrower, a fact a line, each under the name, not wrapped to the edge
    let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30));
    let Ok(_) = term.draw(|f| app.draw(f));
    let shown = buffer_text(term.backend().buffer(), false);
    for want in ["│   context 41% ", "│     (82k of 200k tokens) ", "│   Usage not recorded "] {
        assert!(shown.contains(want), "{want:?} missing:\n{shown}");
    }
    app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    assert!(app.panel == Some((Panel::Tasks, 0)));
    app.key(KeyEvent::from(KeyCode::Esc));
    assert!(app.panel.is_none());
}

#[test]
fn the_rule_above_the_message_says_who_it_goes_to() {
    let mut app = app();
    app.agents.push(Agent::new("bob", std::env::temp_dir(), None, None));
    let to = |app: &mut App, t: &str| {
        app.input = Prompt::default();
        app.input.insert_str(t);
        app.recipients()
    };
    assert_eq!(to(&mut app, "hello").as_deref(), Some("→ everyone"));
    assert_eq!(to(&mut app, "@bob look, cc @alice").as_deref(), Some("→ @bob @alice"));
    assert_eq!(to(&mut app, "@all hi").as_deref(), Some("→ everyone"));
    assert_eq!(to(&mut app, "!@bob stop").as_deref(), Some("interrupts @bob"));
    assert_eq!(to(&mut app, "!no names").as_deref(), Some("→ everyone"));
    assert_eq!(to(&mut app, "@zed hi").as_deref(), Some("→ no one: no member is named @zed"));
    assert_eq!(to(&mut app, "/merge @bob"), None);
}

#[test]
fn tern_hears_what_collab_waits_on() {
    let mut b = String::new();
    for (s, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("@robin ü", "QHJvYmluIMO8")] {
        b.clear();
        base64(s, &mut b);
        assert_eq!(b, want);
    }
    let mut app = app();
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert_eq!(out, "\x1b]7501;state=idle:app=collab\x1b\\");
    app.agents[0].since = Some(std::time::Instant::now());
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice working");
    assert!(out.starts_with("\x1b]7501;state=working:app=collab:msg="), "{out:?}");
    let i = app.entry("luna", None, Kind::Post { to_me: true }, "[answer] @robin done".into(), "@robin done".into());
    app.unread.push(i);
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@luna: done");
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=question:"), "{out:?}");
}

#[test]
fn tern_reports_a_failed_turn_even_while_another_member_works() {
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.paused = true;
    for a in &mut app.agents {
        a.works();
        a.begin_turn();
    }
    app.agent_event(
        0,
        AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: "Raw provider account: fixture-123".into(), retry: agents::TurnRetry::Never },
    );
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=error:app=collab:msg="), "{out:?}");
    assert_eq!(msg.text, "@alice's turn failed: See the error in the transcript.");
    let first = out.clone();
    app.program_status(&mut out, &mut msg);
    assert_eq!(out, first);
    let ask = app.entry("bob", Some(1), Kind::Info, "May I run the tests?".into(), String::new());
    app.asks.push_back(ask);
    app.program_status(&mut out, &mut msg);
    assert!(out.starts_with("\x1b]7501;state=blocked:kind=permission:"));
    app.asks.clear();
    app.program_status(&mut out, &mut msg);
    assert_eq!(out, first);
    let i = app.entries.iter().rposition(|e| e.topic == "failed").unwrap();
    app.retry(i);
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@bob working");
}

#[test]
fn tern_reports_launch_and_active_exit_but_not_stop_or_idle_exit() {
    let mut app = App::offline(&["alice"]);
    app.tern = true;
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.agent_event(0, AgentEvent::Exited);
    app.program_status(&mut out, &mut msg);
    assert!(out.contains("state=idle:"));
    app.agent_event(0, AgentEvent::LaunchFailed("Private path fixture".into()));
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice's turn failed: The member did not start.");
    app.agents[0].works();
    app.agents[0].begin_turn();
    app.program_status(&mut out, &mut msg);
    assert!(out.contains("state=working:"));
    app.agent_event(0, AgentEvent::Exited);
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice's turn failed: The member process exited.");
    app.agents[0].works();
    app.agents[0].begin_turn();
    app.agents[0].stopped = true;
    app.agent_event(0, AgentEvent::Exited);
    app.program_status(&mut out, &mut msg);
    assert!(out.contains("state=idle:"));
}

#[test]
fn tern_only_uses_local_reasons_for_openai_turn_errors() {
    let refusal = "OpenAI blocked this request under its cybersecurity policy.";
    let mut app = App::offline(&["alice", "bob"]);
    app.tern = true;
    app.paused = true;
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    for (member, retry, why, expected) in [
        (0, agents::TurnRetry::Refused(refusal), refusal, "@alice's turn failed: OpenAI blocked this request under its cybersecurity policy."),
        (1, agents::TurnRetry::PlanLimit, "usage limit", "@bob's turn failed: the ChatGPT plan's usage is used up. Choose Retry when it resets."),
    ] {
        app.agents[member].works();
        app.agents[member].begin_turn();
        let error = format!("{why} raw-account-id=test-123 sk-proj-{}", "a".repeat(64));
        app.agent_event(member, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error, retry });
        app.program_status(&mut out, &mut msg);
        assert_eq!(msg.text, expected);
    }
    let &(i, ..) = app.inbox().first().unwrap();
    app.read(Some(i));
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice's turn failed: OpenAI blocked this request under its cybersecurity policy.");
    let previous = app.inbox()[0].0;
    app.agents[0].works();
    app.agents[0].begin_turn();
    assert!(app.inbox().is_empty());
    // Prose from a provider cannot select a reason, even when it quotes the
    // adapter's exact words.
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: refusal.into(), retry: agents::TurnRetry::Never });
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@alice's turn failed: See the error in the transcript.");
    let rows = app.inbox();
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0].0, previous);
}

#[test]
fn program_status_tells_the_newest_unread_message_plain() {
    let mut app = app();
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    let mut post = |app: &mut App, who: &str, id: i64, body: &str| {
        let i = app.entry(who, None, Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
        app.entries[i].post = id;
        app.unread.push(i);
        app.program_status(&mut out, &mut msg);
        msg.text.clone()
    };
    // the names, the answer's head and the marks go; the first line stays
    assert_eq!(post(&mut app, "luna", 7, "@robin re #5 (\"the lexer\"): the **lexer** and `parse` pass\nmore"), "@luna: the lexer and parse pass");
    // the newest, and how many more
    assert_eq!(post(&mut app, "sol", 8, "\n@robin @luna re://7 ## Done"), "@sol: Done (+1 more)");
    // a long line is cut on a character, not a byte
    let long = "ğ".repeat(130);
    assert_eq!(post(&mut app, "alex", 9, &long), format!("@alex: {}… (+2 more)", "ğ".repeat(120)));
    // read, the next newest is told again
    let newest = app.unread.pop().unwrap();
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@sol: Done (+1 more)");
    // another state writes its own message, and the unread one comes back
    app.asks.push_back(newest);
    app.program_status(&mut out, &mut msg);
    assert!(msg.text.starts_with("@alex asks: "), "{}", msg.text);
    app.asks.clear();
    app.program_status(&mut out, &mut msg);
    assert_eq!(msg.text, "@sol: Done (+1 more)");
}

#[test]
fn program_status_tells_the_first_line_that_says_something() {
    let told = |body: &str| {
        let mut app = app();
        let i = app.entry("sol", None, Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
        app.unread.push(i);
        let (mut out, mut msg) = (String::new(), StatusMsg::default());
        app.program_status(&mut out, &mut msg);
        msg.text
    };
    // a line of names or of a reply's head alone: the answer is the next
    assert_eq!(told("@robin\n\nLexer'ı bitirdim."), "@sol: Lexer'ı bitirdim.");
    assert_eq!(told("@robin re #5 (\"testler geçiyor mu\"):\nEvet, hepsi geçiyor."), "@sol: Evet, hepsi geçiyor.");
    // a heading's marks go, a task's number stays
    assert_eq!(told("## Sonuç\nmore"), "@sol: Sonuç");
    assert_eq!(told("#1216 tamamlandı"), "@sol: #1216 tamamlandı");
}

/// What tern's status costs a loop with three messages unread:
/// `program_status` N times. N=0 gives the setup alone, for `perf stat`.
/// `cargo test --release --lib program_status_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn program_status_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(100_000u64);
    let mut app = app();
    for (id, body) in
        [(7, "@robin the **lexer** is done"), (8, "@robin re #7 (\"the lexer\"): and `parse` too"), (9, "@robin **Done**: all 898 tests pass.\nMore.")]
    {
        let i = app.entry("luna", None, Kind::Post { to_me: true }, format!("[answer] {body}"), body.into());
        app.entries[i].post = id;
        app.unread.push(i);
    }
    let (mut out, mut msg) = (String::new(), StatusMsg::default());
    app.program_status(&mut out, &mut msg);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        app.program_status(&mut out, &mut msg);
        std::hint::black_box(&out);
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("program_status: {allocs} allocations, {bytes} bytes, {took:?} per call; {}", msg.text);
}

#[test]
fn a_branch_marked_ready_is_merged_at_once() {
    let dir = std::env::temp_dir().join(format!("collab-automerge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).unwrap();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    let commit = |msg: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", msg]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["checkout", "-q", "-b", "collab/alice"]);
    commit("alice's work");
    let marked = git(&["rev-parse", "HEAD"]);
    commit("after the mark");
    git(&["checkout", "-q", "main"]);
    // main as pushed: its origin is at base
    git(&["remote", "add", "origin", "."]);
    git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&["branch", "-q", "--set-upstream-to=origin/main"]);
    let mut app = app();
    app.paths = Paths::new(dir.clone(), dir.join("unused.sock"));
    // alice's finished task, and what the group spent on the way
    // two: the later one is the last done, though its commit sorts first
    app.hub.add_task("parser", "alice", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub.add_task("lexer", "alice", None, &[], i64::MAX, &mut String::new()).unwrap();
    app.hub
        .write(|s| {
            for (id, commit) in [(1, "fffffff"), (2, "aaaaaaa")] {
                s.claim(id, "alice", &mut String::new())?;
                s.done(id, "alice", None, None, &mut String::new())?;
                s.set_done_at(id, commit)?;
            }
            stoolap::Result::Ok(())
        })
        .unwrap();
    // 9000 spent before a restart, which collab starts from, as run() does
    app.agents[0].carry(&[(9000.0, 0)], Some(9000.0));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: Some(0.75), window: 0, error: String::new(), retry: Never });
    app.hub.set_ready("alice", &marked);
    let body = "@alice marked collab/alice ready to merge into main: 1 commit(s), at x".to_owned();
    let notice = |id| Posted {
        id,
        author: SYSTEM.into(),
        kind: "ready".into(),
        body: body.clone(),
        mentions: Vec::new(),
        about: About { sha: Some(marked.clone()), ..About::default() },
    };
    app.posted(notice(1));
    // the commit marked, not the one after it
    assert_eq!(git(&["rev-parse", "HEAD"]), marked);
    assert!(app.hub.ready().is_empty());
    // the same notice again, its mark gone with the merge: the commit
    // after it is not approved and stays on the branch
    app.posted(notice(2));
    assert_eq!(git(&["rev-parse", "HEAD"]), marked);
    // the merged task keeps the group's spend since the last merge
    let kept = app.hub.measured(<[_]>::to_vec).unwrap();
    assert!(kept.iter().any(|m| m.task == 2 && m.name == "group cost" && m.last == 0.75), "{}", kept.len());
    // the merge notice says whose branch, which task and at what commit
    let mut rows = Vec::new();
    app.hub.read(|s| s.recent(1, &mut rows)).unwrap();
    assert_eq!(rows[0].about, About { sha: Some(marked.clone()), ..About::of("alice", Some(2), Some("merge.ok")) });
    // and how far main is ahead of its origin, for the push
    assert!(rows[0].body.ends_with("; main is 1 commit ahead of origin/main"), "{}", rows[0].body);
    // a merge git refuses (a file of the main checkout's in the way):
    // the mark is cleared and alice hears why
    git(&["checkout", "-q", "collab/alice"]);
    std::fs::write(dir.join("f"), "alice's").unwrap();
    git(&["add", "f"]);
    commit("alice's file");
    let marked = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "main"]);
    std::fs::write(dir.join("f"), "the person's").unwrap();
    app.hub.set_ready("alice", &marked);
    // its member from the notice's actor, not its text
    let (body, about) = ("a branch marked ready".to_owned(), About { sha: Some(marked.clone()), ..About::of("alice", None, None) });
    app.posted(Posted { id: 3, author: SYSTEM.into(), kind: "ready".into(), body, mentions: Vec::new(), about });
    assert_ne!(git(&["rev-parse", "HEAD"]), marked);
    assert!(app.hub.ready().is_empty());
    let mut last = Vec::new();
    app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
    let m = last.pop().unwrap();
    assert!(m.kind == "merge" && m.body.starts_with("@alice collab/alice was not merged") && m.body.contains("git merge"), "{}", m.body);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A merge whose post-merge hook hangs runs off the screen's thread: /merge
/// returns at once, the screen says the merge runs long, and /stop @all
/// ends it, merged, as HEAD had moved.
#[cfg(unix)]
#[test]
fn a_merge_whose_hook_hangs_leaves_the_screen_free_and_a_stop_ends_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(&dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    git(&["checkout", "-q", "-b", "collab/alice"]);
    git(&["commit", "-q", "--allow-empty", "-m", "alice's work"]);
    let alice = git(&["rev-parse", "HEAD"]);
    git(&["checkout", "-q", "main"]);
    let hook = dir.join(".git/hooks/post-merge");
    std::fs::write(&hook, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut app = app();
    app.paths = Paths::new(dir.clone(), dir.join("unused.sock"));
    let (tx, rx) = mpsc::channel();
    app.merges = Some(server::Merges::start(app.hub.clone(), app.paths.clone(), server::MERGE_TIME, move |n| tx.send(n).unwrap()).unwrap());
    let start = Instant::now();
    app.submit("/merge @alice");
    assert!(start.elapsed() < Duration::from_millis(500), "the screen waited on git: {:?}", start.elapsed());
    let news = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(&news, server::MergeNews::Slow(who) if who == "alice"));
    app.handle(Ev::Merge(news));
    assert_eq!(app.entries.last().unwrap().text, "merging collab/alice: git has run 2 s; /stop @all stops it and every member's turn");
    app.submit("/stop @all");
    let news = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(&news, server::MergeNews::Ended { merged: server::Merged::Done { .. }, .. }));
    assert_eq!(git(&["rev-parse", "HEAD"]), alice);
}

#[test]
fn restart_waits_for_a_good_build() {
    // no build to make (tests have no sender): restarts at once
    let mut first = app();
    first.submit("/restart");
    assert!(first.restart && first.quit);
    // a failed build leaves collab running and shows why
    let mut app = app();
    app.building = true;
    app.handle(Ev::Built(Err("error[E0425]: cannot find value `x`".into())));
    assert!(!app.building && !app.quit && !app.restart);
    let e = app.entries.last().unwrap();
    assert!(e.kind == Kind::Error && e.detail.contains("E0425"), "{}", e.text);
    // a good one restarts
    app.building = true;
    app.handle(Ev::Built(Ok(())));
    assert!(app.restart && app.quit);
}

#[test]
fn a_hint_drops_its_last_parts_whole_on_a_narrow_window() {
    // Not cut mid-word, nor run into its border's corner
    assert_eq!(hint(" a · bb · cc ", 20), " a · bb · cc ");
    assert_eq!(hint(" a · bb · cc ", 12), " a · bb ");
    assert_eq!(hint(" one ", 3), " one ");
    let text = screen("members", 60, 24, false).unwrap();
    let rows: Vec<&str> = text.lines().filter(|l| l.contains('┐') || l.contains('┘')).collect();
    assert!(rows.len() == 2 && rows.iter().all(|l| l.trim_end().ends_with("─┐") || l.trim_end().ends_with("─┘")), "{text}");
    assert!(text.contains("└ Tab member · ↑↓ model · Enter switches it ─"), "{text}");
    let text = screen("tape", 60, 24, false).unwrap();
    assert!(text.contains("┌ Work Tape · a member's name opens its stream ─"), "{text}");
}

#[test]
fn a_scene_draws_the_screen_without_running_anyone() {
    // tall enough for the stream's cards over the ask's
    let text = screen("group", 110, 36, false).unwrap();
    for want in [
        "@claude asks you · @alice Bash cargo test --release",
        "Ctrl+O members",
        // tern's tool cards: the edit's line in its head, its lines
        // numbered; the failure's exit a chip, its last lines under it
        "Edit src/tui.rs:3  +1 −1",
        "    3 -     let h = rows.len().clamp(3, 10);",
        " exit 101 ",
        "error[E0425]: cannot find value `rows` in this scope",
        "@claude asks",
        "messages · 1 new",
        "─ ✉ messages · 1 new ─ → @bob ─",
        "■ Stop all",
    ] {
        assert!(text.contains(want), "{want:?} missing:\n{text}");
    }
    assert!(!text.contains("could not reach"), "a member was started:\n{text}");
    assert_eq!(text.lines().count(), 36);
    assert!(text.lines().all(|l| !l.ends_with(' ')));
    // the queue's row over the list: the person's post waits for the busy members
    // the / list: LIST_ROWS of it and how many more, the stream keeping its room
    let text = screen("commands", 110, 34, false).unwrap();
    assert!(text.contains("› /task title") && !text.contains("/restart") && text.contains("of 33") && text.contains("↑↓ for the rest"), "{text}");
    // 10 rows leave the composer none under its rule: no panic
    for w in [40, 80, 120] {
        screen("commands", w, 10, false).unwrap();
    }
    // on a short terminal the ask keeps its keys and the list its
    // "N of M"
    let text = screen("commands", 60, 16, false).unwrap();
    assert!(text.contains("3. Deny") && text.contains("Ctrl+N denies") && text.contains("› /task title") && text.contains("1 of "), "{text}");
    let text = screen("group", 80, 11, false).unwrap();
    assert!(text.contains("@claude asks") && text.contains("❯ 1. Allow") && text.contains("Ctrl+N denies"), "{text}");
    // scrolled with the pick; a click takes the row it is on
    let mut app = App::offline(&["alice"]);
    app.input.insert_str("/");
    app.pick = 10;
    let fourth = app.list()[3].0.split(' ').next().unwrap().to_owned();
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 34)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    let (top, _) = text.lines().enumerate().find(|(_, l)| l.starts_with("  /") || l.starts_with("› /")).unwrap_or_else(|| panic!("{text}"));
    assert!(text.lines().nth(top + LIST_ROWS - 1).is_some_and(|l| l.starts_with("› /")), "{text}");
    // ↑ moves the pick up in the window, which stays
    app.pick = 9;
    term.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(term.backend().buffer(), false);
    assert!(text.lines().nth(top).is_some_and(|l| l.starts_with(&format!("  {fourth}"))), "{text}");
    assert!(text.lines().nth(top + LIST_ROWS - 2).is_some_and(|l| l.starts_with("› /")), "{text}");
    // the longest name keeps two spaces before its description; a long one ends in … on its row
    let mut narrow = ratatui::Terminal::new(ratatui::backend::TestBackend::new(70, 34)).unwrap();
    app.pick = 5;
    narrow.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(narrow.backend().buffer(), false);
    let row = text.lines().find(|l| l.contains("/review 3 ok note")).unwrap_or_else(|| panic!("{text}"));
    let description = row.split_once("/review 3 ok note  ").map(|(_, s)| s.trim_start());
    assert!(description.is_some_and(|s| s.starts_with("approve")) && row.ends_with('…') && row.chars().count() <= 70, "{text}");
    app.pick = 9;
    app.handle(Ev::Click(4, top as u16));
    assert!(app.input.text().starts_with(&fourth), "{} {fourth}", app.input.text());
    // on a short terminal no row's Pick hit is over the message line
    app.input.set("/".into());
    let mut short = ratatui::Terminal::new(ratatui::backend::TestBackend::new(70, 9)).unwrap();
    short.draw(|f| app.draw(f)).unwrap();
    let text = buffer_text(short.backend().buffer(), false);
    let input = text.lines().position(|l| l.starts_with("> /")).unwrap_or_else(|| panic!("{text}")) as u16;
    assert!(app.layout.hits.borrow().iter().all(|(r, m)| !matches!(m, tsp::Msg::Pick(_)) || r.y < input), "{text}");
    assert!(screen("nope", 110, 26, false).is_err());
    // in color, styles become ANSI escapes
    assert_eq!(sgr(Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)), "\x1b[1;33m");
    assert_eq!(sgr(Style::default().fg(Color::Black).bg(Color::Gray)), "\x1b[30;47m");
    assert!(screen("group", 110, 26, true).unwrap().contains("\x1b[1;33m"));
    // the tasks members hold are not on the dock; Ctrl+T shows them
    let text = screen("group", 110, 26, false).unwrap();
    assert!(!text.contains("Composer: a rule") && !text.contains(" Tasks "), "{text}");
    let text = screen("tasks", 100, 30, false).unwrap();
    // tern's checklist: a task with parts a phase, its parts counted
    assert!(text.contains("task 2 · @claude→@alice · Task panel: the board row is a short summary;"), "{text}");
    assert!(text.contains("0/1 done") && text.contains("  ○ 3 · Docs: the panel"), "{text}");
    // the rest under "other tasks", who holds each under it
    assert!(
        text.contains("other tasks  0/1 done") && text.contains("  ◐ 1 · Composer: a rule above the message line") && text.contains("      @bob"),
        "{text}"
    );
    // open tasks alone make no row
    let app = App::offline(&["claude"]);
    let mut title = String::new();
    for (t, parent) in [("Task panel", None), ("Docs: the panel", Some(1))] {
        app.hub.add_task(t, "claude", parent, &[], i64::MAX, &mut title).unwrap();
    }
    assert!(app.tasks_line().spans.is_empty());
}

#[test]
fn a_pull_request_a_member_opens_is_said_to_be_its() {
    // on GitHub each is the person's: collab says whose
    let mut app = App::offline(&["alice"]);
    let bash = |id: &str, cmd: &str| AgentEvent::ToolUse { id: id.into(), name: "Bash".into(), input: serde_json::json!({ "command": cmd }) };
    let out = |id: &str, is_error: bool, text: &str| AgentEvent::ToolResult { id: id.into(), is_error, text: text.into() };
    app.agent_event(0, bash("1", "git push -u origin ne-ranges && gh pr create --title \"Read two ranges\" --body \"…\""));
    app.agent_event(0, out("1", false, "Creating pull request for ne-ranges into main\n\nhttps://github.com/stoolap/stoolap/pull/1356\n"));
    // nor a failed one, a listing or an address in another command's output
    app.agent_event(0, bash("2", "gh pr create --title x"));
    app.agent_event(0, out("2", true, "https://github.com/stoolap/stoolap/pull/1357"));
    app.agent_event(0, bash("3", "gh pr list"));
    app.agent_event(0, out("3", false, "https://github.com/stoolap/stoolap/pull/1300"));
    let mut said = Vec::new();
    app.hub.write(|s| s.recent(10, &mut said)).unwrap();
    let prs: Vec<(&str, &str)> = said.iter().filter(|p| p.kind == "pr").map(|p| (p.author.as_str(), p.body.as_str())).collect();
    assert_eq!(prs, [(SYSTEM, "@alice opened PR #1356: https://github.com/stoolap/stoolap/pull/1356")]);
    assert_eq!(pr_url("see https://github.com/o/r/pull/12/files"), None);
}

#[test]
fn the_empty_composer_offers_what_a_member_thinks_comes_next() {
    let mut app = App::offline(&["alice", "bob"]);
    let tab = KeyEvent::from(KeyCode::Tab);
    // collab's own word to a member is not the person's
    app.agent_event(0, AgentEvent::Suggestion("[collab] #9 @bob wrote to you".into()));
    assert!(app.ghosts.is_empty());
    app.agent_event(1, AgentEvent::Suggestion("check the plan".into()));
    app.agent_event(1, AgentEvent::Suggestion("run the tests again".into()));
    // a member's latest only
    assert_eq!(suggestion_texts(&app), ["@bob run the tests again"]);
    // shown dim on the empty message line
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    assert!(buffer_text(term.backend().buffer(), false).contains("> ⇥ Tab  @bob run the tests again"));
    // Tab takes it; written over, it is not taken
    app.key(tab);
    assert_eq!(app.input.text(), "@bob run the tests again");
    assert!(app.ghosts.is_empty());
    app.input.clear();
    app.agent_event(0, AgentEvent::Suggestion("look at the lexer".into()));
    app.input.set("@bob x".into());
    app.key(tab);
    assert_eq!(app.input.text(), "@bob x");
    // a message to another member leaves alice's
    app.key(KeyEvent::from(KeyCode::Enter));
    assert_eq!(suggestion_texts(&app), ["@alice look at the lexer"]);
    // its member's next turn makes it past, not another's
    app.agent_event(1, AgentEvent::Suggestion("merge it".into()));
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Working;
    app.tell(1, 0, "[collab] go on".into());
    assert_eq!(suggestion_texts(&app), ["@alice look at the lexer"]);
    app.tell(0, 0, "[collab] go on".into());
    assert!(app.ghosts.is_empty());
}

fn suggestion_texts(app: &App) -> Vec<&str> {
    app.ghosts.iter().map(|g| g.text.as_str()).collect()
}

#[test]
fn suggestion_deadlines_follow_receipt_order_and_only_the_replaced_member_gets_more_time() {
    let mut app = App::offline(&["alice", "bob", "carol"]);
    let t0 = Instant::now();
    let t1 = t0 + Duration::from_secs(1);
    let t2 = t0 + Duration::from_secs(2);
    app.remember_suggestion("alice", "first", t0);
    app.remember_suggestion("bob", "second", t1);
    app.remember_suggestion("alice", "updated", t2);
    let b = t1 + SUGGESTION_TTL;
    let a = t2 + SUGGESTION_TTL;
    assert_eq!(app.suggestion_tick(t0 + SUGGESTION_TTL), (false, Some(b)));
    assert_eq!(suggestion_texts(&app), ["@bob second", "@alice updated"]);
    assert_eq!(app.suggestion_tick(b), (true, Some(a)));
    assert_eq!(suggestion_texts(&app), ["@alice updated"]);
    assert_eq!(app.suggestion_tick(a), (true, None));
    assert_eq!(app.suggestion_tick(a), (false, None));
}

#[test]
fn neither_a_late_click_nor_tab_takes_an_expired_suggestion_before_the_next_frame() {
    let mut app = App::offline(&["alice", "bob"]);
    let now = Instant::now();
    let old = now - SUGGESTION_TTL;
    app.remember_suggestion("alice", "first", old);
    app.remember_suggestion("bob", "second", old);
    app.on_msg(tsp::Msg::Suggest("@alice first".into()));
    app.key(KeyEvent::from(KeyCode::Tab));
    assert!(app.input.is_empty());
    assert_eq!(app.suggestion_tick(now), (true, None));
}

#[test]
fn the_idle_terminal_redraws_when_its_suggestion_expires() {
    let mut app = app();
    app.entry("robin", None, Kind::Mine, "Review the example".into(), String::new());
    let viewport = ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 100, 24));
    let mut output = Vec::new();
    let mut term = ratatui::Terminal::with_options(ratatui::backend::CrosstermBackend::new(&mut output), ratatui::TerminalOptions { viewport }).unwrap();
    let (tx, rx) = mpsc::channel();
    let left = Duration::from_millis(500);
    app.remember_suggestion("alice", "newest suggestion", Instant::now() - (SUGGESTION_TTL - left));
    let close = thread::spawn(move || {
        thread::sleep(left + Duration::from_millis(250));
        drop(tx);
    });
    app.run(&mut term, &rx).unwrap();
    close.join().unwrap();
    drop(term);
    assert!(String::from_utf8_lossy(&output).contains("@alice newest suggestion"));
    assert_eq!(app.surface.frames, 2);
    assert!(app.ghosts.is_empty());
}

#[test]
fn suggestions_keep_one_address_and_only_the_first_line() {
    let mut app = App::offline(&["fable"]);
    for text in ["@fable check", "@Fable, check", "@fable @fable check", "@Fable: @fable, check\r\nother text"] {
        app.agent_event(0, AgentEvent::Suggestion(text.into()));
        assert_eq!(suggestion_texts(&app), ["@fable check"]);
    }
    for text in ["\nsecond line", "@FABLE:", "@Fable, [collab] notice"] {
        app.agent_event(0, AgentEvent::Suggestion(text.into()));
        assert_eq!(suggestion_texts(&app), ["@fable check"]);
    }
    app.agent_event(0, AgentEvent::Suggestion("@fable-bob check @fable: later".into()));
    assert_eq!(suggestion_texts(&app), ["@fable @fable-bob check @fable: later"]);
}

#[test]
fn suggestions_expire_for_paused_recipients_and_new_turns() {
    let mut app = App::offline(&["alice", "bob"]);
    let suggest = |app: &mut App, i, text: &str| app.agent_event(i, AgentEvent::Suggestion(text.into()));
    let end = AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never };
    app.agents[0].status = Status::Idle;
    app.agents[0].run_on(Box::new(Suggests(Default::default())));
    app.pause(true);
    suggest(&mut app, 0, "old");
    suggest(&mut app, 1, "other member");
    app.posted(Posted {
        id: 1,
        author: app.opts.human.clone(),
        kind: "say".into(),
        body: "@alice wait".into(),
        mentions: vec!["alice".into()],
        about: Default::default(),
    });
    suggest(&mut app, 0, "late while paused");
    assert_eq!(suggestion_texts(&app), ["@bob other member"]);
    app.pause(false);
    assert!(app.agents[0].status == Status::Working);
    suggest(&mut app, 0, "late during next turn");
    assert_eq!(suggestion_texts(&app), ["@bob other member"]);
    app.agent_event(0, end);
    suggest(&mut app, 0, "after its result");
    assert_eq!(suggestion_texts(&app), ["@bob other member", "@alice after its result"]);

    app.agents[0].queue.push((0, "a queued wake".into()));
    app.flush_member(0);
    assert!(app.agents[0].status == Status::Working);
    assert_eq!(suggestion_texts(&app), ["@bob other member"]);

    // Tern may fetch context between the result and the suggestion.
    app.agents[0].context_asked = true;
    suggest(&mut app, 0, "during context read");
    assert_eq!(suggestion_texts(&app), ["@bob other member", "@alice during context read"]);
    app.pause(true);
    app.posted(Posted { id: 2, author: app.opts.human.clone(), kind: "say".into(), body: "Everyone wait".into(), mentions: vec![], about: Default::default() });
    assert!(app.ghosts.is_empty());
}

#[test]
fn a_wake_to_a_member_started_for_it_waits_for_its_server() {
    let mut app = App::offline(&["alice"]);
    // started for a wake, its server not yet joined: the next waits too
    app.agents[0].status = Status::Idle;
    let start = Instant::now();
    app.agents[0].joining = Some(start);
    app.tell(0, 7, "[collab] #7 @bob wrote to you:\nlook\n\nCall `read` first".into());
    assert_eq!(app.agents[0].queue.len(), 1);
    // joined: they go, and a second word of it changes nothing
    app.joined(0, start);
    assert!(app.agents[0].joining.is_none() && app.agents[0].queue.is_empty());
    app.joined(0, start);
    assert!(app.agents[0].queue.is_empty());
}

#[test]
fn keep_marks_a_message_a_standing_decision_and_again_takes_it_back() {
    let mut app = App::offline(&["alice"]);
    let id = app.hub.post("robin", "say", "no sed").unwrap();
    app.submit("/keep x");
    assert!(app.entries.last().is_some_and(|e| e.text.contains("the message's number")));
    app.submit(&format!("/keep #{id}"));
    app.submit(&format!("/keep {id}"));
    app.submit("/keep 999");
    assert!(app.entries.last().is_some_and(|e| e.text == "no message #999"));
    let mut said = Vec::new();
    app.hub.write(|s| s.recent(10, &mut said)).unwrap();
    let keeps: Vec<&str> = said.iter().filter(|p| p.kind == "keep").map(|p| p.body.as_str()).collect();
    assert_eq!(
        keeps,
        [
            format!("@robin keeps #{id} as a standing decision: every member's brief carries it from its next start"),
            format!("@robin no longer keeps #{id} as a standing decision")
        ]
    );
}

#[test]
fn the_first_screen_is_a_welcome_in_the_middle_until_something_is_said() {
    // as tern's: collab in big letters, the version, the members, a tip, not the intro
    let word: Vec<String> = big_name().iter().map(|l| l.to_string()).collect();
    assert_eq!(word.len(), 4);
    assert!(word.iter().all(|r| r.chars().count() == 23 && r.chars().all(|c| " █▀▄".contains(c))), "{word:#?}");
    let text = screen("welcome", 100, 24, false).unwrap();
    assert!(!text.contains("collab for /r"), "{text}");
    let row = |want: &str| text.lines().position(|l| l.trim() == want).unwrap_or_else(|| panic!("{want:?} missing:\n{text}"));
    let (name, members) = (row(word[0].trim()), row("@claude  @alice  @bob"));
    assert!((1..4).all(|n| text.lines().nth(name + n).map(str::trim) == Some(word[n].trim())), "{text}");
    assert_eq!(row(&format!("v{}", env!("CARGO_PKG_VERSION"))), name + 4);
    assert_eq!(row("a message wakes everyone, @name only that member · /help"), members + 1);
    // in the middle: down from the top, in from the left
    let line = text.lines().nth(name).unwrap();
    assert!(name > 4 && line.len() - line.trim_start().len() > 40, "{text}");
    // the bloom above it, its dots discs in half blocks, with room for it; none without
    let mark: Vec<String> = logo(usize::MAX).iter().map(|l| l.to_string()).collect();
    // no wider than the name, which it sits centred over
    assert!(mark.len() == 11 && mark.iter().all(|r| r.chars().count() == 20), "{mark:#?}");
    assert!(mark.concat().chars().all(|c| " █▀▄".contains(c)), "{mark:#?}");
    let tall = screen("welcome", 100, 36, false).unwrap();
    let at = tall.lines().position(|l| l.trim() == mark[0].trim()).unwrap_or_else(|| panic!("no logo:\n{tall}"));
    assert_eq!(tall.lines().nth(at + mark.len() + 1).map(str::trim), Some(word[0].trim()));
    let short = screen("welcome", 100, 20, false).unwrap();
    assert!(!short.contains(mark[0].trim()) && short.contains(word[3].trim()), "{short}");
    // any other line ends it, as /help's answer
    let mut app = App::offline(&["alice"]);
    app.info("collab for /r. Members: @alice.".into());
    assert!(app.stream_lines(20, 100).iter().any(|l| l.to_string() == word[3]));
    app.info("/help: the commands".into());
    let lines: Vec<String> = app.stream_lines(20, 100).iter().map(|l| l.to_string()).collect();
    assert!(!lines.contains(&word[3]) && lines.iter().any(|l| l.contains("/help: the commands")), "{lines:?}");
}

#[test]
fn welcome_news_wraps_at_the_centered_column_without_centering_each_row() {
    let mut app = App::offline(&["alice"]);
    app.info("collab for /r. Members: @alice.".into());
    let headline = "Update installed · collab 1234.5678.91011 is ready: /restart to use it";
    app.update_notice("update", headline.into(), String::new());
    for (width, left) in [(40, 2), (200, 70)] {
        let lines = app.stream_lines(32, width);
        let names = lines.iter().find(|line| line.to_string() == "@alice").unwrap();
        assert_eq!(names.alignment, Some(ratatui::layout::Alignment::Center));
        let tip = lines.iter().find(|line| line.to_string().ends_with("/help")).unwrap();
        assert_eq!(tip.alignment, Some(ratatui::layout::Alignment::Center));
        assert!(tip.width() <= width);
        let start = lines.iter().position(|line| line.to_string().trim_start().starts_with("Update installed")).unwrap();
        let news: Vec<String> = lines[start..].iter().map(Line::to_string).collect();
        assert!(news.len() > 1);
        assert!(news.iter().all(|row| row.len() - row.trim_start().len() == left), "{news:?}");
        assert_eq!(news.iter().map(|row| row.trim()).collect::<Vec<_>>().join(" "), headline);
    }
}

#[test]
fn welcome_centers_a_short_news_item_at_its_own_width() {
    let mut app = App::offline(&["alice"]);
    let headline = "Update installed.";
    app.update_notice("update", headline.into(), String::new());
    let lines = app.stream_lines(32, 200);
    assert!(lines.iter().any(|line| line.to_string().find(headline) == Some((200 - headline.len()) / 2)));
}

/// What the full welcome logo costs per draw. FRAMES=0 for the setup alone
/// under `perf stat -e cpu_core/instructions/u`. Run alone:
/// cargo nextest run logo_cost --run-ignored only --no-capture
#[test]
#[ignore]
fn logo_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let n: u64 = std::env::var("FRAMES").ok().and_then(|n| n.parse().ok()).unwrap_or(5000);
    drop(std::hint::black_box(logo(usize::MAX)));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        drop(std::hint::black_box(logo(usize::MAX)));
    }
    let n = n.max(1);
    println!(
        "{:.1} allocs, {:.1} B, {:.2} µs per draw",
        (crate::ALLOCS.load(Relaxed) - allocs) as f64 / n as f64,
        (crate::ALLOC_BYTES.load(Relaxed) - bytes) as f64 / n as f64,
        start.elapsed().as_secs_f64() * 1e6 / n as f64,
    );
}

#[test]
fn the_logo_blooms_from_the_centre_out_and_the_spinner_goes_round() {
    // a dot's colour its own: as many colours as dots shown
    let dots = |n| {
        let spans = logo(n).into_iter().flat_map(|l| l.spans);
        spans.flat_map(|s| [s.style.fg, s.style.bg]).flatten().collect::<std::collections::HashSet<_>>().len()
    };
    // one dot at first, all 29 by about a second, the same rows all along
    assert_eq!((dots(logo_shown(0)), dots(logo_shown(500)), dots(logo_shown(1000))), (1, 15, 29));
    assert_eq!(logo(1).len(), logo(29).len());
    // the centre's pale, the edge's deeper
    let fg = |n: usize| logo(n).into_iter().flat_map(|l| l.spans).find(|s| s.content != " ").and_then(|s| s.style.fg);
    assert_eq!(fg(1), Some(Color::Rgb(0x9d, 0xe4, 0xff)));
    let mut app = App::offline(&["alice"]);
    app.info("collab for /r. Members: @alice.".into());
    assert_eq!(app.blooming(), Some(1));
    app.entries[0].since -= Duration::from_secs(2);
    assert_eq!(app.blooming(), None);
    // the spinner: the bloom on a disc of dots, lit from the centre out
    // and out again in that order, round in 1.6s and never empty; two
    // cells wide in the dock (12 dots), one beside a member (8)
    let lit = |s: &String| s.chars().map(|c| (c as u32 - 0x2800).count_ones()).sum::<u32>();
    for (wide, all) in [(true, 12), (false, 8)] {
        let frames: Vec<String> = (0..16).map(|n| spin(n * 100, wide)).collect();
        let counts: Vec<u32> = frames.iter().map(lit).collect();
        assert!(frames.iter().all(|f| f.chars().count() == if wide { 2 } else { 1 }), "{frames:?}");
        // one dot first, all of them at the full bloom, then fewer, never none
        assert_eq!(lit(&spin(40, wide)), 1, "{frames:?}");
        assert_eq!(counts.iter().max(), Some(&all), "{frames:?}");
        assert!(counts.iter().all(|&n| n > 0) && counts[1] < counts[5] && counts[12] < all, "{counts:?}");
        assert_eq!(spin(0, wide), spin(1600, wide));
    }
    // the first dot is at the disc's centre, not its edge
    assert!(["⠐⠀", "⠠⠀", "⠀⠂", "⠀⠄"].contains(&spin(40, true).as_str()), "{}", spin(40, true));
}

#[test]
fn a_members_restart_waits_for_every_turn_to_end() {
    let mut app = App::offline(&["alice", "bob"]);
    let ask = |id| Posted {
        id,
        author: SYSTEM.into(),
        kind: "restart".into(),
        body: "@bob asks collab to restart: 41 is in".into(),
        mentions: Vec::new(),
        about: Default::default(),
    };
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Working;
    // nothing to build here (no sender): it waits at once
    app.posted(ask(1));
    assert!(app.waiting && app.asked.as_deref() == Some("bob"));
    app.restart_if_idle();
    assert!(!app.quit);
    // bob's turn ends; alice still works
    app.agents[1].status = Status::Idle;
    app.restart_if_idle();
    assert!(!app.quit);
    app.agents[0].status = Status::Asking;
    app.restart_if_idle();
    assert!(!app.quit);
    app.agents[0].status = Status::Idle;
    app.restart_if_idle();
    assert!(app.restart && app.quit);

    // a build: a good one waits for the turns, a failed one goes back
    let mut app = App::offline(&["alice", "bob"]);
    app.asked = Some("bob".into());
    app.building = true;
    app.agents[1].status = Status::Working;
    app.handle(Ev::Built(Ok(())));
    assert!(app.waiting && !app.quit);
    let mut app = App::offline(&["alice", "bob"]);
    app.asked = Some("bob".into());
    app.building = true;
    app.handle(Ev::Built(Err("error[E0425]".into())));
    assert!(app.asked.is_none() && !app.waiting && !app.quit);
    assert!(app.entries.last().is_some_and(|e| e.kind == Kind::Error));
    // the person's /restart over bob's waiting one, failing: nothing waits on, what was held goes
    let mut fails = App::offline(&["alice", "bob"]);
    fails.agents[0].status = Status::Working;
    fails.posted(ask(1));
    fails.posted(Posted { id: 2, author: "robin".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
    assert!(fails.waiting && fails.held.len() == 1);
    fails.asked = None;
    fails.building = true;
    fails.handle(Ev::Built(Err("error[E0425]".into())));
    assert!(!fails.waiting && fails.commands.waited.is_none() && fails.held.is_empty() && !fails.hub.restarting());
    // its notice to bob, coming back, is no new ask: no build again
    let mut last = Vec::new();
    app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
    let crate::store::Msg { id, body, .. } = last.pop().expect("the failure's notice");
    assert!(body.starts_with("@bob the build for your restart failed"), "{body}");
    app.posted(Posted { id, author: SYSTEM.into(), kind: "restart".into(), body, mentions: vec!["bob".into()], about: Default::default() });
    assert!(app.asked.is_none() && !app.building && !app.waiting);
    // a second ask while one is under way changes nothing
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.posted(ask(1));
    app.posted(Posted { body: "@alice asks collab to restart: again".into(), ..ask(2) });
    assert_eq!(app.asked.as_deref(), Some("bob"));
    // with its fields, the step says an ask, not the text
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.posted(Posted { about: About::of("bob", None, Some("restart.failed")), ..ask(1) });
    assert!(app.asked.is_none());
    app.posted(Posted { body: "a restart".into(), about: About::of("alice", None, Some("restart.ask")), ..ask(2) });
    assert_eq!(app.asked.as_deref(), Some("alice"));
}

#[test]
fn a_wake_reads_for_the_member_idle_now_busy_at_its_turn_end() {
    let mut app = App::offline(&["alice", "bob"]);
    app.hub.join("alice");
    app.hub.join("bob");
    // a wake's read counts once its program wrote it
    for a in &mut app.agents {
        a.run_on(Box::new(Suggests(Default::default())));
    }
    let say = |app: &mut App, body: &str, to: &str| {
        let id = app.hub.post("robin", "say", body).unwrap();
        app.posted(Posted { id, author: "robin".into(), kind: "say".into(), body: body.into(), mentions: vec![to.into()], about: Default::default() });
        id
    };
    // idle alice: her wake goes now, with her read, which marks it read
    app.agents[0].status = Status::Idle;
    let id = say(&mut app, "@alice look", "alice");
    assert_eq!(app.hub.seen("alice"), id);
    // working bob: queued, and read for him when his turn ends
    app.agents[1].status = Status::Working;
    let id = say(&mut app, "@bob look", "bob");
    assert!(app.hub.seen("bob") < id && app.agents[1].queue.len() == 1);
    app.agent_event(1, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!(app.hub.seen("bob"), id);
}

#[test]
fn a_waiting_restart_holds_new_turns_and_says_what_it_waits_for() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Idle;
    app.waiting = true;
    // the person writes to everyone: idle bob is not woken, it is held
    app.posted(Posted { id: 7, author: "robin".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
    assert_eq!(app.held.iter().map(|(n, id, _)| (n.as_str(), *id)).collect::<Vec<_>>(), [("bob", 7)]);
    assert!(app.agents[1].status == Status::Idle);
    assert!(!app.entries.iter().any(|e| e.text.contains("could not reach")));
    // alice, working, queues it; when her turn ends it is held too, not sent
    assert_eq!(app.agents[0].queue.len(), 1);
    // the composer's rule says it, at its right, before Stop all; and
    // whom a message goes to at its left
    let row = |app: &App| {
        let Ok(mut term) = ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 20));
        let Ok(_) = term.draw(|f| app.draw(f));
        buffer_text(term.backend().buffer(), false).lines().last().unwrap_or_default().to_owned()
    };
    assert!(row(&app).ends_with(" ⟳ Restart waits for @alice ─ ■ Stop all"), "{}", row(&app));
    app.input.insert_str("@bob hi");
    assert!(row(&app).starts_with("─ ✉ messages ─ → @bob ─"), "{}", row(&app));
    app.input = Prompt::default();
    app.agent_event(0, AgentEvent::TurnEnd { is_error: false, cost: None, window: 0, error: String::new(), retry: Never });
    assert!(app.agents[0].queue.is_empty());
    assert_eq!(app.held.len(), 2);
    app.restart_if_idle();
    assert!(app.restart && app.quit);
}

#[test]
fn a_restart_held_too_long_by_a_turn_gives_up() {
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Asking;
    app.agents[1].status = Status::Idle;
    app.waiting = true;
    app.asked = Some("bob".into());
    app.posted(Posted { id: 7, author: "robin".into(), kind: "say".into(), body: "hello".into(), mentions: Vec::new(), about: Default::default() });
    assert_eq!(app.held.len(), 1);
    // alice asks the person, who is away: the restart waits on
    app.restart_if_idle();
    assert!(app.waiting && app.commands.waited.is_some() && !app.quit);
    // past RESTART_WAIT it gives up: no restart, what it held goes, and
    // bob, who asked, is told
    app.commands.waited = Some(Instant::now() - RESTART_WAIT - Duration::from_secs(1));
    app.restart_if_idle();
    assert!(!app.waiting && app.commands.waited.is_none() && app.asked.is_none() && !app.restart && !app.quit);
    assert!(app.held.is_empty());
    let mut last = Vec::new();
    app.hub.read(|s| s.messages_before(i64::MAX, 1, &mut last)).unwrap();
    assert!(last[0].kind == "restart" && last[0].body.starts_with("@bob your restart waited 10m"), "{}", last[0].body);
}

/// What a waiting restart's check costs a loop pass, with two turns under
/// way: N of them (N=0 for the setup alone, under perf).
#[test]
#[ignore = "measure on a quiet core"]
fn waiting_restart_tick_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut app = App::offline(&["alice", "bob", "carol"]);
    app.agents[0].status = Status::Working;
    app.agents[1].status = Status::Asking;
    app.waiting = true;
    app.asked = Some("carol".into());
    app.restart_if_idle();
    let n: u32 = std::env::var("N").ok().and_then(|s| s.parse().ok()).unwrap_or(100_000);
    let (a, b) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = Instant::now();
    for _ in 0..n {
        app.restart_if_idle();
    }
    let n = f64::from(n.max(1));
    eprintln!(
        "{:.2} ns / {:.2} allocations / {:.2} bytes per pass",
        start.elapsed().as_secs_f64() * 1e9 / n,
        (crate::ALLOCS.load(Relaxed) - a) as f64 / n,
        (crate::ALLOC_BYTES.load(Relaxed) - b) as f64 / n,
    );
    assert!(app.waiting);
}

#[test]
fn a_waiting_restart_says_once_whose_turns_it_waits_for_and_at_its_give_up() {
    let restarts = |app: &App| {
        let mut all = Vec::new();
        app.hub.read(|s| s.recent(50, &mut all)).unwrap();
        all.into_iter().filter(|m| m.kind == "restart").map(|m| (m.id, m.body, m.about.step)).collect::<Vec<_>>()
    };
    let mut app = App::offline(&["alice", "bob", "carol"]);
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(Instant::now() - Duration::from_secs(250));
    app.agents[1].status = Status::Asking;
    app.agents[1].since = Some(Instant::now() - Duration::from_secs(12));
    app.waiting = true;
    app.asked = Some("carol".into());
    // the wait begins: one notice, which wakes no one
    app.restart_if_idle();
    let wait =
        "@carol your restart waits for these turns to end, each with its time so far: @alice 4m, @bob 12s. collab gives the restart up after it waits 10m.";
    let first = restarts(&app);
    assert_eq!(first.iter().map(|(_, b, s)| (b.as_str(), s.as_deref())).collect::<Vec<_>>(), [(wait, Some("restart.wait"))]);
    assert!(app.agents.iter().all(|a| a.queue.is_empty()));
    // no more while it waits; a turn that begins meanwhile is not in it
    app.agents[2].status = Status::Working;
    app.agents[2].since = Some(Instant::now());
    for _ in 0..3 {
        app.restart_if_idle();
    }
    assert_eq!(restarts(&app).len(), 1);
    // its give-up names every turn that is under way then
    app.agents[1].status = Status::Idle;
    app.commands.waited = Some(Instant::now() - RESTART_WAIT - Duration::from_secs(1));
    app.restart_if_idle();
    let all = restarts(&app);
    assert_eq!(all.len(), 2);
    assert_eq!(
        all[1].1,
        "@carol your restart waited 10m and was given up. These turns did not end, each with its time so far: @alice 4m, @carol 0s. collab goes on as it is. Call restart again after these turns end."
    );
    assert_eq!(all[1].2.as_deref(), Some("restart.giveup"));
    // its notice coming back to the app is no new ask
    let id = first[0].0;
    app.posted(Posted {
        id,
        author: SYSTEM.into(),
        kind: "restart".into(),
        body: wait.into(),
        mentions: Vec::new(),
        about: About::of("carol", None, Some("restart.wait")),
    });
    assert!(app.asked.is_none() && !app.waiting && !app.building);
    // the give-up, back as the group's, is one line in the stream
    let (id, body, _) = all[1].clone();
    app.posted(Posted {
        id,
        author: SYSTEM.into(),
        kind: "restart".into(),
        body,
        mentions: vec!["carol".into()],
        about: About::of("carol", None, Some("restart.giveup")),
    });
    assert_eq!(app.entries.iter().filter(|e| e.text.contains("given up")).count(), 1);

    // when no turn is under way it restarts at once, with no notice
    let mut app = App::offline(&["alice"]);
    app.waiting = true;
    app.asked = Some("alice".into());
    app.restart_if_idle();
    assert!(app.restart && app.quit && restarts(&app).is_empty());
    // the wait that ends as the turns end adds none either
    let mut app = App::offline(&["alice", "bob"]);
    app.agents[0].status = Status::Working;
    app.waiting = true;
    app.asked = Some("bob".into());
    app.restart_if_idle();
    app.agents[0].status = Status::Idle;
    app.restart_if_idle();
    assert!(app.restart && restarts(&app).len() == 1);
}

#[test]
fn a_resume_that_fails_for_another_reason_keeps_the_session() {
    // A typo in env/<name> made collab forget the session
    let mut app = App::offline(&["alice"]);
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_path_buf(), dir.path().join("unused.sock"));
    std::fs::create_dir_all(&app.paths.data).unwrap();
    std::fs::write(app.paths.data.join("alice.stderr"), "env: ‘CLAUDE_X’: No such file or directory\n").unwrap();
    let a = &mut app.agents[0];
    a.session = Some("s1".into());
    a.resuming = true;
    a.first = Some("[collab] task 1 is yours".into());
    app.agent_event(0, AgentEvent::Exited);
    let a = &app.agents[0];
    assert_eq!(a.session.as_deref(), Some("s1"));
    assert!(!a.resuming);
    // the message it was started for waits for its next start
    assert_eq!(a.queue, [(0, "[collab] task 1 is yours".to_owned())]);
    assert!(app.entries.last().is_some_and(|e| e.text.contains("process ended; a message to @alice starts it again")));
}

#[test]
fn a_scheduled_task_held_for_one_removed_waits_for_anyone() {
    // held() has no scheduled tasks, so the sweep missed them
    let mut app = App::offline(&["alice"]);
    let mut t = String::new();
    app.hub.add_task_due("measure", "robin", None, &[], i64::MAX, Some((i64::MAX - 1, Some("carol"))), None, &mut t).unwrap();
    app.resume_held(None, &[]);
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains("measure") && !board.contains("@carol"), "{board}");
}

#[test]
fn a_member_spawned_on_a_model_is_kept_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    // openai/X runs on OpenAI, as the plan lists X
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let astra = Model { slug: "gpt-6.2-astra".into(), display_name: "GPT-6.2 Astra".into(), window: None, priority: None };
    // signed in first: a sign-in drops the list kept before it
    harness::openai::oauth::sign_in_fake(home.path());
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[astra]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    app.submit("/spawn carol openai/gpt-6.2-astra");
    app.submit("/spawn dan haiku");
    app.submit("/spawn erin");
    let kind = |app: &App, i: usize| harness::Kind::of(app.agents[i].model.as_deref());
    assert_eq!(kind(&app, 1), harness::Kind::OpenAi);
    assert_eq!(kind(&app, 2), harness::Kind::Claude);
    assert_eq!(app.agents[3].model, None);
    // the next start reads them from picks
    assert_eq!(app.paths.picks("carol").0.as_deref(), Some("openai/gpt-6.2-astra"));
    assert_eq!(app.paths.picks("dan").0.as_deref(), Some("haiku"));
    // not a model: nobody joins
    for bad in ["/spawn fred gpt", "/spawn fred openai/", "/spawn fred default", "/spawn fred haiku x"] {
        app.submit(bad);
    }
    assert_eq!(app.agents.len(), 4);
    // back after /kill on its own model; /model switches it
    app.agents[1].removed = true;
    app.submit("/spawn carol haiku");
    assert!(app.agents[1].removed);
    app.submit("/spawn carol");
    assert!(!app.agents[1].removed && kind(&app, 1) == harness::Kind::OpenAi);
    models::HOME.set(None);
}

#[test]
fn a_listed_openai_model_moves_a_member_to_openai_and_keeps_it_there() {
    // native/<slug> was kept as <slug>, which is Claude's
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let sol = Model { slug: "gpt-6.2-sol".into(), display_name: "GPT-6.2 Sol".into(), window: Some(500_000), priority: None };
    // signed in here, whatever this machine's sign-in is
    harness::openai::oauth::sign_in_fake(home.path());
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["ann"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    let openai = |app: &App, i: usize| (app.agents[i].harness, app.agents[i].model.clone());
    let on_sol = (harness::Kind::OpenAi, Some("openai/gpt-6.2-sol".to_owned()));
    // /model, as the Members window and tern's picker do
    app.submit("/model @ann openai/gpt-6.2-sol");
    assert_eq!(openai(&app, 0), on_sol);
    assert!(app.entries.last().unwrap().text.contains("now runs on openai/gpt-6.2-sol"), "{}", app.entries.last().unwrap().text);
    // a new member on it, as Pilot B spawns one; the old prefix typed is
    // kept as the new one
    app.submit("/spawn bob native/gpt-6.2-sol");
    assert_eq!(openai(&app, 1), on_sol);
    // the next start finds both on it: its program by the kept model
    for n in ["ann", "bob"] {
        let kept = app.paths.picks(n).0;
        assert_eq!((harness::Kind::of(kept.as_deref()), kept), on_sol, "{n}");
    }
    // a slug the plan does not list, or no slug, is no model
    app.submit("/spawn carol openai/gpt-unlisted");
    app.submit("/spawn carol openai/");
    app.submit("/model @ann openai/gpt-unlisted");
    assert_eq!((app.agents.len(), openai(&app, 0)), (2, on_sol));
    // the usage line names the listed one, not any openai/…
    app.submit("/spawn");
    let usage = &app.entries.last().unwrap().text;
    assert!(usage.contains("openai/gpt-6.2-sol") && !usage.contains("openai/…") && !usage.contains("native/"), "{usage}");
    models::HOME.set(None);
}

/// A codex member moved to OpenAI goes on with its
/// thread; back on codex, on its next move to OpenAI its old OpenAI rows
/// move to a name of their own first, none removed.
#[test]
fn a_codex_thread_moves_to_openai_and_back() {
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let sol = Model { slug: "gpt-6.2-sol".into(), display_name: "GPT-6.2 Sol".into(), window: Some(500_000), priority: None };
    harness::openai::oauth::sign_in_fake(home.path());
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["ann"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    // a pick kept from the wrapper, which /model offers no more
    let codex = |app: &mut App| {
        (app.agents[0].model, app.agents[0].harness) = (Some("codex/gpt-6.2-astra".into()), harness::Kind::Wrapper);
        app.keep_picks();
    };
    codex(&mut app);
    (app.agents[0].session, app.agents[0].origin) = (Some("t1".into()), Some("joined".into()));
    app.hub.write(|s| s.save_session("ann", "t1", Some("joined"))).unwrap();
    // working: refused, nothing moves
    app.agents[0].status = Status::Working;
    app.submit("/model @ann openai/gpt-6.2-sol");
    assert_eq!(app.agents[0].harness, harness::Kind::Wrapper);
    app.agents[0].status = Status::NotStarted;
    app.submit("/model @ann openai/gpt-6.2-sol");
    let a = &app.agents[0];
    assert_eq!((a.harness, a.session.as_deref(), a.origin.as_deref()), (harness::Kind::OpenAi, Some("t1"), Some("joined")));
    assert_eq!(app.hub.read(|s| s.saved_session("ann")).unwrap(), Some(("t1".into(), Some("joined".into()))));
    assert_eq!(app.entries.last().unwrap().text, "@ann now runs on openai/gpt-6.2-sol; it goes on with its codex thread");
    // its OpenAI turns, as a start reads them from the thread and adds
    let item = serde_json::value::RawValue::from_string(r#"{"type":"message","role":"user"}"#.into()).unwrap();
    app.hub.write(|s| s.items_add("t1", &[item.clone(), item])).unwrap();
    app.hub.write(|s| s.prompt_set("t1", "you are @ann", None)).unwrap();
    codex(&mut app);
    // nothing moves yet: a cut here leaves a member on codex or on OpenAI,
    // each with its own conversation
    let mut left = Vec::new();
    app.hub.read(|s| s.items_of("t1", &mut left)).unwrap();
    assert_eq!(left.len(), 2);
    assert_eq!(app.paths.picks("ann").0.as_deref(), Some("codex/gpt-6.2-astra"));
    // on the next move to OpenAI they move aside first: none left under the
    // thread's name, all under the new one; its model kept
    app.submit("/model @ann openai/gpt-6.2-sol");
    left.clear();
    app.hub.read(|s| s.items_of("t1", &mut left)).unwrap();
    assert!(left.is_empty() && app.hub.read(|s| s.prompt_of("t1")).unwrap().is_none());
    let moved = app.hub.read(|s| s.archived_items("t1")).unwrap();
    assert!(matches!(moved.as_slice(), [(name, 2)] if name.starts_with("t1~openai-")), "{moved:?}");
    assert_eq!(app.paths.picks("ann").0.as_deref(), Some("openai/gpt-6.2-sol"));
    // a model it cannot keep for the next start is said, not hidden
    let picks = app.paths.data.join("models");
    assert!(picks.exists(), "the picks file is not named models");
    std::fs::remove_file(&picks).unwrap();
    std::fs::create_dir(&picks).unwrap();
    app.submit("/model @ann default");
    assert!(app.entries.last().unwrap().text.starts_with("could not keep @ann's model for the next start"), "{}", app.entries.last().unwrap().text);
    std::fs::remove_dir(&picks).unwrap();
    // the old name is the new one's: it stays, its session too
    app.submit("/model @ann openai/gpt-6.2-sol");
    app.agents[0].session = Some("native-1".into());
    app.submit("/model @ann openai/gpt-6.2-sol");
    let a = &app.agents[0];
    assert_eq!((a.harness, a.model.as_deref(), a.session.as_deref()), (harness::Kind::OpenAi, Some("openai/gpt-6.2-sol"), Some("native-1")));
    models::HOME.set(None);
}

/// `--model` is kept as the pick of each member with none, as /model
/// keeps one: a start without it runs them on the same platform, not on
/// Claude Code. A member's own pick stays.
#[test]
fn a_start_model_is_kept_for_the_next_start() {
    use harness::Kind::{Antigravity, Claude, OpenAi};
    let dir = tempfile::tempdir().unwrap();
    let paths = || Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths().make_data().unwrap();
    paths().keep_picks(std::iter::once(("ann", Some("opus"), None))).unwrap();
    let hub = App::offline(&["ann"]).hub.clone();
    hub.write(|s| s.save_session("gem", "s-gem", None)).unwrap();
    // a start as `run`'s: each member as the disk and the database keep it
    let start = |model: Option<&str>| {
        let mut app = App::offline(&["ann", "gem"]);
        (app.paths, app.hub) = (paths(), hub.clone());
        app.opts.model = model.map(str::to_owned);
        app.agents = ["ann", "gem"].map(|n| super::kept_agent(&app.paths, &app.hub, &app.opts, harness::provider::Route::Plan, n).0).into();
        app.keep_start_model();
        app
    };
    let on = |app: &App| app.agents.iter().map(|a| (a.harness, a.model.clone().unwrap_or_default(), a.session.clone())).collect::<Vec<_>>();
    let gem = |kind, model: &str| (kind, model.to_owned(), Some("s-gem".to_owned()));
    let mut app = start(Some("google/gemini-4-hydrogen"));
    let expected = vec![(Claude, "opus".to_owned(), None), gem(Antigravity, "google/gemini-4-hydrogen")];
    assert_eq!(on(&app), expected);
    // an /effort after keeps the model with it
    app.agents[1].effort = Some("low".into());
    app.keep_picks();
    assert_eq!(std::fs::read_to_string(dir.path().join(".collab/models")).unwrap(), "ann opus -\ngem google/gemini-4-hydrogen low\n");
    // a start without --model: the same platform and session
    let mut app = start(None);
    assert_eq!(on(&app), expected);
    // the start it asks for, once; one that cannot start stops with the
    // reason, on its own platform
    let tried = |app: &mut App, kind, model: &str| {
        agents::STARTS.take();
        app.tell(1, 0, "go on".into());
        let starts = agents::STARTS.take();
        assert_eq!(starts, [(kind, Some(model.to_owned()), Some("s-gem".to_owned()))]);
        let said = &app.entries.last().unwrap().text;
        assert!(said.contains(&format!("could not reach @gem: a unit test starts no {kind:?} member")), "{said}");
        assert!(app.agents[1].status == Status::NotStarted);
    };
    tried(&mut app, Antigravity, "google/gemini-4-hydrogen");
    assert_eq!(on(&app), expected);
    // a later --model leaves the kept picks alone
    assert_eq!(on(&start(Some("openai/gpt-6.2-sol"))), expected);
    // OpenAI the same
    std::fs::remove_file(dir.path().join(".collab/models")).unwrap();
    start(Some("openai/gpt-6.2-sol"));
    let mut app = start(None);
    assert_eq!(on(&app), [(OpenAi, "openai/gpt-6.2-sol".to_owned(), None), gem(OpenAi, "openai/gpt-6.2-sol")]);
    tried(&mut app, OpenAi, "openai/gpt-6.2-sol");
}

/// At a start, each member on the
/// codex wrapper, its own model or the group's (`--model`, given again
/// at each start), runs on OpenAI with its thread, signed out too; what
/// waits for it stays. Each start here is a new screen on the picks the
/// disk keeps. Not kept: none moves, nor starts. Once: a cut before the
/// picks are kept moves them again with no second archive, and a start
/// after they are puts none of the new OpenAI turns aside.
#[test]
fn a_wrapper_member_moves_to_openai_at_a_start_once() {
    use harness::Kind::{Claude, OpenAi, Wrapper};
    let home = tempfile::tempdir().unwrap();
    // signed out: no plan's list
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let paths = || Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths().make_data().unwrap();
    // the old picks file, its openai/ the wrapper's; a cut
    // before the new one is kept leaves it alone
    let wrapper = || {
        let _ = std::fs::remove_file(dir.path().join(".collab/models"));
        std::fs::write(dir.path().join(".collab/picks"), "ann openai/gpt-6.2-astra -\ncarol opus -\n").unwrap();
    };
    wrapper();
    let first = App::offline(&["ann"]);
    let hub = first.hub.clone();
    // a start as `run`'s: the kept picks, `--model` the wrapper's; ann and
    // bob have codex threads, dan none
    let start = || {
        let mut app = App::offline(&["ann", "bob", "carol", "dan"]);
        (app.paths, app.hub) = (paths(), hub.clone());
        app.opts.model = Some("codex/gpt-6.2-sol".into());
        (app.agents[0].session, app.agents[1].session) = (Some("t1".into()), Some("t2".into()));
        for a in &mut app.agents {
            super::kept_pick(a, &app.paths, app.opts.model.as_deref());
        }
        app
    };
    let on_wrapper = |app: &App| assert_eq!(app.agents.iter().map(|a| a.harness).collect::<Vec<_>>(), [Wrapper, Wrapper, Claude, Wrapper]);
    // ann's OpenAI turns from before it went back to codex
    let item = serde_json::value::RawValue::from_string(r#"{"type":"message","role":"user"}"#.into()).unwrap();
    hub.write(|s| s.items_add("t1", &[item.clone(), item.clone()])).unwrap();
    let archives = |thread: &str| hub.read(|s| s.archived_items(thread)).unwrap();
    let items = |thread: &str| {
        let mut out = Vec::new();
        hub.read(|s| s.items_of(thread, &mut out)).unwrap();
        out.len()
    };
    let moved = |app: &App| {
        let [ann, bob, carol, dan] = &app.agents[..] else { unreachable!() };
        assert_eq!((ann.harness, ann.model.as_deref(), ann.session.as_deref()), (OpenAi, Some("openai/gpt-6.2-astra"), Some("t1")));
        // the group's model, its thread: the OpenAI one becomes its own
        assert_eq!((bob.harness, bob.model.as_deref(), bob.session.as_deref()), (OpenAi, Some("openai/gpt-6.2-sol"), Some("t2")));
        assert_eq!((carol.harness, carol.model.as_deref()), (Claude, Some("opus")));
        // never on the wrapper: it follows the group's model
        assert_eq!((dan.harness, dan.model.as_deref()), (OpenAi, None));
        assert_eq!(app.opts.model.as_deref(), Some("openai/gpt-6.2-sol"));
        let kept = paths();
        assert_eq!(
            [kept.picks("ann").0, kept.picks("bob").0, kept.picks("dan").0],
            [Some("openai/gpt-6.2-astra".into()), Some("openai/gpt-6.2-sol".into()), None]
        );
        assert_eq!(items("t1"), 0);
        let aside = archives("t1");
        assert!(matches!(aside.as_slice(), [(_, 2)]), "{aside:?}");
    };
    let wrapper_lines = |app: &App| app.entries.iter().filter(|e| e.text.contains("ran on the codex wrapper. It now runs")).count();

    // the old OpenAI turns cannot be put aside: ann and bob stay on the
    // wrapper, which starts not, bob on its own model, kept; dan moves
    hub.write(|s| s.exec("DROP TABLE openai_web")).unwrap();
    let mut app = start();
    app.move_to_openai();
    let a = &app.agents;
    assert_eq!(
        [(a[0].harness, a[0].model.as_deref()), (a[1].harness, a[1].model.as_deref()), (a[3].harness, a[3].model.as_deref())],
        [(Wrapper, Some("codex/gpt-6.2-astra")), (Wrapper, Some("codex/gpt-6.2-sol")), (OpenAi, None)]
    );
    // kept as the wrapper's in the new file: the next start tries again
    assert_eq!(paths().picks("bob").0.as_deref(), Some("codex/gpt-6.2-sol"));
    assert_eq!(paths().picks("ann").0.as_deref(), Some("codex/gpt-6.2-astra"));
    assert!(!dir.path().join(".collab/picks").exists());
    let said: Vec<&str> = app.entries.iter().map(|e| e.text.as_str()).filter(|t| t.contains("does not start")).collect();
    assert!(
        said.len() == 2 && said[0].starts_with("@ann stays on the codex wrapper and does not start: its old turns run in collab could not be kept aside: "),
        "{said:?}"
    );
    assert!(said[1].starts_with("@bob stays on the codex wrapper") && said[1].ends_with(". Restart collab to try again."));
    assert_eq!((items("t1"), wrapper_lines(&app)), (2, 0));
    // mended, the next start moves both, ann's old turns aside first
    hub.write(|s| {
        s.exec("CREATE TABLE openai_web (id INTEGER PRIMARY KEY AUTO_INCREMENT, sign_in TEXT NOT NULL, state TEXT NOT NULL, session TEXT, why TEXT)")
    })
    .unwrap();
    let mut app = start();
    app.move_to_openai();
    moved(&app);
    wrapper();

    // the picks cannot be kept: both stay on the wrapper, which starts not
    let mut app = start();
    on_wrapper(&app);
    std::fs::create_dir(dir.path().join(".collab/models")).unwrap();
    app.move_to_openai();
    let a = &app.agents;
    assert_eq!(
        [(a[0].harness, a[0].model.as_deref()), (a[1].harness, a[1].model.as_deref())],
        [(Wrapper, Some("codex/gpt-6.2-astra")), (Wrapper, Some("codex/gpt-6.2-sol"))]
    );
    let said = &app.entries.last().unwrap().text;
    let end = format!("They do not start. Make {} writable, then restart collab.", dir.path().join(".collab").display());
    assert!(said.starts_with("could not keep the move of @ann, @bob off the codex wrapper: ") && said.ends_with(&end), "{said}");
    assert_eq!(wrapper_lines(&app), 0);
    // the old file stays until the new one is kept
    assert!(dir.path().join(".collab/picks").exists());
    std::fs::remove_dir(dir.path().join(".collab/models")).unwrap();
    wrapper();

    let mut app = start();
    on_wrapper(&app);
    app.agents[0].queue.push((7, "review task 3".into()));
    // what it spent on the wrapper stays in its total
    app.agents[0].carry(&[(1.5, 0)], Some(1.5));
    app.move_to_openai();
    moved(&app);
    assert_eq!((&app.agents[0].queue[..], app.agents[0].cost()), (&[(7, "review task 3".to_owned())][..], 1.5));
    let said: Vec<&str> = app.entries.iter().rev().take(2).map(|e| e.text.as_str()).collect();
    assert_eq!(
        said,
        [
            "@bob ran on the codex wrapper. It now runs on openai/gpt-6.2-sol in collab. It continues its codex thread.",
            "@ann ran on the codex wrapper. It now runs on openai/gpt-6.2-astra in collab. It continues its codex thread."
        ]
    );
    // cut before the picks were kept: the next start moves them again
    wrapper();
    let mut app = start();
    on_wrapper(&app);
    app.move_to_openai();
    moved(&app);
    assert_eq!(wrapper_lines(&app), 2);
    // kept: bob's OpenAI turns, then a start with the same `--model`
    // moves nothing, says nothing, and puts none of them aside
    hub.write(|s| s.items_add("t2", std::slice::from_ref(&item))).unwrap();
    let mut app = start();
    app.move_to_openai();
    moved(&app);
    assert_eq!((wrapper_lines(&app), items("t2")), (0, 1));
    assert!(archives("t2").is_empty());
    drop(first);
    harness::openai::models::HOME.set(None);
}

/// With no sign-in kept at all, a member moved
/// off the wrapper waits signed out: none picks it to review, collab's
/// wake opens no window; the first sign-in sends what waited, once.
#[test]
fn a_moved_member_waits_signed_out_for_the_first_sign_in() {
    use harness::openai::{models, oauth::sign_in_fake};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    (app.agents[0].model, app.agents[0].harness) = (Some("codex/gpt-6.2-astra".into()), harness::Kind::Wrapper);
    app.move_to_openai();
    app.sign_state();
    assert!(app.signed_out && app.agents[0].signed_out && !app.agents[1].signed_out);
    assert_eq!(app.hub.signed_out(), ["ann"]);
    // at work when the sign-in comes, what goes to her waits in her queue
    app.agents[0].status = Status::Working;
    app.tell(0, 5, "[collab] #5 @bob wrote to you".into());
    assert!(app.held.len() == 1 && app.sign_in.is_none());
    sign_in_fake(home.path());
    app.sign_state();
    assert!(!app.agents[0].signed_out && app.hub.signed_out().is_empty() && app.held.is_empty());
    app.sign_state();
    assert_eq!(app.agents[0].queue.iter().map(|q| q.0).collect::<Vec<_>>(), [5]);
    models::HOME.set(None);
}

/// An OpenAI member on a model the plan does not list goes on
/// the plan's first, said once; with no list, none moves.
/// A member moved off the wrapper
/// signed out waits, across a restart, for the plan's list; on a model
/// the plan has no more, it goes on the plan's default, once. A list kept
/// with no order decides nothing; an OpenAI member not moved stays as it
/// is.
#[test]
fn a_moved_member_off_the_plans_list_goes_on_its_default_once() {
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let paths = || Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths().make_data().unwrap();
    // the old picks file: ann's the wrapper's, bob's OpenAI's
    std::fs::write(dir.path().join(".collab/picks"), "ann openai/gpt-5.6-terra -\nbob native/gpt-5.6-terra -\n").unwrap();
    let start = || {
        let mut app = App::offline(&["ann", "bob"]);
        app.paths = paths();
        for a in &mut app.agents {
            super::kept_pick(a, &app.paths, None);
        }
        app.move_to_openai();
        app
    };
    let models_of = |app: &App| app.agents.iter().map(|a| a.model.clone().unwrap_or_default()).collect::<Vec<_>>();
    let terra = ["openai/gpt-5.6-terra", "openai/gpt-5.6-terra"];
    // signed out: no list, ann waits for one
    let app = start();
    assert_eq!(models_of(&app), terra);
    assert_eq!(paths().openai_fit(), ["ann"]);
    // a restart: still waits
    let mut app = start();
    assert_eq!((models_of(&app), &app.picker.openai_fit[..]), (terra.map(String::from).to_vec(), &["ann".to_owned()][..]));
    // a list kept before collab read the plan's order decides nothing
    let model = |slug: &str, priority: Option<i32>| Model { slug: slug.into(), display_name: slug.into(), window: None, priority };
    let write = |list: &[Model]| std::fs::write(home.path().join(models::FILE), serde_json::to_vec(list).unwrap()).unwrap();
    write(&[model("gpt-6.2-sol", None), model("gpt-6-luna", None)]);
    app.fit_openai();
    assert_eq!((models_of(&app), paths().openai_fit()), (terra.map(String::from).to_vec(), vec!["ann".to_owned()]));
    // a sign-in outside brings the plan's list: its default, not its
    // first, the slug sorted after
    harness::openai::oauth::sign_in_fake(home.path());
    write(&[model("gpt-6.2-sol", Some(2)), model("gpt-6-luna", Some(1)), model("gpt-6-astra", Some(1))]);
    // the picks cannot be kept: ann runs on the default, and waits on the
    // list
    let picks = dir.path().join(".collab/models");
    std::fs::remove_file(&picks).unwrap();
    std::fs::create_dir(&picks).unwrap();
    app.handle(Ev::SignChanged);
    assert_eq!(models_of(&app), ["openai/gpt-6-astra", "openai/gpt-5.6-terra"]);
    assert_eq!((&app.picker.openai_fit[..], paths().openai_fit()), (&["ann".to_owned()][..], vec!["ann".to_owned()]));
    let said = &app.entries.last().unwrap().text;
    assert!(said.starts_with("could not keep the models of @ann: ") && said.ends_with(". The next list or start checks them again."), "{said}");
    // mended, a restart reads the old model and moves it again, kept
    std::fs::remove_dir(&picks).unwrap();
    paths().keep_picks([("ann", Some("openai/gpt-5.6-terra"), None), ("bob", Some("openai/gpt-5.6-terra"), None)].into_iter()).unwrap();
    let mut app = start();
    assert_eq!(models_of(&app), ["openai/gpt-6-astra", "openai/gpt-5.6-terra"]);
    let line = "@ann was on openai/gpt-5.6-terra. The plan has no gpt-5.6-terra. It now runs on openai/gpt-6-astra.";
    assert_eq!(app.entries.iter().filter(|e| e.text.starts_with('@')).map(|e| e.text.as_str()).collect::<Vec<_>>(), [line]);
    assert_eq!((paths().picks("ann").0.as_deref(), paths().openai_fit()), (Some("openai/gpt-6-astra"), vec![]));
    // once: neither a list again nor a restart moves it
    let said = app.entries.len();
    app.fit_openai();
    assert_eq!(app.entries.len(), said);
    let app = start();
    assert_eq!(models_of(&app), ["openai/gpt-6-astra", "openai/gpt-5.6-terra"]);
    models::HOME.set(None);
}

#[test]
fn wrapper_migration_requires_a_usable_sign_in() {
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["ann"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    // a pick kept from the wrapper, which /model offers no more
    (app.agents[0].model, app.agents[0].harness) = (Some("codex/gpt-6.2-astra".into()), harness::Kind::Wrapper);
    app.keep_picks();
    (app.agents[0].session, app.agents[0].origin) = (Some("t1".into()), Some("joined".into()));
    app.hub.write(|s| s.save_session("ann", "t1", Some("joined"))).unwrap();
    app.hub.write(|s| s.prompt_set("t1", "you are @ann", None)).unwrap();
    let switch = "/model @ann openai/gpt-6.2-sol";
    let refused = |app: &App, reason: &str| {
        let a = &app.agents[0];
        assert_eq!(a.harness, harness::Kind::Wrapper);
        assert_eq!((a.session.as_deref(), a.origin.as_deref()), (Some("t1"), Some("joined")));
        assert_eq!(app.hub.read(|s| s.saved_session("ann")).unwrap(), Some(("t1".into(), Some("joined".into()))));
        assert!(app.hub.read(|s| s.prompt_of("t1")).unwrap().is_some());
        assert_eq!(app.paths.picks("ann").0.as_deref(), Some("codex/gpt-6.2-astra"));
        assert!(app.sign_in.is_none());
        assert_eq!(app.entries.last().unwrap().text, format!("@ann stays on the Codex wrapper. {reason} Run `collab login codex`."));
    };
    app.submit(switch); // typed command, without a catalog
    refused(&app, "No usable ChatGPT sign-in.");
    harness::openai::oauth::sign_out_fake(home.path(), false); // permanently refused refresh
    app.submit(switch);
    refused(&app, "No usable ChatGPT sign-in.");
    std::fs::write(home.path().join("codex-login.json"), b"malformed").unwrap();
    app.set_model(0, "openai/gpt-6.2-sol"); // stale picker selection
    refused(&app, "Cannot read the ChatGPT sign-in.");

    harness::openai::oauth::sign_in_fake(home.path());
    let sol = Model { slug: "gpt-6.2-sol".into(), display_name: "GPT-6.2 Sol".into(), window: Some(500_000), priority: None };
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    app.submit(switch);
    assert_eq!(app.agents[0].harness, harness::Kind::OpenAi);
    assert_eq!(app.agents[0].session.as_deref(), Some("t1"));
    assert!(app.hub.read(|s| s.prompt_of("t1")).unwrap().is_none());
    models::HOME.set(None);
}

#[test]
fn an_ended_chatgpt_sign_in_can_still_be_signed_out_in_the_app() {
    use harness::openai::{models, oauth};
    let home = tempfile::tempdir().unwrap();
    oauth::sign_out_fake(home.path(), false);
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann"]);
    app.submit("/logout openai --chatgpt");
    models::HOME.set(None);
    assert!(app.picker.logout_ask.is_some());
    assert!(app.entries.last().unwrap().text.contains("Type /logout openai --chatgpt again"));
}

/// /logout asks first; signed out, here or
/// outside, an OpenAI member stays, is "signed out", is no one's reviewer,
/// and what comes for it waits: only the person's own message opens the
/// window; signed in again, here or outside, each goes once.
#[test]
fn a_sign_out_stops_the_openai_members_and_keeps_what_comes_for_them() {
    use harness::openai::models;
    use harness::openai::oauth::{sign_in_fake, sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    sign_in_fake(home.path());
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    // working: what goes to it waits in its queue, and starts nothing here
    app.agents[0].status = Status::Working;
    // ann reviews cat's task 1
    app.hub.set_roster(vec!["ann".into(), "bob".into(), "cat".into()]);
    app.hub
        .write(|s| {
            s.add_task(1, "lexer", "cat", None, None)?;
            s.claim(1, "cat", &mut String::new())?;
            s.done(1, "cat", None, Some("ann"), &mut String::new()).map(drop)
        })
        .unwrap();
    let reviews = |app: &App, who: &str| {
        let mut out = Vec::new();
        app.hub.write(|s| s.reviews_of(who, &mut out)).unwrap();
        out.into_iter().map(|r| r.0).collect::<Vec<_>>()
    };
    assert_eq!(reviews(&app, "ann"), [1]);
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    app.submit("/logout");
    assert_eq!(last(&app), "Use /logout openai to choose which credential to remove.");
    let asked =
        "1 OpenAI member stops until you sign in again. Nothing is removed. 1 of them works now: its turn stops. Type /logout codex again in 60 s to confirm.";
    app.submit("/logout codex");
    assert_eq!(last(&app), asked);
    assert!(!app.agents[0].signed_out, "asked only");
    // another command between them, or the time gone: it asks again
    app.submit("/help");
    app.panel = None;
    app.submit("/logout codex");
    assert_eq!(last(&app), asked);
    app.picker.logout_ask = app.picker.logout_ask.map(|(p, _)| (p, Instant::now()));
    app.submit("/logout codex");
    assert_eq!(last(&app), asked);
    assert!(app.picker.logout_ask.is_some() && !app.picker.logging_out);
    // signed out (here, as /logout's end says; or outside): a wake waits
    // and opens no window
    sign_out_fake(home.path(), true);
    // found with the next message to it: its turn under way stops (no
    // process here, so the stop says it reached none)
    app.tell(0, 5, "[collab] #5 @bob wrote to you".into());
    assert_eq!(last(&app), "could not interrupt @ann: not running");
    app.handle(Ev::SignedOut(harness::sign_in::Provider::Codex, Ok("Signed out.".into())));
    assert_eq!(last(&app), "codex: Signed out.");
    app.tell(1, 6, "[collab] #6 @ann wrote to you".into());
    assert!(app.sign_in.is_none());
    assert_eq!(app.held.iter().map(|h| (h.0.as_str(), h.1)).collect::<Vec<_>>(), [("ann", 5)]);
    assert!(app.agents[0].queue.is_empty() && !app.agents[1].signed_out);
    assert_eq!(app.hub.signed_out(), ["ann"]);
    // its review goes to another member
    assert_eq!((reviews(&app, "ann"), reviews(&app, "bob")), (vec![], vec![1]));
    app.agents[0].status = Status::Idle;
    assert_eq!(activity(&app.agents[0]), "signed out");
    app.agents[0].status = Status::Working;
    // a wake's turn that asks for the sign-in opens none either
    let (reply, _rx) = mpsc::channel();
    app.agent_event(0, AgentEvent::LoginNeeded(harness::sign_in::Provider::Codex, harness::sign_in::Need::Missing, reply));
    assert!(app.sign_in.is_none());
    app.submit("/logout codex");
    assert_eq!(last(&app), "codex: not signed in.");
    // the person's own message waits and opens the window
    app.agents[0].asked.push((7, "robin".into()));
    app.tell(0, 7, "[collab] #7 @robin wrote to you".into());
    assert!(app.sign_in.is_some());
    assert_eq!(app.held.len(), 2);
    // signed in again outside (`collab login codex`): with the next
    // message to it, each goes once
    app.sign_in = None;
    sign_in_fake(home.path());
    app.tell(0, 8, "[collab] #8 @bob wrote to you".into());
    assert!(app.held.is_empty() && !app.agents[0].signed_out && app.hub.signed_out().is_empty());
    assert_eq!(app.agents[0].queue.iter().map(|q| q.0).collect::<Vec<_>>(), [5, 7, 8]);
    // a sign-in that ended on its own is not the person's: a new sign-in window opens
    sign_out_fake(home.path(), false);
    let (reply, _rx) = mpsc::channel();
    app.agent_event(0, AgentEvent::LoginNeeded(harness::sign_in::Provider::Codex, harness::sign_in::Need::Ended, reply));
    assert!(app.sign_in.is_some() && !app.agents[0].signed_out);
    models::HOME.set(None);
}

/// A sign-out and a sign-in kept by another
/// session or the CLI move this one's OpenAI members with no message to
/// them: its watch on the record wakes it, and what waited goes once.
#[test]
fn a_sign_in_kept_outside_moves_the_members_with_no_message() {
    use harness::openai::models;
    use harness::openai::oauth::{sign_in_fake, sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    sign_in_fake(home.path());
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    app.agents[0].status = Status::Working;
    app.hub.set_roster(vec!["ann".into(), "bob".into(), "cat".into()]);
    app.hub
        .write(|s| {
            s.add_task(1, "lexer", "cat", None, None)?;
            s.claim(1, "cat", &mut String::new())?;
            s.done(1, "cat", None, Some("ann"), &mut String::new()).map(drop)
        })
        .unwrap();
    let reviews = |app: &App, who: &str| {
        let mut out = Vec::new();
        app.hub.write(|s| s.reviews_of(who, &mut out)).unwrap();
        out.into_iter().map(|r| r.0).collect::<Vec<_>>()
    };
    app.sign_state();
    assert!(!app.agents[0].signed_out);
    // the watch reads the record on a thread of its own, as `run` starts it;
    // that thread's first look waits for `go`, sent only after the sign-out
    // below: a change before the thread starts is seen
    let (tx, rx) = mpsc::channel();
    let (go_tx, go) = mpsc::channel::<()>();
    let (go, here) = (std::sync::Mutex::new(Some(go)), std::thread::current().id());
    let dir = home.path().to_owned();
    super::watch_sign_in(tx, Duration::from_millis(10), move || {
        if std::thread::current().id() != here
            && let Some(go) = go.lock().unwrap().take()
        {
            go.recv().unwrap();
        }
        models::HOME.set(Some(dir.clone()));
        harness::sign_in::Provider::Codex.changed_at()
    })
    .unwrap();
    let next = |app: &mut App| {
        let ev = rx.recv_timeout(Duration::from_secs(5)).expect("the watch saw the change");
        assert!(matches!(ev, Ev::SignChanged));
        app.handle(ev);
    };
    // signed out in another session: ann stops, her review goes to bob
    sign_out_fake(home.path(), true);
    go_tx.send(()).unwrap();
    next(&mut app);
    assert!(app.agents[0].signed_out && app.hub.signed_out() == ["ann"]);
    assert_eq!((reviews(&app, "ann"), reviews(&app, "bob")), (vec![], vec![1]));
    // working, what goes to her waits in her queue: nothing starts here
    app.tell(0, 5, "[collab] #5 @bob wrote to you".into());
    assert_eq!(app.held.len(), 1);
    // signed in again there: she is back, and what waited goes once
    sign_in_fake(home.path());
    next(&mut app);
    assert!(!app.agents[0].signed_out && app.hub.signed_out().is_empty() && app.held.is_empty());
    assert_eq!(app.agents[0].queue.iter().map(|q| q.0).collect::<Vec<_>>(), [5]);
    // with the record unchanged, the watch sends nothing more
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
    models::HOME.set(None);
}

/// With an API key, /logout's ask says the OpenAI members may go on,
/// billed, and names the key's source, read by presence only; with none,
/// that they stop.
#[test]
fn a_logout_ask_says_the_members_go_on_with_an_api_key() {
    use harness::openai::{api_key::TEST_ENV, models, oauth::sign_in_fake};
    let home = tempfile::tempdir().unwrap();
    sign_in_fake(home.path());
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    app.agents[1].model = Some("openai/gpt-6.2-sol".into());
    let ask = |app: &mut App| {
        app.picker.logout_ask = None;
        app.submit("/logout openai --chatgpt");
        app.entries.last().unwrap().text.clone()
    };
    let confirm = "Nothing is removed. Type /logout openai --chatgpt again in 60 s to confirm.";
    assert_eq!(ask(&mut app), format!("2 OpenAI members stop until you sign in again. {confirm}"));
    // only its presence is checked: a file that is no key still names it
    std::fs::write(home.path().join("openai-api-key.json"), "not read").unwrap();
    let saved = ask(&mut app);
    assert_eq!(saved, format!("2 OpenAI members may go on with the saved API key after the sign-out. OpenAI charges for API requests. {confirm}"));
    TEST_ENV.set(Some("fake-env-key".into()));
    let env = ask(&mut app);
    assert_eq!(env, format!("2 OpenAI members may go on with OPENAI_API_KEY after the sign-out. OpenAI charges for API requests. {confirm}"));
    assert!(!env.contains("fake-env-key"));
    // asking signs no one out
    assert!(!app.picker.logging_out && app.agents.iter().all(|a| !a.signed_out));
    TEST_ENV.set(None);
    models::HOME.set(None);
}

/// A signed-out member moved to another company's
/// model works and is picked again, and gets what waited for it; /logout
/// counts a token without the plan's scope, says a record it cannot read,
/// and /stop @all ends its sign-out, the next one on a stop of its own.
#[test]
fn a_logout_reads_any_token_and_a_moved_member_works_again() {
    use harness::openai::models;
    use harness::openai::oauth::{sign_in_fake, sign_out_fake};
    let home = tempfile::tempdir().unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    app.hub.set_roster(vec!["ann".into(), "bob".into()]);
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    let file = home.path().join("codex-login.json");
    // a token without the plan's scope: the CLI revokes it, so /logout asks
    std::fs::write(&file, r#"{"host_id":"fake","issuer":"https://auth.openai.com","access_token":"fake","scopes":[]}"#).unwrap();
    app.submit("/logout codex");
    assert!(last(&app).ends_with("Type /logout codex again in 60 s to confirm."), "{}", last(&app));
    std::fs::write(&file, "{").unwrap();
    app.submit("/logout codex");
    assert!(last(&app).starts_with("/logout codex: "), "{}", last(&app));
    // the sign-out runs; /stop @all ends it, and the next has its own stop
    sign_in_fake(home.path());
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    app.submit("/logout codex");
    app.submit("/logout codex");
    assert!(app.picker.logging_out && app.agents[0].signed_out);
    let first = app.logout_stop.clone();
    // another while it runs starts none, and keeps its stop
    app.submit("/logout codex");
    assert_eq!(app.entries.last().unwrap().text, "codex: the sign-out is under way; /stop @all ends it.");
    app.submit("/logout codex");
    assert!(Arc::ptr_eq(&first, &app.logout_stop) && app.picker.logout_ask.is_none());
    app.submit("/stop @all");
    assert!(first.load(std::sync::atomic::Ordering::Relaxed));
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    app.handle(ev);
    assert!(!app.picker.logging_out);
    app.submit("/logout codex");
    app.submit("/logout codex");
    assert!(!app.logout_stop.load(std::sync::atomic::Ordering::Relaxed) && !Arc::ptr_eq(&first, &app.logout_stop));
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    app.handle(ev);
    // signed out: a wake waits; moved to Claude, ann works and is picked
    sign_out_fake(home.path(), true);
    app.tell(0, 5, "[collab] #5 @bob wrote to you".into());
    assert!(app.agents[0].signed_out && app.held.len() == 1 && app.hub.signed_out() == ["ann"]);
    app.agents[0].status = Status::Idle;
    app.agents[0].limited = true;
    app.set_model(0, "opus");
    assert!(!app.agents[0].signed_out && app.hub.signed_out().is_empty() && app.held.is_empty());
    assert_eq!(app.agents[0].queue.iter().map(|q| q.0).collect::<Vec<_>>(), [5]);
    models::HOME.set(None);
}

/// What reading the sign-in costs a message to an OpenAI member:
/// N reads of a signed-in record, as `tell` makes one.
#[test]
#[ignore]
fn sign_state_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let home = tempfile::tempdir().unwrap();
    harness::openai::oauth::sign_in_fake(home.path());
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["ann"]);
    app.agents[0].model = Some("openai/gpt-6.2-sol".into());
    let n = std::env::var("N").ok().and_then(|n| n.parse().ok()).unwrap_or(2000u64);
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        app.sign_state();
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("sign_state: {allocs} allocations, {bytes} bytes, {took:?} per message");
    harness::openai::models::HOME.set(None);
}

#[cfg(unix)]
#[test]
fn an_openai_main_response_warms_its_hub_member_until_the_deadline() {
    let mut app = App::offline(&["ann"]);
    app.hub.join("ann").unwrap();
    app.agents[0].harness = harness::Kind::OpenAi;
    assert!(app.hub.warm().is_empty());
    let event = harness::openai::turn::tests::context_from_a_fake_main_response();
    app.agent_event(0, event);
    app.publish();
    let (at, ttl) = app.agents[0].cache.unwrap();
    assert_eq!(ttl, Duration::from_secs(300));
    assert_eq!(app.hub.warm(), ["ann"]);
    assert_eq!(app.hub.warm_at(at + ttl - Duration::from_nanos(1)), ["ann"]);
    assert!(app.hub.warm_at(at + ttl).is_empty());

    // A later response below the caching floor does not renew the estimate.
    app.agent_event(0, AgentEvent::Context(105, None));
    app.publish();
    assert!(app.hub.warm().is_empty());

    // A compaction replaces the cached prefix, even before it expires.
    app.agent_event(0, AgentEvent::Context(2053, Some(ttl)));
    app.agent_event(0, AgentEvent::Compacted { auto: true, before: 2053, after: 0 });
    app.publish();
    assert!(app.hub.warm().is_empty());
}

/// The hub learns which members a plan pays from the route Spend shows: a
/// Claude member once its init said a subscription, the OpenAI members
/// while no API key is selected; not a wrapper member, nor a Claude
/// member before its init. It is told at the start (the roster), on an
/// init, a login and a model change; no frame, no `publish`.
#[test]
fn the_hub_learns_which_members_a_plan_pays_as_their_route_changes() {
    let mut app = App::offline(&["ann", "bob", "cy", "dee"]);
    app.agents[1].model = Some("openai/gpt-6.2-sol".into());
    app.agents[1].harness = harness::Kind::OpenAi;
    app.agents[2].harness = harness::Kind::Wrapper;
    // at the start; dee's login without its init is no route yet
    app.sync_roster();
    assert_eq!(app.hub.on_plan(), ["bob"]);
    let login = |app: &mut App, p| app.agent_event(3, AgentEvent::Login(p, Arc::new(AtomicBool::new(false))));
    let init = |app: &mut App, s: &str| app.agent_event(3, AgentEvent::Init(agents::Init { key_source: s.into(), ..Default::default() }));
    login(&mut app, Paid::Plan);
    assert_eq!(app.hub.on_plan(), ["bob"]);
    init(&mut app, "none");
    assert_eq!(app.hub.on_plan(), ["bob", "dee"]);
    // the OpenAI login is read when asked
    app.hub.api_spend.select_api(true);
    assert_eq!(app.hub.on_plan(), ["dee"]);
    app.hub.api_spend.select_api(false);
    // the key: no plan; back on it by its login
    init(&mut app, "ANTHROPIC_API_KEY");
    assert_eq!(app.hub.on_plan(), ["bob"]);
    init(&mut app, "none");
    login(&mut app, Paid::Api);
    assert_eq!(app.hub.on_plan(), ["bob"]);
    // bob moved to Claude: not known until its init
    app.set_model(1, "opus");
    assert_eq!(app.agents[1].harness, harness::Kind::Claude);
    assert!(app.hub.on_plan().is_empty());
}

/// What an OpenAI request's Context costs the screen: its card's
/// tokens read again from openai_requests, ROWS of its session (250: a
/// day of `test`'s). TTL=300 includes the warmth signal. N=0 gives the setup
/// alone, for `perf stat`.
#[test]
#[ignore]
fn context_cost() {
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    use std::sync::atomic::Ordering::Relaxed;
    let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|n| n.parse().ok()).unwrap_or(d);
    let mut app = App::offline(&["test"]);
    let a = &mut app.agents[0];
    (a.harness, a.model, a.session, a.window) = (harness::Kind::OpenAi, Some("openai/gpt-6-sol".into()), Some("s1".into()), 272_000);
    let usage = Usage { input: 170_000, cached: 169_000, output: 900, reasoning: 0 };
    let r = Request { name: "test", session: "s1", turn: 1, seq: 0, kind: "turn", model: "gpt-6-sol", effort: None };
    app.hub
        .write(|s| {
            (0..env("ROWS", 250)).try_for_each(|_| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 }).map(drop))
        })
        .unwrap();
    let n = env("N", 2000);
    let ttl = env("TTL", 0);
    let ttl = (ttl > 0).then_some(Duration::from_secs(ttl));
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for _ in 0..n {
        app.agent_event(0, AgentEvent::Context(170_900, ttl));
    }
    let took = start.elapsed() / n.max(1) as u32;
    let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / n.max(1), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / n.max(1));
    println!("context: {allocs} allocations, {bytes} bytes, {took:?} per event; {:?}", app.agents[0].tokens);
}

/// A limit's reset names its time on the day it is now, its weekday within
/// a week and its date later; one that has passed names none.
#[test]
fn a_limit_s_reset_names_its_day_unless_it_is_today_and_none_once_passed() {
    use chrono::TimeZone as _;
    let zone = chrono::FixedOffset::east_opt(3 * 3600).unwrap();
    let at = |d: u32, h: u32, m: u32| zone.with_ymd_and_hms(2026, 12, d, h, m, 0).unwrap();
    let now = at(11, 19, 44);
    let says = |d, h, m| resets_at(at(d, h, m).timestamp(), now).map(|w| w.to_string());
    // at 19:44, a reset tomorrow at 18:00 is under 24 hours away but not today
    assert_eq!(says(12, 18, 0).as_deref(), Some("Sat 18:00"));
    assert_eq!(says(11, 23, 59).as_deref(), Some("at 23:59"));
    // past midnight is the next day
    assert_eq!(says(12, 0, 0).as_deref(), Some("Sat 00:00"));
    assert_eq!(says(12, 19, 44).as_deref(), Some("Sat 19:44"));
    assert_eq!(says(17, 23, 0).as_deref(), Some("Thu 23:00"));
    assert_eq!(says(18, 19, 44).as_deref(), Some("Dec 18 19:44"));
    // today's 18:00 has passed, and an unknown reset is none
    assert_eq!(says(11, 18, 0), None);
    assert_eq!(says(11, 19, 44), None);
    assert!(resets_at(0, now).is_none());
}

/// The plan's usage a OpenAI answer's head said goes to /spend's limits,
/// as a Codex member's does, and to the OpenAI member's card; another's
/// card has none, nor an OpenAI one before any came. A Claude
/// member's limits, another account's, are apart from them: in /spend,
/// and on no OpenAI card.
#[test]
fn an_openai_answer_s_plan_usage_is_on_the_card_and_in_spend() {
    let mut app = App::offline(&["ann", "bob"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
    let at = chrono::Utc::now().timestamp() + 3600;
    // only Claude said its account's usage: not the OpenAI card's
    let claude = agents::Limit { name: "five_hour".into(), used: 0.7, resets: at, status: "allowed".into() };
    app.agent_event(1, AgentEvent::Limits(vec![claude.clone()]));
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
    let five = agents::Limit { name: "openai_five_hour".into(), used: 0.125, resets: at - 1800, status: "allowed".into() };
    let week = agents::Limit { name: "openai_seven_day".into(), used: 0.4, resets: at, status: "allowed".into() };
    app.agent_event(0, AgentEvent::Limits(vec![five.clone(), week.clone()]));
    assert_eq!(app.limits, [claude, five, week]);
    let words = format!("plan 5-hour 12% · 7-day 40% · resets {}", resets_at(at, chrono::Local::now()).unwrap());
    assert_eq!(plan_words(&app.agents[0], &app.limits), Some(words));
    assert_eq!(plan_words(&app.agents[1], &app.limits), None);
    assert_eq!((limit_name("five_hour"), limit_name("openai_five_hour")), ("Claude 5-hour".into(), "OpenAI 5-hour".into()));
    // an OpenAI side answer's usage is taken too
    let side = agents::Limit { name: "openai_seven_day".into(), used: 0.81, resets: at, status: "allowed".into() };
    app.btw_answer("ann", "q".into(), Ok(harness::SideAnswer::Text { text: "a".into(), cost: None, cached: 0, limits: vec![side] }));
    assert!(plan_words(&app.agents[0], &app.limits).is_some_and(|w| w.contains("7-day 81%")));
    // an empty one too, and it says there was no answer
    let side = agents::Limit { name: "openai_seven_day".into(), used: 0.85, resets: at, status: "allowed".into() };
    app.btw_answer("ann", "q".into(), Ok(harness::SideAnswer::Text { text: " ".into(), cost: None, cached: 0, limits: vec![side] }));
    assert!(plan_words(&app.agents[0], &app.limits).is_some_and(|w| w.contains("7-day 85%")));
    assert!(app.entries.last().unwrap().text.contains("@ann gave no side answer"));
    // signed out: that account's usage goes, Claude's stays; signed in
    // again, none shows until an answer says it
    app.picker.logging_out = true;
    app.sign_state();
    assert_eq!(app.limits.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["five_hour"]);
    app.picker.logging_out = false;
    app.sign_state();
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
    // a Claude limit is not the ChatGPT plan's
    app.limits = vec![agents::Limit { name: "five_hour".into(), used: 0.9, resets: at, status: "allowed".into() }];
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
}

/// Another account's sign-in kept outside, with no sign-out seen between,
/// takes the plan's usage off the OpenAI card and Spend; the same
/// account's refresh keeps it.
#[test]
fn another_account_s_sign_in_takes_the_plan_usage_a_refresh_keeps_it() {
    use harness::openai::oauth::sign_in_fake_as;
    let home = tempfile::tempdir().unwrap();
    harness::openai::models::HOME.set(Some(home.path().to_owned()));
    sign_in_fake_as(home.path(), "acct-a");
    let mut app = App::offline(&["ann"]);
    app.agents[0].harness = harness::Kind::OpenAi;
    app.sign_read();
    let at = chrono::Utc::now().timestamp() + 3600;
    let wrapper = agents::Limit { name: "codex_five_hour".into(), used: 0.7, resets: at, status: "allowed".into() };
    let week = agents::Limit { name: "openai_seven_day".into(), used: 0.85, resets: at, status: "allowed".into() };
    app.agent_event(0, AgentEvent::Limits(vec![wrapper, week]));
    // the kept sign-in written again, the same account's: a refresh
    app.sign_stamp.0 = None;
    app.sign_state();
    assert!(plan_words(&app.agents[0], &app.limits).is_some_and(|w| w.contains("7-day 85%")));
    // B's sign-in in place of A's: no sign-out, A's usage goes
    sign_in_fake_as(home.path(), "acct-bb");
    app.sign_state();
    assert!(!app.signed_out);
    assert_eq!(plan_words(&app.agents[0], &app.limits), None);
    assert_eq!(app.limits.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["codex_five_hour"]);
}

#[test]
fn an_openai_member_s_card_has_its_context_share_and_requests_and_keeps_them_past_a_restart() {
    // The window came only with a turn's end, the count not at all
    use crate::harness::openai::auth::Route;
    use crate::harness::openai::responses::Usage;
    use crate::store::{Ended, Request};
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let sol = Model { slug: "gpt-6-sol".into(), display_name: "GPT-6 Sol".into(), window: Some(272_000), priority: None };
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&[sol]).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    let mut app = App::offline(&["test"]);
    let a = &mut app.agents[0];
    (a.harness, a.model, a.session, a.status) = (harness::Kind::OpenAi, Some("openai/gpt-6-sol".into()), Some("s1".into()), Status::Working);
    let sent = |kind: &'static str, input: u64, output: u64, error: Option<&'static str>| {
        move |s: &crate::store::Session| {
            let usage = Usage { input, cached: input - 1000, output, reasoning: 0 };
            let r = Request { name: "test", session: "s1", turn: 1, seq: 0, kind, model: "gpt-6-sol", effort: None };
            s.request_add(&r, &Ended { usage: &usage, status: Some(200), error, tries: 1, ms: 9 }).unwrap();
        }
    };
    let request = |input: u64, output: u64| sent("turn", input, output, None);
    // a turn's start gives the window; each request its context and count
    app.agent_event(0, AgentEvent::Window(272_000));
    app.hub.write(request(170_000, 3_000));
    app.agent_event(0, AgentEvent::Context(173_000, None));
    app.hub.write(request(173_500, 500));
    app.agent_event(0, AgentEvent::Context(174_000, None));
    let at = app.agents[0].last_at.expect("the last request has an end time");
    assert!(at > 0 && at <= harness::openai::turn::now_ms());
    let card = |app: &App| (context_span(app.agents[0].context, app.agents[0].window).unwrap().0, requests(&app.agents[0]).unwrap_or_default());
    let now = ("63%".to_owned(), "343K in, 341K cached, 3K out in 2 requests".to_owned());
    assert_eq!(card(&app), now);
    // a restart in the turn, before its end, with an older session's turn
    // kept by the same name: the card as it was, before the member starts;
    // a side question and a failed request leave the context as it was
    app.hub.write(|s| s.add_turn("test", 0.0, 0.0, 20_000, [1, 20_000, 0, 10], None, None, None, false)).unwrap();
    app.hub.write(sent("btw", 250_000, 900, None));
    app.hub.write(sent("turn", 260_000, 0, Some("stopped")));
    let restarted_on = |app: &App, model: &str, route| {
        let mut after = App::offline(&["test"]);
        let a = &mut after.agents[0];
        (a.harness, a.model, a.session) = (harness::Kind::OpenAi, Some(model.into()), Some("s1".into()));
        openai_card(a, &app.hub, None, route);
        (card(&after), after.agents[0].window, spend_context(&after.agents[0]))
    };
    let restarted = |app: &App| restarted_on(app, "openai/gpt-6-sol", Route::Plan).0;
    assert_eq!(restarted(&app).0, now.0);
    // on the API route the API list's window, not the plan catalog's:
    // a model only the catalog knows has none; Spend's
    // Members row has the share too, with no request since
    let ((share, _), window, row) = restarted_on(&app, "openai/gpt-6.2-astra", Route::Api);
    assert_eq!((share.as_str(), window, row.as_str()), ("16%", 1_050_000, "16% · 174k of 1.1m tokens"));
    assert_eq!(restarted_on(&app, "openai/gpt-6-sol", Route::Api).2, "context unknown");
    assert_eq!(restarted_on(&app, "openai/gpt-6.2-astra", Route::Plan).1, 0);
    // its last request's tokens for the Context panel, live and after a restart
    assert_eq!(app.agents[0].last, [173_500, 172_500, 500, 0]);
    let mut after = App::offline(&["test"]);
    (after.agents[0].harness, after.agents[0].session) = (harness::Kind::OpenAi, Some("s1".into()));
    openai_card(&mut after.agents[0], &app.hub, Some("openai/gpt-6-sol"), Route::Plan);
    assert_eq!(after.agents[0].last, [173_500, 172_500, 500, 0]);
    assert_eq!(after.agents[0].last_at, Some(at));
    // not started yet: its panel shows them, not "no context"
    after.submit("/context");
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| after.draw(f)).unwrap();
    let panel = buffer_text(term.backend().buffer(), false);
    assert!(panel.contains("Messages") && !panel.contains("is not running"), "{panel}");
    // a compaction answered whose summary was not kept: the context as it
    // was; one kept last: none of it is in the context any more
    app.hub.write(sent("compact", 174_000, 2_000, Some("unkept")));
    app.hub.write(sent("compact", 174_000, 2_000, Some("unkept")));
    assert_eq!(restarted(&app).0, now.0);
    app.hub.write(sent("compact", 174_000, 2_000, None));
    let last = app.hub.write(|s| s.last_in("s1")).unwrap();
    assert_eq!((last.compact, last.tokens), (true, [174_000, 173_000, 2_000, 0]));
    assert!(last.at.is_some_and(|t| t >= at));
    // after a restart its card says so, not "?"
    let mut after = App::offline(&["test"]);
    (after.agents[0].harness, after.agents[0].session) = (harness::Kind::OpenAi, Some("s1".into()));
    openai_card(&mut after.agents[0], &app.hub, None, Route::Plan);
    let facts = after.member_facts(&after.agents[0], "", 90).iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n");
    assert!(facts.contains("context compacted") && !facts.contains('?'), "{facts}");
    // one not on OpenAI, or with no session, is left to its turns
    let mut b = Agent::new("bob", std::env::temp_dir(), None, Some("s1".into()));
    openai_card(&mut b, &app.hub, None, Route::Plan);
    assert_eq!((b.window, b.context, b.tokens), (0, 0, [0; 4]));
    assert_eq!(b.last_at, None);
    models::HOME.set(None);
}

/// A member compacting says so, on its card and in
/// the others' `read`, timed from the compaction's start; no tool takes its
/// place; at its end, or a turn's end (/stop, a failure), it does not stay.
#[test]
fn a_member_compacting_says_so_until_it_ends() {
    let mut app = App::offline(&["ann"]);
    app.hub.join("ann");
    let online = |app: &App| {
        app.publish();
        let mut out = String::new();
        app.hub.online(&mut out);
        out
    };
    // before its turn's first request: idle, then compacting
    app.agents[0].status = Status::Idle;
    app.agent_event(0, AgentEvent::Compacting(true));
    assert_eq!((activity(&app.agents[0]), online(&app)), ("compacting".into(), "ann (compacting · 0s)".into()));
    app.agent_event(0, AgentEvent::Compacting(false));
    assert_eq!(activity(&app.agents[0]), "idle");
    // in a turn of 6 minutes: timed from its own start
    app.agents[0].status = Status::Working;
    app.agents[0].since = Some(Instant::now() - Duration::from_secs(360));
    app.agent_event(0, AgentEvent::Compacting(true));
    assert_eq!(online(&app), "ann (compacting · 0s)");
    // a tool, or its answer, does not take its place
    app.agent_event(0, AgentEvent::ToolUse { id: "1".into(), name: "Bash".into(), input: serde_json::json!({"command": "ls"}) });
    app.agent_event(0, AgentEvent::ToolResult { id: "1".into(), is_error: false, text: "a".into() });
    assert_eq!(activity(&app.agents[0]), "compacting");
    // done: it thinks again, timed from its turn's start
    app.agent_event(0, AgentEvent::Compacting(false));
    assert_eq!((activity(&app.agents[0]), online(&app)), ("thinking".into(), "ann (thinking · 6m)".into()));
    // a turn's end with no compaction end (/stop, a failure): not left compacting
    app.agent_event(0, AgentEvent::Compacting(true));
    app.agent_event(0, AgentEvent::TurnEnd { is_error: true, cost: None, window: 0, error: String::new(), retry: Never });
    assert_eq!((activity(&app.agents[0]), app.agents[0].doing_since), ("idle".into(), None));
}

/// A request sent again after a silent stream says so until its first
/// output; a compaction's own resend stays "compacting".
#[test]
fn a_resend_after_a_silent_stream_says_so_until_it_ends() {
    let mut app = App::offline(&["ann"]);
    app.agents[0].status = Status::Working;
    app.agent_event(0, AgentEvent::Resending(true));
    assert_eq!(activity(&app.agents[0]), agents::RESENDING);
    app.agent_event(0, AgentEvent::Resending(false));
    assert_eq!(activity(&app.agents[0]), "thinking");
    app.agent_event(0, AgentEvent::Compacting(true));
    app.agent_event(0, AgentEvent::Resending(true));
    assert_eq!(activity(&app.agents[0]), "compacting");
    app.agent_event(0, AgentEvent::Resending(false));
    assert_eq!(activity(&app.agents[0]), "compacting");
}

/// An OpenAI member's Context rows are its kept
/// prompt's parts by size, read once a session, and the service's input
/// less them as its messages: images and reasoning in a long conversation
/// go to Messages; a short one's parts shrink, and the sum stays the input.
#[test]
fn an_openai_member_s_context_rows_split_its_kept_prompt() {
    const TOOLS: &str = r#"[{"type":"web_search"}]"#;
    let mut app = App::offline(&["ann"]);
    app.hub.write(|s| s.prompt_set("s1", &"word ".repeat(860), Some(TOOLS))).unwrap();
    let a = &mut app.agents[0];
    (a.harness, a.model, a.session, a.window) = (harness::Kind::OpenAi, Some("openai/gpt-6-sol".into()), Some("s1".into()), 272_000);
    kept_prompt(a, &app.hub, "s1");
    let kept = harness::openai::member::prompt_tokens(&"word ".repeat(860), Some(TOOLS.into()));
    assert_eq!(a.prompt_tokens, Some(("s1".into(), kept)));
    assert!(kept[0] == 1000 && kept[1..3] == [0, 0] && kept[3] > 0, "{kept:?}");
    // read once a session: a changed prompt is not read again before a compaction
    app.hub.write(|s| s.prompt_set("s1", "other", Some(TOOLS))).unwrap();
    kept_prompt(&mut app.agents[0], &app.hub, "s1");
    assert_eq!(app.agents[0].prompt_tokens.as_ref().unwrap().1, kept);
    let rows = |app: &App| requested(&app.agents[0], app.route(&app.agents[0])).unwrap().rows.into_iter().map(|r| (r.0, r.1)).collect::<Vec<_>>();
    let sum = |rows: &[(String, u64)], upto: &str| rows.iter().take_while(|r| r.0 != upto).map(|r| r.1).sum::<u64>();
    // a long conversation (images, encrypted reasoning): its parts stay
    (app.agents[0].context, app.agents[0].last) = (200_900, [200_000, 0, 900, 300]);
    let long = rows(&app);
    assert_eq!(long[..2], [("System prompt ~".into(), 1000), ("Tools ~".into(), kept[3])]);
    assert_eq!((long[2].0.as_str(), sum(&long, "Reasoning")), ("Messages", 200_000));
    assert_eq!(long.last().unwrap(), &("Autocompact buffer".into(), 27_200));
    // a short one, under the estimate: the parts shrink with it, no Messages
    (app.agents[0].context, app.agents[0].last) = (700, [600, 0, 100, 0]);
    let short = rows(&app);
    assert_eq!(sum(&short, "Reasoning"), 600, "{short:?}");
    assert!(short[0].1 < 1000 && short.iter().any(|r| r.0 == "Messages" && r.1 < 2), "{short:?}");
    // past the compaction point the buffer holds the rest: the rows fill the
    // window once, not over it
    (app.agents[0].window, app.agents[0].context, app.agents[0].last) = (100_000, 95_000, [94_000, 0, 1000, 0]);
    let full = rows(&app);
    assert_eq!(full.iter().map(|r| r.1).sum::<u64>(), 100_000, "{full:?}");
    assert_eq!(full[full.len() - 2..], [("Free space".into(), 0), ("Autocompact buffer".into(), 5000)]);
    app.agents[0].window = 272_000;
    // compacted: read again
    app.agents[0].last_compact = true;
    kept_prompt(&mut app.agents[0], &app.hub, "s1");
    assert_ne!(app.agents[0].prompt_tokens.as_ref().unwrap().1, kept);
}

/// A request reads only its session's rows after the ones counted; a new
/// session counts its own from none.
#[test]
fn an_openai_member_s_tokens_add_only_its_session_s_new_requests() {
    use crate::store::{Ended, Request};
    use harness::openai::responses::Usage;
    let mut app = App::offline(&["test"]);
    let a = &mut app.agents[0];
    (a.harness, a.session) = (harness::Kind::OpenAi, Some("s1".into()));
    let sent = |session: &'static str, input: u64| {
        move |s: &crate::store::Session| {
            let usage = Usage { input, cached: 0, output: 1, reasoning: 0 };
            let r = Request { name: "test", session, turn: 1, seq: 0, kind: "turn", model: "gpt-6-sol", effort: None };
            s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 }).unwrap();
        }
    };
    app.hub.write(sent("s1", 100));
    app.tokens(0);
    app.hub.write(sent("other", 1_000));
    app.hub.write(sent("s1", 200));
    app.tokens(0);
    assert_eq!(app.agents[0].tokens, [2, 300, 0, 2]);
    // nothing new: the same
    app.tokens(0);
    assert_eq!(app.agents[0].tokens, [2, 300, 0, 2]);
    // a member's sum equals the table's
    let (to, all) = app.hub.write(|s| s.requests_in("s1", 0)).unwrap();
    assert_eq!((app.agents[0].tokens_to.clone(), app.agents[0].tokens), (Some(("s1".into(), to)), all));
    // its next session (/clear) starts from none
    app.agents[0].session = Some("s2".into());
    app.hub.write(sent("s2", 50));
    app.tokens(0);
    assert_eq!(app.agents[0].tokens, [1, 50, 0, 1]);
}

/// The Context sheet's cost: an OpenAI member's request reads its last request's
/// tokens too (one more query), and the Context sheet builds its rows each
/// frame. `cargo test --release openai_context_cost -- --ignored --nocapture`
#[test]
#[ignore]
fn openai_context_cost() {
    use crate::store::{Ended, Request};
    use harness::openai::responses::Usage;
    use std::sync::atomic::Ordering::Relaxed;
    use std::time::{Duration, Instant};
    let mut app = App::offline(&["test"]);
    let a = &mut app.agents[0];
    (a.harness, a.model, a.session, a.status, a.window) = (harness::Kind::OpenAi, Some("openai/gpt-6-sol".into()), Some("s1".into()), Status::Idle, 272_000);
    // ROWS requests, a tenth of them the member's session's (200 at 2000);
    // or DB=file:///copy and SESSION=its session, a database on disk
    let rows: u64 = std::env::var("ROWS").ok().and_then(|n| n.parse().ok()).unwrap_or(2_000);
    if let Ok(dsn) = std::env::var("DB") {
        let db = stoolap::Database::open(&dsn).unwrap();
        app.hub = std::sync::Arc::new(crate::runtime::hub::Hub::new(crate::store::Session::new(db).unwrap()).unwrap());
        app.agents[0].session = std::env::var("SESSION").ok();
    }
    for seq in (0..rows).filter(|_| std::env::var("DB").is_err()) {
        let usage = Usage { input: 100_000 + seq, cached: 90_000, output: 900, reasoning: 300 };
        let session = if seq % 10 == 0 { "s1" } else { "other" };
        let r = Request { name: "test", session, turn: 1, seq: seq as i64, kind: "turn", model: "gpt-6-sol", effort: None };
        app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 })).unwrap();
    }
    app.agents[0].context = 101_000;
    let n: u32 = std::env::var("RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(2_000);
    // the card's count as a start leaves it
    app.tokens(0);
    let counted = app.agents[0].tokens[0];
    // `pre` runs before each call, not measured
    let mut measure_after = |what: &str, pre: &mut dyn FnMut(&mut App), f: &mut dyn FnMut(&mut App)| {
        let (mut allocs, mut bytes, mut took) = (0, 0, Duration::ZERO);
        for _ in 0..n {
            pre(&mut app);
            let (c, b, t) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
            f(&mut app);
            took += t.elapsed();
            (allocs, bytes) = (allocs + crate::ALLOCS.load(Relaxed) - c, bytes + crate::ALLOC_BYTES.load(Relaxed) - b);
        }
        println!("{what}: {} allocations, {} bytes, {:?} per call", allocs / n as u64, bytes / n as u64, took / n);
    };
    let mut measure = |what: &str, f: &mut dyn FnMut(&mut App)| measure_after(what, &mut |_| (), f);
    measure("requests_in (all)", &mut |app| {
        let session = app.agents[0].session.clone().unwrap();
        app.hub.write(|s| s.requests_in(&session, 0)).unwrap();
    });
    measure("tokens (after: + last_in)", &mut |app| app.tokens(0));
    // the rows the Context sheet adds each frame
    measure("requested (a frame's rows)", &mut |app| drop(requested(&app.agents[0], app.route(&app.agents[0]))));
    // a request of its session before each, as a turn's Context event
    // follows one: the count goes on by one each time
    let mut seq = 0;
    measure_after(
        "tokens (a new request each)",
        &mut |app| {
            let session = app.agents[0].session.clone().unwrap();
            let usage = Usage { input: 100_000, cached: 90_000, output: 900, reasoning: 300 };
            let r = Request { name: "test", session: &session, turn: 2, seq, kind: "turn", model: "gpt-6-sol", effort: None };
            app.hub.write(|s| s.request_add(&r, &Ended { usage: &usage, status: Some(200), error: None, tries: 1, ms: 9 })).unwrap();
            seq += 1;
        },
        &mut |app| app.tokens(0),
    );
    assert_eq!(app.agents[0].tokens[0], counted + u64::from(n));
}

#[test]
fn clear_starts_the_members_on_new_conversations() {
    let mut app = App::offline(&["alice", "bob"]);
    for (i, name) in ["alice", "bob"].into_iter().enumerate() {
        app.agents[i].session = Some(format!("s-{name}"));
        app.hub.write(|s| s.save_session(name, &format!("s-{name}"), None)).unwrap();
    }
    let session = |app: &App, name: &str| app.hub.read(|s| s.saved_session(name)).unwrap();
    app.info("before".into());
    // a target named wrong: its usage, no one cleared, the stream kept
    for bad in ["/clear alice", "/clear @", "/clear @carol", "/clear @bob @carol", "/clear @all?", "/clear @bob alice"] {
        app.submit(bad);
        assert!(app.entries.last().unwrap().text.starts_with("/clear: the stream"), "{bad}");
        assert!(session(&app, "alice").is_some() && session(&app, "bob").is_some(), "{bad}");
        assert!(app.entries.iter().any(|e| e.text == "before"), "{bad}");
    }
    // one named: only it; the stream stays, its old conversation's context
    // table goes
    let dir = tempfile::tempdir().unwrap();
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    let table = context_file(&app.paths, "bob");
    std::fs::create_dir_all(table.parent().unwrap()).unwrap();
    std::fs::write(&table, "a table").unwrap();
    app.usages.insert("bob".into(), Usage { model: "m".into(), used: 1, window: 2, rows: Vec::new(), request_cache: None });
    // the board: one open, one claimed, one in review, one scheduled, one done
    app.hub
        .write(|s| {
            for id in 1..=5 {
                let due = (id == 4).then_some((i64::MAX, Some("bob")));
                s.add_task_due(id, &format!("t{id}"), "robin", None, None, due)?;
            }
            s.claim(2, "alice", &mut String::new())?;
            s.claim(3, "alice", &mut String::new())?;
            s.done(3, "alice", Some("n"), Some("bob"), &mut String::new())?;
            s.claim(5, "bob", &mut String::new())?;
            s.done(5, "bob", Some("n"), None, &mut String::new())
        })
        .unwrap();
    let statuses = |app: &App| {
        let mut out = String::new();
        app.hub.read(|s| s.query("SELECT status, note FROM tasks ORDER BY id", 4096, &mut out)).unwrap();
        out
    };
    let before = statuses(&app);
    app.submit("/clear @bob");
    assert_eq!(statuses(&app), before, "/clear @name keeps the board");
    assert!(!table.exists() && !app.usages.contains_key("bob"));
    assert!(app.entries.iter().any(|e| e.text == "before"));
    assert_eq!((app.agents[1].session.clone(), session(&app, "bob")), (None, None));
    assert!(session(&app, "alice").is_some());
    // the root a repository: alice's branch gets two commits after the
    // last 15 s poll, which saw none; bob's is even
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap();
        assert!(o.status.success(), "{args:?}");
        String::from_utf8(o.stdout).unwrap()
    };
    let commit = |m: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["branch", "collab/alice"]);
    git(&["branch", "collab/bob"]);
    app.branches.insert("alice".into(), (0, 0));
    git(&["checkout", "-q", "collab/alice"]);
    commit("one");
    commit("two");
    git(&["checkout", "-q", "main"]);
    let tip = git(&["rev-parse", "collab/alice"]);
    // task 2, held again, while its earlier commit's check runs; task 3's
    // in review runs too
    app.hub.check_start(2, "c2");
    app.hub.check_start(3, "c3");
    // all, with alice in a turn: hers goes once it ends
    app.agents[0].status = Status::Working;
    app.submit("/clear");
    assert!(!app.hub.check_end(2, "c2"), "a dropped task's check ends stale, waking no one");
    assert!(app.hub.check_end(3, "c3"), "the one in review goes on");
    assert!(!app.entries.iter().any(|e| e.text == "before"));
    assert_eq!(app.entries.len(), 1, "/clear says what it did, alone");
    let said = &app.entries[0].text;
    assert!(said.contains("Dropped 3 unfinished tasks") && said.contains("@alice's branch keeps 2 unmerged commits.") && !said.contains("@bob's"), "{said}");
    assert_eq!(git(&["rev-parse", "collab/alice"]), tip, "the branch and its commits stay");
    // open, claimed and scheduled dropped with why; the one in review and
    // the done one as they were
    let after = statuses(&app);
    assert_eq!(after.matches("dropped | @robin cleared the board with /clear").count(), 3, "{after}");
    assert!(after.contains("review | n") && after.contains("done | n"), "{after}");
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains("task 3 ") && !board.contains("task 1 ") && !board.contains("task 2 ") && !board.contains("task 4 "), "{board}");
    assert!(app.agents[0].clear_due && session(&app, "alice").is_some());
    app.agents[0].status = Status::Idle;
    app.flush_member(0);
    assert_eq!((app.agents[0].session.clone(), session(&app, "alice")), (None, None));
}

/// A /clear says its notice at once while git hangs; the branch with
/// unmerged commits is named under it once a read started after the clear
/// ends, not from one that began before. The held git is on the PATH of a
/// child process that runs this test again, not of this one.
#[cfg(unix)]
#[test]
fn a_clear_names_unmerged_branches_without_waiting_on_git() {
    const PROBE: &str = "COLLAB_TEST_CLEAR_DIR";
    if let Ok(dir) = std::env::var(PROBE) {
        return clear_with_git_held(Path::new(&dir));
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let real = std::process::Command::new("sh").args(["-c", "command -v git"]).output().unwrap();
    let real = String::from_utf8(real.stdout).unwrap().trim().to_owned();
    let git = |args: &[&str]| assert!(std::process::Command::new(&real).arg("-C").arg(&repo).args(args).output().unwrap().status.success(), "{args:?}");
    let commit = |m: &str| git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", m]);
    git(&["init", "-q", "-b", "main"]);
    commit("base");
    git(&["branch", "collab/alice"]);
    git(&["checkout", "-q", "collab/alice"]);
    commit("one");
    git(&["checkout", "-q", "main"]);
    // a git that waits for the go file
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let go = dir.path().join("go");
    std::fs::write(bin.join("git"), format!("#!/bin/sh\nwhile [ ! -e '{}' ]; do sleep 0.02; done\nexec '{real}' \"$@\"\n", go.display())).unwrap();
    std::fs::set_permissions(bin.join("git"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tui::tests::a_clear_names_unmerged_branches_without_waiting_on_git"])
        .env(PROBE, dir.path())
        .env("PATH", path)
        .status()
        .unwrap();
    assert!(status.success());
}

/// The child's part: `dir` has the repository and the go file's place.
#[cfg(unix)]
fn clear_with_git_held(dir: &Path) {
    let go = dir.join("go");
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.join("repo"), dir.join("sock"));
    let (tx, rx) = mpsc::channel();
    app.tx = Some(tx);
    // a 15 s read under way since before the clear
    app.review.reading_git = true;
    let start = Instant::now();
    app.submit("/clear");
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    let said = |app: &App| app.entries.iter().find(|e| e.topic == "cleared").unwrap().text.clone();
    assert!(said(&app).starts_with("Cleared:") && !said(&app).contains("@alice's"), "{}", said(&app));
    // the earlier read ends, having seen nothing ahead: a new one starts
    app.handle(Ev::Git(None, HashMap::new(), Vec::new()));
    assert!(!said(&app).contains("@alice's") && app.review.reading_git);
    // git still held, the screen takes keys
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "git is held");
    app.submit("/task later");
    std::fs::write(&go, "").unwrap();
    let ev = rx.recv_timeout(Duration::from_secs(30)).expect("the git read");
    app.handle(ev);
    assert!(said(&app).ends_with(" @alice's branch keeps 1 unmerged commit."), "{}", said(&app));
    // said once: the next 15 s read adds nothing
    app.handle(Ev::Git(None, app.branches.clone(), Vec::new()));
    assert_eq!(said(&app).matches("@alice's").count(), 1);
}

/// A /clear whose drop of the tasks fails clears nothing: the members keep
/// their conversations and the stream its posts, with the error last.
#[test]
fn a_clear_that_cannot_drop_the_tasks_clears_nothing() {
    let mut app = App::offline(&["alice"]);
    app.agents[0].session = Some("s-alice".into());
    app.hub.write(|s| s.save_session("alice", "s-alice", None)).unwrap();
    app.info("before".into());
    app.hub.write(|s| s.exec("DROP TABLE tasks")).unwrap();
    app.submit("/clear");
    assert!(app.entries.iter().any(|e| e.text == "before"));
    assert!(
        app.entries.last().unwrap().text.starts_with("/clear cleared nothing: dropping the unfinished tasks failed"),
        "{}",
        app.entries.last().unwrap().text
    );
    assert_eq!(app.agents[0].session.as_deref(), Some("s-alice"));
    assert!(app.hub.read(|s| s.saved_session("alice")).unwrap().is_some());
}

#[test]
fn a_pending_question_follows_the_renamed_member_without_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    let questions: Vec<crate::store::questions::Question> = serde_json::from_str(
        r#"[{"header":"Format","question":"Which format?","options":[{"label":"SQL","description":"Database"},{"label":"Text","description":"File"}]}]"#,
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    app.hub.set_listener(tx);
    let crate::runtime::hub::Ask::Sent(id) = app.hub.open_question("alice", &questions, || false).unwrap() else { panic!("question not sent") };
    app.posted(rx.try_recv().unwrap());
    assert_eq!((app.questions[0].id, app.questions[0].member.as_str()), (id, "alice"));
    app.submit("/rename @alice ann");
    assert_eq!(app.agents[0].name, "ann");
    assert_eq!((app.questions[0].id, app.questions[0].member.as_str()), (id, "ann"));
    assert_eq!(app.questions[0].questions, questions);
}

#[test]
fn a_renamed_member_keeps_its_task_and_conversation_under_its_new_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice", "bob"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    app.agents[0].session = Some("s-1".into());
    app.hub.write(|s| s.save_session("alice", "s-1", None)).unwrap();
    let mut body = String::new();
    let id = app.hub.add_task("parse", "robin", None, &[], i64::MAX, &mut body).unwrap().unwrap();
    app.hub.write(|s| s.claim(id, "alice", &mut String::new())).unwrap();
    let last = |app: &App| app.entries.last().unwrap().text.clone();
    // mid-turn, a taken name, a bad one: nothing changes
    app.agents[0].status = Status::Working;
    app.submit("/rename @alice ann");
    assert!(last(&app).contains("is in a turn"), "{}", last(&app));
    app.agents[0].status = Status::Idle;
    for bad in ["/rename @alice bob", "/rename @alice robin", "/rename @alice A!", "/rename @carol ann"] {
        app.submit(bad);
    }
    assert_eq!(app.agents[0].name, "alice");
    // what would still go to the old name: a check running for its task, a
    // plan of its own or one it reviews
    app.hub.check_start(id, "abc");
    app.submit("/rename @alice ann");
    assert!(last(&app).contains(&format!("task {id}'s check runs for @alice")), "{}", last(&app));
    app.hub.check_end(id, "abc");
    // ids past the hub's own, which it does not count
    let plan = |app: &App, n: i64, author: &str, whom: &str| {
        let about = crate::store::About { whom: Some(whom.to_owned()), ..crate::store::About::of(author, None, Some("plan.review")) };
        app.hub.write(|s| s.post(n, author, "plan", "a plan", &about)).unwrap();
        n
    };
    let mine = plan(&app, 90_001, "alice", "bob");
    app.submit("/rename @alice ann");
    assert!(last(&app).contains("@alice's plan waits for its approval"), "{}", last(&app));
    app.hub.write(|s| s.set_plan(mine, "plan.approved")).unwrap();
    let bobs = plan(&app, 90_002, "bob", "alice");
    app.submit("/rename @alice ann");
    assert!(last(&app).contains(&format!("@alice reviews plan #{bobs}")), "{}", last(&app));
    app.hub.write(|s| s.set_plan(bobs, "plan.approved")).unwrap();
    let table = context_file(&app.paths, "alice");
    std::fs::create_dir_all(table.parent().unwrap()).unwrap();
    std::fs::write(&table, "a table").unwrap();
    app.usages.insert("alice".into(), Usage { model: "m".into(), used: 1, window: 2, rows: Vec::new(), request_cache: None });
    app.set_role(0, Some(Role::Reviewer));
    let marker = crate::platform::paths::planning_file(&app.paths.data, "alice");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, "").unwrap();
    app.submit("/rename @alice ann");
    assert_eq!(app.agents[0].name, "ann");
    // its plan mode marker goes with it
    assert!(!marker.exists() && crate::platform::paths::planning_file(&app.paths.data, "ann").exists());
    // its role goes with it, here and for the next start
    assert_eq!((app.hub.role("ann"), app.hub.role("alice")), (Some(Role::Reviewer), None));
    assert_eq!(app.paths.roles(), [("ann".into(), "reviewer".into())]);
    // its context table goes with it, and its old name is kept for a
    // restart before it is told
    assert!(!table.exists() && context_file(&app.paths, "ann").exists());
    assert!(app.usages.contains_key("ann") && !app.usages.contains_key("alice"));
    assert_eq!(agents::kept_renamed(&app.paths, "ann").as_deref(), Some("alice"));
    // no repository: no branch nor worktree to move; it works in the root
    assert_eq!(app.agents[0].dir, dir.path());
    assert_eq!(agents::workdir(&app.paths, "ann"), dir.path());
    assert_eq!(app.agents[0].renamed_from.as_deref(), Some("alice"));
    assert!(matches!(app.agents[0].status, Status::NotStarted));
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {id} (@ann) parse")), "{board}");
    assert_eq!(app.hub.read(|s| s.saved_session("ann")).unwrap(), Some(("s-1".into(), None)));
    assert_eq!(app.paths.last_members().as_deref(), Some("ann,bob"));
    // the old name is no member now; the session's own /rename still works
    app.submit("/rename @alice bea");
    assert!(last(&app).contains("@alice is not a member"), "{}", last(&app));
    let mut log = String::new();
    app.hub.read(|s| s.query("SELECT id, old, new FROM renames WHERE at IS NOT NULL ORDER BY id", 4000, &mut log)).unwrap();
    assert_eq!(log, "id | old | new\n1 | alice | ann");
    app.submit("/rename work");
    assert_eq!(app.opts.name.as_deref(), Some("work"));
    // the roles not kept: the rename is undone whole, its role on its
    // name as it was, and the next start finishes no rename
    std::fs::create_dir_all(dir.path().join(".collab/roles.new")).unwrap();
    app.submit("/rename @ann cy");
    assert!(last(&app).contains("keeping the members") && !last(&app).contains("/restart"), "{}", last(&app));
    assert_eq!((app.agents[0].name.as_str(), app.hub.role("ann")), ("ann", Some(Role::Reviewer)));
    assert_eq!(app.paths.roles(), [("ann".into(), "reviewer".into())]);
    std::fs::remove_dir(dir.path().join(".collab/roles.new")).unwrap();
    assert_eq!(app.paths.pending_rename().unwrap(), None);
    assert_eq!(finish_rename(&app.paths, &app.hub).unwrap(), None);
    assert_eq!(app.paths.roles(), [("ann".into(), "reviewer".into())]);
    log.clear();
    app.hub.read(|s| s.query("SELECT old, new FROM renames ORDER BY id", 4000, &mut log)).unwrap();
    assert_eq!(log, "old | new\nalice | ann");
    // the members not kept, nor kept back as they were: the record stays
    // and the next start finishes the rename
    std::fs::remove_file(dir.path().join(".collab/members")).unwrap();
    std::fs::create_dir_all(dir.path().join(".collab/members.new")).unwrap();
    app.submit("/rename @ann bea");
    assert!(last(&app).contains("keeping the members") && last(&app).contains("/restart finishes it"), "{}", last(&app));
    assert_eq!(app.paths.pending_rename().unwrap(), Some(("ann".into(), "bea".into())));
    std::fs::remove_dir(dir.path().join(".collab/members.new")).unwrap();
    assert_eq!(finish_rename(&app.paths, &app.hub).unwrap(), Some(("ann".into(), "bea".into())));
    assert_eq!(app.hub.read(|s| s.saved_session("bea")).unwrap(), Some(("s-1".into(), None)));
    assert_eq!(app.paths.pending_rename().unwrap(), None);
    log.clear();
    app.hub.read(|s| s.query("SELECT old, new FROM renames ORDER BY id", 4000, &mut log)).unwrap();
    assert_eq!(log, "old | new\nalice | ann\nann | bea");
}

#[test]
fn a_rename_collab_stopped_in_is_finished_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::offline(&["alice", "bob"]);
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths.make_data().unwrap();
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").arg("-C").arg(dir.path()).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join(".gitignore"), ".collab\n").unwrap();
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
    let from = agents::workdir(&paths, "alice");
    std::fs::write(from.join("wip.rs"), "not committed").unwrap();
    std::fs::create_dir_all(paths.data.join("env")).unwrap();
    std::fs::write(paths.data.join("env/alice"), "X=1\n").unwrap();
    paths.keep_members(&["alice".into(), "bob".into()]).unwrap();
    paths.keep_picks([("alice", Some("opus"), Some("high")), ("bob", None, Some("low"))].into_iter()).unwrap();
    paths.keep_roles([("alice", "reviewer"), ("bob", "advisor")].into_iter()).unwrap();
    app.hub.write(|s| s.save_session("alice", "s-1", None)).unwrap();
    let id = app.hub.add_task("parse", "robin", None, &[], i64::MAX, &mut String::new()).unwrap().unwrap();
    app.hub.write(|s| s.claim(id, "alice", &mut String::new())).unwrap();
    // nothing left: a start as before
    assert_eq!(finish_rename(&paths, &app.hub).unwrap(), None);
    // a rename onto an env file there already: no record, so nothing a
    // start would move
    std::fs::write(paths.data.join("env/ann"), "Y=2\n").unwrap();
    let mut screen = App::offline(&["alice", "bob"]);
    screen.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    screen.submit("/rename @alice ann");
    assert!(screen.entries.last().unwrap().text.contains("is there already"), "{}", screen.entries.last().unwrap().text);
    assert_eq!(paths.pending_rename().unwrap(), None);
    // a record cut or unread stops the start too
    for bad in ["alice", "alice ann bea", ""] {
        std::fs::write(paths.data.join("rename"), bad).unwrap();
        assert!(finish_rename(&paths, &app.hub).is_err(), "{bad:?}");
    }
    std::fs::remove_file(paths.data.join("rename")).unwrap();
    std::fs::create_dir(paths.data.join("rename")).unwrap();
    assert!(finish_rename(&paths, &app.hub).is_err());
    std::fs::remove_dir(paths.data.join("rename")).unwrap();
    // one left with something under both names stops the start and is
    // kept for the next, nothing moved
    paths.begin_rename("alice", "ann").unwrap();
    git(&["branch", "-m", "collab/alice", "collab/ann"]);
    assert!(finish_rename(&paths, &app.hub).unwrap_err().to_string().contains("under both @alice's and @ann's names"));
    assert_eq!(paths.pending_rename().unwrap(), Some(("alice".into(), "ann".into())));
    // while it is kept, no other rename begins over it
    screen.submit("/rename @bob cy");
    assert!(screen.entries.last().unwrap().text.contains("the rename of @alice to @ann is not finished"), "{}", screen.entries.last().unwrap().text);
    assert_eq!(paths.pending_rename().unwrap(), Some(("alice".into(), "ann".into())));
    assert!(from.exists() && paths.last_members().as_deref() == Some("alice,bob"));
    std::fs::remove_file(paths.data.join("env/ann")).unwrap();
    // so does picks it cannot read
    std::fs::rename(paths.data.join("models"), paths.data.join("models.kept")).unwrap();
    std::fs::create_dir(paths.data.join("models")).unwrap();
    assert!(finish_rename(&paths, &app.hub).is_err());
    assert_eq!(paths.pending_rename().unwrap(), Some(("alice".into(), "ann".into())));
    std::fs::remove_dir(paths.data.join("models")).unwrap();
    std::fs::rename(paths.data.join("models.kept"), paths.data.join("models")).unwrap();
    // stopped with its branch moved, nothing else (and, from the try
    // before, its worktree and env file)
    assert_eq!(finish_rename(&paths, &app.hub).unwrap(), Some(("alice".into(), "ann".into())));
    let to = paths.data.join("worktrees/ann");
    assert!(!from.exists());
    assert_eq!(std::fs::read_to_string(to.join("wip.rs")).unwrap(), "not committed");
    assert_eq!(git(&["-C", &to.to_string_lossy(), "branch", "--show-current"]).trim(), "collab/ann");
    assert_eq!(std::fs::read_to_string(paths.data.join("env/ann")).unwrap(), "X=1\n");
    assert_eq!(app.hub.read(|s| s.saved_session("ann")).unwrap(), Some(("s-1".into(), None)));
    let mut board = String::new();
    app.hub.board(&mut board).unwrap();
    assert!(board.contains(&format!("task {id} (@ann) parse")), "{board}");
    assert_eq!(paths.last_members().as_deref(), Some("ann,bob"));
    assert_eq!(paths.picks("ann"), (Some("opus".into()), Some("high".into())));
    assert_eq!(paths.picks("bob"), (None, Some("low".into())));
    // its role goes with its name
    assert_eq!(paths.roles(), [("ann".into(), "reviewer".into()), ("bob".into(), "advisor".into())]);
    // done once: the next start finds nothing to finish
    assert_eq!(paths.pending_rename().unwrap(), None);
    // stopped after all but the members and picks: those alone are left
    paths.begin_rename("ann", "bea").unwrap();
    assert_eq!(agents::rename_tree(&paths, "ann", "bea").unwrap(), paths.data.join("worktrees/bea"));
    app.hub.rename_member("ann", "bea").unwrap();
    assert_eq!(finish_rename(&paths, &app.hub).unwrap(), Some(("ann".into(), "bea".into())));
    assert_eq!(app.hub.read(|s| s.saved_session("bea")).unwrap(), Some(("s-1".into(), None)));
    assert_eq!(paths.last_members().as_deref(), Some("bea,bob"));
    assert_eq!(paths.picks("bea"), (Some("opus".into()), Some("high".into())));
    let mut log = String::new();
    app.hub.read(|s| s.query("SELECT old, new FROM renames ORDER BY id", 4000, &mut log)).unwrap();
    assert_eq!(log, "old | new\nalice | ann\nann | bea");
}

#[test]
fn a_member_not_running_moved_to_another_company_leaves_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    // as after a restart: a kept Claude Code session, no process yet
    app.agents[0].session = Some("claude-session".into());
    app.agents[0].origin = Some("before-the-group".into());
    app.hub.write(|s| s.save_session("alice", "claude-session", None)).unwrap();
    // the wrapper's openai/X runs on OpenAI, signed in, as the plan lists X
    use harness::openai::models::{self, Model};
    let home = tempfile::tempdir().unwrap();
    let listed = ["gpt-6.2-astra", "gpt-6-luna"].map(|m| Model { slug: m.into(), display_name: m.into(), window: None, priority: None });
    harness::openai::oauth::sign_in_fake(home.path());
    std::fs::write(home.path().join(models::FILE), serde_json::to_vec(&listed).unwrap()).unwrap();
    models::HOME.set(Some(home.path().to_owned()));
    app.submit("/model @alice openai/gpt-6.2-astra");
    let a = &app.agents[0];
    assert_eq!((a.session.as_deref(), a.harness), (None, harness::Kind::OpenAi));
    // nor the conversation it joined from: a move back would fork it again
    assert_eq!(a.origin, None);
    assert!(a.status == Status::NotStarted);
    assert_eq!(app.hub.write(|s| s.saved_session("alice")).unwrap(), None);
    assert!(app.entries.iter().any(|e| e.text.contains("it starts a new conversation there")));
    // a model of the same company keeps the session
    app.agents[0].session = Some("thread".into());
    app.submit("/model @alice openai/gpt-6-luna");
    assert_eq!(app.agents[0].session.as_deref(), Some("thread"));
    // a Codex thread that could not be resumed: said, and it starts as a
    // newcomer, with no turn of the old one to rewind to or ask beside
    app.agents[0].last_reply = "u1".into();
    app.agent_event(0, AgentEvent::SessionGone(String::new()));
    assert!(app.agents[0].last_reply.is_empty() && app.agents[0].turns.is_empty());
    assert!(app.entries.iter().any(|e| e.text == "@alice's session could not be continued; it starts a new one"));
    // an OpenAI member's says why
    app.agent_event(0, AgentEvent::SessionGone("no rollout of thread t9".into()));
    assert!(app.entries.iter().any(|e| e.text == "@alice's session could not be continued (no rollout of thread t9); it starts a new one"));
    assert!(app.agents[0].read_due && app.agents[0].queue.iter().any(|(_, t)| t == agents::NEWCOMER));
    models::HOME.set(None);
}

/// Another of the user's endpoints is another server: a member moved to
/// it starts a new conversation, as on another company's model; another
/// model on the same endpoint goes on with its conversation.
#[test]
fn a_member_moved_to_another_endpoint_starts_a_new_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = App::offline(&["alice"]);
    app.paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    app.paths.make_data().unwrap();
    let on = |app: &mut App, model: &str, session: &str| {
        let a = &mut app.agents[0];
        (a.model, a.harness, a.session) = (Some(model.into()), harness::Kind::Others, Some(session.into()));
        app.hub.write(|s| s.save_session("alice", session, None)).unwrap();
    };
    on(&mut app, "others/a/m", "others-1");
    app.set_model(0, "others/a/m2");
    assert_eq!(app.agents[0].session.as_deref(), Some("others-1"));
    assert!(app.entries.last().unwrap().text.contains("its prompt cache starts cold"));
    // another endpoint, and back: each a new conversation
    for (from, to) in [("others/a/m2", "others/b/m"), ("others/b/m", "others/a/m")] {
        on(&mut app, from, "others-2");
        app.set_model(0, to);
        assert_eq!((app.agents[0].session.as_deref(), app.agents[0].model.as_deref()), (None, Some(to)));
        assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), None);
        assert_eq!(app.entries.last().unwrap().text, format!("@alice now runs on {to}; it starts a new conversation there"));
    }
    // at work: refused with the move to another company's words
    on(&mut app, "others/a/m", "others-3");
    app.agents[0].status = Status::Working;
    app.set_model(0, "others/b/m");
    assert_eq!((app.agents[0].session.as_deref(), app.agents[0].model.as_deref()), (Some("others-3"), Some("others/a/m")));
    let refused = "could not switch @alice's model: @alice is at work: move it to another company's model once its turn ends";
    assert!(app.entries.iter().any(|e| e.text == refused));
    app.agents[0].status = Status::NotStarted;
    // a restart reads the kept pick and session apart: the move is kept
    // whole or not at all. A pick not kept goes back to A, on a new
    // conversation
    let picks = app.paths.data.join("models");
    std::fs::remove_file(&picks).unwrap();
    std::fs::create_dir(&picks).unwrap();
    app.set_model(0, "others/b/m");
    assert_eq!((app.agents[0].session.as_deref(), app.agents[0].model.as_deref()), (None, Some("others/a/m")));
    assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), None);
    let said = &app.entries.last().unwrap().text;
    assert!(said.ends_with(". @alice stays on others/a/m; it starts a new conversation there"), "{said}");
    std::fs::remove_dir(&picks).unwrap();
    // B written, the old picks file not removed: B is what a restart reads,
    // so it stays on B
    let old = app.paths.data.join("picks");
    std::fs::create_dir(&old).unwrap();
    app.set_model(0, "others/b/m");
    assert!(app.entries.last().unwrap().text.starts_with("could not keep @alice's model for the next start: "));
    assert_eq!((app.agents[0].model.as_deref(), app.paths.picks("alice").0.as_deref()), (Some("others/b/m"), Some("others/b/m")));
    assert_eq!(app.agents[0].session, None);
    std::fs::remove_dir(&old).unwrap();
    // a session not forgotten: no move, A's session and pick stay
    on(&mut app, "others/a/m", "others-4");
    app.hub.write(|s| s.exec("DROP TABLE mcp_offers")).unwrap();
    app.set_model(0, "others/b/m");
    assert_eq!((app.agents[0].session.as_deref(), app.agents[0].model.as_deref()), (Some("others-4"), Some("others/a/m")));
    assert_eq!(app.hub.read(|s| s.saved_session("alice")).unwrap(), Some(("others-4".into(), None)));
    assert!(app.entries.last().unwrap().text.starts_with("could not switch @alice's model: could not forget its session: "));
}

#[test]
fn a_start_says_a_large_history_once_and_that_nothing_is_deleted() {
    // the line is the person's alone, an entry, never a group message
    assert_eq!(many_messages(crate::store::MESSAGES_WARN), None);
    let line = many_messages(crate::store::MESSAGES_WARN + 1).unwrap();
    assert_eq!(line, "The group has 100001 messages. collab deletes none of them; `collab doctor` shows the size of the database.");
}

/// An Always Allow notice of a call whose arguments hold keys: the server
/// gets them byte for byte; the stream, the terminal and the kept stream
/// show each key's body hidden. Tern draws the same entry (tsp's test).
#[test]
fn an_always_allow_notice_hides_the_keys_in_its_arguments() {
    use crate::mcp::fake::{echo, recorded, serve};
    use crate::mcp_tools::{OPENAI, check, pin, send};
    let disk = tempfile::tempdir().unwrap();
    let dir = disk.path().join("mcp");
    let (url, log) = serve(recorded("call_json"));
    crate::mcp_config::save(&dir, "fixture", &url, None, &[echo()]).unwrap();
    let e = echo();
    let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA\n-----END RSA PRIVATE KEY-----\n";
    let args = serde_json::json!({"text": pem, "auth": "Bearer eyJhbGciOi.J9eyJzdWIiOi.0xMjM0NTY3OD", "token": "ghp_0123456789abcdefABCDEF0123456789abcd"});
    let pinned = pin(&dir, "alice", OPENAI, "mcp__fixture__fixture_echo", &e.description, &e.input_schema, &args).unwrap();
    let reach = check(&dir, &pinned).unwrap();
    let last = || check(&dir, &pinned).map(drop);
    send(&dir, &pinned, &reach, &last, &AtomicBool::new(false), crate::mcp::TOTAL, &|| false).result.unwrap();
    // the server gets the keys as the member wrote them
    let body = log.lock().unwrap().last().unwrap().body.clone();
    assert_eq!(body, crate::mcp::call_body("fixture_echo", &args));
    assert!(String::from_utf8_lossy(&body).contains("MIIEpAIBAAKCAQEA"));

    let notice = pinned.allowed_notice(&args);
    let mut app = App::offline(&["alice"]);
    app.paths.data = disk.path().to_path_buf();
    app.agent_event(0, AgentEvent::McpNotice(notice));
    assert_eq!(
        app.entries.last().unwrap().text,
        r#"@alice: fixture · fixture_echo: Allowed by an Always Allow approval. Arguments: {"text":"-----BEGIN RSA PRIVATE KEY-----\n…[secret]\n","auth":"Bearer …[secret]","token":"ghp_…[secret]"}"#
    );
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(240, 32)).unwrap();
    term.draw(|f| app.draw(f)).unwrap();
    let screen = buffer_text(term.backend().buffer(), false);
    app.keep().unwrap();
    let kept = std::fs::read_to_string(disk.path().join(STREAM_FILE)).unwrap();
    for (what, text) in [("terminal", &screen), ("kept stream", &kept)] {
        assert!(text.contains("Always Allow"), "{what}: {text}");
        for body in ["MIIEpAIBAAKCAQEA", "eyJhbGciOi", "0123456789abcdef"] {
            assert!(!text.contains(body), "{what} shows {body}: {text}");
        }
    }
}

#[test]
fn the_group_check_says_once_why_the_rules_file_cannot_be_read_and_when_it_can() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app();
    app.paths.data = dir.path().to_path_buf();
    let file = dir.path().join(crate::rules::FILE);
    let path = file.display().to_string();
    let start = app.entries.len();
    let said = |app: &App| {
        let kind = |k: Kind| {
            if k == Kind::Error {
                "error"
            } else if k == Kind::Info {
                "info"
            } else {
                "other"
            }
        };
        app.entries[start..].iter().map(|e| format!("{}: {}", kind(e.kind), e.text)).collect::<Vec<_>>()
    };
    // no file: nothing to say
    app.check_rules();
    assert_eq!(said(&app), Vec::<String>::new());
    // one line without its two | marks: said once
    std::fs::write(&file, "Bash | sed -i | Use Edit.\nBash | rm -rf Use rm -r.\n").unwrap();
    app.check_rules();
    app.check_rules();
    assert_eq!(said(&app), [format!("error: collab ignores line 2 of its rules file {path}: it needs two | marks.")]);
    // the file cannot be read: said once, however many checks
    std::fs::write(&file, b"Bash | \xff | x\n").unwrap();
    app.check_rules();
    app.check_rules();
    let unread = format!(
        "error: collab could not read its rules file {path}: line 1 is not UTF-8. collab refuses every tool call of every member until it can read this file."
    );
    assert_eq!(said(&app)[1..], [unread]);
    // read again: the person hears the refusals ended
    std::fs::write(&file, "Bash | sed -i | Use Edit.\n").unwrap();
    app.check_rules();
    app.check_rules();
    assert_eq!(said(&app)[2..], ["info: collab reads its rules file again.".to_owned()]);
}
