// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Each member's scratch: a directory for each of its tasks, for files it
//! can make again (builds, logs), so the person can see whose they are and
//! which are safe to delete. Collab deletes none on its own.
//!
//! On Unix it is `/tmp/collab-<uid>/<group>/<member>/<task>`, under plain
//! /tmp because the rules let a member write there by a literal path.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The group's scratch, made if it is not there: under the user's own
/// directory in `base`, named as the group's data directory is. An error
/// says why it cannot be used: then no member is told of one.
///
/// A COLLAB_HOME given (a test's, a shot's) keeps it in that home, to go
/// with it.
pub fn root(data: &Path) -> Result<PathBuf, String> {
    // a unit test's group keeps its scratch in its own temporary directory,
    // at a path with no uid in it
    #[cfg(test)]
    return make_in(data, &["scratch"]).map_err(|e| e.to_string());
    #[cfg(not(test))]
    {
        let home = super::paths::collab_home().map_err(|e| e.to_string())?;
        // a group whose data is not in collab's home is a test's (`Paths::new`)
        if !data.starts_with(&home) {
            return Err(format!("{} is not in collab's home", data.display()));
        }
        let base = match std::env::var_os("COLLAB_HOME") {
            Some(_) => home,
            #[cfg(unix)]
            None => PathBuf::from("/tmp"),
            #[cfg(not(unix))]
            None => std::env::temp_dir(),
        };
        root_in(&base, data)
    }
}

fn root_in(base: &Path, data: &Path) -> Result<PathBuf, String> {
    let top = own(base)?;
    make_in(&top, &[&group_name(data)]).map_err(|e| e.to_string())
}

fn group_name(data: &Path) -> String {
    let name = |p: Option<&Path>| p.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    format!("{}-{}", name(data.parent()), name(Some(data)))
}

/// The user's own directory in `base`: on a shared /tmp another user can
/// make it first, or put a link there, so it is used only if it is a real
/// directory of this user's that no one else can open.
#[cfg(unix)]
fn own(base: &Path) -> Result<PathBuf, String> {
    let top = unix_owner_path(base);
    match super::paths::make_private_dir(&top, false) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(format!("cannot make {}: {e}", top.display())),
        _ => {}
    }
    private(&top)?;
    Ok(top)
}

#[cfg(unix)]
fn unix_owner_path(base: &Path) -> PathBuf {
    // SAFETY: getuid has no preconditions and cannot fail.
    base.join(format!("collab-{}", unsafe { libc::getuid() }))
}

/// The written and resolved paths of an existing member directory under
/// the account's /tmp scratch. Do not create directories during a check.
#[cfg(unix)]
pub(crate) fn checked_tmp_member(data: &Path, member: &std::ffi::OsStr) -> Option<(PathBuf, PathBuf)> {
    let tmp = Path::new("/tmp");
    let top = unix_owner_path(tmp);
    private(&top).ok()?;
    let written = top.join(group_name(data)).join(member);
    let resolved = fs::canonicalize(tmp).ok()?.join(written.strip_prefix(tmp).ok()?);
    (fs::canonicalize(&written).ok()? == resolved).then_some((written, resolved))
}

#[cfg(not(unix))]
pub(crate) fn checked_tmp_member(_: &Path, _: &std::ffi::OsStr) -> Option<(PathBuf, PathBuf)> {
    None
}

#[cfg(all(test, unix))]
pub(crate) fn tmp_test_account_dir() -> PathBuf {
    own(Path::new("/tmp")).unwrap()
}

/// Refuses `dir` unless it is a real directory of this user's that no one
/// else can open.
#[cfg(unix)]
fn private(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;

    let meta = fs::symlink_metadata(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    if !meta.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    // SAFETY: getuid has no preconditions and cannot fail.
    if meta.uid() != unsafe { libc::getuid() } {
        return Err(format!("{} belongs to another user", dir.display()));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!("{} is open to other users", dir.display()));
    }
    Ok(())
}

