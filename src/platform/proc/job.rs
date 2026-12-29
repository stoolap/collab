//! Each group a Job Object: the command starts suspended, joins its job,
//! then runs, so all it starts is in the job from its first instruction.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, RwLock, RwLockWriteGuard, TryLockError};
use std::thread;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

#[link(name = "ntdll")]
unsafe extern "system" {
    // a process started suspended runs on: std keeps no handle to its thread
    fn NtResumeProcess(process: HANDLE) -> i32;
}

/// Each running group's job by its pid; a handle as usize, to be Send.
static JOBS: Mutex<Vec<(u32, usize)>> = Mutex::new(Vec::new());
// Keep the handle until the kernel closes it at UI process exit.
static OWNER_JOB: OnceLock<Result<OwnedHandle, i32>> = OnceLock::new();
// True if the job still allows new children to leave it.
static UI_LAUNCH: RwLock<bool> = RwLock::new(false);
/// The updater has that lock, or takes it. It can hold it for long, and a terminal only while its shell starts.
static INSTALLING: AtomicBool = AtomicBool::new(false);

fn tie(job: HANDLE) -> bool {
    set_limits(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE)
}

fn set_limits(job: HANDLE, flags: u32) -> bool {
    // SAFETY: a zeroed limit is no limit; job is a live job handle.
    let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limit.BasicLimitInformation.LimitFlags = flags;
    let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
    unsafe { SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limit).cast(), size) != 0 }
}

pub(super) fn own_ui_children() -> io::Result<()> {
    let owned = OWNER_JOB.get_or_init(|| {
        let last = || io::Error::last_os_error().raw_os_error().unwrap_or(1);
        // SAFETY: null asks for a private job with a non-inheritable handle.
        let raw = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if raw.is_null() {
            return Err(last());
        }
        // SAFETY: ownership of a live handle returned by CreateJobObjectW.
        let job = unsafe { OwnedHandle::from_raw_handle(raw) };
        if !tie(raw) || unsafe { AssignProcessToJobObject(raw, GetCurrentProcess()) } == 0 {
            return Err(last());
        }
        Ok(job)
    });
    owned.as_ref().map(|_| ()).map_err(|&e| io::Error::from_raw_os_error(e))
}

/// The time in which new children can leave the UI's job.
struct Leave {
    allowed: RwLockWriteGuard<'static, bool>,
    job: HANDLE,
}

impl Leave {
    /// Children already in the job stay in it.
    fn run<T>(mut allowed: RwLockWriteGuard<'static, bool>, job: HANDLE, start: impl FnOnce() -> T) -> io::Result<T> {
        if *allowed {
            return Err(not_restored());
        }
        if !set_limits(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK) {
            return Err(io::Error::last_os_error());
        }
        *allowed = true;
        let mut leave = Self { allowed, job };
        let result = start();
        leave.restore()?;
        Ok(result)
    }

    fn restore(&mut self) -> io::Result<()> {
        if *self.allowed {
            if !tie(self.job) {
                return Err(io::Error::last_os_error());
            }
            *self.allowed = false;
        }
        Ok(())
    }
}

impl Drop for Leave {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            eprintln!("Could not restore the Collab child process limit: {error}");
        }
    }
}

fn not_restored() -> io::Error {
    io::Error::other("Collab's child process limit was not restored")
}

fn ui_job() -> Option<HANDLE> {
    OWNER_JOB.get()?.as_ref().ok().map(AsRawHandle::as_raw_handle)
}

fn updating() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "The Collab updater is starting")
}

pub(super) fn with_update_installer<T>(install: impl FnOnce() -> T) -> io::Result<T> {
    struct Installing;
    impl Drop for Installing {
        fn drop(&mut self) {
            INSTALLING.store(false, Ordering::Release);
        }
    }

    let job = ui_job().ok_or_else(|| io::Error::other("No Collab UI job"))?;
    if INSTALLING.swap(true, Ordering::AcqRel) {
        return Err(updating());
    }
    // It ends after the lock.
    let _installing = Installing;
    let allowed = UI_LAUNCH.try_write().map_err(|_| io::Error::new(io::ErrorKind::WouldBlock, "A Collab process is starting"))?;
    // Tauri starts NSIS and exits on success.
    Leave::run(allowed, job, install)
}

pub(super) fn outside_ui_job<T>(stopped: impl Fn() -> bool, start: impl FnOnce() -> T) -> io::Result<T> {
    // Without the job there is nothing to leave.
    let Some(job) = ui_job() else { return Ok(start()) };
    // Wait while another shell starts, but not behind the updater.
    let allowed = loop {
        let lock = UI_LAUNCH.try_write();
        if stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match lock {
            Ok(allowed) => break allowed,
            Err(TryLockError::WouldBlock) if !INSTALLING.load(Ordering::Acquire) => thread::sleep(Duration::from_millis(1)),
            Err(_) => return Err(updating()),
        }
    };
    Leave::run(allowed, job, start)
}

/// A process and all that it starts. This only counts them: no limit and no drop ends one.
pub struct Family(OwnedHandle);

