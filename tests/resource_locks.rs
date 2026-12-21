//! Cross-process resource locks use the caller's COLLAB_HOME, not its project.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::io::Write;
use std::os::unix::{fs::PermissionsExt, process::ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use collab::harness::native::{jobs, shell};

fn cli(home: &Path, dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_collab"));
    c.env("COLLAB_HOME", home).env_remove("COLLAB_MEMBER").current_dir(dir);
    c
}

struct ChildGuard(Child);

impl ChildGuard {
    fn signal(&self, signal: i32) {
        // SAFETY: this is the PID of the child this guard has not waited for.
        assert_eq!(unsafe { libc::kill(self.0.id() as i32, signal) }, 0);
    }

    fn wait(&mut self) -> ExitStatus {
        until(|| self.0.try_wait().unwrap())
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until<T>(mut try_get: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(found) = try_get() {
            return found;
        }
        assert!(start.elapsed() < Duration::from_secs(8), "timed out waiting for the lock test");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn list(home: &Path, dir: &Path) -> String {
    let out = cli(home, dir).arg("locks").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn resource_lock_help_explains_the_inherited_descriptor_and_lifetime() {
    let out = Command::new(env!("CARGO_BIN_EXE_collab")).args(["help", "lock"]).output().unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(help.lines().count() <= 6, "{help}");
    assert!(help.contains("even if children keep running"), "{help}");
    assert!(help.contains("close or reuse the inherited lock descriptor can release the lock early and are not supported"), "{help}");
}

fn long(home: &Path, dir: &Path, who: &str) -> ChildGuard {
    ChildGuard(cli(home, dir).env("COLLAB_MEMBER", who).args(["lock", "cargo", "--", "sh", "-c", "exec sleep 9"]).spawn().unwrap())
}

#[test]
fn resource_lock_keeps_cwd_stdio_and_command_arguments_and_status() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut c = cli(home.path(), dir.path());
    c.args(["lock", "._-9", "--", "sh", "-c", r#"read -r line; printf '%s\n' "$line" "$1"; pwd -P; printf 'child stderr\n' >&2; exit 37"#, "sh", "--help"]);
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"from stdin\n").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(37));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("from stdin\n--help\n{}\n", dir.path().canonicalize().unwrap().display()));
    assert_eq!(out.stderr, b"child stderr\n");
    assert_eq!(list(home.path(), dir.path()), "No locks held.\n");
    let lock_dir = home.path().join(".resource-locks");
    for (path, mode) in [(lock_dir.clone(), 0o700), (lock_dir.join("._-9.lock"), 0o600), (lock_dir.join("._-9.owner"), 0o600)] {
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, mode, "{}", path.display());
    }
    for bad in ["", "../cargo", "two words", "é", &"a".repeat(65)] {
        let out = cli(home.path(), dir.path()).args(["lock", bad, "--", "true"]).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("1 to 64 characters"));
    }
}

#[test]
fn same_name_excludes_across_projects_and_releases_after_sigkill() {
    let home = tempfile::tempdir().unwrap();
    let a = home.path().join("first");
    let b = home.path().join("second");
    std::fs::create_dir(&a).unwrap();
    std::fs::create_dir(&b).unwrap();
    let home = home.path();
    let mut first = long(home, &a, "ann");
    until(|| list(home, &a).contains("held by ann").then_some(()));
    let own = list(home, &a);
    assert!(own.contains("exec sleep 9"), "{own}");
    let other = list(home, &b);
    assert!(other.contains("held by first/ann"), "{other}");
    assert!(!other.contains("sleep"), "{other}");
    let report = tempfile::NamedTempFile::new().unwrap();
    let mut waiting = ChildGuard(cli(home, &b).args(["lock", "cargo", "--", "true"]).stderr(report.reopen().unwrap()).spawn().unwrap());
    until(|| std::fs::read_to_string(report.path()).unwrap().contains("Waits for lock cargo: held by first/ann").then_some(()));
    assert!(waiting.0.try_wait().unwrap().is_none());
    assert!(cli(home, &b).args(["lock", "other", "--", "true"]).status().unwrap().success());
    waiting.signal(libc::SIGSTOP);
    first.signal(libc::SIGKILL);
    assert_eq!(first.wait().signal(), Some(libc::SIGKILL));
    let mut second = long(home, &a, "bob");
    until(|| list(home, &a).contains("held by bob").then_some(()));
    waiting.signal(libc::SIGCONT);
    until(|| std::fs::read_to_string(report.path()).unwrap().contains("Waits for lock cargo: held by first/bob").then_some(()));
    second.signal(libc::SIGKILL);
    assert_eq!(second.wait().signal(), Some(libc::SIGKILL));
    assert!(waiting.wait().success());
    let report = std::fs::read_to_string(report.path()).unwrap();
    assert_eq!(report.lines().count(), 3, "{report}");
    assert!(report.lines().last().unwrap().starts_with("Got lock cargo after "), "{report}");
    assert_eq!(list(home, &a), "No locks held.\n");
}

#[test]
fn signals_stop_waiters_and_commands_without_leaving_a_live_holder() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (home, dir) = (home.path(), dir.path());
    for sig in [libc::SIGINT, libc::SIGTERM] {
        let mut owner = long(home, dir, "ann");
        until(|| list(home, dir).contains("held by ann").then_some(()));
        let report = tempfile::NamedTempFile::new().unwrap();
        let mut waiter = ChildGuard(cli(home, dir).args(["lock", "cargo", "--", "true"]).stderr(report.reopen().unwrap()).spawn().unwrap());
        until(|| std::fs::read_to_string(report.path()).unwrap().contains("Waits for lock cargo").then_some(()));
        waiter.signal(sig);
        assert_eq!(waiter.wait().signal(), Some(sig));
        assert!(list(home, dir).contains("held by ann"));
        owner.signal(sig);
        assert_eq!(owner.wait().signal(), Some(sig));
        assert_eq!(list(home, dir), "No locks held.\n");
    }
}

