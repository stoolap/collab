//! Tests of the process control on Windows.

use super::*;
use std::process::Stdio;
use std::time::{Duration, Instant};

#[test]
fn a_recorded_job_ended_with_its_owner() {
    assert_eq!(recover_group(Some((123, 456))), Swept::Gone);
    assert_eq!(recover_group(None), Swept::NoGroup);
}

/// Run as its own process by the test below: starts a tied command,
/// says its pid on a file, and waits to be killed.
#[test]
#[ignore]
fn tied_owner() {
    let Some(f) = std::env::var_os("COLLAB_TIED_PIDS") else { return };
    let mut c = Command::new("ping");
    c.args(["-n", "300", "127.0.0.1"]).stdout(Stdio::null());
    let mut child = spawn_tied(&mut c).unwrap();
    std::fs::write(f, child.id().to_string()).unwrap();
    let _ = child.wait();
}

fn running(pid: &str) -> bool {
    let out = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains(pid)
}

#[test]
fn a_failed_update_restores_ui_child_cleanup() {
    use windows_sys::Win32::System::JobObjects::{JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK};

    const PID_FILE: &str = "COLLAB_TEST_UPDATE_CHILD_PID";
    if let Some(file) = std::env::var_os(PID_FILE) {
        own_ui_children().unwrap();
        let child = Command::new("ping.exe").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        std::fs::write(file, child.id().to_string()).unwrap();
        let error = with_update_installer(|| {
            assert_eq!(job::owner_limits(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK);
            let never = &mut Command::new("collab-test-command-that-must-not-start");
            let worker = spawn_project_worker(never).unwrap_err();
            assert_eq!(worker.kind(), io::ErrorKind::WouldBlock);
            let ssh = crate::runtime::askpass::Askpass::default().start_hidden(never, |_| ()).unwrap_err();
            assert_eq!(ssh.kind(), io::ErrorKind::WouldBlock);
            Err::<(), _>(io::Error::other("installer launch failed"))
        })
        .unwrap()
        .unwrap_err();
        assert_eq!(error.to_string(), "installer launch failed");
        assert_eq!(job::owner_limits(), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
        // The kernel ends the pre-existing child when this process exits normally.
        std::process::exit(0);
    }

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pid");
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "platform::proc::windows_tests::a_failed_update_restores_ui_child_cleanup"])
        .env(PID_FILE, &file)
        .status()
        .unwrap();
    assert!(status.success());
    let pid = std::fs::read_to_string(file).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while running(&pid) {
        assert!(Instant::now() < deadline, "ping {pid} outlived its owner");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn what_starts_outside_the_ui_job_outlives_the_ui() {
    const PID_FILE: &str = "COLLAB_TEST_OUTSIDE_PID";
    let ping = || Command::new("ping.exe").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null()).spawn();
    if let Some(file) = std::env::var_os(PID_FILE) {
        own_ui_children().unwrap();
        let child = outside_ui_job(|| false, ping).unwrap().unwrap();
        let own = ping().unwrap();
        std::fs::write(file, format!("{} {}", child.id(), own.id())).unwrap();
        assert_eq!(job::owner_limits(), windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
        std::process::exit(0);
    }

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pid");
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "platform::proc::windows_tests::what_starts_outside_the_ui_job_outlives_the_ui"])
        .env(PID_FILE, &file)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let pids = std::fs::read_to_string(file).unwrap();
    let (outside, own) = pids.split_once(' ').unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while running(own) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left = (running(outside), running(own));
    let _ = Command::new("taskkill").args(["/F", "/PID", outside]).stdout(Stdio::null()).status();
    assert_eq!(left, (true, false));
}

