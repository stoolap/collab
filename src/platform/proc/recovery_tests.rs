#[cfg(target_os = "linux")]
use super::info::TICKS;
use super::recovery::sweep_group;
use super::*;
use std::process::Command;
use std::time::{Duration, Instant};

/// Whether `target` (-pgid: a group) exists now.
fn exists(target: i32) -> bool {
    // SAFETY: signal 0 only asks whether the target exists
    let r = unsafe { libc::kill(target, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

/// Whether `target` is still there after a killed one had time to be
/// reaped.
pub(crate) fn alive(target: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let found = exists(target);
        if !found || Instant::now() >= deadline {
            return found;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A group led by `sh`, with a background `sleep` of its own: (leader,
/// child), the leader's child reaped by a thread.
pub(crate) fn group(dir: &std::path::Path) -> (i32, i32) {
    let f = dir.join("pids");
    let mut c = Command::new("sh");
    c.arg("-c").arg(format!("sleep 300 & echo $$ $! > {}; wait", f.display()));
    let mut child = crate::platform::proc::spawn_group(&mut c).unwrap();
    std::thread::spawn(move || child.wait());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some((a, b)) = std::fs::read_to_string(&f).unwrap_or_default().trim().split_once(' ') {
            return (a.parse().unwrap(), b.parse().unwrap());
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_group_proven_the_command_s_is_killed_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (leader, child) = group(dir.path());
    let started = started_at(leader as u32).unwrap();
    assert_eq!(sweep_group(leader as i64, started), Swept::Stopped);
    assert!(!alive(-leader) && !alive(child));
}

#[test]
fn a_group_not_proven_is_left_and_said_to_maybe_run() {
    let dir = tempfile::tempdir().unwrap();
    // a leader that started at another time: its pid used again
    let (leader, child) = group(dir.path());
    let started = started_at(leader as u32).unwrap();
    assert_eq!(sweep_group(leader as i64, started + 1), Swept::Unknown(leader as i64));
    assert!(exists(leader));
    // its leader gone, its child on: not proven either
    unsafe { libc::kill(leader, libc::SIGKILL) };
    assert!(!alive(leader));
    assert_eq!(sweep_group(leader as i64, started), Swept::Unknown(leader as i64));
    assert!(exists(child), "the child was killed");
    unsafe { libc::kill(-leader, libc::SIGKILL) };
    assert!(!alive(-leader));
    assert_eq!(sweep_group(leader as i64, started), Swept::Gone);
}

#[cfg(target_os = "linux")]
#[test]
fn a_group_kept_in_another_boot_is_gone_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (leader, child) = group(dir.path());
    // the same pid and ticks, kept in another boot
    let other = started_at(leader as u32).unwrap() ^ 1 << TICKS;
    assert_eq!(sweep_group(leader as i64, other), Swept::Gone);
    assert!(exists(leader) && exists(child), "a group of this boot was killed");
    unsafe { libc::kill(-leader, libc::SIGKILL) };
    assert!(!alive(-leader));
}
