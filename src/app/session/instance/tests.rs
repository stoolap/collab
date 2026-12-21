use super::*;
use crate::app::{FirstCommitDecision, NeedsDecision, SetupDecision, TrustDecision};
use std::{
    fs,
    process::Command,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use tern_sdk::term::Waker;

mod status;

const WAIT: Duration = Duration::from_secs(20);

fn paths() -> (tempfile::TempDir, Paths) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    fs::create_dir(&root).unwrap();
    let root = crate::platform::paths::canonical(&root).unwrap();
    let paths = Paths { data: tmp.path().join("data"), ..Paths::new(root, tmp.path().join("sock")) };
    for args in
        [&["init", "-q"][..], &["config", "user.name", "Test"], &["config", "user.email", "test@example.invalid"], &["config", "commit.gpgSign", "false"]]
    {
        assert!(Command::new("git").current_dir(&paths.root).args(args).status().unwrap().success());
    }
    let launch = serde_json::json!({"mcpServers":{"fixture":{"command":"fixture"}}});
    fs::write(paths.root.join(".mcp.json"), launch.to_string()).unwrap();
    (tmp, paths)
}

fn prepare(paths: &Paths) -> Prepared {
    let opts = Options { model: None, permission_mode: None, human: "person".into(), resume: Vec::new(), name: None, hub: None };
    Instance::prepare(paths.clone(), vec!["ann".into()], opts, true)
}

#[test]
fn force_timeout_keeps_project_owned_until_the_checkpoint_finishes() {
    let (_dir, paths) = paths();
    let (instance, control) = start(&paths);
    let mut started = instance.started.unwrap();
    let server = started.starting.0.take().unwrap();
    let (entered, at_checkpoint) = mpsc::channel();
    let (release, ready) = mpsc::channel();
    let closing = started
        .app
        .begin_close_with(server, move || {
            entered.send(()).unwrap();
            ready.recv_timeout(WAIT).unwrap();
        })
        .unwrap();
    at_checkpoint.recv_timeout(WAIT).unwrap();
    control.0.forced_at.set(Instant::now() - Duration::from_secs(6)).unwrap();
    control.force_stop();
    let error = closing.wait_project(Some(&control)).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert!(server::ProjectOwner::acquire(&paths).is_err());
    release.send(()).unwrap();
    control.wait_for_cleanup();
    assert!(server::ProjectOwner::acquire(&paths).is_ok());
    #[cfg(unix)]
    assert!(!paths.sock.exists());
}

#[test]
fn forced_close_preserves_the_panic_and_timeout_while_checkpoint_owns_the_project() {
    let (_dir, paths) = paths();
    let (entered, at_checkpoint) = mpsc::channel();
    let (release, ready) = mpsc::channel();
    let (started, running) = mpsc::channel();
    let (done, result) = mpsc::channel();
    let project = paths.clone();
    let worker = thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            let (instance, control) = start(&project);
            *control.0.checkpoint.lock().unwrap() = Some(Box::new(move || {
                entered.send(()).unwrap();
                let _ = ready.recv_timeout(WAIT);
            }));
            started.send(control).unwrap();
            instance.started.as_ref().unwrap().app.tx.as_ref().unwrap().send(Ev::RuntimePanic).unwrap();
            let Err(error) = instance.wait() else { panic!("the panicking project reported success") };
            done.send(error).unwrap();
        })
        .unwrap();
    let control = running.recv_timeout(WAIT).unwrap();
    at_checkpoint.recv_timeout(WAIT).unwrap();
    let at = Instant::now();
    control.force_stop();
    let error = result.recv_timeout(Duration::from_secs(7)).unwrap();
    assert!(at.elapsed() >= Duration::from_secs(5));
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    let message = error.to_string();
    assert!(message.contains("did not close within five seconds") && message.contains("fixture runtime panic"), "{message}");
    assert!(server::ProjectOwner::acquire(&paths).is_err());
    release.send(()).unwrap();
    control.wait_for_cleanup();
    worker.join().unwrap();
    assert!(server::ProjectOwner::acquire(&paths).is_ok());
}

