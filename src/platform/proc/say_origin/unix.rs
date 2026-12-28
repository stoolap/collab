use super::SayOrigin;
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
        let (_, start) = process(pid).ok_or_else(|| io::Error::other("Cannot read this process's start time."))?;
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
        classify(peer, self.pid, process, |pid, start| registered(&self.dir, pid, start))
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

fn registered(dir: &Path, pid: u32, start: Start) -> bool {
    let Ok(file) = files::open_owned(&dir.join(pid.to_string()), false, true) else { return false };
    if !matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)) {
        return false;
    }
    let mut text = String::new();
    file.take(64).read_to_string(&mut text).is_ok() && text.split_once(' ').and_then(|(a, b)| Some(Start(a.parse().ok()?, b.parse().ok()?))) == Some(start)
}

fn classify(peer: u32, own: u32, process: impl Fn(u32) -> Option<(u32, Start)>, registered: impl Fn(u32, Start) -> bool) -> Option<SayOrigin> {
    let mut pid = process(peer)?.0;
    let mut other = None;
    for _ in 0..1024 {
        if pid == own {
            return Some(SayOrigin::OwnGroup);
        }
        if pid <= 1 {
            return match other {
                None => Some(SayOrigin::Person),
                Some(group) => {
                    super::super::descends(own, group, |p| process(p).map(|p| p.0)).map(|shared| if shared { SayOrigin::Person } else { SayOrigin::OtherGroup })
                }
            };
        }
        let (parent, start) = process(pid)?;
        if other.is_none() && registered(pid, start) {
            other = Some(pid);
        }
        pid = parent;
    }
    None
}

#[cfg(target_os = "linux")]
fn process(pid: u32) -> Option<(u32, Start)> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = stat.iter().rposition(|&b| b == b')')?;
    let mut fields = std::str::from_utf8(&stat[end + 1..]).ok()?.split_whitespace();
    let parent = fields.nth(1)?.parse().ok()?;
    let ticks = fields.nth(17)?.parse().ok()?;
    Some((parent, Start(ticks, 0)))
}

#[cfg(target_os = "macos")]
fn process(pid: u32) -> Option<(u32, Start)> {
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: info holds size writable bytes. The kernel fills the BSD process record.
    let info = unsafe {
        (libc::proc_pidinfo(i32::try_from(pid).ok()?, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) == size).then(|| info.assume_init())
    }?;
    Some((info.pbi_ppid, Start(info.pbi_start_tvsec, info.pbi_start_tvusec)))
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
        assert!(registered(&dir, 42, start));
        assert!(!registered(&dir, 42, Start(21, 0)));
        let sibling = Record::register(&dir, 43, start).unwrap();
        assert!(registered(&dir, 42, start));
        drop((sibling, live));
        assert!(!dir.join("42").exists());
        assert!(!registered(&dir, 42, start));
    }

    #[test]
    fn say_origin_reads_the_live_process_identity() {
        let pid = std::process::id();
        let (parent, start) = process(pid).unwrap();
        assert_eq!(Some(parent), super::super::super::parent_of(pid));
        assert_ne!(start, Start(0, 0));
    }

    #[test]
    #[ignore = "measure on a quiet core"]
    fn say_origin_lookup_cost() {
        use std::sync::atomic::Ordering::Relaxed;
        let loops: u64 = std::env::var("COLLAB_BENCH_LOOPS").unwrap().parse().unwrap();
        let before = std::env::var_os("COLLAB_BENCH_OWN_ONLY").is_some();
        let temp = tempfile::tempdir().unwrap();
        let pid = std::process::id();
        let record = Record::register(&temp.path().join("origins"), pid, process(pid).unwrap().1).unwrap();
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
        let process = |pid| {
            Some((
                match pid {
                    20 => 10,
                    30 | 31 => 20,
                    40 => 30,
                    10 | 50 => 1,
                    51 => 50,
                    _ => return None,
                },
                Start(pid.into(), 0),
            ))
        };
        let marked = |pid, start| matches!(pid, 20 | 30 | 50) && start == Start(pid.into(), 0);
        assert_eq!(classify(31, 30, process, marked), Some(SayOrigin::Person));
        assert_eq!(classify(40, 30, process, marked), Some(SayOrigin::OwnGroup));
        assert_eq!(classify(51, 30, process, marked), Some(SayOrigin::OtherGroup));
        assert_eq!(classify(10, 30, process, marked), Some(SayOrigin::Person));
        assert_eq!(classify(99, 30, process, marked), None);
    }
}
