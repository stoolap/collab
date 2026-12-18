//! One-use handoff for a local web listener. No listeners or credentials pass to members.

use std::fs;
use std::io::{self, Read, Write};
#[cfg(windows)]
use std::net::SocketAddrV4;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use super::auth::{Credential, hex, unhex};
use super::{AllowedOrigin, Assets, Inbox, RESTART, Server, wire};

const FILE: &str = "web-restart.json";
const VERSION: u8 = 1;
const LIMIT: u64 = 2048;
#[cfg(unix)]
static ARMED_HERE: AtomicBool = AtomicBool::new(false);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u8,
    pid: u32,
    port: u16,
    listener_fd: Option<i32>,
    host: Option<String>,
    key: Option<String>,
}

/// Keeps the listener reserved until exec. If exec fails, dropping this removes the handoff.
pub struct RestartGuard {
    file: PathBuf,
    #[cfg(unix)]
    listener: TcpListener,
    #[cfg(unix)]
    armed: AtomicBool,
}

/// Recovered before startup creates child processes or serves any sockets.
pub struct RestartState {
    listener: TcpListener,
    credential: Option<Credential>,
}

#[cfg(test)]
impl RestartState {
    /// A handoff of `listener` with no credential, as a restart recovers it.
    pub(crate) fn holding(listener: TcpListener) -> Self {
        Self { listener, credential: None }
    }
}

impl Server {
    /// Close the old page with the restart reason. Call after members have stopped.
    pub fn prepare_restart(mut self, dir: &Path) -> io::Result<RestartGuard> {
        self.stop(RESTART);
        let port = self.port()?;
        let (host, key) = self.shared.lock().auth.credential.take().map_or((None, None), |key| (Some(key.host), Some(hex(&key.bytes))));
        #[cfg(unix)]
        let listener = self.listener.try_clone()?;
        #[cfg(unix)]
        let listener_fd = {
            use std::os::fd::AsRawFd as _;
            super::check_private_dir(dir)?;
            Some(listener.as_raw_fd())
        };
        #[cfg(not(unix))]
        let listener_fd = None;
        let file = dir.join(FILE);
        let mut pending = tempfile::NamedTempFile::new_in(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            pending.as_file().set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        #[cfg(windows)]
        crate::mcp_config::protect(pending.path())?;
        let saved = Saved { version: VERSION, pid: std::process::id(), port, listener_fd, host, key };
        serde_json::to_writer(&mut pending, &saved)?;
        pending.flush()?;
        pending.as_file().sync_all()?;
        pending.persist_noclobber(&file).map_err(|e| e.error)?;
        Ok(RestartGuard {
            file,
            #[cfg(unix)]
            listener,
            #[cfg(unix)]
            armed: AtomicBool::new(false),
        })
    }

    pub fn resume(
        state: RestartState,
        assets: Assets,
        inbox: Arc<dyn Inbox>,
        data: Option<&Path>,
        root: &Path,
        allowed: Option<AllowedOrigin>,
    ) -> io::Result<Self> {
        let credential = state.credential.filter(|key| wire::loopback_host(&key.host) || allowed.as_ref().is_some_and(|origin| origin.allows_host(&key.host)));
        Self::listen(state.listener, credential, assets, inbox, data, root, allowed)
    }
}

impl RestartGuard {
    /// On Unix call this immediately before exec, after the last child is started.
    /// On Windows leave the guard alive through the supervisor's restart exit.
    pub fn arm(&self) -> io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd as _;
            if self.armed.load(Ordering::Acquire) {
                return Ok(());
            }
            if ARMED_HERE.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
                return Err(io::Error::other("Another web restart is armed."));
            }
            if let Err(e) = cloexec(self.listener.as_raw_fd(), false) {
                ARMED_HERE.store(false, Ordering::Release);
                return Err(e);
            }
            self.armed.store(true, Ordering::Release);
        }
        Ok(())
    }
}