/// Start with the three decisions, asking again when one changes the next.
fn start(paths: &Paths) -> (Instance<'static>, Control) {
    let decide = |trust| Decisions { setup: Some(SetupDecision::Claude), first_commit: Some(FirstCommitDecision::Create), trust };
    let Err(error) = prepare(paths).start(InstanceScreen::Plain(decide(None))) else { panic!("the repository's launch file needs trust") };
    let Ok(needed) = error.into_inner().unwrap().downcast::<NeedsDecision>() else { panic!("not a missing decision") };
    let NeedsDecision::Trust(review) = *needed else { panic!("trust comes after the first commit") };
    let review: &'static _ = Box::leak(review);
    let instance = prepare(paths).start(InstanceScreen::Plain(decide(Some(TrustDecision::Trust(review))))).unwrap();
    let control = instance.control();
    (instance, control)
}

#[cfg(unix)]
#[test]
fn normal_and_forced_close_leave_the_other_projects_shell_running() {
    let (_other, other) = paths();
    let (mut b, _) = start(&other);
    for force in [false, true] {
        let (_dir, this) = paths();
        let (mut a, control) = start(&this);
        let local = &mut a.started.as_mut().unwrap().app;
        local.shell("exec sleep 60");
        let local_pid = local.shells[0];
        let peer = b.started.as_mut().unwrap();
        peer.app.shell("while [ ! -e release ]; do sleep 0.02; done; printf 'peer completed'");
        let peer_pid = peer.app.shells[0];
        if force {
            control.force_stop();
        }
        a.stop().unwrap();
        assert!(!crate::platform::proc::group_left(local_pid));
        assert!(crate::platform::proc::group_left(peer_pid));
        let release = other.root.join("release");
        fs::write(&release, "").unwrap();
        let until = Instant::now() + WAIT;
        loop {
            let ev = peer.rx.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap();
            if let Ev::Shell(_, ok, text) = &ev {
                assert!(*ok);
                assert_eq!(text, "peer completed");
                peer.app.handle(ev);
                break;
            }
        }
        fs::remove_file(release).unwrap();
    }
    b.stop().unwrap();
}

#[cfg(unix)]
#[test]
fn two_instances_keep_the_same_members_mcp_calls_and_approvals_separate() {
    use crate::mcp::fake::{ANSWER, gone, local};
    use crate::runtime::{forward, hub::Hub};
    use crate::store::Session;
    use serde_json::{Value, json};

    const NAME: &str = "ann";
    const TOOL: &str = "mcp__collab__local__peek";
    let (_dir, peer) = paths();
    let (b, _) = start(&peer);
    let b_hub = b.started.as_ref().unwrap().app.hub.clone();
    for force in [false, true] {
        let f = local(
            "",
            &format!(
                r#"case "$l" in *'"hold":true'*)
                i=0; while [ ! -e "$1/release" ] && [ "$i" -lt 200 ]; do sleep 0.05; i=$((i+1)); done;; esac; {ANSWER}"#
            ),
        );
        let (_dir, this) = paths();
        let (mut a, control) = start(&this);
        let a_hub = a.started.as_ref().unwrap().app.hub.clone();
        let suffix = usize::from(force);
        let active = format!("active-{suffix}");
        let pending = format!("pending-{suffix}");
        let hold = json!({"hold":true});
        let fast = json!({});
        for hub in [&a_hub, &b_hub] {
            let state = &hub.personal_mcp;
            assert_eq!(hub.read(|s| forward::list(state, s, Some(&f.dir), 0, NAME, hub.stop_flag(), drop)).len(), 1);
            forward::asked(state, NAME, Some(&f.dir), &active, &active, TOOL, &hold).unwrap();
            assert_eq!(forward::answered(state, NAME, &active, Some(&hold)).as_deref(), Some(active.as_str()));
            forward::asked(state, NAME, Some(&f.dir), &pending, &pending, TOOL, &fast).unwrap();
        }
        let call = |hub: &Hub, paths: &Paths, id: &str, args: &Value| {
            let db = hub.read(|s| Session::new(s.database())).unwrap();
            forward::Route::Claude(id.to_owned()).run(hub, &db, &paths.data, Some(&f.dir), NAME, TOOL, args.clone(), &Arc::default())
        };
        thread::scope(|scope| {
            let b_call = scope.spawn(|| call(&b_hub, &peer, &active, &hold));
            f.wait_for("tools/call", 1);
            let b_pid = f.pids()[0].clone();
            let a_call = scope.spawn(|| call(&a_hub, &this, &active, &hold));
            f.wait_for("tools/call", 2);
            let a_pid = f.pids()[1].clone();

            let app = &mut a.started.as_mut().unwrap().app;
            app.submit("/clear");
            assert!(a_call.join().unwrap().1);
            assert!(gone(&a_pid));
            assert_eq!(forward::answered(&a_hub.personal_mcp, NAME, &pending, Some(&fast)), None);
            app.submit("/rename @ann bea");
            assert_eq!(app.agents[0].name, "bea");
            if force {
                control.force_stop();
            }
            a.stop().unwrap();
            assert!(!b_call.is_finished());
            assert!(!gone(&b_pid));

            fs::write(f.seen.path().join("release"), "").unwrap();
            let (result, error, _) = b_call.join().unwrap();
            assert!(!error && result.ends_with(&format!("call 1 of {b_pid}")), "{result}");
            assert_eq!(forward::answered(&b_hub.personal_mcp, NAME, &pending, Some(&fast)).as_deref(), Some(pending.as_str()));
            let (result, error, _) = call(&b_hub, &peer, &pending, &fast);
            assert!(!error && result.ends_with(&format!("call 2 of {b_pid}")), "{result}");
        });
        forward::end_member(&b_hub.personal_mcp, NAME);
    }
    b.stop().unwrap();
}