#[test]
fn nothing_else_starts_while_a_shell_leaves_the_ui_job() {
    use std::sync::atomic::{AtomicU32, Ordering};

    const CHILD: &str = "COLLAB_TEST_SHELL_STARTS";
    if std::env::var_os(CHILD).is_some() {
        own_ui_children().unwrap();
        let never = || panic!("it started after the stop");
        assert_eq!(outside_ui_job(|| true, never).unwrap_err().kind(), io::ErrorKind::Interrupted);
        // A try to start it would not find it, which is another error.
        let absent = &mut Command::new("collab-test-command-that-must-not-start");
        let shell = || {
            // The stop comes while another shell waits for this one.
            let asked = AtomicU32::new(0);
            let stopped = || asked.fetch_add(1, Ordering::Relaxed) == 20;
            assert_eq!(outside_ui_job(stopped, never).unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert_eq!(asked.into_inner(), 21);
            assert!(shell_starts(&spawn_project_worker(absent).unwrap_err()));
            assert!(shell_starts(&crate::runtime::askpass::Askpass::default().start_hidden(absent, |_| ()).unwrap_err()));
        };
        outside_ui_job(|| false, shell).unwrap();
        let mut later = spawn_hidden(Command::new("cmd.exe").args(["/C", "exit 0"])).unwrap();
        assert!(later.wait().unwrap().success());
        ended(later.id());
        std::process::exit(0);
    }

    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "platform::proc::windows_tests::nothing_else_starts_while_a_shell_leaves_the_ui_job"])
        .env(CHILD, "1")
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_family_counts_what_a_process_starts_and_ends_nothing() {
    use std::io::Write;

    let mut shell = Command::new("cmd.exe").args(["/Q", "/K"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let family = Family::of(shell.id()).unwrap();
    let until = |expected, stage| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let count = family.count().unwrap();
            if count == expected {
                break;
            }
            assert!(Instant::now() < deadline, "{stage}: expected {expected} active processes, got {count}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    until(1, "shell started");
    let mut input = shell.stdin.take().unwrap();
    input.write_all(b"start /b ping.exe -n 4 127.0.0.1 >nul 2>nul\r\n").unwrap();
    until(2, "command started");
    input.write_all(b"exit\r\n").unwrap();
    assert!(shell.wait().unwrap().success());
    // The job can count an exited process until Windows releases its references.
    drop(shell);
    until(1, "command outlives its shell");
    until(0, "command exited");
}

#[test]
fn a_child_not_yet_registered_ends_on_forced_exit() {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::thread;
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};

    const ROOT: &str = "COLLAB_TEST_WINDOWS_EXIT_ROOT";
    if let Some(dir) = std::env::var_os(ROOT) {
        let dir = std::path::PathBuf::from(dir);
        own_ui_children().unwrap();
        let mut normal = spawn_group(Command::new("cmd.exe").args(["/C", "exit 0"])).unwrap();
        assert!(normal.wait().unwrap().success());
        ended(normal.id());

        let pid = dir.join("pid");
        thread::spawn(move || {
            let mut cmd = Command::new("cmd.exe");
            cmd.args(["/C", "exit 0"]);
            let _ = job::spawn_with(&mut cmd, false, move |child| {
                std::fs::write(pid, child.id().to_string()).unwrap();
                loop {
                    thread::park();
                }
            });
        });
        let start = Instant::now();
        while !dir.join("force").exists() {
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(10));
        }
        exit_without_waiting();
    }

    let dir = tempfile::tempdir().unwrap();
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "platform::proc::windows_tests::a_child_not_yet_registered_ends_on_forced_exit"])
        .env(ROOT, dir.path())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let pid: u32 = loop {
        if let Ok(pid) = std::fs::read_to_string(dir.path().join("pid")).and_then(|s| s.parse().map_err(io::Error::other)) {
            break pid;
        }
        if Instant::now() >= deadline {
            let _ = owner.kill();
            let _ = owner.wait();
            panic!("the suspended child never started");
        }
        thread::sleep(Duration::from_millis(10));
    };
    // SAFETY: a successful open returns a live process handle for this PID.
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
    assert!(!raw.is_null());
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    assert_eq!(unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) }, WAIT_TIMEOUT);
    std::fs::write(dir.path().join("force"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = owner.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = owner.kill();
            let _ = owner.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let ended = unsafe { WaitForSingleObject(handle.as_raw_handle(), 3000) } == WAIT_OBJECT_0;
    if !ended {
        unsafe { TerminateProcess(handle.as_raw_handle(), 1) };
    }
    assert!(status.is_some_and(|s| s.success()), "forced exit waited for process creation: {status:?}");
    assert!(ended, "the suspended child outlived its owner");
}

#[test]
fn a_tied_command_ends_when_collab_is_killed() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("pid");
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "platform::proc::windows_tests::tied_owner", "--ignored", "--nocapture"])
        .env("COLLAB_TIED_PIDS", &f)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let pid = loop {
        if let Ok(p) = std::fs::read_to_string(&f).map(|s| s.trim().to_owned())
            && !p.is_empty()
        {
            break p;
        }
        assert!(Instant::now() < deadline, "the owner never started its command");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(running(&pid));
    // TerminateProcess: no unwinding, no handle closed by collab itself
    owner.kill().unwrap();
    owner.wait().unwrap();
    let gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        !running(&pid)
    });
    assert!(gone, "ping {pid} outlived its owner");
}