impl Drop for RestartGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        if self.armed.load(Ordering::Acquire) {
            use std::os::fd::AsRawFd as _;
            let _ = cloexec(self.listener.as_raw_fd(), true);
            ARMED_HERE.store(false, Ordering::Release);
        }
        let _ = fs::remove_file(&self.file);
    }
}

/// Delete the handoff before consuming its contents. Bad or stale records are
/// ignored. On Windows `expected` is true only for a supervisor restart.
pub fn take_restart(dir: &Path, expected: bool) -> io::Result<Option<RestartState>> {
    #[cfg(unix)]
    if ARMED_HERE.load(Ordering::Acquire) {
        // This process has not called exec: its guard still owns the file and socket.
        return Ok(None);
    }
    let path = dir.join(FILE);
    #[cfg(unix)]
    let file = super::files::open(&path, false, true);
    #[cfg(windows)]
    let file = {
        use std::fs::OpenOptions;
        use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT};
        OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&path).and_then(|file| {
            let meta = file.metadata()?;
            if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            crate::mcp_config::protected_file(&file)?;
            Ok(file)
        })
    };
    let file = match file {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            fs::remove_file(path)?;
            return Ok(None);
        }
    };
    fs::remove_file(path)?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    let Ok(saved) = serde_json::from_slice::<Saved>(&bytes) else { return Ok(None) };
    if bytes.len() as u64 > LIMIT || saved.version != VERSION || saved.port == 0 || !expected {
        return Ok(None);
    }
    let credential = match (saved.host, saved.key) {
        (Some(host), Some(key)) => {
            let Some(bytes) = unhex(&key) else { return Ok(None) };
            Some(Credential { host, bytes })
        }
        (None, None) => None,
        _ => return Ok(None),
    };
    #[cfg(unix)]
    let listener = {
        use std::os::fd::FromRawFd as _;
        let Some(fd) = saved.listener_fd else { return Ok(None) };
        // SAFETY: F_GETFD reads flags from an integer descriptor without pointer arguments.
        let flags = if fd >= 3 { unsafe { libc::fcntl(fd, libc::F_GETFD) } } else { -1 };
        if saved.pid != std::process::id() || flags < 0 || flags & libc::FD_CLOEXEC != 0 || !is_listener(fd, saved.port) {
            return Ok(None);
        }
        cloexec(fd, true)?;
        // SAFETY: this same PID carried a listening, exact loopback socket
        // through exec. No Rust owner exists yet; CLOEXEC is back in place.
        unsafe { TcpListener::from_raw_fd(fd) }
    };
    #[cfg(windows)]
    let listener = {
        if saved.listener_fd.is_some() {
            return Ok(None);
        }
        TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, saved.port))?
    };
    Ok(Some(RestartState { listener, credential }))
}

#[cfg(unix)]
fn cloexec(fd: i32, on: bool) -> io::Result<()> {
    // SAFETY: both operations take an integer descriptor and flags, no pointers.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let flags = if on { flags | libc::FD_CLOEXEC } else { flags & !libc::FD_CLOEXEC };
    // SAFETY: as for F_GETFD above.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn is_listening(fd: i32) -> bool {
    let mut accept = 0i32;
    let mut size = std::mem::size_of_val(&accept) as libc::socklen_t;
    // SAFETY: getsockopt writes to the integer and length supplied.
    let read = unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_ACCEPTCONN, (&mut accept as *mut i32).cast(), &mut size) == 0 };
    read && accept != 0
}

#[cfg(target_os = "macos")]
fn is_listening(fd: i32) -> bool {
    // XNU uses SO_ACCEPTCONN internally but does not expose it through getsockopt.
    const TCPS_LISTEN: u8 = 1; // XNU bsd/netinet/tcp_fsm.h
    // SAFETY: this C struct contains only integer fields and padding.
    let mut info: libc::tcp_connection_info = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of_val(&info) as libc::socklen_t;
    // SAFETY: info and size are writable, with room for the supplied size.
    let read =
        unsafe { libc::getsockopt(fd, libc::IPPROTO_TCP, libc::TCP_CONNECTION_INFO, (&mut info as *mut libc::tcp_connection_info).cast(), &mut size) == 0 };
    read && info.tcpi_state == TCPS_LISTEN
}