#[cfg(unix)]
enum PanicAt {
    Runtime,
    Worker,
    Wake,
}

#[cfg(unix)]
fn panic_leaves_the_other_project_running(panic_at: PanicAt) {
    let (_a, a) = paths();
    let (_b, b) = paths();
    let (ready, running) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let peer = thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            let (mut instance, _) = start(&b);
            let started = instance.started.as_mut().unwrap();
            started.app.shell("while [ ! -e release ]; do sleep 0.02; done; printf 'peer completed'");
            ready.send(started.app.shells[0]).unwrap();
            released.recv_timeout(WAIT).unwrap();
            fs::write(b.root.join("release"), "").unwrap();
            for (command, expected) in [(None, "peer completed"), (Some("printf 'peer restarted'"), "peer restarted")] {
                if let Some(command) = command {
                    started.app.shell(command);
                }
                let deadline = Instant::now() + WAIT;
                loop {
                    let ev = started.rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).unwrap();
                    if let Ev::Shell(_, ok, text) = &ev {
                        assert!(*ok);
                        assert_eq!(text, expected);
                        started.app.handle(ev);
                        break;
                    }
                }
            }
            instance.stop().unwrap();
        })
        .unwrap();
    let peer_pid = running.recv_timeout(WAIT).unwrap();
    thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            let (mut instance, control) = start(&a);
            let started = instance.started.as_mut().unwrap();
            started.app.shell("exec sleep 60");
            let local_pid = started.app.shells[0];
            let _tab = match panic_at {
                PanicAt::Wake => {
                    let (input, rx) = mpsc::channel();
                    let (tx, output) = mpsc::channel();
                    let hello = serde_json::json!({"r":"hello","v":1,"term":"collab-web","apc":65536,"credits":8,"cols":100,"features":["send","edit"]});
                    input.send(Some(format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes())).unwrap();
                    let terminal = Memory { input: rx, output: tx, waker: Waker::new().unwrap() };
                    assert!(control.attach(Box::new(terminal), Arc::new(|| panic!("fixture wake panic"))));
                    Some((input, output))
                }
                _ => None,
            };
            let expected = match panic_at {
                PanicAt::Worker => {
                    let _log = started.starting.0.as_ref().unwrap().log.enter();
                    let shared = Arc::new(Mutex::new(()));
                    let locked = shared.clone();
                    let handle = crate::platform::log::spawn(thread::Builder::new().name("fixture".into()), move || {
                        let _guard = locked.lock().unwrap();
                        panic!("fixture worker panic");
                    })
                    .unwrap();
                    let deadline = Instant::now() + WAIT;
                    while !handle.is_finished() {
                        assert!(Instant::now() < deadline);
                        thread::yield_now();
                    }
                    drop(handle);
                    assert!(shared.is_poisoned());
                    "Worker 'fixture' panicked: fixture worker panic"
                }
                PanicAt::Runtime => {
                    started.app.tx.as_ref().unwrap().send(Ev::RuntimePanic).unwrap();
                    "Collab runtime panicked: fixture runtime panic"
                }
                PanicAt::Wake => "Screen wake panicked: fixture wake panic",
            };
            let Err(error) = instance.wait() else { panic!("the panicking project reported success") };
            assert_eq!(error.to_string(), expected);
            assert!(!crate::platform::proc::group_left(local_pid));
            assert!(!a.sock.exists());
            prepare(&a).start(InstanceScreen::Plain(Decisions::default())).unwrap().stop().unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(crate::platform::proc::group_left(peer_pid));
    release.send(()).unwrap();
    peer.join().unwrap();
}

