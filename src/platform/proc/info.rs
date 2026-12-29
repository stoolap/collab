//! What the system says about a process: its parent, children, session,
//! folder, state and start time.

#[cfg(windows)]
use super::job;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::io;

/// The session `pid` is in, as the kernel says it. On Windows the group that
/// this process started and whose job `pid` is in.
pub fn session_of(pid: u32) -> Option<u32> {
    #[cfg(unix)]
    {
        // SAFETY: getsid takes a pid and no pointer.
        let session = unsafe { libc::getsid(i32::try_from(pid).ok()?) };
        u32::try_from(session).ok().filter(|&session| session > 0)
    }
    #[cfg(windows)]
    job::leader(pid)
}

/// The device and inode of the regular file that takes the stdout of `pid`,
/// as `files::unix_regular_id` gives them.
pub(crate) fn stdout_file(pid: u32) -> Option<(u64, u64)> {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
    #[cfg(target_os = "linux")]
    return super::files::unix_regular_id(std::path::Path::new(&format!("/proc/{pid}/fd/1")));
    #[cfg(target_os = "macos")]
    {
        /// `struct vnode_fdinfo` of <sys/proc_info.h>.
        #[repr(C)]
        struct VnodeFd {
            open_flags: u32,
            status: u32,
            offset: i64,
            kind: i32,
            guard_flags: u32,
            vnode: libc::vnode_info,
        }
        const PROC_PIDFDVNODEINFO: i32 = 1;
        let mut info = std::mem::MaybeUninit::<VnodeFd>::zeroed();
        let size = std::mem::size_of::<VnodeFd>() as i32;
        // SAFETY: info has size writable bytes, and any bytes are a valid VnodeFd.
        let info = unsafe {
            (libc::proc_pidfdinfo(i32::try_from(pid).ok()?, 1, PROC_PIDFDVNODEINFO, info.as_mut_ptr().cast(), size) == size).then(|| info.assume_init())
        }?;
        let stat = info.vnode.vi_stat;
        // As std widens st_dev, which is signed.
        (stat.vst_mode & libc::S_IFMT == libc::S_IFREG).then_some((stat.vst_dev as i32 as u64, stat.vst_ino))
    }
}

/// The folder `pid` works in.
pub(crate) fn folder_of(pid: u32) -> Option<std::path::PathBuf> {
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
    #[cfg(target_os = "linux")]
    return std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as i32;
        // SAFETY: info has size writable bytes, and any bytes are a valid proc_vnodepathinfo.
        let info = unsafe {
            (libc::proc_pidinfo(i32::try_from(pid).ok()?, libc::PROC_PIDVNODEPATHINFO, 0, info.as_mut_ptr().cast(), size) == size).then(|| info.assume_init())
        }?;
        let path: Vec<u8> = info.pvi_cdir.vip_path.as_flattened().iter().map(|&c| c as u8).take_while(|&b| b != 0).collect();
        (!path.is_empty()).then(|| std::ffi::OsStr::from_bytes(&path).into())
    }
}

/// A process's program name, and whether it runs as root.
#[derive(Debug, PartialEq, Eq)]
pub struct Caller {
    pub name: String,
    pub root: bool,
}

/// The process that started `pid`, as the kernel names it. A program can
/// choose its own name, but not run as root.
pub fn caller_of(pid: u32) -> Option<Caller> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let parent = parent_of(pid)?;
        let dir = std::path::PathBuf::from(format!("/proc/{parent}"));
        let (name, _) = linux_stat(&std::fs::read(dir.join("stat")).ok()?)?;
        Some(Caller { name, root: std::fs::metadata(&dir).ok()?.uid() == 0 })
    }
    #[cfg(target_os = "macos")]
    {
        let parent = parent_of(pid)?;
        let info = short_info(parent)?;
        let name = info.name.split(|&b| b == 0).next().unwrap_or_default();
        Some(Caller { name: String::from_utf8_lossy(name).into_owned(), root: info.uid == 0 })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// The name and the parent in a `/proc/PID/stat`. The name can hold spaces and `)`.
#[cfg(target_os = "linux")]
fn linux_stat(stat: &[u8]) -> Option<(String, i32)> {
    let start = stat.iter().position(|&b| b == b'(')?;
    let end = stat.iter().rposition(|&b| b == b')')?;
    let parent = std::str::from_utf8(&stat[end + 1..]).ok()?.split_whitespace().nth(1)?.parse().ok()?;
    Some((String::from_utf8_lossy(stat.get(start + 1..end)?).into_owned(), parent))
}

/// `struct proc_bsdshortinfo` of <sys/proc_info.h>. macOS gives it for
/// another user's process too, as sudo's.
#[cfg(target_os = "macos")]
#[repr(C)]
struct ShortInfo {
    pid: u32,
    parent: u32,
    group: u32,
    status: u32,
    name: [u8; 16],
    flags: u32,
    uid: u32,
    rest: [u32; 6],
}

#[cfg(target_os = "macos")]
fn short_info(pid: u32) -> Option<ShortInfo> {
    const PROC_PIDT_SHORTBSDINFO: i32 = 13;
    let mut info = std::mem::MaybeUninit::<ShortInfo>::zeroed();
    let size = std::mem::size_of::<ShortInfo>() as i32;
    // SAFETY: info has size writable bytes, and any bytes are a valid ShortInfo.
    unsafe { (libc::proc_pidinfo(i32::try_from(pid).ok()?, PROC_PIDT_SHORTBSDINFO, 0, info.as_mut_ptr().cast(), size) == size).then(|| info.assume_init()) }
}

/// Whether collab started `pid`, or a process it started did: a member, its
/// shell or a check. None when the system does not name every parent up to
/// collab or to the first process.
pub fn own_descendant(pid: u32) -> Option<bool> {
    descends(pid, std::process::id(), parent_of)
}

pub(super) fn descends(mut pid: u32, from: u32, parent: impl Fn(u32) -> Option<u32>) -> Option<bool> {
    // The bound ends a loop that a reused pid can make during the walk.
    for _ in 0..1024 {
        pid = parent(pid)?;
        if pid == from {
            return Some(true);
        }
        if pid <= 1 {
            return Some(false);
        }
    }
    None
}

pub(in crate::platform) fn parent_of(pid: u32) -> Option<u32> {
    #[cfg(target_os = "linux")]
    return linux_stat(&std::fs::read(format!("/proc/{pid}/stat")).ok()?)?.1.try_into().ok();
    #[cfg(target_os = "macos")]
    return Some(short_info(pid)?.parent);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}

/// Whether a process that `pid` started still runs. An error means that the
/// system did not give the list, and says nothing about `pid`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn has_children(pid: u32) -> io::Result<bool> {
    let pid = i32::try_from(pid).map_err(io::Error::other)?;
    #[cfg(target_os = "linux")]
    return has_child("/proc".as_ref(), pid);
    #[cfg(target_os = "macos")]
    return Ok(!children(pid)?.is_empty());
}

