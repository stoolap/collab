//! Tests of the process control on Unix.

#[cfg(target_os = "linux")]
use super::info::has_child;
use super::*;
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::thread;

#[test]
fn a_parent_that_the_system_does_not_name_leaves_the_caller_unknown() {
    // 40 → 30 → 20 → 10 → 1; the parent of 50 cannot be read, and 60 and 61 are a loop
    let parent = |pid| match pid {
        40 => Some(30),
        30 => Some(20),
        20 => Some(10),
        10 => Some(1),
        45 => Some(50),
        60 => Some(61),
        61 => Some(60),
        _ => None,
    };
    assert_eq!(descends(40, 20, parent), Some(true));
    assert_eq!(descends(40, 99, parent), Some(false));
    for unknown in [45, 50, 60] {
        assert_eq!(descends(unknown, 20, parent), None);
    }
}

#[test]
fn a_process_has_children_only_while_one_that_it_started_runs() {
    let mut parent = Command::new("sh")
        .args(["-c", "sleep 600 & echo $!; read -r line; kill $!; wait; echo; read -r line"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = BufReader::new(parent.stdout.take().unwrap()).lines();
    said.next().unwrap().unwrap();
    assert!(has_children(parent.id()).unwrap());
    use std::io::Write;
    parent.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
    said.next().unwrap().unwrap();
    assert!(!has_children(parent.id()).unwrap());
    drop(parent.stdin.take());
    parent.wait().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_process_list_that_cannot_be_read_is_not_an_empty_one() {
    let procs = tempfile::tempdir().unwrap();
    assert!(!has_child(procs.path(), 7).unwrap());
    // A process that ended during the walk has no file any more.
    std::fs::create_dir(procs.path().join("8")).unwrap();
    assert!(!has_child(procs.path(), 7).unwrap());
    std::fs::create_dir(procs.path().join("9")).unwrap();
    std::fs::write(procs.path().join("9/stat"), "9 (a) b) S 7 9 9").unwrap();
    assert!(has_child(procs.path(), 7).unwrap() && !has_child(procs.path(), 9).unwrap());
    std::fs::create_dir(procs.path().join("8/stat")).unwrap();
    assert!(has_child(procs.path(), 9).is_err());
    assert!(has_child(&procs.path().join("missing"), 7).is_err());
}

/// Whether what `start` starts can open the terminal, as sudo does.
fn opens_terminal(start: impl FnOnce(&mut Command) -> Child) -> String {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "(exec 3<>/dev/tty) 2>/dev/null && echo terminal || echo none"]).stdin(Stdio::null()).stdout(Stdio::piped());
    let child = start(&mut cmd);
    let pid = child.id();
    let out = child.wait_with_output().unwrap();
    ended(pid);
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Runs one of these tests as a collab in a terminal: in a process of its
/// own that leads a session with a pseudo terminal. What it printed.
pub(in crate::platform) fn in_a_terminal(test: &str) -> String {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    let (mut main, mut side) = (-1, -1);
    // SAFETY: both descriptors are writable, and the optional pointers are null.
    assert_eq!(unsafe { libc::openpty(&mut main, &mut side, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) }, 0);
    // SAFETY: openpty gave these two descriptors, which nothing else owns.
    let (_main, side) = unsafe { (OwnedFd::from_raw_fd(main), OwnedFd::from_raw_fd(side)) };
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", test, "--include-ignored", "--nocapture"]).stdin(Stdio::null());
    own_session(&mut cmd);
    let terminal = side.as_raw_fd();
    // SAFETY: only an ioctl on a descriptor that stays open until the exec.
    unsafe {
        cmd.pre_exec(move || if libc::ioctl(terminal, libc::TIOCSCTTY as _, 0) < 0 { Err(io::Error::last_os_error()) } else { Ok(()) });
    }
    let out = cmd.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    // a wrong name runs no test and is a success too
    assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
    text
}

/// Run by the test below as a collab in a terminal.
#[test]
#[ignore = "started by the test below"]
fn collab_in_a_terminal() {
    use std::os::unix::process::CommandExt;
    let results = [
        // As commands started before: a group in collab's session.
        opens_terminal(|cmd| cmd.process_group(0).spawn().unwrap()),
        opens_terminal(|cmd| spawn_group(cmd).unwrap()),
        opens_terminal(|cmd| spawn_tied(cmd).unwrap()),
        opens_terminal(|cmd| {
            own_session(cmd);
            cmd.spawn().unwrap()
        }),
    ];
    println!("opens: {}.", results.join(" "));
}

#[test]
fn a_member_s_command_cannot_open_the_person_s_terminal() {
    let out = in_a_terminal("platform::proc::tests::collab_in_a_terminal");
    assert!(out.contains("opens: terminal none none none."), "{out}");
}

/// Starts `script` as a `$` command runs, and waits for its first line.
pub(super) fn started(script: &str) -> (Child, BufReader<std::process::ChildStdout>) {
    let mut child = spawn_group(Command::new("sh").args(["-c", script]).stdout(Stdio::piped())).unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    out.read_line(&mut String::new()).unwrap();
    (child, out)
}

#[test]
fn a_stop_ends_a_process_that_the_command_is_just_starting() {
    // The shell starts one process after another, so that the signal comes
    // while it does. At times a group that is gone and one that ignores
    // SIGTERM are before it in the list.
    let (mut gone, _out) = started("echo x");
    gone.wait().unwrap();
    ended(gone.id());
    let stop = |worker: u64, round: u64, term: bool, other: u32| {
        let (mut child, _out) = started("echo x; i=0; while [ $i -lt 40 ]; do sleep 30 & i=$((i + 1)); done; wait");
        let pid = child.id();
        thread::sleep(std::time::Duration::from_micros((worker * 61 + round * 137) % 2000));
        let groups = [gone.id(), other, pid];
        kill_groups(if round == 0 { &groups } else { &groups[2..] }, term).unwrap();
        child.wait().unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while group_left(pid) && std::time::Instant::now() < end {
            thread::sleep(std::time::Duration::from_millis(1));
        }
        let left = group_left(pid);
        let _ = kill_group(pid);
        ended(pid);
        left
    };
    let left = [true, false].map(|term| {
        let (mut other, _out) = started("trap '' TERM; echo x; sleep 30");
        let pid = other.id();
        let left = thread::scope(|s| {
            let workers: Vec<_> = (0..16).map(|w| s.spawn(move || (0..20).filter(|&r| stop(w, r, term, pid)).count())).collect();
            workers.into_iter().map(|w| w.join().unwrap()).sum::<usize>()
        });
        let _ = kill_group(pid);
        other.wait().unwrap();
        ended(pid);
        left
    });
    assert_eq!(left, [0, 0], "of 320 commands each ran on after SIGTERM and SIGKILL");
}

#[test]
fn a_command_s_errors_are_kept_apart_from_its_output() {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "echo code; echo why >&2; exit 76"]);
    let ran = run_with_errors(&mut cmd, &|| false, 3).unwrap().unwrap();
    assert_eq!((&ran.out[..], &ran.errors[..], ran.status.code()), (&b"cod"[..], &b"why"[..], Some(76)));
    let ran = run_only_errors(&mut cmd, &|| false, 100).unwrap().unwrap();
    assert_eq!((&ran.out[..], &ran.errors[..], ran.status.code()), (&b""[..], &b"why\n"[..], Some(76)));
    assert!(run_with_errors(Command::new("sleep").arg("30"), &|| true, 1).unwrap().is_none());
}