#[cfg(unix)]
#[test]
fn a_runtime_panic_closes_only_its_project() {
    panic_leaves_the_other_project_running(PanicAt::Runtime);
}

#[cfg(unix)]
#[test]
fn a_finished_worker_panic_closes_only_its_project() {
    panic_leaves_the_other_project_running(PanicAt::Worker);
}

#[cfg(unix)]
#[test]
fn a_screen_wake_that_always_panics_closes_only_its_project() {
    panic_leaves_the_other_project_running(PanicAt::Wake);
}

#[cfg(target_os = "linux")]
#[test]
fn one_hundred_plain_starts_and_stops_return_project_resources() {
    use crate::harness::native::{jobs::Jobs, run::Live, shell, thread::Handle};
    use std::sync::atomic::AtomicU64;

    const PROBE: &str = "COLLAB_TEST_PROJECT_RESOURCE_ROUNDS";
    const TEST: &str = "app::session::instance::tests::one_hundred_plain_starts_and_stops_return_project_resources";
    if std::env::var_os(PROBE).is_none() {
        let status = Command::new(std::env::current_exe().unwrap()).args(["--exact", TEST, "--nocapture"]).env(PROBE, "1").status().unwrap();
        assert!(status.success());
        return;
    }

    let resources = || {
        let mut project = Vec::new();
        let mut connecting = 0;
        let mut children = 0;
        for thread in fs::read_dir("/proc/self/task").unwrap().flatten() {
            let Ok(name) = fs::read_to_string(thread.path().join("comm")) else { continue };
            if name.trim() == "collab-connect" {
                connecting += 1
            } else {
                project.push(name.trim().to_owned());
            }
            children += fs::read_to_string(thread.path().join("children")).unwrap_or_default().split_whitespace().count();
        }
        project.sort_unstable();
        (project, connecting, fs::read_dir("/proc/self/fd").unwrap().count(), children)
    };
    let (_dir, paths) = paths();
    let before = resources();
    let check_resources = |turn| {
        // Linux can still list an exiting task after pthread_join has returned.
        // Require the exact original set before starting another round.
        let until = Instant::now() + Duration::from_millis(100);
        loop {
            let after = resources();
            if after == before {
                break;
            }
            assert!(Instant::now() < until, "resources after round {turn}: {after:?}, before: {before:?}");
            thread::yield_now();
        }
    };
    start(&paths).0.stop().unwrap(); // Create the group and take its setup decisions.
    check_resources(0);
    let job_dir = paths.data.join("native-jobs");
    fs::create_dir(&job_dir).unwrap();
    for turn in 0..100 {
        let mut instance = prepare(&paths).start(InstanceScreen::Plain(Decisions::default())).unwrap();
        let app = &mut instance.started.as_mut().unwrap().app;
        let tx = app.tx.clone().unwrap();
        let now = Instant::now();
        let long = Duration::from_secs(3600);
        app.event_workers.after_event("idle", long, tx.clone(), Ev::Idle("ann".into(), now)).unwrap();
        app.event_workers.after_event("retry", long, tx.clone(), Ev::Retry("ann".into(), 1)).unwrap();
        app.wait_for_member_join(0, now, app.hub.clone(), "ann".into(), tx);

        let gh = |name: &str, delay| {
            app.read_run_with(name.into(), vec!["-c".into(), format!("echo $$ > {name}; exec sleep 60")], delay, "/bin/sh".into());
        };
        gh("gh-delayed", long);
        let active_gh = (turn == 0).then(|| {
            gh("gh-active", Duration::ZERO);
            let pid = paths.root.join("gh-active");
            let until = Instant::now() + WAIT;
            loop {
                if let Ok(pid) = fs::read_to_string(&pid)
                    && let Ok(pid) = pid.trim().parse::<u32>()
                {
                    break pid;
                }
                assert!(Instant::now() < until, "the fake gh did not start");
                thread::sleep(Duration::from_millis(5));
            }
        });

        app.shell("exec sleep 60");
        assert_eq!(app.shells.len(), 1);
        let pid = app.shells[0];
        let session = crate::store::Session::new(app.hub.read(crate::store::Session::database)).unwrap();
        let (job_events, job_results) = mpsc::channel();
        let jobs = Jobs::new(0, job_events, session, "shutdown-test", Some(job_dir.clone()));
        jobs.start("exec sleep 60", &paths.root, shell::Env::default(), Duration::from_secs(60), &AtomicBool::new(false)).unwrap();
        let live = Arc::new(Live::default());
        assert!(live.jobs.set(jobs).is_ok());
        let (cmds, commands) = mpsc::channel();
        let (answers, _) = mpsc::channel();
        let member = thread::spawn(move || while commands.recv().is_ok() {});
        app.agents[0].run_on(Box::new(Handle::new(cmds, answers, Arc::default(), Arc::default(), Arc::new(AtomicU64::new(0)), live, member)));

        if turn % 2 != 0 {
            instance.control().force_stop();
        }
        instance.stop().unwrap();
        assert!(!paths.sock.exists());
        assert!(!crate::platform::proc::group_left(pid), "shell {pid} survived round {turn}");
        assert!(job_results.try_iter().any(|(_, event)| matches!(event, AgentEvent::JobFinished { .. })), "native job was not joined");
        assert!(!paths.root.join("gh-delayed").exists());
        if let Some(pid) = active_gh {
            assert!(!crate::platform::proc::group_left(pid), "fake gh was not joined");
        }
        check_resources(turn + 1);
    }
}