impl Family {
    /// `pid` must be a process that the caller holds, so that no other one has its id. What it started before this call does not count.
    pub fn of(pid: u32) -> io::Result<Self> {
        // SAFETY: null asks for a private job. Both new handles are owned at once and live through the calls below.
        let (job, process) = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(job);
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(io::Error::last_os_error());
            }
            (job, OwnedHandle::from_raw_handle(process))
        };
        // SAFETY: both handles are open.
        if unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(job))
    }

    /// How many of them still run.
    pub fn count(&self) -> io::Result<u32> {
        running(self.0.as_raw_handle())
    }
}

fn running(job: HANDLE) -> io::Result<u32> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    let size = std::mem::size_of_val(&info) as u32;
    // SAFETY: the caller's handle is open, and info is as large as the size given.
    let read = unsafe { QueryInformationJobObject(job, JobObjectBasicAccountingInformation, (&raw mut info).cast(), size, std::ptr::null_mut()) };
    if read == 0 { Err(io::Error::last_os_error()) } else { Ok(info.ActiveProcesses) }
}

#[cfg(test)]
pub(super) fn owner_limits() -> u32 {
    let job = OWNER_JOB.get().unwrap().as_ref().unwrap().as_raw_handle();
    let mut limit = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    let size = std::mem::size_of_val(&limit) as u32;
    // SAFETY: job is live and limit has the size and type the query expects.
    assert_ne!(unsafe { QueryInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw mut limit).cast(), size, std::ptr::null_mut()) }, 0);
    limit.BasicLimitInformation.LimitFlags
}

/// `tied`: the job's processes end when its last handle, collab's, is
/// closed, as when collab ends.
pub fn spawn(cmd: &mut Command, tied: bool) -> io::Result<Child> {
    spawn_with(cmd, tied, |_| ())
}

pub(super) fn spawn_hidden(cmd: &mut Command) -> io::Result<Child> {
    // Both the desktop project worker and SSH use this path. Do not wait
    // while the caller holds its own cancellation lock.
    let _allowed = match UI_LAUNCH.try_read() {
        Ok(allowed) if *allowed => return Err(not_restored()),
        Ok(allowed) => allowed,
        Err(TryLockError::WouldBlock) if !INSTALLING.load(Ordering::Acquire) => {
            return Err(io::Error::new(io::ErrorKind::ResourceBusy, "A Collab terminal is starting"));
        }
        Err(_) => return Err(updating()),
    };
    spawn_with_flags(cmd, true, CREATE_NO_WINDOW, |_| ())
}

pub(super) fn spawn_with(cmd: &mut Command, tied: bool, after_create: impl FnOnce(&Child)) -> io::Result<Child> {
    spawn_with_flags(cmd, tied, 0, after_create)
}

fn spawn_with_flags(cmd: &mut Command, tied: bool, flags: u32, after_create: impl FnOnce(&Child)) -> io::Result<Child> {
    let mut child = cmd.creation_flags(CREATE_SUSPENDED | flags).spawn()?;
    after_create(&child);
    let process = child.as_raw_handle() as HANDLE;
    // SAFETY: process is the child's live handle; job is checked before use
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() || (tied && !tie(job)) || unsafe { AssignProcessToJobObject(job, process) } == 0 {
        let e = io::Error::last_os_error();
        if !job.is_null() {
            unsafe { CloseHandle(job) };
        }
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    {
        let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
        if super::EXITING.load(Ordering::Acquire) {
            drop(jobs);
            // SAFETY: the suspended child is in this job and the handle is open.
            unsafe {
                TerminateJobObject(job, 1);
                CloseHandle(job);
            }
            let _ = child.wait();
            return Err(io::ErrorKind::Interrupted.into());
        }
        jobs.push((child.id(), job as usize));
    }
    // SAFETY: as above
    unsafe { NtResumeProcess(process) };
    Ok(child)
}

/// Ends every process in `pid`'s job, with exit code 1 if registered.
pub fn terminate(pid: u32) -> io::Result<bool> {
    let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&(_, job)) = jobs.iter().find(|(p, _)| *p == pid) else { return Ok(false) };
    // SAFETY: the handle is open until close takes it out.
    if unsafe { TerminateJobObject(job as HANDLE, 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}

/// Whether `pid`'s job still has a process; a query that fails is
/// unknown, so yes. A job closed or never made has none.
pub fn active(pid: u32) -> bool {
    let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&(_, job)) = jobs.iter().find(|(p, _)| *p == pid) else { return false };
    // The handle is open until close takes it out.
    running(job as HANDLE).map_or(true, |count| count > 0)
}

/// The group whose job `pid` is in. A parent's pid would not say it: the
/// parent can have ended, and its pid can be another process's now.
pub fn leader(pid: u32) -> Option<u32> {
    // SAFETY: OpenProcess takes no pointer. The new handle is owned at once and lives through the calls below.
    let process = unsafe {
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return None;
        }
        OwnedHandle::from_raw_handle(raw)
    };
    let jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    let holds = |job: usize| {
        let mut inside = 0;
        // SAFETY: both handles are open, and inside is writable.
        unsafe { IsProcessInJob(process.as_raw_handle(), job as HANDLE, &mut inside) != 0 && inside != 0 }
    };
    jobs.iter().find(|(_, job)| holds(*job)).map(|(leader, _)| *leader)
}

pub fn close(pid: u32) {
    let mut jobs = JOBS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = jobs.iter().position(|(p, _)| *p == pid) {
        let (_, job) = jobs.swap_remove(i);
        // SAFETY: taken out of JOBS, so closed once
        unsafe { CloseHandle(job as HANDLE) };
    }
}
