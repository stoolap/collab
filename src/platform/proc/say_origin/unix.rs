use super::{PeerServer, SayOrigin};
use crate::platform::{files, paths};
use std::fs::{File, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Start(u64, u64);

pub(super) struct Record {
    dir: PathBuf,
    pid: u32,
    file: File,
}

impl Record {
    #[cfg(not(test))]
    pub(super) fn current(dir: &Path) -> io::Result<Self> {
        let pid = std::process::id();
        let start = start_of(pid).ok_or_else(|| io::Error::other("Cannot read this process's start time."))?;
        Self::register(dir, pid, start)
    }

    fn register(dir: &Path, pid: u32, start: Start) -> io::Result<Self> {
        paths::make_private_dir(dir, true)?;
        files::check_private_dir(dir)?;
        for entry in dir.read_dir()?.flatten() {
            if entry.file_name().to_str().is_some_and(|name| name.parse::<u32>().is_ok()) {
                let path = entry.path();
                if let Ok(file) = files::open_owned(&path, false, true)
                    && file.try_lock().is_ok()
                {
                    remove_own_file(&path, &file);
                }
            }
        }
        let mut pending = tempfile::NamedTempFile::new_in(dir)?;
        pending.as_file().try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::other("Cannot lock the new group record."),
            TryLockError::Error(error) => error,
        })?;
        write!(pending, "{} {}", start.0, start.1)?;
        let file = pending.persist_noclobber(dir.join(pid.to_string())).map_err(|error| error.error)?;
        Ok(Self { dir: dir.to_owned(), pid, file })
    }

    pub(super) fn say_origin(&self, peer: u32) -> Option<SayOrigin> {
        classify(peer, self.pid, super::super::parent_of, |pid| self.registered(pid))
    }

    /// A server that a member's process started is refused too: that member
    /// could answer there as the person.
    pub(super) fn peer_server(&self, peer: u32) -> PeerServer {
        if peer == self.pid {
            PeerServer::Own
        } else if self.registered(peer) && self.say_origin(peer) == Some(SayOrigin::Person) {
            PeerServer::Group
        } else {
            PeerServer::NotServer
        }
    }

    fn registered(&self, pid: u32) -> bool {
        // The start time is read of a recorded process only. macOS does not
        // give that of another user's process, such as root's `login`.
        recorded(&self.dir, pid).is_some_and(|start| start_of(pid) == Some(start))
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        remove_own_file(&self.dir.join(self.pid.to_string()), &self.file);
    }
}

fn remove_own_file(path: &Path, file: &File) {
    if let Ok(meta) = file.metadata()
        && files::unix_regular_id(path) == Some((meta.dev(), meta.ino()))
    {
        let _ = std::fs::remove_file(path);
    }
}

/// The start time in the record of `pid`, if its server still holds the lock.
fn recorded(dir: &Path, pid: u32) -> Option<Start> {
    let file = files::open_owned(&dir.join(pid.to_string()), false, true).ok()?;
    if !matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)) {
        return None;
    }
    let mut text = String::new();
    file.take(64).read_to_string(&mut text).ok()?;
    let (a, b) = text.split_once(' ')?;
    Some(Start(a.parse().ok()?, b.parse().ok()?))
}

fn classify(peer: u32, own: u32, parent: impl Fn(u32) -> Option<u32>, registered: impl Fn(u32) -> bool) -> Option<SayOrigin> {
    let mut pid = parent(peer)?;
    let mut other = None;
    for _ in 0..1024 {
        if pid == own {
            return Some(SayOrigin::OwnGroup);
        }
        if pid <= 1 {
            return match other {
                None => Some(SayOrigin::Person),
                Some(group) => super::super::descends(own, group, parent).map(|shared| if shared { SayOrigin::Person } else { SayOrigin::OtherGroup }),
            };
        }
        if other.is_none() && registered(pid) {
            other = Some(pid);
        }
        pid = parent(pid)?;
    }
    None
}

#[cfg(target_os = "linux")]
fn start_of(pid: u32) -> Option<Start> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = stat.iter().rposition(|&b| b == b')')?;
    let ticks = std::str::from_utf8(&stat[end + 1..]).ok()?.split_whitespace().nth(19)?.parse().ok()?;
    Some(Start(ticks, 0))
}