/// Where the group with data `data` keeps the archive of its compiled
/// dependencies: on the disk, as it must outlive the memory disk that
/// holds the builds. A COLLAB_HOME given (a test's) keeps it in that home.
/// `folder` is the part under it, or empty. None on a system that has no
/// archive.
#[cfg(unix)]
pub fn archive_dir(data: &Path, folder: &[&str]) -> Option<Result<PathBuf, String>> {
    Some(make_archive_dir(data, folder))
}

#[cfg(not(unix))]
pub fn archive_dir(_: &Path, _: &[&str]) -> Option<Result<PathBuf, String>> {
    None
}

#[cfg(unix)]
fn make_archive_dir(data: &Path, folder: &[&str]) -> Result<PathBuf, String> {
    let group = group_name(data);
    // a unit test's group keeps it in its own temporary directory
    let base = if cfg!(test) {
        data.to_owned()
    } else if let Some(home) = std::env::var_os("COLLAB_HOME") {
        PathBuf::from(home)
    } else {
        let cache = super::paths::account_home().ok_or("no home directory for ~/.cache")?.join(".cache");
        super::paths::make_dir(&cache).map_err(|e| format!("cannot make {}: {e}", cache.display()))?;
        cache
    };
    let dir = make_in(&base, &["collab", "target-archive", &group]).map_err(|e| e.to_string())?;
    private(&dir)?;
    let dir = make_in(&dir, folder).map_err(|e| e.to_string())?;
    private(&dir)?;
    Ok(dir)
}

#[cfg(not(unix))]
fn own(base: &Path) -> Result<PathBuf, String> {
    make_in(base, &["collab"]).map_err(|e| e.to_string())
}

/// Makes `parts` under `top`, one level at a time, each if it is not
/// there: each must be a real directory, not a link someone put there,
/// and each part one name.
fn make_in(top: &Path, parts: &[&str]) -> io::Result<PathBuf> {
    let mut dir = top.to_owned();
    for part in parts {
        if !matches!(Path::new(part).components().collect::<Vec<_>>()[..], [std::path::Component::Normal(_)]) {
            return Err(io::Error::other(format!("{part:?} is not a directory name")));
        }
        dir.push(part);
        match super::paths::make_private_dir(&dir, false) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(io::Error::other(format!("cannot make {}: {e}", dir.display()))),
            _ => {}
        }
        if !fs::symlink_metadata(&dir)?.is_dir() {
            return Err(io::Error::other(format!("{} is not a directory", dir.display())));
        }
    }
    Ok(dir)
}

/// The person's file in the data that names where builds go: one
/// absolute path, e.g. /tmp, where a memory disk spares the drive.
pub const BUILD_FILE: &str = "build-dir";

/// The group's directory for builds under the base the person set in
/// `build-dir`, named and checked as the scratch is (`/tmp` gives the
/// scratch root). None with no setting; an error says why the setting
/// cannot be used, and builds then stay in the data.
pub fn build_root(data: &Path) -> Option<Result<PathBuf, String>> {
    Some(build_base(data)?.and_then(|base| root_in(&base, data)))
}