#[test]
fn an_unwritable_owner_record_does_not_prevent_locking() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (home, dir) = (home.path(), dir.path());
    std::fs::create_dir_all(home.join(".resource-locks/cargo.owner")).unwrap();
    let mut owner = long(home, dir, "ann");
    until(|| list(home, dir).contains("cargo: held by unknown").then_some(()));
    owner.signal(libc::SIGKILL);
    owner.wait();
    assert_eq!(list(home, dir), "No locks held.\n");
}

fn native_cli(home: &Path) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    format!("COLLAB_HOME={} {}", quote(home.to_str().unwrap()), quote(env!("CARGO_BIN_EXE_collab")))
}

#[test]
fn a_native_foreground_shell_keeps_member_cli_authority() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let cli = native_cli(home.path());
    let env = shell::Env { member: Some("native"), ..Default::default() };
    for (args, code, expected) in [
        ("lock cargo -- sh -c 'echo \"$COLLAB_MEMBER\"'", 0, "native\n"),
        ("say do-not-send", 1, "a member cannot say as the person"),
        ("main-flow pr", 1, "Only the user can change the main flow"),
        ("mcp-server disable fixture", 1, "Only the person"),
    ] {
        let ran = shell::run_moving(&format!("{cli} {args}"), work.path(), env, Duration::from_secs(8), &AtomicBool::new(false), None, |_| Ok(())).unwrap();
        assert_eq!(ran.end, shell::End::Exited(Some(code)), "{args}: {ran:?}");
        assert!(ran.output.contains(expected), "{args}: {ran:?}");
    }
}

#[test]
fn native_background_jobs_keep_the_member_lock_until_stopped() {
    let home = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let db = stoolap::Database::open_in_memory().unwrap();
    collab::store::init_schema(&db).unwrap();
    let session = collab::store::Session::new(db).unwrap();
    let (tx, _rx) = std::sync::mpsc::channel();
    let jobs = jobs::Jobs::new(0, tx, session, "s", Some(data.path().into()));
    let cli = native_cli(home.path());
    let stop = AtomicBool::new(false);
    let start = |tail, member| {
        jobs.start(
            &format!("{cli} lock cargo -- {tail}"),
            work.path(),
            shell::Env { member: Some(member), ..Default::default() },
            Duration::from_secs(12),
            &stop,
        )
        .unwrap()
    };
    let (holder, _) = start("sleep 12", "native");
    let held = || list(home.path(), work.path());
    until(|| held().contains("cargo: held by native").then_some(()));
    let (waiter, report) = start("touch should-not-run", "waiting");
    until(|| std::fs::read_to_string(&report).unwrap().contains("Waits for lock cargo: held by native").then_some(()));
    assert!(held().contains("cargo: held by native"));
    jobs.stop(&waiter, jobs::Why::Person).unwrap();
    until(|| jobs.take().into_iter().any(|job| job.id == waiter).then_some(()));
    assert!(held().contains("cargo: held by native"));
    jobs.stop(&holder, jobs::Why::Person).unwrap();
    until(|| jobs.take().into_iter().any(|job| job.id == holder).then_some(()));
    assert_eq!(held(), "No locks held.\n");
    assert!(!work.path().join("should-not-run").exists());
}
