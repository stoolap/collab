//! A named resource held for the lifetime of one foreground command.

use std::ffi::OsString;
use std::io;
use std::path::Path;

pub use crate::names::{LOCK_NAME_ERROR as NAME_ERROR, valid_lock_name as valid_name};

pub fn run(args: &[OsString]) -> io::Result<()> {
    let [name, separator, command, rest @ ..] = args else { return Err(usage()) };
    if separator != "--" || command.is_empty() {
        return Err(usage());
    }
    let name = name.to_str().filter(|s| valid_name(s)).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, NAME_ERROR))?;
    platform::run(name, command, rest)
}

fn usage() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "usage: collab lock NAME -- COMMAND [ARGS ...]")
}

pub fn list() -> io::Result<()> {
    platform::list()
}

/// The current holder, if the kernel reports one. This inspection never waits.
pub fn held(name: &str, cwd: &Path) -> Option<String> {
    valid_name(name).then(|| platform::held(name, cwd)).flatten()
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use super::*;

    pub(super) fn run(_: &str, _: &OsString, _: &[OsString]) -> io::Result<()> {
        list()
    }

    pub(super) fn list() -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Resource locks need Linux or macOS."))
    }

    pub(super) fn held(_: &str, _: &Path) -> Option<String> {
        None
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use super::*;
    use crate::platform::lock_job::Notice;
    use crate::platform::paths::{self, Paths};
    use crate::platform::proc::{cloexec, exec, started_at, suspended};
    use serde::{Deserialize, Serialize};
    use std::fs::{self, File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    const DIR: &str = ".resource-locks";

    #[derive(Deserialize, Serialize)]
    struct Owner {
        pid: u32,
        process_start: i64,
        locked_at: i64,
        member: String,
        project: String,
        preview: String,
    }

    impl Owner {
        /// This process, from now on. None if the system does not tell its start.
        fn current(project: &str, command: &OsString, args: &[OsString]) -> Option<Self> {
            let pid = std::process::id();
            let process_start = started_at(pid)?;
            let member = std::env::var("COLLAB_MEMBER").ok().filter(|s| crate::runtime::hub::valid_name(s)).unwrap_or_else(|| "user".into());
            let argv = std::iter::once(command)
                .chain(args)
                .map(|word| {
                    let word = word.to_string_lossy();
                    if word.chars().any(|c| c.is_whitespace() || matches!(c, '\'' | '"')) { format!("{word:?}") } else { word.into_owned() }
                })
                .collect::<Vec<_>>()
                .join(" ");
            let masked = crate::rules::refusals::mask(&argv);
            let preview = line(&masked).chars().take(60).collect();
            Some(Owner { pid, process_start, locked_at: chrono::Utc::now().timestamp(), member, project: project.into(), preview })
        }

        fn write(&self, dir: &Path) -> io::Result<tempfile::NamedTempFile> {
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(&mut tmp, self)?;
            Ok(tmp)
        }

        fn read(path: &Path, pid: u32) -> Option<Self> {
            let f = open(path, false).ok()?;
            let owner: Self = serde_json::from_reader(f.take(8192)).ok()?;
            (owner.pid == pid && started_at(pid) == Some(owner.process_start)).then_some(owner)
        }

        fn label(&self, project: &str, show_command: bool) -> String {
            let age = age(chrono::Utc::now().timestamp().saturating_sub(self.locked_at).max(0) as u64);
            if self.project == project {
                let member = line(&self.member);
                if show_command { format!("{member} for {age} ({})", line(&self.preview)) } else { format!("{member} for {age}") }
            } else {
                let project_name = Path::new(&self.project).file_name().and_then(|s| s.to_str()).unwrap_or("another project");
                format!("{}/{} for {age}", line(project_name), line(&self.member))
            }
        }
    }

    fn line(text: &str) -> String {
        text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
    }

    fn age(s: u64) -> String {
        match s {
            0..60 => format!("{s}s"),
            60..3600 => format!("{}m", s / 60),
            _ => format!("{}h", s / 3600),
        }
    }

    fn project() -> io::Result<String> {
        Ok(Paths::near(&std::env::current_dir()?)?.root.to_string_lossy().into_owned())
    }

    fn open(path: &Path, create: bool) -> io::Result<File> {
        use crate::platform::files::{nonblocking_no_follow, private_mode};
        let f = nonblocking_no_follow(private_mode(OpenOptions::new().read(true).write(create).create(create))).open(path)?;
        if !f.metadata()?.is_file() {
            return Err(io::Error::other("A lock entry is not a regular file."));
        }
        Ok(f)
    }

    fn fcntl_lock(f: &File, op: libc::c_int) -> io::Result<libc::flock> {
        // SAFETY: all-zero flock is initialized; the specified fields select a
        // write lock from byte 0 through EOF, and fcntl uses the live pointer.
        let mut l: libc::flock = unsafe { std::mem::zeroed() };
        l.l_type = libc::F_WRLCK as _;
        l.l_whence = libc::SEEK_SET as _;
        if unsafe { libc::fcntl(f.as_raw_fd(), op, &mut l as *mut libc::flock) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(l)
    }

    fn holder(f: &File) -> io::Result<Option<u32>> {
        let l = fcntl_lock(f, libc::F_GETLK)?;
        Ok((l.l_type != libc::F_UNLCK as libc::c_short).then_some(l.l_pid as u32))
    }

    fn owner_path(dir: &Path, name: &str) -> PathBuf {
        dir.join(format!("{name}.owner"))
    }

    fn label(record: &Path, pid: u32, project: &str) -> String {
        Owner::read(record, pid).map_or_else(|| "unknown".into(), |owner| owner.label(project, true))
    }

    /// The lock file's inode names its queue. In a directory that ignores case,
    /// two spellings of a lock name open one file, and so share one kernel lock.
    fn queue(lock: &File) -> io::Result<u64> {
        use std::os::unix::fs::MetadataExt;
        Ok(lock.metadata()?.ino())
    }

    /// This process's place among the waiters for a lock: `QUEUE.ARRIVAL-PID.wait`.
    /// The process holds a kernel lock on the file, so the place ends with the
    /// process. A name is never used again, so a dead place is safe to remove.
    struct Place {
        turn: Turn,
        path: PathBuf,
        _file: File,
    }

    /// The arrival in nanoseconds since 1970 and the PID: the order of waiters.
    type Turn = (u128, u32);

    impl Place {
        fn take(dir: &Path, queue: u64, owner: &Owner) -> io::Result<Self> {
            let arrival = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
            let path = dir.join(format!("{queue}.{arrival}-{}.wait", owner.pid));
            let tmp = owner.write(dir)?;
            // Lock it before it has its name: a named place without a lock is dead.
            fcntl_lock(tmp.as_file(), libc::F_SETLK)?;
            let file = tmp.persist(&path).map_err(|e| e.error)?;
            Ok(Self { turn: (arrival, owner.pid), path, _file: file })
        }
    }

    /// The turn that a place's file name gives, if it is a place in `queue`.
    fn turn(leaf: &str, queue: u64) -> Option<Turn> {
        let (of, turn) = leaf.strip_suffix(".wait")?.split_once('.')?;
        let (arrival, pid) = turn.split_once('-')?;
        (of.parse() == Ok(queue)).then_some((arrival.parse().ok()?, pid.parse().ok()?))
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    /// The places in `queue` in the order of arrival, each with the process
    /// that waits there, none if it is dead. It does not open `own`: closing a
    /// second descriptor of a file drops this process's lock on it.
    fn places(dir: &Path, queue: u64, own: Option<Turn>) -> io::Result<Vec<(Turn, PathBuf, Option<u32>)>> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let Some(turn) = entry.file_name().to_str().and_then(|leaf| turn(leaf, queue)).filter(|turn| own != Some(*turn)) else { continue };
            // A place can end between the listing and this look at it.
            let Ok(file) = open(&entry.path(), false) else { continue };
            found.push((turn, entry.path(), holder(&file)?));
        }
        found.sort_unstable();
        Ok(found)
    }

    /// How many waiters go before this process. Removes the dead places.
    fn ahead(dir: &Path, queue: u64, own: Option<Turn>) -> io::Result<usize> {
        let mut before = 0;
        for (turn, path, pid) in places(dir, queue, own)? {
            match pid {
                // A suspended waiter cannot take the lock. It keeps its place.
                Some(pid) => before += usize::from(own.is_none_or(|own| turn < own) && !suspended(pid)),
                None => {
                    let _ = fs::remove_file(path);
                }
            }
        }
        Ok(before)
    }

    pub(super) fn held(name: &str, cwd: &Path) -> Option<String> {
        let dir = paths::collab_home().ok()?.join(DIR);
        let file = open(&dir.join(format!("{name}.lock")), false).ok()?;
        let pid = holder(&file).ok()??;
        let project = Paths::near(cwd).ok();
        if let Some(owner) = Owner::read(&owner_path(&dir, name), pid) {
            return Some(owner.label(project.as_ref().and_then(|p| p.root.to_str()).unwrap_or_default(), false));
        }
        Some(format!("PID {pid} (hold time unknown)"))
    }

    pub(super) fn run(name: &str, command: &OsString, args: &[OsString]) -> io::Result<()> {
        let mut job = Notice::open();
        let dir = paths::collab_home()?.join(DIR);
        paths::make_dir(&dir)?;
        let project = project()?;
        let f = open(&dir.join(format!("{name}.lock")), true)?;
        let queue = queue(&f)?;
        let mut waiting = None;
        let mut place: Option<Place> = None;
        let mut last = None;
        loop {
            let before = ahead(&dir, queue, place.as_ref().map(|p| p.turn))?;
            // The place only says whose turn it is; the kernel lock decides.
            if before == 0 {
                match fcntl_lock(&f, libc::F_SETLK) {
                    Ok(_) => break,
                    Err(e) if matches!(e.raw_os_error(), Some(libc::EACCES | libc::EAGAIN)) => {}
                    Err(e) => return Err(e),
                }
            }
            if waiting.is_none() {
                job.waiting();
                waiting = Some(Instant::now());
                place = Owner::current(&project, command, args).map(|owner| Place::take(&dir, queue, &owner)).transpose()?;
            }
            if let Some(pid) = holder(&f)?
                && last != Some((pid, before))
            {
                last = Some((pid, before));
                let label = label(&owner_path(&dir, name), pid, &project);
                let others = match before {
                    0 => String::new(),
                    1 => " 1 command waits before this one.".into(),
                    n => format!(" {n} commands wait before this one."),
                };
                let _ = writeln!(io::stderr(), "Waits for lock {name}: held by {label}.{others}");
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        drop(place);
        if let Some(start) = waiting {
            let _ = writeln!(io::stderr(), "Got lock {name} after {}.", age(start.elapsed().as_secs()));
        }
        // The record explains the kernel lock. A publication error cannot
        // invalidate the lock, and a record from a different holder is ignored.
        if let Some(owner) = Owner::current(&project, command, args) {
            let _ = owner.write(&dir).and_then(|tmp| paths::replace_kept(tmp, &owner_path(&dir, name)));
        }
        cloexec(f.as_raw_fd(), false)?;
        let mut cmd = Command::new(command);
        cmd.args(args);
        job.ready(&mut cmd);
        Err(exec(&mut cmd))
    }

    pub(super) fn list() -> io::Result<()> {
        let dir = paths::collab_home()?.join(DIR);
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let project = project()?;
        let mut held = Vec::new();
        for entry in entries.into_iter().flatten() {
            let entry = entry?;
            let leaf = entry.file_name();
            let Some(name) = leaf.to_str().and_then(|s| s.strip_suffix(".lock")).filter(|s| valid_name(s)) else { continue };
            let f = open(&entry.path(), false)?;
            if let Some(pid) = holder(&f)? {
                let mut text = format!("{name}: held by {}.", label(&owner_path(&dir, name), pid, &project));
                let live = places(&dir, queue(&f)?, None)?.into_iter().filter_map(|(_, path, pid)| Some((path, pid?)));
                for (i, (path, pid)) in live.enumerate() {
                    text += &format!("\n  {}. {}", i + 1, label(&path, pid, &project));
                }
                held.push(text);
            }
        }
        held.sort_unstable();
        if held.is_empty() {
            println!("No locks held.");
        } else {
            for line in held {
                println!("{line}");
            }
        }
        Ok(())
    }
}
