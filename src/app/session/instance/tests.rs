#[test]
fn a_second_instance_cannot_write_and_a_clean_stop_releases_ownership() {
    let (_tmp, paths) = paths();
    let (instance, _) = start(&paths);
    let marker = paths.data.join("root");
    fs::write(&marker, "unchanged").unwrap();
    let alias = Paths { data: paths.data.join("../data"), ..paths.clone() };
    let Err(error) = prepare(&alias).start(InstanceScreen::Page) else { panic!("a second instance started") };
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    let Err(error) = server::start(&paths) else { panic!("a second server started") };
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(marker).unwrap(), "unchanged");
    instance.stop().unwrap();
    #[cfg(unix)]
    assert!(!paths.sock.exists());
    prepare(&paths).start(InstanceScreen::Page).unwrap().stop().unwrap();
}

#[test]
fn a_legacy_listener_prevents_an_instance_from_making_the_first_commit() {
    let (_tmp, paths) = paths();
    let listener = crate::platform::ipc::bind(&paths.sock).unwrap();
    let Err(error) = prepare(&paths).start(InstanceScreen::Page) else { panic!("started beside a legacy listener") };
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

#[test]
fn a_failed_screen_loop_keeps_its_error_and_still_closes_the_group() {
    const FAILING: TerminalDriver = TerminalDriver {
        setup: || unreachable!(),
        first_commit: |_, _, _| unreachable!(),
        git_identity: |_, _| unreachable!(),
        trust: |_, _| unreachable!(),
        input: |_| unreachable!(),
        title: |_| (),
        run: |app, _, _, _| (app, Err(io::Error::new(io::ErrorKind::BrokenPipe, "the screen failed"))),
    };
    let (_tmp, paths) = paths();
    let (mut instance, _) = start(&paths);
    let started = instance.started.as_mut().unwrap();
    (started.web, started.terminal) = (None, Some(&FAILING));
    let (closing, closed) = mpsc::channel();
    started.starting.0.as_mut().unwrap().at_database = Some(Box::new(move || closing.send(()).unwrap()));

    let Err(error) = instance.wait() else { panic!("the screen's error is lost") };
    assert_eq!((error.kind(), error.to_string().as_str()), (io::ErrorKind::BrokenPipe, "the screen failed"));
    closed.try_recv().expect("the close reached the database before `wait` returned");
    #[cfg(unix)]
    assert!(!paths.sock.exists());
    prepare(&paths).start(InstanceScreen::Page).unwrap().stop().unwrap();
}

#[test]
fn a_closing_group_takes_no_page_and_serves_no_file() {
    struct Late;
    impl Terminal for Late {
        fn write(&mut self, _: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn read(&mut self, _: &mut [u8], _: Option<Duration>) -> io::Result<Option<usize>> {
            Ok(Some(0))
        }
    }
    let (_tmp, paths) = paths();
    start(&paths).0.stop().unwrap();
    fs::write(paths.root.join("note.txt"), "before").unwrap();
    let mut instance = prepare(&paths).with_local_files(|_| ()).start(InstanceScreen::Page).unwrap();
    let control = instance.control();
    // A request can have the service in hand when the close starts.
    let held = control.project_files().unwrap();
    let read = |files: &ProjectFiles| {
        let body = br#"{"path":"note.txt"}"#.to_vec();
        files.request(crate::web::FileOperation::Read, body, || true, |_, _| unreachable!(), || true).unwrap().is_some()
    };
    assert!(read(&held));
    let started = instance.started.as_mut().unwrap();
    let (send, during) = mpsc::channel();
    // The close waits here, long before `wait` retires the control.
    started.starting.0.as_mut().unwrap().at_database = Some(Box::new(move || {
        let attached = control.attach(Box::new(Late), Arc::new(|| ()));
        send.send((attached, control.project_files().is_some(), read(&held))).unwrap();
    }));
    started.app.submit("/quit");
    instance.wait().unwrap();
    assert_eq!(during.try_recv().unwrap(), (false, false, false), "(page attached, file service given, file read)");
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
    assert!(nocommit::apply(&paths, FirstCommitMissing::Git, nocommit::Decision::Shared, &AtomicBool::new(false)).unwrap());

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
use super::*;
use std::{
    fs,
    process::Command,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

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
    Instance::prepare(paths.clone(), vec!["ann".into()], opts, false)
}

fn start(paths: &Paths) -> (Instance<'static>, Control) {
    assert!(nocommit::apply(paths, FirstCommitMissing::Commit, nocommit::Decision::Create, &AtomicBool::new(false)).unwrap());
    let review = TrustReview::needed_stoppable(paths, &|| Ok(())).unwrap().unwrap();
    assert!(trust::apply(paths, trust::Decision::Trust(&review)).unwrap());
    let instance = prepare(paths).start(InstanceScreen::Page).unwrap();
    let control = instance.control();
    (instance, control)
}

#[test]
fn a_stop_before_the_start_ends_it_before_any_decision() {
    let (_tmp, paths) = paths();
    let prepared = prepare(&paths);
    prepared.control().stop();
    let Err(error) = prepared.start(InstanceScreen::Page) else { panic!("a stopped start goes on") };
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert!(!paths.data.exists());
}