#[cfg(target_os = "macos")]
fn start_of(pid: u32) -> Option<Start> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: info holds size writable bytes. The kernel fills the BSD process record.
    let info = unsafe {
        (libc::proc_pidinfo(i32::try_from(pid).ok()?, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) == size).then(|| info.assume_init())
    }?;
    Some(Start(info.pbi_start_tvsec, info.pbi_start_tvusec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn say_origin_uses_a_live_record_with_the_same_start_time() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("group-processes");
        paths::make_private_dir(&dir, false).unwrap();
        let start = Start(20, 0);
        let old = dir.join("41");
        tempfile::NamedTempFile::new_in(&dir).unwrap().persist(&old).unwrap();
        let live = Record::register(&dir, 42, start).unwrap();
        assert!(!old.exists());
        assert_eq!(recorded(&dir, 42), Some(start));
        let sibling = Record::register(&dir, 43, Start(21, 0)).unwrap();
        assert_eq!(recorded(&dir, 42), Some(start));
        drop((sibling, live));
        assert!(!dir.join("42").exists());
        assert_eq!(recorded(&dir, 42), None);
    }

    /// Real processes, up to the first one: root has some of them on macOS.
    #[test]
    fn say_origin_finds_the_group_of_a_live_process() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let start = |cmd: &mut Command| cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        // Both end when their input closes.
        let mut member = start(Command::new("sh").args(["-c", "sh -c 'echo $$; read x'; :"]));
        let mut own = start(&mut Command::new("cat"));
        let mut line = String::new();
        BufReader::new(member.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let peer = line.trim().parse().unwrap();

        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("group-processes");
        let receiver = Record::register(&dir, own.id(), start_of(own.id()).unwrap()).unwrap();
        assert_eq!(receiver.say_origin(peer), Some(SayOrigin::Person));
        let identity = start_of(member.id()).unwrap();
        let other = Record::register(&dir, member.id(), Start(identity.0 + 1, identity.1)).unwrap();
        assert_eq!(receiver.say_origin(peer), Some(SayOrigin::Person), "a reused process id");
        drop(other);
        let other = Record::register(&dir, member.id(), identity).unwrap();
        assert_eq!(receiver.say_origin(peer), Some(SayOrigin::OtherGroup));
        assert_eq!(other.say_origin(peer), Some(SayOrigin::OwnGroup));
        assert_eq!(receiver.peer_server(member.id()), PeerServer::Group);
        assert_eq!(receiver.peer_server(peer), PeerServer::NotServer, "a process of that server");
        assert_eq!(receiver.peer_server(own.id()), PeerServer::Own);
        assert_eq!(receiver.peer_server(std::process::id()), PeerServer::NotServer);
        // The server of `other` started `peer`. As a server too, `peer` is one
        // that a member started: only a group under the same server hears it.
        let nested = Record::register(&dir, peer, start_of(peer).unwrap()).unwrap();
        assert_eq!(receiver.peer_server(peer), PeerServer::NotServer);
        assert_eq!(other.peer_server(peer), PeerServer::NotServer);
        let test = std::process::id();
        let parent = Record::register(&dir, test, start_of(test).unwrap()).unwrap();
        assert_eq!(receiver.peer_server(member.id()), PeerServer::Group, "both trial groups under one server");
        drop((nested, parent));
        for child in [&mut member, &mut own] {
            drop(child.stdin.take());
            child.wait().unwrap();
        }
    }

    #[test]
    #[ignore = "measure on a quiet core"]
    fn say_origin_lookup_cost() {
        use std::sync::atomic::Ordering::Relaxed;
        let loops: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
        let before = std::env::var_os("COLLAB_BENCH_OWN_ONLY").is_some();
        let temp = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        let record = Record::register(&temp.path().join("origins"), pid, start_of(pid).unwrap()).unwrap();
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = std::time::Instant::now();
        for _ in 0..loops {
            let denied = if before {
                super::super::super::own_descendant(pid) == Some(true)
            } else {
                record.say_origin(pid).is_some_and(|origin| origin != SayOrigin::Person)
            };
            assert!(!std::hint::black_box(denied));
        }
        let elapsed = start.elapsed().as_nanos();
        println!("COLLAB_BENCH {} {} {elapsed}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
    }

    #[test]
    fn say_origin_keeps_the_person_of_a_nested_trial_group() {
        let parent = |pid| match pid {
            20 => Some(10),
            30 | 31 => Some(20),
            40 => Some(30),
            10 | 50 => Some(1),
            51 => Some(50),
            _ => None,
        };
        let marked = |pid| matches!(pid, 20 | 30 | 50);
        assert_eq!(classify(31, 30, parent, marked), Some(SayOrigin::Person));
        assert_eq!(classify(40, 30, parent, marked), Some(SayOrigin::OwnGroup));
        assert_eq!(classify(51, 30, parent, marked), Some(SayOrigin::OtherGroup));
        assert_eq!(classify(10, 30, parent, marked), Some(SayOrigin::Person));
        assert_eq!(classify(99, 30, parent, marked), None);
    }
}
