//! A named resource held for the lifetime of one foreground command.

use std::ffi::OsString;
use std::io;

pub const NAME_ERROR: &str = "Lock name must have 1 to 64 characters: letters (A–Z, a–z), digits, '.', '_' or '-'.";

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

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

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod platform {
    use super::*;

    pub(super) fn run(_: &str, _: &OsString, _: &[OsString]) -> io::Result<()> {
        list()
    }

    pub(super) fn list() -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Resource locks need Linux or macOS."))
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use super::*;
    use crate::harness::native::group::started_at;
    use crate::platform::paths::{self, Paths};
    use serde::{Deserialize, Serialize};
    use std::fs::{self, File, OpenOptions};
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::{fs::OpenOptionsExt, process::CommandExt};
    use std::path::Path;
    use std::process::Command;
    use std::time::{Duration, Instant};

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
        fn publish(dir: &Path, name: &str, project: &str, command: &OsString, args: &[OsString]) -> io::Result<()> {
            let pid = std::process::id();
            let Some(process_start) = started_at(pid) else { return Ok(()) };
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
            let owner = Owner { pid, process_start, locked_at: chrono::Utc::now().timestamp(), member, project: project.into(), preview };
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(&mut tmp, &owner)?;
            paths::replace_kept(tmp, &dir.join(format!("{name}.owner")))
        }

        fn read(dir: &Path, name: &str, pid: u32) -> Option<Self> {
            let f = open(&dir.join(format!("{name}.owner")), false).ok()?;
            let owner: Self = serde_json::from_reader(f.take(8192)).ok()?;
            (owner.pid == pid && started_at(pid) == Some(owner.process_start)).then_some(owner)
        }

        fn label(&self, project: &str) -> String {
            let age = age(chrono::Utc::now().timestamp().saturating_sub(self.locked_at).max(0) as u64);
            if self.project == project {
                format!("{} for {age} ({})", line(&self.member), line(&self.preview))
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
        let f = OpenOptions::new().read(true).write(create).create(create).mode(0o600).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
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

    fn inherit(f: &File) -> io::Result<()> {
        let fd = f.as_raw_fd();
        // SAFETY: f owns this fd; these operations only read and change its flags.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn holder_label(dir: &Path, name: &str, pid: u32, project: &str) -> String {
        Owner::read(dir, name, pid).map_or_else(|| "unknown".into(), |owner| owner.label(project))
    }

    pub(super) fn run(name: &str, command: &OsString, args: &[OsString]) -> io::Result<()> {
        let dir = paths::collab_home()?.join(DIR);
        paths::make_dir(&dir)?;
        let project = project()?;
        let f = open(&dir.join(format!("{name}.lock")), true)?;
        let mut waiting = None;
        let mut last = None;
        loop {
            match fcntl_lock(&f, libc::F_SETLK) {
                Ok(_) => break,
                Err(e) if matches!(e.raw_os_error(), Some(libc::EACCES | libc::EAGAIN)) => {}
                Err(e) => return Err(e),
            }
            waiting.get_or_insert_with(Instant::now);
            let Some(pid) = holder(&f)? else { continue };
            if last != Some(pid) {
                last = Some(pid);
                let label = holder_label(&dir, name, pid, &project);
                let _ = writeln!(io::stderr(), "Waits for lock {name}: held by {label}.");
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        if let Some(start) = waiting {
            let _ = writeln!(io::stderr(), "Got lock {name} after {}.", age(start.elapsed().as_secs()));
        }
        // The record explains the kernel lock. A publication error cannot
        // invalidate the lock, and a record from a different holder is ignored.
        let _ = Owner::publish(&dir, name, &project, command, args);
        inherit(&f)?;
        Err(Command::new(command).args(args).exec())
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
                let label = holder_label(&dir, name, pid, &project);
                held.push(format!("{name}: held by {label}."));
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
