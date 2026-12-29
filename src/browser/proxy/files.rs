//! Read regular files through a pinned root, never through a checked path string.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ring::rand::{SecureRandom, SystemRandom};

use super::{FileRule, Head, Socket, State, pump, send, status};
use crate::platform::confined::{self as root, Root};

pub(super) struct Files {
    address: SocketAddr,
    token: String,
    worktree: io::Result<Root>,
    scratch: io::Result<Root>,
    deny: FileRule,
    refused: Mutex<BTreeMap<PathBuf, String>>,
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
        Ok(Self { address, token, worktree: Root::new(worktree), scratch: Root::new(scratch), deny, refused: Mutex::default() })
    }

    pub(super) fn origin(&self) -> String {
        format!("http://{}/", self.address)
    }

    pub(super) fn url(&self, path: &Path) -> Result<String, String> {
        for (name, root) in [("w", &self.worktree), ("s", &self.scratch)] {
            let Ok(root) = root else { continue };
            let relative = if path.is_absolute() { root.below(path) } else { (name == "w").then_some(path) };
            if let Some(relative) = relative
                && let Ok((resolved, _)) = root.regular(relative)
            {
                if let Some(why) = (self.deny)(&resolved) {
                    return Err(why);
                }
                let encoded = encode(relative);
                return Ok(format!("http://{}/{}/{name}/{encoded}", self.address, self.token));
            }
        }
        if [&self.worktree, &self.scratch].into_iter().all(|root| root.as_ref().is_err_and(root::unavailable)) {
            return Err("The browser file gate needs Linux openat2.".into());
        }
        Err("The browser can only read regular files within this worktree or scratch directory.".into())
    }

    pub(super) fn take_refusals(&self) -> Vec<(PathBuf, String)> {
        std::mem::take(&mut *self.refused.lock().unwrap_or_else(|e| e.into_inner())).into_iter().collect()
    }

    pub(super) fn serve(&self, stream: &mut Socket, head: &Head<'_>, state: &State) -> io::Result<()> {
        if !matches!(head.method, "GET" | "HEAD") {
            return status(stream, "404 Not Found", state);
        }
        // The start check needs a page of this origin that holds nothing.
        if head.target == "/" {
            return status(stream, "200 OK", state);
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
        Some((path, root::readable(file).ok()?))
    }
}

fn encode(path: &Path) -> String {
    let mut result = String::new();
    for part in path {
        if !result.is_empty() {
            result.push('/');
        }
        for &b in part.as_encoded_bytes() {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                result.push(char::from(b));
            } else {
                use std::fmt::Write;
                let _ = write!(result, "%{b:02X}");
            }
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
                if matches!(byte, b'/' | 0) || cfg!(windows) && byte == b'\\' {
                    return None;
                }
                bytes.push(byte);
                rest = tail;
            }
            b'#' | 0 => return None,
            b'\\' if cfg!(windows) => return None,
            b => {
                bytes.push(*b);
                rest = tail;
            }
        }
    }
    #[cfg(unix)]
    return Some(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes).into());
    #[cfg(not(unix))]
    String::from_utf8(bytes).ok().map(PathBuf::from)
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn browser_proxy_no_fallback_without_openat2() {
        for errno in [libc::ENOSYS, libc::EPERM] {
            let unsupported = || Err(io::Error::from_raw_os_error(errno));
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
