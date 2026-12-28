#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::fs::{self, File};
use std::io::Write;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::proc::PROJECT_FORCE_GRACE;
use collab::platform::proc::project::{ARM_FORCE, supervise};

fn entry(name: &str, root: &Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", name, "--nocapture"]).env("COLLAB_PROJECT_SUPERVISION_TEST", root).stdout(Stdio::null());
    command
}

fn root() -> Option<PathBuf> {
    std::env::var_os("COLLAB_PROJECT_SUPERVISION_TEST").map(PathBuf::from)
}

fn wait<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(result) = check() {
            return result;
        }
        assert!(Instant::now() < end, "project supervision timed out");
        thread::sleep(Duration::from_millis(10));
    }
}

fn status(child: &mut Child) -> ExitStatus {
    wait(|| child.try_wait().unwrap())
}

fn ready(root: &Path) -> [i32; 2] {
    wait(|| {
        let pids = fs::read_to_string(root.join("ready")).ok()?;
        let (worker, member) = pids.strip_suffix('\n')?.split_once(' ')?;
        Some([worker.parse().ok()?, member.parse().ok()?])
    })
}

fn signal(pid: i32, signal: i32) {
    // SAFETY: the caller supplies the PID of a process from this test.
    assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
}

fn process_gone(pid: i32) -> bool {
    // SAFETY: signal zero only checks whether the trial PID exists.
    unsafe { libc::kill(pid, 0) == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) }
}

fn gone(root: &Path, pids: [i32; 2]) {
    // On macOS launchd reaps the detached member, not the supervisor.
    wait(|| pids.into_iter().all(process_gone).then_some(()));
    File::open(root.join("lock")).unwrap().try_lock().unwrap();
}

fn start(root: &Path) -> (Child, ChildStdin) {
    let mut child = entry("guardian_entry", root).stdin(Stdio::piped()).spawn().unwrap();
    let owner = child.stdin.take().unwrap();
    (child, owner)
}

#[test]
fn guardian_entry() {
    let Some(root) = root() else { return };
    let mut worker = entry("worker_entry", &root);
    worker.stdin(Stdio::null());
    let result = match supervise(&mut worker, &mut std::io::stdin().lock()) {
        Ok(result) => result,
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => std::process::exit(2),
        Err(error) => panic!("{error}"),
    };
    std::process::exit(result.code().unwrap_or_else(|| 128 + result.signal().unwrap()));
}

#[test]
fn worker_entry() {
    let Some(root) = root() else { return };
    let lock = File::create(root.join("lock")).unwrap();
    lock.try_lock().unwrap();
    let mut member = entry("member_entry", &root);
    member.stdin(Stdio::null());
    // SAFETY: setsid is a syscall. The test puts the member outside the
    // worker's process group to verify that a group signal is not enough.
    unsafe {
        member.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
    }
    let mut member = member.spawn().unwrap();
    if let Ok(script) = fs::read_to_string(root.join("orphans")) {
        assert!(Command::new("sh").args(["-c", &script]).current_dir(&root).status().unwrap().success());
    }
    fs::write(root.join("ready"), format!("{} {}\n", std::process::id(), member.id())).unwrap();
    while !root.join("quit").exists() {
        if root.join("abort").exists() {
            let limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            // SAFETY: limit is initialized and changes only this worker.
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) }, 0);
            std::process::abort();
        }
        thread::sleep(Duration::from_millis(10));
    }
    member.kill().unwrap();
    member.wait().unwrap();
}

#[test]
fn member_entry() {
    if root().is_some() {
        loop {
            thread::park();
        }
    }
}

#[test]
fn force_stop_reaps_a_and_releases_lock_while_b_runs() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (mut guardian_a, mut owner_a) = start(a.path());
    let (mut guardian_b, mut owner_b) = start(b.path());
    let pids_a = ready(a.path());
    let pids_b = ready(b.path());
    signal(pids_a[0], libc::SIGSTOP);
    let began = Instant::now();
    owner_a.write_all(&[ARM_FORCE]).unwrap();
    assert_eq!(status(&mut guardian_a).code(), Some(128 + libc::SIGKILL));
    assert!(began.elapsed() >= PROJECT_FORCE_GRACE, "the worker died before the Force stop deadline");
    gone(a.path(), pids_a);
    assert!(guardian_b.try_wait().unwrap().is_none());
    assert!(File::open(b.path().join("lock")).unwrap().try_lock().is_err());
    owner_b.write_all(&[ARM_FORCE]).unwrap();
    fs::write(b.path().join("quit"), "").unwrap();
    assert!(status(&mut guardian_b).success());
    gone(b.path(), pids_b);
}