/// A browser tab's transport in memory.
struct Memory {
    input: Receiver<Option<Vec<u8>>>,
    output: mpsc::Sender<Vec<u8>>,
    waker: Waker,
}

impl Terminal for Memory {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let _ = self.output.send(bytes.to_vec());
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<Option<usize>> {
        // A channel cannot wait on the SDK's waker: return often.
        let poll = Duration::from_millis(10);
        match self.input.recv_timeout(timeout.map_or(poll, |wait| wait.min(poll))) {
            Ok(Some(bytes)) => {
                buf[..bytes.len()].copy_from_slice(&bytes);
                Ok(Some(bytes.len()))
            }
            Ok(None) | Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Some(0)),
        }
    }

    fn waker(&self) -> Option<Waker> {
        Some(self.waker.clone())
    }
}

/// Attach a tab and return its first frame.
fn first_frame(control: &Control) -> String {
    let (input, rx) = mpsc::channel();
    let (tx, output) = mpsc::channel();
    let waker = Waker::new().unwrap();
    let wake = {
        let (waker, input) = (waker.clone(), input.clone());
        Arc::new(move || {
            waker.wake();
            let _ = input.send(None);
        })
    };
    let hello = serde_json::json!({"r":"hello","v":1,"term":"collab-web","apc":65536,"credits":8,"cols":100,"features":["send","edit"]});
    input.send(Some(format!("\x1b_tsp;r;{hello}\x1b\\").into_bytes())).unwrap();
    assert!(control.attach(Box::new(Memory { input: rx, output: tx, waker }), wake));
    let until = Instant::now() + WAIT;
    loop {
        let bytes = output.recv_timeout(until.saturating_duration_since(Instant::now())).unwrap();
        if bytes.starts_with(b"\x1b_tsp;f;") {
            drop(input);
            return String::from_utf8_lossy(&bytes).into_owned();
        }
    }
}

/// Run `f` with stdout and stderr on a pipe; return what was written, or
/// None with the pipe's read end closed.
#[cfg(unix)]
fn with_streams<T>(closed: bool, f: impl FnOnce() -> T) -> (T, Option<Vec<u8>>) {
    use std::io::Read;
    use std::os::fd::{FromRawFd, OwnedFd};
    let mut ends = [0; 2];
    // SAFETY: pipe fills the two descriptors, which the OwnedFds then own.
    assert_eq!(unsafe { libc::pipe(ends.as_mut_ptr()) }, 0);
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
    // SAFETY: dup and dup2 on this process's own descriptors.
    let saved = unsafe { [libc::dup(1), libc::dup(2)] };
    unsafe {
        libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&write), 1);
        libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&write), 2);
    }
    drop(write);
    let read = (!closed).then_some(read);
    let result = f();
    // SAFETY: puts back the saved descriptors, then closes the copies.
    unsafe {
        libc::dup2(saved[0], 1);
        libc::dup2(saved[1], 2);
        libc::close(saved[0]);
        libc::close(saved[1]);
    }
    let written = read.map(|read| {
        let mut bytes = Vec::new();
        std::fs::File::from(read).read_to_end(&mut bytes).unwrap();
        bytes
    });
    (result, written)
}