/// The directory the person's `build-dir` names, as `build_root` reads it.
pub fn build_base(data: &Path) -> Option<Result<PathBuf, String>> {
    let path = data.join(BUILD_FILE);
    // a FIFO with no writer would block the read, and /stop with it
    let text = match super::files::read_file(&path) {
        Ok((_, bytes)) => String::from_utf8(bytes).map_err(|_| format!("cannot read {BUILD_FILE}: it is no UTF-8 file")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => Err(format!("{BUILD_FILE} is not a file")),
        Err(e) => Err(format!("cannot read {BUILD_FILE}: {e}")),
    };
    let text = match text {
        Ok(text) => text,
        Err(why) => return Some(Err(why)),
    };
    let base = Path::new(text.trim());
    if base.as_os_str().is_empty() {
        return None;
    }
    if !base.is_absolute() {
        return Some(Err(format!("{BUILD_FILE} names {}, not an absolute path", base.display())));
    }
    if !base.is_dir() {
        return Some(Err(format!("{BUILD_FILE} names {}, which is not a directory", base.display())));
    }
    Some(Ok(base.to_path_buf()))
}

/// Where a build named `name` (a member's, "check-target", "main-target")
/// goes: under the build root when it is set and usable, else `fallback`,
/// with the reason logged.
fn build_dir(data: &Path, name: &[&str], fallback: PathBuf) -> PathBuf {
    match build_root(data) {
        None => fallback,
        Some(Ok(root)) => name.iter().fold(root, |dir, part| dir.join(part)),
        Some(Err(why)) => {
            crate::log!("collab: {why}; builds stay in {}", fallback.display());
            fallback
        }
    }
}

/// The check's build directory.
pub fn check_build(data: &Path) -> PathBuf {
    build_dir(data, &["check-target"], data.join("check-target"))
}

/// Member `name`'s build directory under the build root, its own
/// directory there made; None with no usable setting, where a member
/// builds in its worktree as before.
pub fn member_build(data: &Path, name: &str) -> Option<PathBuf> {
    let root = build_root(data)?.inspect_err(|why| crate::log!("collab: {why}; @{name} builds in its worktree")).ok()?;
    member_dir(&root, name).inspect_err(|e| crate::log!("collab: @{name}'s build directory: {e}")).ok().map(|dir| dir.join("target"))
}

const BENCH_CACHE: &str = ".bench";

/// The benchmark runner's target under build-dir, if neither level is a link.
pub fn bench_build(root: &Path) -> Option<PathBuf> {
    let cache = root.join(BENCH_CACHE);
    let target = cache.join("target");
    let real_dir = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    (real_dir(&cache) && real_dir(&target)).then_some(target)
}

/// The members' builds under build root `root`, each with its member's
/// name: its own target and its main-target, for collab's main copy.
/// Each level is a real directory: a link, which could name a directory
/// outside the root, is not followed. The benchmark cache has its own lock.
pub fn member_builds(root: &Path) -> Vec<(String, PathBuf)> {
    member_dirs(root, ["target", "main-target"])
}

/// What a crash left of the members' targets under build root `root`: one
/// that was being archived, and one that was being filled.
pub fn build_parts(root: &Path) -> Vec<PathBuf> {
    member_dirs(root, ["target.pack", "target.fill"]).into_iter().map(|(_, dir)| dir).collect()
}

/// The directories `names` of each member under `root`, as `member_builds`.
fn member_dirs(root: &Path, names: [&str; 2]) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        if name == BENCH_CACHE || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for build in names {
            let dir = entry.path().join(build);
            if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
                out.push((name.clone(), dir));
            }
        }
    }
    out
}

/// The bytes free to this user on the filesystem that holds `path`, or
/// the nearest directory above it that is there: the disk's free bytes,
/// or what is left of the user's quota there when that is less. None
/// where neither can be read.
pub fn free_bytes(path: &Path) -> Option<u64> {
    free_space(path).map(|space| space.bytes)
}

/// What a build takes from nothing: a member's directory measured 2.1 GB
/// on 15 December 2026. Measure again when the build's size changes.
pub(crate) const CLEAN_BUILD: u64 = 2100 << 20;
/// Leave room for three members to start builds at the same time.
pub(crate) const WARN_FREE: u64 = 3 * CLEAN_BUILD;
pub(crate) const SPACE_WARNING: &str = "scratch.low";

