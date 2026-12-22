//! A package's running processes share a lock. Its installer must own that
//! same lock exclusively before replacing any package files.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use super::{files, paths};

pub struct Package {
    lock: PathBuf,
    translocated: bool,
}

impl Package {
    /// The CLI's resolved path identifies a package across version changes.
    /// Windows' per-user NSIS installer uses the fixed name under `$PROFILE`.
    pub fn at(cli: &Path) -> io::Result<Self> {
        let home = account_profile()?;
        #[cfg(unix)]
        let cli = &paths::canonical(cli)?;
        Ok(Self::in_home(&home, cli))
    }

    /// Use a disposable account directory in tests outside this crate.
    #[cfg(feature = "package-lock-test")]
    pub fn for_test(home: &Path) -> Self {
        Self::in_home(home, &home.join("collab"))
    }

    fn in_home(home: &Path, cli: &Path) -> Self {
        let dir = records(home);
        let name = if cfg!(windows) { "windows.lock".into() } else { format!("{:016x}.lock", paths::project_id(cli)) };
        let translocated = cfg!(target_os = "macos") && cli.components().any(|part| part.as_os_str() == "AppTranslocation");
        Self { lock: dir.join(name), translocated }
    }

    /// Retain this file for the lifetime of the app, supervisor, worker or CLI.
    pub fn running(&self) -> io::Result<File> {
        let file = self.open()?;
        match file.try_lock_shared() {
            Ok(()) => Ok(file),
            Err(TryLockError::WouldBlock) => Err(io::Error::new(io::ErrorKind::WouldBlock, "Collab is updating. Try again when installation finishes.")),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Try once so the caller can stop waiting. Drop the app's shared handle
    /// before calling this on macOS; never convert an existing lock in place.
    /// Keep the returned handle until the installer finishes all writes.
    pub fn try_install(&self) -> io::Result<Option<File>> {
        if self.translocated {
            return Err(io::Error::other("Move Collab to Applications before installing updates."));
        }
        let file = self.open()?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Release the app's shared lock and try to take the installation lock.
    /// If this returns without either handle, an installer may have won the
    /// race. Do not start projects until `running` succeeds again.
    pub fn try_handoff(&self, running: &mut Option<File>) -> io::Result<Option<File>> {
        drop(running.take());
        match self.try_install() {
            Ok(Some(install)) => Ok(Some(install)),
            result => {
                *running = Some(self.running()?);
                result
            }
        }
    }

    fn open(&self) -> io::Result<File> {
        let dir = self.lock.parent().ok_or(io::ErrorKind::InvalidInput)?;
        paths::make_dir(dir)?;
        files::check_private_dir(dir)?;
        #[cfg(windows)]
        if files::is_link(&dir.symlink_metadata()?) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "The Collab package lock directory must not be a link."));
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        files::nonblocking_no_follow(files::private_mode(&mut options));
        #[cfg(windows)]
        {
            files::deny_delete_sharing(&mut options);
            files::open_reparse_point(&mut options);
        }
        let file = options.open(&self.lock)?;
        let meta = file.metadata()?;
        #[cfg(unix)]
        let valid = files::owned_by_euid(&meta) && !files::has_mode_bits(&meta, 0o077);
        #[cfg(windows)]
        let valid = !files::is_link(&meta) && files::is_disk_file(&file);
        if !valid || !meta.is_file() {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "The Collab package lock must be a private regular file."));
        }
        Ok(file)
    }
}

/// Run a command that only the package's installer calls. Call this before
/// `running`: the installer holds the lock.
pub fn installer_command(args: &[std::ffi::OsString]) -> Option<io::Result<()>> {
    match args {
        #[cfg(windows)]
        [cmd, rest @ ..] if cmd == "package-path" => Some(super::user_path::command(rest)),
        _ => None,
    }
}

/// The private directory of what a package installation keeps in an account.
pub(super) fn records(home: &Path) -> PathBuf {
    home.join(".collab").join("desktop-install")
}

#[cfg(windows)]
pub(super) fn account_records() -> io::Result<PathBuf> {
    Ok(records(&account_profile()?))
}

/// What the package did for the `collab` command of a terminal. A writer keeps
/// the fields that it does not know.
pub(super) const RECORD: &str = "terminal.json";