#[cfg(unix)]
fn sigint_handler() -> libc::sighandler_t {
    // SAFETY: reads the action only; a zeroed sigaction is a valid out value.
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        assert_eq!(libc::sigaction(libc::SIGINT, std::ptr::null(), &mut old), 0);
        old.sa_sigaction
    }
}

/// Stops the instance when the tab's thread ends, a panic too, so the
/// screen loop never outlives a failed check.
struct StopOnDrop(Control);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// The end-to-end run with no terminal and no HTTP server: the screen loop
/// runs on this thread, a tab attaches from another, reads the first frame,
/// runs `during` and stops the group.
fn plain_run<T: Send + 'static>(paths: &Paths, during: impl FnOnce() -> T + Send + 'static) -> (String, T) {
    let (instance, control) = start(paths);
    let tab = thread::spawn(move || {
        let stop = StopOnDrop(control);
        (first_frame(&stop.0), during())
    });
    let outcome = instance.wait();
    let tab = tab.join().unwrap();
    let outcome = outcome.unwrap();
    assert!(!outcome.restart && outcome.web.is_none());
    assert!(tab.0.contains("ann"), "the first frame shows the member: {}", tab.0);
    assert!(paths.data.join(crate::trust::FILE).exists());
    tab
}

#[test]
fn a_plain_instance_starts_shows_its_first_frame_and_stops_without_a_terminal() {
    let before: std::collections::BTreeMap<_, _> = std::env::vars_os().collect();
    let cwd = std::env::current_dir().unwrap();
    let cli = crate::platform::paths::exe().unwrap();
    assert!(crate::platform::run::Run::embedded(cli).state());
    let (_tmp, paths) = paths();
    plain_run(&paths, || ());
    assert!(std::env::vars_os().collect::<std::collections::BTreeMap<_, _>>() == before, "the app's environment changed");
    assert_eq!(std::env::current_dir().unwrap(), cwd);
}

#[test]
fn two_plain_projects_keep_separate_logs_and_restore_the_caller() {
    use std::io::Write;

    let caller = tempfile::tempdir().unwrap();
    let caller_log = crate::platform::log::Target::open(&caller.path().join("collab.log")).unwrap();
    let _scope = caller_log.enter();
    let (_a, a) = paths();
    let (_b, b) = paths();
    let (first, _) = start(&a);
    let (second, _) = start(&b);
    crate::log!("between start and wait");

    for (paths, name) in [(&a, "bad/first"), (&b, "bad/second")] {
        let mut conn = crate::platform::ipc::connect(&paths.sock).unwrap();
        writeln!(conn, "collab-hello {name}").unwrap();
    }
    let log = |data: &Path| fs::read_to_string(data.join("collab.log")).unwrap();
    let deadline = Instant::now() + WAIT;
    while !log(&a.data).contains("bad/first") || !log(&b.data).contains("bad/second") {
        assert!(Instant::now() < deadline, "a connection worker did not log to its project");
        thread::sleep(Duration::from_millis(5));
    }
    second.stop().unwrap();
    first.stop().unwrap();
    crate::log!("after wait");

    for (paths, other) in [(&a, "bad/second"), (&b, "bad/first")] {
        let text = log(&paths.data);
        assert!(!text.contains(other));
        assert!(!text.contains("between start and wait"));
        assert!(!text.contains("after wait"));
    }
    assert_eq!(log(caller.path()), "between start and wait\nafter wait\n");
}

#[cfg(unix)]
#[test]
fn a_plain_instance_writes_nothing_to_stdout_or_stderr_and_catches_no_ctrl_c() {
    let (_tmp, paths) = paths();
    let ((_, handler), written) = with_streams(false, || plain_run(&paths, sigint_handler));
    assert_eq!(handler, libc::SIG_DFL, "the plain screen catches no Ctrl+C");
    assert_eq!(String::from_utf8_lossy(&written.unwrap()), "", "the plain screen writes nothing to stdout or stderr");
}

#[cfg(unix)]
#[test]
fn a_plain_instance_runs_with_closed_stdout_and_stderr() {
    let (_tmp, paths) = paths();
    with_streams(true, || plain_run(&paths, || ()));
}

