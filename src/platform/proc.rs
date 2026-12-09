//! A command and what it starts, ended together (task 678). On Unix a
//! command runs in a process group of its own, and a kill goes to the
//! group; Claude Code's Bash commands leave the group, so a member's tree
//! is found by parent. On Windows a command runs in a Job Object of its
//! own, which what it starts joins: `taskkill /T` follows parents, and Git
//! Bash's `sleep 30 &` has none left, as the forks between have ended. A
//! member's tree is ended with `taskkill /T`.

use std::process::{Child, Command, Stdio};

/// Starts `cmd` in a group of its own, for `kill_groups`; `ended` once it
/// is waited for.
pub fn spawn_group(cmd: &mut Command) -> std::io::Result<Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0).spawn()
    }
    #[cfg(windows)]
    job::spawn(cmd, false)
}

/// `spawn_group`, but on Windows its job also ends when collab does, however
/// collab ends: an OpenAI member's command (plan #8608). On Unix collab's
/// start looks for what is left (`harness::openai::group`).
pub fn spawn_tied(cmd: &mut Command) -> std::io::Result<Child> {
    #[cfg(unix)]
    return spawn_group(cmd);
    #[cfg(windows)]
    job::spawn(cmd, true)
}

/// The group `spawn_group` started as `pid` is waited for: on Windows its
/// job's handle is closed.
pub fn ended(pid: u32) {
    #[cfg(unix)]
    let _ = pid;
    #[cfg(windows)]
    job::close(pid);
}

/// Ends the groups `spawn_group` started, led by `pids`: with SIGTERM when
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
        pids.iter().try_for_each(|&p| job::terminate(p))
    }
}

/// Ends the group `spawn_group` started, led by `pid`, with SIGKILL: one
/// OS call, its failure returned. On Windows its job is ended.
pub fn kill_group(pid: u32) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let pgid = i32::try_from(pid).map_err(std::io::Error::other)?;
        // SAFETY: a signal to the group spawn_group made, led by pid
        match unsafe { libc::kill(-pgid, libc::SIGKILL) } {
            0 => Ok(()),
            _ => Err(std::io::Error::last_os_error()),
        }
    }
    #[cfg(windows)]
    job::terminate(pid)
}

/// Whether the group led by `pid` still has a process, its leader reaped
/// first: a leader not reaped is still in it. On Windows its job's count
/// of processes; a query that fails says yes.
pub fn group_left(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pgid) = i32::try_from(pid) else { return false };
        // SAFETY: signal 0 only asks whether the group has a process
        let found = unsafe { libc::kill(-pgid, 0) } == 0;
        found || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(windows)]
    job::active(pid)
}

/// Each group a Job Object: the command starts suspended, joins its job,
/// then runs, so all it starts is in the job from its first instruction.
#[cfg(windows)]
mod job {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command};
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation, QueryInformationJobObject,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::CREATE_SUSPENDED;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        // a process started suspended runs on: std keeps no handle to its thread
        fn NtResumeProcess(process: HANDLE) -> i32;
    }

    /// Each running group's job by its pid; a handle as usize, to be Send.
    static JOBS: Mutex<Vec<(u32, usize)>> = Mutex::new(Vec::new());

    /// `tied`: the job's processes end when its last handle, collab's, is
    /// closed, as when collab ends.
    pub fn spawn(cmd: &mut Command, tied: bool) -> io::Result<Child> {
        let mut child = cmd.creation_flags(CREATE_SUSPENDED).spawn()?;
        let process = child.as_raw_handle() as HANDLE;
        // SAFETY: process is the child's live handle; job is checked before use
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        let tie = |job: HANDLE| {
            // SAFETY: a zeroed limit is no limit; job is a live job handle
            let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            unsafe { SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limit).cast(), size) != 0 }
        };
        if job.is_null() || (tied && !tie(job)) || unsafe { AssignProcessToJobObject(job, process) } == 0 {
            let e = io::Error::last_os_error();
            if !job.is_null() {
                unsafe { CloseHandle(job) };
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        JOBS.lock().unwrap_or_else(|e| e.into_inner()).push((child.id(), job as usize));
        // SAFETY: as above
        unsafe { NtResumeProcess(process) };
        Ok(child)
    }

    /// Ends every process in `pid`'s job, with exit code 1.
    pub fn terminate(pid: u32) -> io::Result<()> {
        let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        match jobs.iter().find(|(p, _)| *p == pid) {
            // SAFETY: the handle is open until close takes it out
            Some(&(_, job)) if unsafe { TerminateJobObject(job as HANDLE, 1) } == 0 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        }
    }

    /// Whether `pid`'s job still has a process; a query that fails is
    /// unknown, so yes. A job closed or never made has none.
    pub fn active(pid: u32) -> bool {
        let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(&(_, job)) = jobs.iter().find(|(p, _)| *p == pid) else { return false };
        // SAFETY: the handle is open until close takes it out; info is as
        // large as the size given
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32;
        let ok = unsafe { QueryInformationJobObject(job as HANDLE, JobObjectBasicAccountingInformation, (&raw mut info).cast(), size, std::ptr::null_mut()) };
        ok == 0 || info.ActiveProcesses > 0
    }

    pub fn close(pid: u32) {
        let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = jobs.iter().position(|(p, _)| *p == pid) {
            let (_, job) = jobs.swap_remove(i);
            // SAFETY: taken out of JOBS, so closed once
            unsafe { CloseHandle(job as HANDLE) };
        }
    }
}

/// Lifts the soft limit on open files toward the hard one: macOS starts a
/// shell at 256, and a group's connections, database, git and checks are
/// more at once (task 749). 10240 is the most macOS takes.
pub fn raise_file_limit() {
    #[cfg(unix)]
    {
        let mut l = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: l is a valid rlimit for both calls
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < l.rlim_max.min(10240) {
                l.rlim_cur = l.rlim_max.min(10240);
                libc::setrlimit(libc::RLIMIT_NOFILE, &l);
            }
        }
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
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::time::{Duration, Instant};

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
}