#[cfg(unix)]
fn is_listener(fd: i32, port: u16) -> bool {
    // SAFETY: a zeroed C socket address is valid storage for getsockname.
    let mut addr: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of_val(&addr) as libc::socklen_t;
    // SAFETY: addr and size are writable for the sizes supplied.
    let named = unsafe { libc::getsockname(fd, (&mut addr as *mut libc::sockaddr_in).cast(), &mut size) == 0 };
    named
        && i32::from(addr.sin_family) == libc::AF_INET
        && Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes()) == Ipv4Addr::LOCALHOST
        && u16::from_be(addr.sin_port) == port
        && is_listening(fd)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::fd::AsRawFd as _;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn https_restart_only_restores_the_credential_for_the_current_authority() {
        let (fixture, _) = super::super::tests::test_server();
        let (manifest, files) = super::super::assets::tests::fixture();
        let host = "collab.example:8443";
        let key = [17; 32];
        for (current, expected) in [(Some("https://collab.example:8443"), Some(key)), (Some("https://new.example:8443"), None), (None, None)] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let state = RestartState { listener, credential: Some(Credential { host: host.into(), bytes: key }) };
            let allowed = current.map(|origin| AllowedOrigin::parse(origin).unwrap());
            let assets = Assets::embedded(manifest.as_bytes(), &files).unwrap();
            let server = Server::resume(state, assets, fixture.shared.inbox.clone(), None, Path::new("/test"), allowed).unwrap();
            assert_eq!(server.shared.lock().auth.credential.is_some(), expected.is_some());
            if let Some(origin) = current {
                super::super::tests::check_https_restart_proof(server.port().unwrap(), &origin["https://".len()..], origin, expected);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn inherited_listener_holds_the_port_and_is_closed_on_future_execs() {
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let (server, _) = super::super::tests::test_server();
        let port = server.port().unwrap();
        let guard = server.prepare_restart(dir.path()).unwrap();
        assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err());
        assert_eq!(fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        guard.arm().unwrap();
        assert!(take_restart(dir.path(), true).unwrap().is_none());
        // Model exec: the old Rust owner does not drop; the process and fd survive.
        let fd = guard.listener.as_raw_fd();
        #[cfg(target_os = "linux")]
        let socket = fs::read_link(format!("/proc/self/fd/{fd}")).unwrap();
        std::mem::forget(guard);
        ARMED_HERE.store(false, Ordering::Release);
        let inherited = take_restart(dir.path(), true).unwrap().unwrap();
        assert!(!dir.path().join(FILE).exists());
        assert_eq!(inherited.listener.local_addr().unwrap().port(), port);
        assert_eq!(inherited.listener.as_raw_fd(), fd);
        // SAFETY: this only reads the flags of the still-owned listener.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
        #[cfg(target_os = "linux")]
        {
            let child = std::process::Command::new("readlink").arg(format!("/proc/self/fd/{fd}")).output().unwrap();
            assert_ne!(String::from_utf8_lossy(&child.stdout).trim(), socket.to_str().unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_connected_socket_on_the_saved_port_is_not_a_listener() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let _client = std::net::TcpStream::connect(address).unwrap();
        let (connected, _) = listener.accept().unwrap();
        assert_eq!(connected.local_addr().unwrap(), address);
        assert!(is_listener(listener.as_raw_fd(), address.port()));
        assert!(!is_listener(connected.as_raw_fd(), address.port()));
    }

    #[cfg(unix)]
    #[test]
    fn a_slot_for_a_closed_or_wrong_pid_is_consumed_but_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        fs::write(&file, r#"{"version":1, "pid":0, "port":5555, "listener_fd":4, "host":null, "key":null}"#).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(take_restart(dir.path(), true).unwrap().is_none());
        assert!(!file.exists());
        fs::write(&file, b"{").unwrap();
        assert!(take_restart(dir.path(), true).unwrap().is_none());
        assert!(!file.exists());
    }
}
