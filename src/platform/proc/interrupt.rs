use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// While held, Ctrl+C sets `flag()` instead of ending collab.
pub struct Interrupt(bool);

static HELD: Mutex<bool> = Mutex::new(false);
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

impl Interrupt {
    pub fn catch() -> Self {
        Self::try_catch().unwrap_or(Self(false))
    }

    /// A second registration observes the first one's flag without resetting it
    /// or taking ownership of the handler.
    pub fn try_catch() -> io::Result<Self> {
        let mut held = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *held {
            return Ok(Self(false));
        }
        INTERRUPTED.store(false, Ordering::Relaxed);
        install()?;
        *held = true;
        Ok(Self(true))
    }

    pub fn flag(&self) -> &'static AtomicBool {
        &INTERRUPTED
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        if !self.0 {
            return;
        }
        let mut held = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        #[cfg(unix)]
        // SAFETY: restores the default action.
        unsafe {
            libc::signal(libc::SIGINT, libc::SIG_DFL);
        }
        #[cfg(windows)]
        // SAFETY: removes the same static handler installed by catch.
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_interrupt), 0);
        }
        *held = false;
    }
}

fn install() -> io::Result<()> {
    #[cfg(unix)]
    // SAFETY: the handler only stores to an atomic.
    let failed = unsafe { libc::signal(libc::SIGINT, interrupted as *const () as libc::sighandler_t) } == libc::SIG_ERR;
    #[cfg(windows)]
    // SAFETY: the static handler only sets an atomic on Ctrl+C.
    let failed = unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(console_interrupt), 1) } == 0;
    #[cfg(not(any(unix, windows)))]
    let failed = false;
    if failed { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(unix)]
extern "C" fn interrupted(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

#[cfg(windows)]
unsafe extern "system" fn console_interrupt(event: u32) -> i32 {
    if event != windows_sys::Win32::System::Console::CTRL_C_EVENT {
        return 0;
    }
    INTERRUPTED.store(true, Ordering::Relaxed);
    1
}

static TERMINATED: AtomicBool = AtomicBool::new(false);

/// Windows has no SIGTERM.
#[cfg(not(unix))]
pub(crate) fn catch_terminate() -> io::Result<()> {
    Ok(())
}

/// The next SIGTERM sets `terminated` instead of ending collab. The one after
/// it ends collab.
#[cfg(unix)]
pub(crate) fn catch_terminate() -> io::Result<()> {
    extern "C" fn terminate(_: libc::c_int) {
        TERMINATED.store(true, Ordering::Relaxed);
    }
    TERMINATED.store(false, Ordering::Relaxed);
    // SAFETY: zero is a valid initial value, and the handler only stores to
    // an atomic.
    let failed = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = terminate as extern "C" fn(libc::c_int) as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART | libc::SA_RESETHAND;
        libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut())
    } != 0;
    if failed { Err(io::Error::last_os_error()) } else { Ok(()) }
}

pub(crate) fn terminated() -> bool {
    TERMINATED.load(Ordering::Relaxed)
}

/// Whether SIGTERM came. From now on it ends collab at once.
pub(crate) fn end_terminate() -> bool {
    #[cfg(unix)]
    // SAFETY: restores the default action.
    unsafe {
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
    }
    terminated()
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_first_sigterm_is_seen_and_the_second_ends_the_process() {
        use std::os::unix::process::ExitStatusExt as _;

        const CHILD: &str = "COLLAB_TEST_TERMINATE_CHILD";
        if let Some(end) = std::env::var_os(CHILD) {
            catch_terminate().unwrap();
            assert!(!terminated());
            // SAFETY: the process handles the first one, and the test expects the end by the next.
            assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
            assert!(terminated());
            if end == "after the catch" {
                catch_terminate().unwrap();
                assert!(!end_terminate());
            }
            unsafe { libc::raise(libc::SIGTERM) };
            unreachable!("SIGTERM ends this process");
        }
        for end in ["at the second", "after the catch"] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "platform::proc::interrupt::tests::the_first_sigterm_is_seen_and_the_second_ends_the_process"])
                .env(CHILD, end)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert_eq!(status.signal(), Some(libc::SIGTERM), "{end}: {status}");
        }
    }

    #[test]
    fn a_second_registration_leaves_the_first_handler_in_place() {
        const CHILD: &str = "COLLAB_TEST_INTERRUPT_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "platform::proc::interrupt::tests::a_second_registration_leaves_the_first_handler_in_place"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && out.contains("1 passed"), "{out}");
            return;
        }

        #[cfg(windows)]
        // SAFETY: the helper process gets a private console before it sends Ctrl+C.
        unsafe {
            use windows_sys::Win32::System::Console::{AllocConsole, FreeConsole, SetConsoleCtrlHandler};
            FreeConsole();
            assert_ne!(AllocConsole(), 0, "{}", io::Error::last_os_error());
            // The launcher can pass down the setting to ignore Ctrl+C.
            assert_ne!(SetConsoleCtrlHandler(None, 0), 0, "{}", io::Error::last_os_error());
        }

        let first = Interrupt::try_catch().unwrap();
        signal("before the second registration");
        let second = Interrupt::try_catch().unwrap();
        assert!(second.flag().load(Ordering::Relaxed));
        drop(second);
        first.flag().store(false, Ordering::Relaxed);
        signal("after the second guard was dropped");
    }

    fn signal(stage: &str) {
        #[cfg(unix)]
        // SAFETY: the guard handles SIGINT in this isolated helper process.
        assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
        #[cfg(windows)]
        // SAFETY: only this helper is attached to its new console.
        unsafe {
            use windows_sys::Win32::System::Console::{CTRL_C_EVENT, GenerateConsoleCtrlEvent};
            assert_ne!(GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0), 0, "{}", io::Error::last_os_error());
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !INTERRUPTED.load(Ordering::Relaxed) {
            assert!(std::time::Instant::now() < until, "Ctrl+C did not reach the handler {stage}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