#[test]
#[cfg(target_os = "linux")]
fn abort_reaps_only_its_project() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let (mut guardian_a, _owner_a) = start(a.path());
    let (mut guardian_b, owner_b) = start(b.path());
    let pids_a = ready(a.path());
    let pids_b = ready(b.path());
    fs::write(a.path().join("abort"), "").unwrap();
    assert_eq!(status(&mut guardian_a).code(), Some(128 + libc::SIGABRT));
    gone(a.path(), pids_a);
    assert!(guardian_b.try_wait().unwrap().is_none());
    drop(owner_b);
    assert_eq!(status(&mut guardian_b).code(), Some(128 + libc::SIGKILL));
    gone(b.path(), pids_b);
}

#[test]
#[cfg(target_os = "linux")]
fn an_orphan_that_ends_is_reaped_while_its_project_runs() {
    // The state and the parent of a process, from `/proc`.
    fn stat(pid: i32) -> Option<(String, u32)> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let mut fields = stat.rsplit_once(") ")?.1.split(' ');
        Some((fields.next()?.into(), fields.next()?.parse().ok()?))
    }

    for force in [false, true] {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("orphans"), "while [ ! -e end-orphan ]; do sleep .01; done & echo $! > orphan").unwrap();
        let (mut guardian, mut owner) = start(root.path());
        let pids = ready(root.path());
        let orphan: i32 = fs::read_to_string(root.path().join("orphan")).unwrap().trim().parse().unwrap();
        wait(|| stat(orphan).filter(|(_, parent)| *parent == guardian.id()));
        fs::write(root.path().join("end-orphan"), "").unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while let Some(left) = stat(orphan) {
            assert!(Instant::now() < end, "the orphan is still there: {left:?}");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(guardian.try_wait().unwrap().is_none() && !pids.into_iter().any(process_gone), "the project ended with the orphan");

        // The end of the worker is still seen after that of the orphan.
        if force {
            signal(pids[0], libc::SIGSTOP);
            owner.write_all(&[ARM_FORCE]).unwrap();
            assert_eq!(status(&mut guardian).code(), Some(128 + libc::SIGKILL));
        } else {
            fs::write(root.path().join("quit"), "").unwrap();
            assert!(status(&mut guardian).success());
        }
        gone(root.path(), pids);
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_project_ends_in_time_while_orphans_end_one_after_another() {
    for (end, code) in [("quit", 0), ("abort", 128 + libc::SIGABRT), ("owner", 128 + libc::SIGKILL)] {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("orphans"), "while :; do sh -c 'true &'; echo >> ended; done &").unwrap();
        let (mut guardian, owner) = start(root.path());
        let pids = ready(root.path());
        wait(|| fs::metadata(root.path().join("ended")).ok().filter(|ended| ended.len() >= 20));
        let began = Instant::now();
        let _owner = if end == "owner" {
            drop(owner);
            None
        } else {
            fs::write(root.path().join(end), "").unwrap();
            Some(owner)
        };
        assert_eq!(status(&mut guardian).code(), Some(code), "{end}");
        assert!(began.elapsed() < Duration::from_secs(5), "{end}: {:?}", began.elapsed());
        gone(root.path(), pids);
    }
}

#[test]
fn closed_owner_prevents_start() {
    let root = tempfile::tempdir().unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(writer);
    let mut guardian = entry("guardian_entry", root.path()).stdin(reader).spawn().unwrap();
    assert_eq!(status(&mut guardian).code(), Some(2));
    assert!(!root.path().join("ready").exists());
}

#[test]
fn desktop_entry() {
    let Some(root) = root() else { return };
    let (_a, _owner_a) = start(&root.join("a"));
    let (_b, _owner_b) = start(&root.join("b"));
    loop {
        thread::park();
    }
}

#[test]
fn desktop_death_reaps_both_projects_with_a_stopped_worker() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a");
    let b = root.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let mut desktop = entry("desktop_entry", root.path()).stdin(Stdio::null()).spawn().unwrap();
    let pids_a = ready(&a);
    let pids_b = ready(&b);
    signal(pids_a[0], libc::SIGSTOP);
    desktop.kill().unwrap();
    assert_eq!(status(&mut desktop).signal(), Some(libc::SIGKILL));
    gone(&a, pids_a);
    gone(&b, pids_b);
}
