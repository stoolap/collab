//! A process and all that is under it, found by parent and ended together.

#[cfg(target_os = "macos")]
use super::info::children;
#[cfg(target_os = "linux")]
use super::info::{linux_processes, session_of, started_at};
#[cfg(windows)]
use super::signal_group;
use super::{ended, kill_group};
#[cfg(windows)]
use std::process::Stdio;
use std::process::{Child, Command};

#[cfg(target_os = "linux")]
pub(super) fn exit_descendants() -> Vec<i32> {
    linux_descendants(std::process::id())
}

#[cfg(target_os = "linux")]
fn linux_descendants(pid: u32) -> Vec<i32> {
    // What cannot be read is left out: the rest must still end.
    let pairs = linux_processes("/proc".as_ref()).into_iter().flatten().filter_map(Result::ok);
    tree(pid as i32, &pairs.collect::<Vec<_>>())
}

/// Kills what `pid`, a group that `spawn_group` started, runs in sessions of
/// their own: the containers of a `podman build`, which then ends and cleans
/// up by itself. Returns whether there was one.
#[cfg(target_os = "linux")]
pub fn kill_sessions_below(pid: u32) -> bool {
    let started = linux_descendants(pid).into_iter().map(|below| (below, started_at(below as u32)));
    // The second look comes after each has its start time: a number that
    // another program got since is not below `pid`, or started later.
    let started: Vec<_> = started.collect();
    let below = linux_descendants(pid);
    let mut killed = false;
    for (process, start) in started {
        let id = process as u32;
        if start.is_some() && below.contains(&process) && session_of(id).is_some_and(|session| session != pid) && started_at(id) == start {
            signal_pid(process);
            killed = true;
        }
    }
    killed
}

#[cfg(target_os = "macos")]
pub(super) fn exit_descendants() -> Vec<i32> {
    let mut out = vec![std::process::id() as i32];
    let mut i = 0;
    while i < out.len() {
        let pid = out[i];
        i += 1;
        out.extend(children(pid).unwrap_or_default());
    }
    out.remove(0);
    out
}

/// Stops `child` and every process under it. Claude Code runs each Bash
/// command in a session of its own, out of reach of a kill of its group, so
/// they are found by parent before it goes; else a cargo test or a sleep it
/// started lives on.
pub fn kill_tree(child: &mut Child) {
    kill_tree_of(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// Ends `child`, what it started, and what is left in its group.
pub(crate) fn end_child(child: &mut Child) {
    let pid = child.id();
    // On Windows all of them are in its job, which one system call ends.
    // `taskkill` is a program that must start first.
    #[cfg(windows)]
    if matches!(signal_group(pid), Ok(true)) {
        let _ = child.wait();
        return ended(pid);
    }
    kill_tree(child);
    let _ = kill_group(pid);
    ended(pid);
}

/// `kill_tree` of a process whose `Child` another thread holds, to wait
/// for it: the processes under `pid`, then `pid`.
pub fn kill_tree_of(pid: u32) {
    #[cfg(unix)]
    {
        let under = descendants(pid);
        for pid in under.into_iter().rev() {
            signal_pid(pid);
        }
        signal_pid(pid as i32);
    }
    #[cfg(windows)]
    {
        let _ = taskkill(&[pid]);
    }
}

#[cfg(unix)]
pub(super) fn signal_pid(pid: i32) {
    if pid > 0 {
        // SAFETY: a signal to one process in the descendant list.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

/// The processes under `pid`, from ps's parent of each.
#[cfg(unix)]
fn descendants(pid: u32) -> Vec<i32> {
    let Ok(o) = Command::new("ps").args(["-A", "-o", "pid=", "-o", "ppid="]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&o.stdout);
    let pairs: Vec<(i32, i32)> = text
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect();
    tree(pid as i32, &pairs)
}

#[cfg(unix)]
fn tree(pid: i32, pairs: &[(i32, i32)]) -> Vec<i32> {
    let mut out = vec![pid];
    let mut i = 0;
    while i < out.len() {
        let p = out[i];
        out.extend(pairs.iter().filter(|(_, pp)| *pp == p).map(|(c, _)| *c));
        i += 1;
    }
    out.remove(0);
    out
}

/// `taskkill /F /T`: each of `pids` with the processes under it.
#[cfg(windows)]
fn taskkill(pids: &[u32]) -> std::io::Result<()> {
    let mut cmd = Command::new("taskkill");
    cmd.args(["/F", "/T"]);
    for p in pids {
        cmd.arg("/PID").arg(p.to_string());
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null()).status().map(drop)
}