pub(super) fn read_record<T: serde::de::DeserializeOwned + Default>(records: &Path) -> io::Result<T> {
    let file = records.join(RECORD);
    let unreadable = |error: &dyn std::fmt::Display| {
        io::Error::other(format!("Could not read {}: {error}. Delete this file to set up the terminal command again.", file.display()))
    };
    match std::fs::read(&file) {
        Ok(text) => serde_json::from_slice(&text).map_err(|error| unreadable(&error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(unreadable(&error)),
    }
}

pub(super) fn write_record(records: &Path, record: &impl serde::Serialize) -> io::Result<()> {
    paths::write_secret(records, RECORD, record)
}

/// What the system's account record says, not this process's environment.
#[cfg(unix)]
pub(super) struct Account {
    pub home: PathBuf,
    pub shell: PathBuf,
}

// All processes of this account must use the same directory, even with a
// different HOME, USERPROFILE or COLLAB_HOME in a terminal or test.
#[cfg(unix)]
fn account_profile() -> io::Result<PathBuf> {
    Ok(account()?.home)
}

#[cfg(unix)]
pub(super) fn account() -> io::Result<Account> {
    use std::ffi::{CStr, OsStr};
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt;

    let mut buf = vec![0; 1024];
    let mut record = MaybeUninit::<libc::passwd>::uninit();
    loop {
        let mut result = std::ptr::null_mut();
        // SAFETY: The output slots and buffer are writable for the call.
        let code = unsafe { libc::getpwuid_r(libc::geteuid(), record.as_mut_ptr(), buf.as_mut_ptr(), buf.len(), &mut result) };
        if code == libc::ERANGE {
            buf.resize(buf.len() * 2, 0);
            continue;
        }
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }
        if !result.is_null() {
            // SAFETY: Success with a non-null result initialized `record` and
            // placed its NUL-terminated texts in the live buffer.
            let [home, shell] =
                unsafe { [CStr::from_ptr((*result).pw_dir), CStr::from_ptr((*result).pw_shell)] }.map(|text| PathBuf::from(OsStr::from_bytes(text.to_bytes())));
            if home.is_absolute() {
                return Ok(Account { home, shell });
            }
        }
        return Err(io::Error::other("Could not find the account's home directory"));
    }
}

#[cfg(windows)]
fn account_profile() -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::UI::Shell::GetUserProfileDirectoryW;

    let token = files::process_token()?;
    let mut len = 0;
    // SAFETY: A null buffer queries the length for this live token.
    unsafe { GetUserProfileDirectoryW(token.as_raw_handle(), std::ptr::null_mut(), &mut len) };
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
        return Err(error);
    }
    let mut buf = vec![0; len as usize];
    // SAFETY: The buffer has the reported capacity in UTF-16 code units.
    if unsafe { GetUserProfileDirectoryW(token.as_raw_handle(), buf.as_mut_ptr(), &mut len) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(OsString::from_wide(&buf[..len as usize - 1]).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn one_installer_owns_the_package_only_after_all_users_leave() {
        let home = tempfile::tempdir().unwrap();
        let cli = home.path().join("package/collab");
        let package = Package::in_home(home.path(), &cli);
        let desktop = package.running().unwrap();
        let first = package.running().unwrap();
        let second = package.running().unwrap();
        let terminal = package.running().unwrap();
        assert!(package.try_install().unwrap().is_none());
        drop((desktop, first, second));
        assert!(package.try_install().unwrap().is_none());
        // An installer that gives up while the terminal runs leaves no reservation.
        drop(package.running().unwrap());
        drop(terminal);
        let install = package.try_install().unwrap().unwrap();
        assert!(package.try_install().unwrap().is_none());
        assert_eq!(package.running().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(install);
        assert!(package.running().is_ok());
    }

    #[test]
    fn the_app_recovers_shared_ownership_until_the_last_session_leaves() {
        let home = tempfile::tempdir().unwrap();
        let package = Package::in_home(home.path(), &home.path().join("package/collab"));
        let mut desktop = Some(package.running().unwrap());
        let projects = (package.running().unwrap(), package.running().unwrap());
        let terminal = package.running().unwrap();

        assert!(package.try_handoff(&mut desktop).unwrap().is_none());
        assert!(desktop.is_some());
        drop(projects);
        assert!(package.try_handoff(&mut desktop).unwrap().is_none());
        drop(terminal);
        assert!(package.try_install().unwrap().is_none(), "the app lost its shared lock");

        let install = package.try_handoff(&mut desktop).unwrap().unwrap();
        assert!(desktop.is_none());
        assert_eq!(package.running().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(install);
        assert!(package.running().is_ok());
    }

    #[test]
    fn an_installers_death_releases_the_lock_without_waiting_for_its_child() {
        const HOME: &str = "COLLAB_TEST_PACKAGE_HOME";
        const ROLE: &str = "COLLAB_TEST_PACKAGE_ROLE";
        const STARTED: &str = "started";
        const STOP: &str = "stop";
        let command = || {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", "platform::package::tests::an_installers_death_releases_the_lock_without_waiting_for_its_child"]);
            command
        };
        let package = |home: &Path| Package::in_home(home, &home.join("package/collab"));
        if let Some(home) = std::env::var_os(HOME).map(PathBuf::from) {
            if std::env::var_os(ROLE).as_deref() == Some("installer".as_ref()) {
                let _install = package(&home).try_install().unwrap().unwrap();
                let _descendant = Process(command().env(ROLE, "descendant").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
                let _ = io::stdin().read(&mut [0]).unwrap();
            } else {
                std::fs::write(home.join(STARTED), []).unwrap();
                let until = Instant::now() + Duration::from_secs(5);
                while !home.join(STOP).exists() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let package = package(home.path());
        let mut installer = Process(command().env(HOME, home.path()).env(ROLE, "installer").stdin(Stdio::piped()).spawn().unwrap());
        let until = Instant::now() + Duration::from_secs(5);
        while !home.path().join(STARTED).exists() {
            assert!(installer.0.try_wait().unwrap().is_none() && Instant::now() < until, "installer did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(package.running().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        installer.0.kill().unwrap();
        installer.0.wait().unwrap();
        let running = package.running();
        std::fs::write(home.path().join(STOP), []).unwrap();
        assert!(running.is_ok(), "the descendant kept the installer's lock: {running:?}");
    }

    struct Process(Child);

    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
