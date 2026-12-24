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

/// Starts a waiter that writes its name to `turns` when it has the lock, and
/// returns when it stands in the queue behind `before` others.
fn queued(home: &Path, dir: &Path, who: &str, before: usize) -> (ChildGuard, tempfile::NamedTempFile) {
    let report = tempfile::NamedTempFile::new().unwrap();
    let mut c = cli(home, dir);
    c.env("COLLAB_MEMBER", who).args(["lock", "cargo", "--", "sh", "-c", &format!("echo {who} >> turns")]).stderr(report.reopen().unwrap());
    let child = ChildGuard(c.spawn().unwrap());
    until(|| list(home, dir).contains(&format!("\n  {}. {who} for ", before + 1)).then_some(()));
    // The record is there before the line: a release between them changes the line.
    until(|| std::fs::read_to_string(report.path()).unwrap().contains('\n').then_some(()));
    (child, report)
}

/// The records of waiters under `home`.
fn places(home: &Path) -> Vec<std::path::PathBuf> {
    let entries = std::fs::read_dir(home.join(".resource-locks")).unwrap();
    entries.map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "wait")).collect()
}

#[test]
fn waiters_get_the_lock_in_the_order_of_arrival() {
    let home = tempfile::tempdir().unwrap();
    let first = home.path().join("first");
    let second = home.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let (home, dir) = (home.path(), first.as_path());
    let mut owner = long(home, dir, "ann");
    until(|| list(home, dir).contains("held by ann").then_some(()));
    assert_eq!(list(home, dir).lines().count(), 1);
    let (mut bob, bob_report) = queued(home, dir, "bob", 0);
    let (mut cat, cat_report) = queued(home, dir, "cat", 1);
    let (mut dan, dan_report) = queued(home, dir, "dan", 2);
    let own = list(home, dir);
    let lines: Vec<_> = own.lines().collect();
    assert_eq!(lines.len(), 4, "{own}");
    assert!(lines[0].starts_with("cargo: held by ann for ") && lines[3].ends_with("(sh -c \"echo dan >> turns\")"), "{own}");
    let other = list(home, &second);
    assert!(other.contains("\n  1. first/bob for ") && !other.contains("turns"), "{other}");
    let records = places(home);
    assert_eq!(records.len(), 3);
    assert!(records.iter().all(|path| path.metadata().unwrap().permissions().mode() & 0o777 == 0o600));

    owner.signal(libc::SIGKILL);
    owner.wait();
    // A new command does not pass the ones that wait.
    let mut late = ChildGuard(cli(home, dir).args(["lock", "cargo", "--", "sh", "-c", "echo late >> turns"]).stderr(Stdio::null()).spawn().unwrap());
    for child in [&mut bob, &mut cat, &mut dan, &mut late] {
        assert!(child.wait().success());
    }
    assert_eq!(std::fs::read_to_string(dir.join("turns")).unwrap(), "bob\ncat\ndan\nlate\n");
    let read = |report: &tempfile::NamedTempFile| std::fs::read_to_string(report.path()).unwrap();
    assert!(!read(&bob_report).contains("before this one"), "{}", read(&bob_report));
    assert!(read(&cat_report).contains(". 1 command waits before this one.\n"), "{}", read(&cat_report));
    assert!(read(&dan_report).contains(". 2 commands wait before this one.\n"), "{}", read(&dan_report));
    assert_eq!(list(home, dir), "No locks held.\n");
}