pub(crate) fn low_space(free: u64) -> bool {
    free < WARN_FREE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FreeSpace {
    pub bytes: u64,
    pub quota_limited: bool,
}

#[cfg(not(windows))]
pub(crate) fn free_space(path: &Path) -> Option<FreeSpace> {
    free_of(disk_free(path), quota_left(path))
}

/// The lesser of the disk's free space and the quota, or the one that
/// was read. Keep the source so a warning can explain a gap with `df`.
#[cfg(any(not(windows), test))]
fn free_of(disk: Option<u64>, quota: Option<u64>) -> Option<FreeSpace> {
    if let Some(quota) = quota.filter(|q| disk.is_none_or(|d| *q < d)) {
        Some(FreeSpace { bytes: quota, quota_limited: true })
    } else {
        disk.map(|bytes| FreeSpace { bytes, quota_limited: false })
    }
}

/// What is left of this user's block quota on the filesystem that holds
/// `path`; None with no limit, or where it cannot be read. A tmpfs
/// mounted with usrquota (systemd gives a user about 80% of /tmp) has
/// no device, so it is asked through a descriptor (quotactl_fd, Linux 5.14).
#[cfg(target_os = "linux")]
fn quota_left(path: &Path) -> Option<u64> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let at = path.ancestors().find(|p| p.exists())?;
    // a FIFO there would hold an open without O_DIRECTORY until a writer came
    let dir = fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NONBLOCK).open(at).ok()?;
    let mut q = std::mem::MaybeUninit::<libc::dqblk>::zeroed();
    let cmd = libc::QCMD(libc::Q_GETQUOTA, libc::USRQUOTA);
    // SAFETY: dir is an open descriptor and q a dqblk the kernel writes
    // to, only on success.
    let r = unsafe { libc::syscall(libc::SYS_quotactl_fd, dir.as_raw_fd(), cmd, libc::getuid(), q.as_mut_ptr()) };
    if r != 0 {
        return None;
    }
    // SAFETY: the call returned 0, so it filled q.
    let q = unsafe { q.assume_init() };
    // the hard limit counts 1 KiB blocks; the space used counts bytes
    let limit = q.dqb_bhardlimit.checked_mul(1024).filter(|n| q.dqb_valid & libc::QIF_BLIMITS != 0 && *n > 0)?;
    Some(limit.saturating_sub(q.dqb_curspace))
}

#[cfg(not(any(target_os = "linux", windows)))]
fn quota_left(_: &Path) -> Option<u64> {
    None
}

/// The disk's free bytes for this user where `path` is.
#[cfg(unix)]
fn disk_free(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let at = path.ancestors().find(|p| p.exists())?;
    let name = std::ffi::CString::new(at.as_os_str().as_bytes()).ok()?;
    let mut st = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: name is a NUL-terminated path and st is written by statvfs
    // before it is read, only on success.
    if unsafe { libc::statvfs(name.as_ptr(), st.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so it filled st.
    let st = unsafe { st.assume_init() };
    // the field types differ by system (u32 blocks on macOS)
    #[allow(clippy::unnecessary_cast)]
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

#[cfg(windows)]
pub(crate) fn free_space(path: &Path) -> Option<FreeSpace> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let at = path.ancestors().find(|p| p.is_dir())?;
    let name: Vec<u16> = at.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    let mut total_free = 0;
    // SAFETY: name ends in NUL, both outputs are writable, and the omitted
    // output is optional. The first output accounts for the caller's quota.
    let ok = unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut available, null_mut(), &mut total_free) };
    (ok != 0).then_some(FreeSpace { bytes: available, quota_limited: available < total_free })
}

#[cfg(not(any(unix, windows)))]
fn disk_free(_: &Path) -> Option<u64> {
    None
}

/// Member `name`'s own directory, made if it is not there.
pub fn member_dir(root: &Path, name: &str) -> io::Result<PathBuf> {
    make_in(root, &[name])
}

/// Member `name`'s directory for task `id`, made if it is not there.
pub fn task_dir(root: &Path, name: &str, id: i64) -> io::Result<PathBuf> {
    make_in(root, &[name, &id.to_string()])
}

/// A member's directory for one task, or (no task) the rest of its own.
#[derive(Debug, PartialEq)]
pub struct Entry {
    pub member: String,
    pub task: Option<i64>,
    pub path: PathBuf,
}

/// What is in the scratch: each member's task directories, and each
/// member's directory for the rest. A link is never followed.
pub fn entries(root: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for member in dirs(root)? {
        let Some(name) = member.file_name().and_then(|n| n.to_str()).map(str::to_owned) else { continue };
        out.push(Entry { member: name.clone(), task: None, path: member.clone() });
        for dir in dirs(&member)? {
            if let Some(id) = task_of(&dir) {
                out.push(Entry { member: name.clone(), task: Some(id), path: dir });
            }
        }
    }
    out.sort_by(|a, b| (&a.member, a.task).cmp(&(&b.member, b.task)));
    Ok(out)
}