#[test]
#[cfg(target_os = "linux")]
fn only_the_sessions_below_a_command_are_killed() {
    // its first line is the pid of a process in another session, the second of one in its own
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "setsid sh -c 'echo $$; exec sleep 30' & sleep 30 & sleep 0.2; echo $!; wait"]);
    let mut child = spawn_group(cmd.stdout(Stdio::piped())).unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut pid = || lines.next().unwrap().unwrap().parse::<u32>().unwrap();
    let (apart, own) = (pid(), pid());
    assert!(kill_sessions_below(child.id()));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while linux_state(apart).is_some() && std::time::Instant::now() < end {
        thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(linux_state(apart), None, "it was killed and waited for");
    assert!(linux_state(own).is_some_and(|state| state != 'Z') && child.try_wait().unwrap().is_none());
    assert!(!kill_sessions_below(child.id()));
    kill_group(child.id()).unwrap();
    child.wait().unwrap();
    ended(child.id());
}

#[test]
fn a_stop_lets_a_command_clean_up() {
    let (mut child, mut out) = started("trap 'sleep 0.02 && echo clean; exit' TERM; echo x; sleep 30");
    // The shell now waits for its `sleep 30`.
    thread::sleep(std::time::Duration::from_millis(300));
    kill_groups(&[child.id()], true).unwrap();
    let mut rest = String::new();
    out.read_line(&mut rest).unwrap();
    child.wait().unwrap();
    ended(child.id());
    assert_eq!(rest, "clean\n");
}

#[test]
fn a_kill_ends_what_its_child_started_in_a_session_of_its_own() {
    // as Claude Code runs a Bash command: setsid, out of the child's group;
    // through perl, as macOS has no setsid command
    let script = "perl -MPOSIX -e 'POSIX::setsid() > 0 or die; exec @ARGV' sleep 300 & echo $!; wait";
    let mut child = Command::new("sh").args(["-c", script]).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let pid = line.trim().to_owned();
    let alive = || Command::new("ps").args(["-o", "stat=", "-p", &pid]).output().unwrap().stdout.first().is_some_and(|s| *s != b'Z');
    assert!(alive(), "sleep {pid} runs");
    kill_tree(&mut child);
    let gone = (0..50).any(|_| {
        thread::sleep(std::time::Duration::from_millis(20));
        !alive()
    });
    assert!(gone, "sleep {pid} lives on");
}