/// In a directory that ignores case, `CARGO.lock` opens `cargo.lock`. Where case
/// counts, the two are separate locks, and a second link to the file stands in.
#[test]
fn two_names_of_one_lock_file_share_one_queue() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (home, dir) = (home.path(), dir.path());
    let mut owner = long(home, dir, "ann");
    until(|| list(home, dir).contains("held by ann").then_some(()));
    let upper = home.join(".resource-locks/CARGO.lock");
    if !upper.exists() {
        let mut free = ChildGuard(cli(home, dir).args(["lock", "CARGO", "--", "true"]).spawn().unwrap());
        assert!(free.wait().success());
        std::fs::remove_file(&upper).unwrap();
        std::fs::hard_link(home.join(".resource-locks/cargo.lock"), &upper).unwrap();
    }
    let mut c = cli(home, dir);
    c.env("COLLAB_MEMBER", "bob").args(["lock", "CARGO", "--", "sh", "-c", "echo bob >> turns"]).stderr(Stdio::null());
    let mut bob = ChildGuard(c.spawn().unwrap());
    let listed = until(|| Some(list(home, dir)).filter(|text| text.contains("\n  1. bob for ")));
    let cargo = listed.split_once("cargo: held by ann").unwrap().1;
    assert!(cargo.lines().nth(1).unwrap().starts_with("  1. bob for "), "{listed}");
    let (mut cat, report) = queued(home, dir, "cat", 1);
    owner.signal(libc::SIGKILL);
    owner.wait();
    assert!(bob.wait().success() && cat.wait().success());
    assert_eq!(std::fs::read_to_string(dir.join("turns")).unwrap(), "bob\ncat\n");
    let report = std::fs::read_to_string(report.path()).unwrap();
    assert!(report.contains(". 1 command waits before this one.\n"), "{report}");
}

#[test]
fn a_killed_waiter_leaves_a_record_that_blocks_nobody() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (home, dir) = (home.path(), dir.path());
    let mut owner = long(home, dir, "ann");
    until(|| list(home, dir).contains("held by ann").then_some(()));
    let (mut bob, _) = queued(home, dir, "bob", 0);
    let (mut cat, report) = queued(home, dir, "cat", 1);
    // Stopped, `cat` cannot remove the record before the test sees it.
    cat.signal(libc::SIGSTOP);
    bob.signal(libc::SIGKILL);
    bob.wait();
    let listed = list(home, dir);
    assert!(listed.contains("\n  1. cat for ") && !listed.contains("bob"), "{listed}");
    assert_eq!(places(home).len(), 2, "the list removes nothing");
    let odd = home.join(".resource-locks/cargo.odd.wait");
    std::fs::write(&odd, "").unwrap();
    cat.signal(libc::SIGCONT);
    // A line reaches the file in parts: read it when its end is there.
    let text = until(|| Some(std::fs::read_to_string(report.path()).unwrap()).filter(|text| text.matches('\n').count() == 2));
    assert!(text.ends_with(").\n"), "{text}");
    assert_eq!(places(home).len(), 2);
    owner.signal(libc::SIGKILL);
    owner.wait();
    let released = Instant::now();
    assert!(cat.wait().success());
    assert!(released.elapsed() < Duration::from_secs(2), "{:?}", released.elapsed());
    assert_eq!(places(home), [odd]);
}

#[test]
fn a_suspended_waiter_lets_the_next_one_pass_and_keeps_its_place() {
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (home, dir) = (home.path(), dir.path());
    let mut owner = long(home, dir, "ann");
    until(|| list(home, dir).contains("held by ann").then_some(()));
    let (mut bob, _) = queued(home, dir, "bob", 0);
    let mut cat = ChildGuard(cli(home, dir).env("COLLAB_MEMBER", "cat").args(["lock", "cargo", "--", "sleep", "9"]).stderr(Stdio::null()).spawn().unwrap());
    until(|| list(home, dir).contains("\n  2. cat for ").then_some(()));
    bob.signal(libc::SIGSTOP);
    owner.signal(libc::SIGKILL);
    owner.wait();
    let released = Instant::now();
    let listed = until(|| Some(list(home, dir)).filter(|text| text.contains("held by cat")));
    assert!(released.elapsed() < Duration::from_secs(5), "{:?}", released.elapsed());
    // The holder is no longer a waiter.
    assert!(listed.lines().count() == 2 && listed.contains("\n  1. bob for "), "{listed}");
    bob.signal(libc::SIGCONT);
    std::thread::sleep(Duration::from_millis(1200));
    assert!(bob.0.try_wait().unwrap().is_none());
    cat.signal(libc::SIGKILL);
    cat.wait();
    assert!(bob.wait().success());
    assert_eq!(std::fs::read_to_string(dir.join("turns")).unwrap(), "bob\n");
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
