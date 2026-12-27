//! Read regular files through a pinned root, never through a checked path string.

use std::collections::BTreeMap;
use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use ring::rand::{SecureRandom, SystemRandom};

use super::{FileRule, Head, State, pump, send, status};

pub(super) struct Files {
    address: SocketAddr,
    token: String,
    worktree: io::Result<Root>,
    scratch: io::Result<Root>,
    deny: FileRule,
    refused: Mutex<BTreeMap<PathBuf, String>>,
}

struct Root {
    supplied: PathBuf,
    path: PathBuf,
    dir: File,
}

impl Files {
    pub(super) fn new(address: SocketAddr, worktree: &Path, scratch: &Path, deny: FileRule) -> io::Result<Self> {
        let mut bytes = [0_u8; 24];
        SystemRandom::new().fill(&mut bytes).map_err(|_| io::Error::other("Cannot get a random file address."))?;
        let token = bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut token, byte| {
            use std::fmt::Write;
            let _ = write!(token, "{byte:02x}");
            token
        });
        Ok(Self { address, token, worktree: Root::new(worktree, open_root), scratch: Root::new(scratch, open_root), deny, refused: Mutex::default() })
    }

    pub(super) fn url(&self, path: &Path) -> Result<String, String> {
        for (name, root) in [("w", &self.worktree), ("s", &self.scratch)] {
            let Ok(root) = root else { continue };
            let relative = if path.is_absolute() {
                path.strip_prefix(&root.supplied).or_else(|_| path.strip_prefix(&root.path)).ok()
            } else {
                (name == "w").then_some(path)
            };
            if let Some(relative) = relative
                && let Ok((resolved, _)) = root.regular(relative)
            {
                if let Some(why) = (self.deny)(&resolved) {
                    return Err(why);
                }
                let encoded = encode(relative.as_os_str());
                return Ok(format!("http://{}/{}/{name}/{encoded}", self.address, self.token));
            }
        }
        if [&self.worktree, &self.scratch].into_iter().all(|root| root.as_ref().is_err_and(unavailable)) {
            return Err("The browser file gate needs Linux openat2.".into());
        }
        Err("The browser can only read regular files within this worktree or scratch directory.".into())
    }

    pub(super) fn take_refusals(&self) -> Vec<(PathBuf, String)> {
        std::mem::take(&mut *self.refused.lock().unwrap_or_else(|e| e.into_inner())).into_iter().collect()
    }

    pub(super) fn serve(&self, stream: &mut TcpStream, head: &Head<'_>, state: &State) -> io::Result<()> {
        if !matches!(head.method, "GET" | "HEAD") {
            return status(stream, "404 Not Found", state);
        }
        let Some((path, mut file)) = self.request(head.target) else { return status(stream, "404 Not Found", state) };
        let size = file.metadata()?.len();
        let mime = content_type(&path);
        send(stream, format!("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n\r\n").as_bytes(), state)?;
        if head.method == "GET" {
            use std::io::Read;
            pump(&mut file.by_ref().take(size), stream, state, false)?;
        }
        Ok(())
    }

    fn request(&self, target: &str) -> Option<(PathBuf, File)> {
        let target = target.split('?').next()?.strip_prefix('/')?;
        let (token, path) = target.split_once('/')?;
        if token != self.token {
            return None;
        }
        let (root, path) = path.split_once('/')?;
        let root = match root {
            "w" => self.worktree.as_ref().ok()?,
            "s" => self.scratch.as_ref().ok()?,
            _ => return None,
        };
        let path = decode(path)?;
        let (resolved, file) = root.regular(&path).ok()?;
        if let Some(why) = (self.deny)(&resolved) {
            self.refused.lock().unwrap_or_else(|e| e.into_inner()).entry(resolved).or_insert(why);
            return None;
        }
        // Reopen the checked regular inode, not the name that led to it.
        let file = File::open(format!("/proc/self/fd/{}", file.as_raw_fd())).ok()?;
        Some((path, file))
    }
}

impl Root {
    fn new(path: &Path, open: impl FnOnce(&Path) -> io::Result<File>) -> io::Result<Self> {
        let supplied = std::path::absolute(path)?;
        let path = supplied.canonicalize()?;
        let dir = open(&path)?;
        Ok(Self { supplied, path, dir })
    }

    fn regular(&self, relative: &Path) -> io::Result<(PathBuf, File)> {
        let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
        if relative.as_os_str().is_empty() || !relative.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(denied());
        }
        let resolved = self.path.join(relative).canonicalize()?;
        let relative = resolved.strip_prefix(&self.path).map_err(|_| denied())?;
        // The kernel resolves this name again, but refuses a link added after canonicalize.
        let file = open_at(self.dir.as_raw_fd(), relative, libc::O_PATH, libc::RESOLVE_BENEATH | libc::RESOLVE_NO_SYMLINKS)?;
        if !file.metadata()?.is_file() {
            return Err(denied());
        }
        Ok((resolved, file))
    }
}

fn unavailable(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ENOSYS | libc::EPERM))
}

fn open_root(path: &Path) -> io::Result<File> {
    open_at(libc::AT_FDCWD, path, libc::O_PATH | libc::O_DIRECTORY, libc::RESOLVE_NO_SYMLINKS)
}

fn open_at(dir: RawFd, path: &Path, flags: libc::c_int, resolve: u64) -> io::Result<File> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // libc's struct may grow; initialize all bytes, including unused fields.
    // SAFETY: open_how has only integer fields.
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (flags | libc::O_CLOEXEC) as u64;
    how.resolve = resolve;
    // SAFETY: both pointers refer to live values of the lengths openat2 reads.
    let fd = unsafe { libc::syscall(libc::SYS_openat2, dir, path.as_ptr(), &how, size_of::<libc::open_how>()) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat2 returned a new descriptor with one owner.
    Ok(unsafe { File::from_raw_fd(fd as RawFd) })
}

fn encode(path: &OsStr) -> String {
    let mut result = String::new();
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            result.push(char::from(b));
        } else {
            use std::fmt::Write;
            let _ = write!(result, "%{b:02X}");
        }
    }
    result
}

fn decode(path: &str) -> Option<PathBuf> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.as_bytes();
    while let [first, tail @ ..] = rest {
        match first {
            b'%' => {
                let [a, b, tail @ ..] = tail else { return None };
                let byte = (char::from(*a).to_digit(16)? * 16 + char::from(*b).to_digit(16)?) as u8;
                if matches!(byte, b'/' | 0) {
                    return None;
                }
                bytes.push(byte);
                rest = tail;
            }
            b'#' | 0 => return None,
            b => {
                bytes.push(*b);
                rest = tail;
            }
        }
    }
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(OsStr::to_str) {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        _ => "text/plain; charset=utf-8",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_proxy_no_fallback_without_openat2() {
        let dir = tempfile::tempdir().unwrap();
        for errno in [libc::ENOSYS, libc::EPERM] {
            let unsupported = || Root::new(dir.path(), |_| Err(io::Error::from_raw_os_error(errno)));
            let files = Files {
                address: ([127, 0, 0, 1], 1).into(),
                token: "test".into(),
                worktree: unsupported(),
                scratch: unsupported(),
                deny: Box::new(|_| None),
                refused: Mutex::default(),
            };
            assert_eq!(files.url(Path::new("index.html")).unwrap_err(), "The browser file gate needs Linux openat2.");
            assert!(files.request("/test/w/index.html").is_none());
        }
    }
}