fn task_of(dir: &Path) -> Option<i64> {
    // only as task_dir writes it: "01" or "+1" is the member's own
    let name = dir.file_name()?.to_str()?;
    name.parse().ok().filter(|id: &i64| *id > 0 && id.to_string() == name)
}

fn dirs(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            out.push(e.path());
        }
    }
    Ok(out)
}

/// The bytes under `dir`, not through links; a member's own directory
/// (`rest`) leaves out its task directories. None once `until` passes or
/// `stop` says so: a large build tree has hundreds of thousands of files.
pub fn size(dir: &Path, rest: bool, until: Instant, stop: impl Fn() -> bool) -> Option<u64> {
    let mut total = 0;
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        let Ok(list) = fs::read_dir(&d) else { continue };
        for e in list.flatten() {
            if stop() || Instant::now() >= until {
                return None;
            }
            // a directory entry's metadata does not follow a link
            let Ok(meta) = e.metadata() else { continue };
            if meta.is_dir() {
                if !(rest && d == dir && task_of(&e.path()).is_some()) {
                    stack.push(e.path());
                }
            } else {
                total += meta.len();
            }
        }
    }
    Some(total)
}

/// Deletes task directory `dir`: only `root/<member>/<task id>`, where the
/// root, the member's directory and the task's are each a real directory
/// and not a link.
pub fn remove(root: &Path, dir: &Path) -> Result<(), String> {
    let member = dir.parent().filter(|m| m.parent() == Some(root) && m.file_name().is_some());
    let (Some(member), Some(_)) = (member, task_of(dir)) else {
        return Err(format!("not a task directory of {}", root.display()));
    };
    for level in [root, member, dir] {
        if !fs::symlink_metadata(level).map_err(|e| e.to_string())?.is_dir() {
            return Err(format!("{} is not a directory", level.display()));
        }
    }
    // it removes a link inside, not what the link names
    fs::remove_dir_all(dir).map_err(|e| e.to_string())
}

/// "3.2 GB", "512 KB", "0 B".
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if n < 1000 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1000.0;
    let mut unit = 0;
    while v >= 1000.0 && unit + 1 < UNITS.len() {
        v /= 1000.0;
        unit += 1;
    }
    if v < 10.0 { format!("{v:.1} {}", UNITS[unit]) } else { format!("{v:.0} {}", UNITS[unit]) }
}

pub(crate) fn free_text(free: Option<FreeSpace>) -> String {
    match free {
        Some(space) if space.quota_limited => format!("{} free under your quota", bytes(space.bytes)),
        Some(space) => format!("{} free to you", bytes(space.bytes)),
        None => "free space not measured".to_owned(),
    }
}

/// `root` is the validated group directory returned by `root(data)`.
pub(crate) fn projects_text(root: &Path, include_empty: bool, until: Instant, stop: impl Fn() -> bool) -> String {
    // Unit tests use a single isolated scratch directory, with no siblings.
    let projects = if cfg!(test) { Ok(vec![root.to_owned()]) } else { dirs(root.parent().unwrap_or(root)) };
    let Ok(projects) = projects else { return "Scratch use by project not measured.".to_owned() };
    project_sizes(projects, include_empty, until, stop)
}

fn project_sizes(projects: Vec<PathBuf>, include_empty: bool, until: Instant, stop: impl Fn() -> bool) -> String {
    use std::fmt::Write as _;

    let mut rows: Vec<_> = projects
        .into_iter()
        .filter_map(|dir| {
            let size = size(&dir, false, until, &stop);
            (include_empty || size != Some(0)).then_some((size, dir.file_name()?.to_owned()))
        })
        .collect();
    if !include_empty && rows.is_empty() {
        return "No project uses scratch space.".to_owned();
    }
    rows.sort_unstable_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut out = "Scratch use by project:".to_owned();
    for (size, name) in rows {
        let size = size.map_or_else(|| "not measured".to_owned(), bytes);
        let _ = write!(out, "\n- {name:?}: {size}");
    }
    out
}

#[cfg(test)]
mod tests;