#[cfg(target_os = "linux")]
pub(super) fn has_child(procs: &std::path::Path, pid: i32) -> io::Result<bool> {
    for process in linux_processes(procs)? {
        if process?.1 == pid {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a signal stopped `pid` for now, as Ctrl+Z does.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn suspended(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    return linux_state(pid) == Some('T');
    #[cfg(target_os = "macos")]
    return short_info(pid).is_some_and(|info| info.status == libc::SSTOP);
}

/// The state letter in `/proc/PID/stat`: `Z` has ended and is not waited for.
#[cfg(target_os = "linux")]
pub(super) fn linux_state(pid: u32) -> Option<char> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let end = stat.iter().rposition(|&b| b == b')')?;
    stat.get(end + 2).map(|&b| b.into())
}

/// Each process in `procs`, the system's `/proc`, with its parent. One that
/// ends during the walk is no error.
#[cfg(target_os = "linux")]
pub(super) fn linux_processes(procs: &std::path::Path) -> io::Result<impl Iterator<Item = io::Result<(i32, i32)>>> {
    let process = |entry: io::Result<std::fs::DirEntry>| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => return Some(Err(error)),
        };
        let pid: i32 = entry.file_name().to_str()?.parse().ok()?;
        match std::fs::read(entry.path().join("stat")) {
            Ok(stat) => linux_stat(&stat).map(|(_, parent)| Ok((pid, parent))),
            Err(error) if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => None,
            Err(error) => Some(Err(error)),
        }
    };
    Ok(std::fs::read_dir(procs)?.filter_map(process))
}

#[cfg(target_os = "macos")]
pub(super) fn children(pid: i32) -> io::Result<Vec<i32>> {
    // SAFETY: list_pids gives a buffer of that many writable bytes.
    list_pids(|buffer, bytes| unsafe { libc::proc_listchildpids(pid, buffer, bytes) })
}

/// The pids that one of libproc's list calls gives. `list` takes a buffer and
/// its size in bytes, and returns how many pids it wrote.
#[cfg(target_os = "macos")]
pub(super) fn list_pids(list: impl Fn(*mut libc::c_void, i32) -> i32) -> io::Result<Vec<i32>> {
    let mut pids = vec![0i32; 32];
    loop {
        // libproc gives 0 for an empty list and for a failure. Only `errno` tells them apart.
        // SAFETY: __error gives this thread's own `errno`.
        unsafe { *libc::__error() = 0 };
        let n = list(pids.as_mut_ptr().cast(), std::mem::size_of_val(pids.as_slice()) as i32);
        let error = io::Error::last_os_error();
        if n < 0 || n == 0 && error.raw_os_error() != Some(0) {
            return Err(error);
        }
        let n = n as usize;
        if n < pids.len() {
            pids.truncate(n);
            pids.retain(|&pid| pid > 0);
            return Ok(pids);
        }
        pids.resize(pids.len() * 2, 0);
    }
}

/// Linux counts a start in ticks since boot, the same again after a reboot
/// for an early process: the low 40 bits hold them (348 years at 100 Hz),
/// the bits above this boot's.
#[cfg(target_os = "linux")]
pub(super) const TICKS: u32 = 40;

/// This boot, as 23 bits of its boot id; 0 if it cannot be read, as every
/// boot then, so a start is told apart by its ticks alone.
#[cfg(target_os = "linux")]
pub(super) fn boot() -> i64 {
    static BOOT: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *BOOT.get_or_init(|| {
        let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok();
        id.and_then(|s| i64::from_str_radix(s.get(..6)?, 16).ok()).map_or(0, |b| b & 0x7f_ffff)
    })
}

/// When process `pid` started, as the system counts it, on Linux with the
/// boot it started in; none if it is gone or this system cannot say.
pub(crate) fn started_at(pid: u32) -> Option<i64> {
    #[cfg(target_os = "linux")]
    {
        // field 22, starttime: after the name's closing paren, the 20th
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let ticks: i64 = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
        Some(boot() << TICKS | ticks & ((1 << TICKS) - 1))
    }
    #[cfg(target_os = "macos")]
    {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: info is a proc_bsdinfo of `size` bytes, which this fills
        let n = unsafe { libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) };
        // SAFETY: a full answer filled it
        (n == size).then(|| unsafe { info.assume_init() }).map(|i| i.pbi_start_tvsec as i64 * 1_000_000 + i.pbi_start_tvusec as i64)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}