#[test]
fn a_stop_before_the_start_ends_it_before_any_decision() {
    let (_tmp, paths) = paths();
    let prepared = prepare(&paths);
    prepared.control().stop();
    let decisions = Decisions { setup: Some(SetupDecision::Claude), first_commit: Some(FirstCommitDecision::Create), trust: None };
    let Err(error) = prepared.start(InstanceScreen::Plain(decisions)) else { panic!("a stopped start goes on") };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(!paths.data.exists());
}

#[test]
fn a_stop_before_the_wait_closes_the_group_at_once() {
    let (_tmp, paths) = paths();
    let (instance, _control) = start(&paths);
    let at = Instant::now();
    let outcome = instance.stop().unwrap();
    assert!(!outcome.restart);
    assert!(at.elapsed() < WAIT);
}

#[test]
fn an_embedded_restart_reopens_without_the_old_controls_or_file_service() {
    use crate::web::FileOperation;

    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    let (close, closed) = mpsc::channel();
    let mut instance = prepare(&paths)
        .with_local_files(move |event| {
            let _ = close.send(event);
        })
        .start(InstanceScreen::Plain(Decisions::default()))
        .unwrap();
    let old = instance.control();
    let files = old.project_files().unwrap();
    let app = &mut instance.started.as_mut().unwrap().app;
    let reply = app.tx.as_ref().unwrap().clone();
    app.restart();
    let outcome = instance.wait().unwrap();
    assert!(outcome.restart && outcome.web.is_none());
    assert!(matches!(closed.recv_timeout(WAIT), Ok(FileEvent::Close)));
    assert!(closed.try_recv().is_err());

    let next = prepare(&paths).with_local_files(|_| ()).start(InstanceScreen::Plain(Decisions::default())).unwrap();
    old.stop();
    assert!(!next.control().start_stop().load(Ordering::Acquire));
    assert!(reply.send(Ev::Stop).is_err());
    let terminal = Memory { input: mpsc::channel().1, output: mpsc::channel().0, waker: Waker::new().unwrap() };
    assert!(!old.attach(Box::new(terminal), Arc::new(|| ())));
    let read = |files: &ProjectFiles| {
        files.request(FileOperation::Read, br#"{"path":".mcp.json"}"#.to_vec(), || true, |_, _| unreachable!(), || unreachable!()).unwrap()
    };
    assert!(old.project_files().is_none());
    assert!(read(&files).is_none());
    assert_eq!(read(&next.control().project_files().unwrap()).unwrap().status, "200 OK");
    next.stop().unwrap();
}

#[test]
fn a_second_instance_cannot_write_and_a_clean_stop_releases_ownership() {
    let (_tmp, paths) = paths();
    let (instance, _) = start(&paths);
    let marker = paths.data.join("root");
    fs::write(&marker, "unchanged").unwrap();
    let alias = Paths { data: paths.data.join("../data"), ..paths.clone() };
    let Err(error) = prepare(&alias).start(InstanceScreen::Plain(Decisions::default())) else { panic!("a second instance started") };
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    let Err(error) = server::start(&paths) else { panic!("a second server started") };
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(marker).unwrap(), "unchanged");
    instance.stop().unwrap();
    #[cfg(unix)]
    assert!(!paths.sock.exists());
    prepare(&paths).start(InstanceScreen::Plain(Decisions::default())).unwrap().stop().unwrap();
}

#[test]
fn a_legacy_listener_prevents_an_instance_from_making_the_first_commit() {
    let (_tmp, paths) = paths();
    let listener = crate::platform::ipc::bind(&paths.sock).unwrap();
    let decisions = Decisions { setup: Some(SetupDecision::Claude), first_commit: Some(FirstCommitDecision::Create), trust: None };
    let Err(error) = prepare(&paths).start(InstanceScreen::Plain(decisions)) else { panic!("started beside a legacy listener") };
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_dir(&paths.data).unwrap().map(|entry| entry.unwrap().file_name()).collect::<Vec<_>>(), ["project.lock"]);
    assert_eq!(nocommit::needed(&paths), Some(FirstCommitMissing::Commit));
    drop(listener);
    start(&paths).0.stop().unwrap();
}

#[test]
fn a_failure_after_opening_the_database_releases_project_ownership() {
    let (_tmp, paths) = paths();
    paths.make_data().unwrap();
    let config = paths.data.join(crate::platform::paths::MAIN_FLOW_FILE);
    fs::write(&config, "invalid\n").unwrap();
    let Err(error) = server::start(&paths) else { panic!("started with an invalid main flow") };
    assert!(error.to_string().contains("Invalid main-flow setting"));
    fs::remove_file(config).unwrap();
    server::start(&paths).unwrap().1.close().unwrap();
}

