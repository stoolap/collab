//! A command and what it starts, ended together (task 678). On Unix a
//! command runs in a process group of its own, and a kill goes to the
//! group; Claude Code's Bash commands leave the group, so a member's tree
//! is found by parent. On Windows `taskkill /T` ends a process with the
//! tree under it, both ways.

use std::process::{Child, Command, Stdio};

/// Runs `cmd` in a group of its own, for `kill_groups`.
pub fn own_group(cmd: &mut Command) -> &mut Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    }
    #[cfg(windows)]
    cmd
}

/// Ends the groups `own_group` started, led by `pids`: with SIGTERM when
/// `term`, else SIGKILL; on Windows at once either way.
pub fn kill_groups(pids: &[u32], term: bool) -> std::io::Result<()> {
    if pids.is_empty() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        let groups = pids.iter().map(|p| format!("-{p}"));
        Command::new("kill").arg(if term { "-TERM" } else { "-KILL" }).arg("--").args(groups).stderr(Stdio::null()).status().map(drop)
    }
    #[cfg(windows)]
    {
        let _ = term;
        taskkill(pids)
    }
}

/// Stops `child` and every process under it. Claude Code runs each Bash
/// command in a session of its own, out of reach of a kill of its group, so
/// they are found by parent before it goes; else a cargo test or a sleep it
/// started lives on.
pub fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        let under = descendants(child.id());
        let _ = child.kill();
        let _ = child.wait();
        if !under.is_empty() {
            let _ = Command::new("kill").arg("-KILL").arg("--").args(under.iter().map(u32::to_string)).stderr(Stdio::null()).status();
        }
    }
    #[cfg(windows)]
    {
        let _ = taskkill(&[child.id()]);
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The processes under `pid`, from ps's parent of each.
#[cfg(unix)]
fn descendants(pid: u32) -> Vec<u32> {
    let Ok(o) = Command::new("ps").args(["-A", "-o", "pid=", "-o", "ppid="]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&o.stdout);
    let pairs: Vec<(u32, u32)> = text
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
        })
        .collect();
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::thread;

    #[test]
    fn a_kill_ends_what_its_child_started_in_a_session_of_its_own() {
        // as Claude Code runs a Bash command: setsid, out of the child's group
        let mut child = Command::new("sh").args(["-c", "setsid sleep 300 & echo $!; wait"]).stdout(Stdio::piped()).spawn().unwrap();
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
}