#[cfg(unix)]
#[test]
fn shared_start_and_reopen_refresh_without_running_the_apple_git_stub() {
    use std::os::unix::fs::PermissionsExt;

    const PROBE: &str = "COLLAB_TEST_APPLE_GIT_PROBE";
    if std::env::var_os(PROBE).is_none() {
        let fake = tempfile::tempdir().unwrap();
        for (name, script) in [
            ("xcode-select", "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$COLLAB_TEST_PROBE_CALLS\"\nexit 1\n"),
            ("git", "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$COLLAB_TEST_GIT_CALLS\"\nexit 1\n"),
        ] {
            let file = fake.path().join(name);
            fs::write(&file, script).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let calls = fake.path().join("calls");
        let probes = fake.path().join("probes");
        let (_, module) = module_path!().split_once("::").unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("{module}::shared_start_and_reopen_refresh_without_running_the_apple_git_stub"), "--nocapture"])
            .env(PROBE, fake.path().join("xcode-select"))
            .env("COLLAB_TEST_GIT_CALLS", &calls)
            .env("COLLAB_TEST_PROBE_CALLS", &probes)
            .env("PATH", fake.path())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(fs::read_to_string(probes).unwrap().lines().all(|args| args == "-p"));
        assert!(!calls.exists(), "Apple Git ran: {}", fs::read_to_string(calls).unwrap_or_default());
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    fs::create_dir(&root).unwrap();
    let paths = Paths { data: tmp.path().join("data"), ..Paths::new(root.clone(), tmp.path().join("sock")) };
    paths.make_data().unwrap();
    assert_eq!(nocommit::needed(&paths), Some(FirstCommitMissing::Git));
    assert!(nocommit::apply(&paths, FirstCommitMissing::Git, FirstCommitDecision::Shared, &AtomicBool::new(false)).unwrap());

    for _ in 0..2 {
        let opts = Options { model: None, permission_mode: None, human: "person".into(), resume: Vec::new(), name: None, hub: None };
        let mut instance = Instance::prepare(paths.clone(), vec!["ann".into()], opts, false).start(InstanceScreen::Page).unwrap();
        let started = instance.started.as_mut().expect("shared choice starts the group");
        assert_eq!(started.app.agents[0].dir, root);
        started.app.refresh_git();
        let end = Instant::now() + WAIT;
        loop {
            if let Ev::Git(_, branches, _) = started.rx.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap() {
                assert!(branches.is_empty());
                break;
            }
        }
        instance.stop().unwrap();
    }
}

#[cfg(unix)]
#[test]
fn stopping_a_waiting_first_commit_releases_project_ownership() {
    use std::os::unix::fs::PermissionsExt;

    let (tmp, paths) = paths();
    let signer = tmp.path().join("signer");
    let marker = tmp.path().join("signing");
    fs::write(&signer, format!("#!/bin/sh\ntouch '{}'\nexec sleep 30\n", marker.display())).unwrap();
    fs::set_permissions(&signer, fs::Permissions::from_mode(0o700)).unwrap();
    for args in [&["commit.gpgsign", "true"][..], &["gpg.program", signer.to_str().unwrap()]] {
        assert!(Command::new("git").current_dir(&paths.root).arg("config").args(args).status().unwrap().success());
    }
    let prepared = prepare(&paths);
    let control = prepared.control();
    let pending = thread::spawn(move || {
        let decisions = Decisions { setup: Some(SetupDecision::Claude), first_commit: Some(FirstCommitDecision::Create), trust: None };
        let Err(error) = prepared.start(InstanceScreen::Plain(decisions)) else { panic!("the stalled start succeeded") };
        error
    });
    let deadline = Instant::now() + WAIT;
    while !marker.exists() && !pending.is_finished() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let busy = marker.exists().then(|| server::ProjectOwner::acquire(&paths).err().map(|error| error.kind()));
    control.stop();
    assert_eq!(pending.join().unwrap().kind(), io::ErrorKind::Interrupted);
    assert_eq!(busy, Some(Some(io::ErrorKind::AlreadyExists)), "the lock must cover the first commit");
    assert_eq!(nocommit::needed(&paths), Some(FirstCommitMissing::Commit));
    assert!(server::ProjectOwner::acquire(&paths).is_ok());
}
