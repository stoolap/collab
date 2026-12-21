//! Serve one bounded raster image to the authenticated browser tab.

use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::net::TcpStream;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::attachment::{Slot, Tab, reject};
use super::project_files::Reply;
use super::{Shared, State, save, tree, wire};
use crate::harness::native::image::{IMAGE_MAX, kind};

pub(super) const REQUEST_MAX: usize = 16 << 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    path: String,
}

pub(super) fn path(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<Location>(body).ok().map(|location| location.path)
}

/// A request's hold on one of the tab's read slots. Only the current holder
/// releases it; a canceled read must not clear the request that replaced it.
pub(super) struct Reading<'a> {
    shared: &'a Shared,
    id: u64,
    slot: Slot,
}

impl Reading<'_> {
    fn current(&self, tab: &Tab) -> bool {
        tab.holder(self.slot) == Some(self.id)
    }

    fn authorized(&self, state: &State) -> bool {
        state.active.as_ref().is_some_and(|active| !active.peer.is_closed() && active.attachment.as_ref().is_some_and(|tab| self.current(tab)))
    }

    pub(super) fn active(&self) -> bool {
        self.authorized(&self.shared.lock())
    }

    pub(super) fn commit(&self, from: &Path, to: &Path) -> io::Result<()> {
        let state = self.shared.lock();
        if !self.authorized(&state) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        fs::rename(from, to)
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        if let Some(tab) = self.shared.lock().active.as_mut().and_then(|active| active.attachment.as_mut()).filter(|tab| self.current(tab)) {
            tab.slot(self.slot).take();
        }
    }
}

/// Takes the slot for a permitted request and reads its path. `None`: the request is already answered.
pub(super) fn claim<'a>(
    input: &mut BufReader<TcpStream>,
    shared: &'a Shared,
    id: u64,
    request: &wire::Request,
    length: usize,
    slot: Slot,
    permits: impl Fn(&Tab, &wire::Request) -> bool,
) -> io::Result<Option<(Reading<'a>, String)>> {
    let Some((reading, body)) = claim_body(input, shared, id, request, length, slot, permits)? else {
        return Ok(None);
    };
    match path(&body) {
        Some(path) => Ok(Some((reading, path))),
        None => reject(input, request, "400 Bad Request", "path").map(|()| None),
    }
}

/// Takes the slot for a permitted request and reads its body: at most SAVE_REQUEST_MAX bytes for a save, else
/// REQUEST_MAX. `None`: the request is already answered.
pub(super) fn claim_body<'a>(
    input: &mut BufReader<TcpStream>,
    shared: &'a Shared,
    id: u64,
    request: &wire::Request,
    length: usize,
    slot: Slot,
    permits: impl Fn(&Tab, &wire::Request) -> bool,
) -> io::Result<Option<(Reading<'a>, Vec<u8>)>> {
    let limit = if matches!(slot, Slot::Save) { save::SAVE_REQUEST_MAX } else { REQUEST_MAX };
    {
        let mut state = shared.lock();
        if !state.waiting.iter().any(|(waiting, _)| *waiting == id) {
            return Ok(None);
        }
        let tab = state.active.as_mut().filter(|active| !active.peer.is_closed()).and_then(|active| active.attachment.as_mut());
        let Some(tab) = tab.filter(|tab| permits(tab, request)) else {
            drop(state);
            return reject(input, request, "403 Forbidden", "forbidden").map(|()| None);
        };
        if length == 0 || length > limit {
            drop(state);
            return reject(input, request, "413 Content Too Large", "request").map(|()| None);
        }
        let socket = input.get_ref().try_clone()?;
        tab.cancel_read(slot);
        *tab.slot(slot) = Some((id, socket));
        state.waiting.retain(|(n, _)| *n != id);
    }
    let reading = Reading { shared, id, slot };
    let mut body = vec![0; length];
    if wire::read_body(input, &mut body).is_err() {
        return if reading.active() { reject(input, request, "400 Bad Request", "request").map(|()| None) } else { Ok(None) };
    }
    Ok(Some((reading, body)))
}

pub(super) fn receive(input: &mut BufReader<TcpStream>, shared: &Shared, id: u64, request: &wire::Request, length: usize) -> io::Result<()> {
    let project = !request.header("x-collab-files").is_empty();
    let permits = if project { Tab::permits_files } else { Tab::permits_preview };
    let Some((preview, path)) = claim(input, shared, id, request, length, Slot::Read, permits)? else {
        return Ok(());
    };
    let result = image(shared.root.as_deref(), &path, project, || preview.active())?;
    if preview.active() { result.send(input, request) } else { Ok(()) }
}

pub(super) fn image(root: Option<&Path>, path: &str, project: bool, active: impl Fn() -> bool) -> io::Result<Reply> {
    let path = if project {
        match root.ok_or(tree::Refusal::Unavailable).and_then(|root| tree::locate(root, path)) {
            Ok(path) => path,
            Err(refusal) => return refusal.reply(),
        }
    } else {
        let Some(path) = resolve(path) else {
            return Reply::error("400 Bad Request", "path");
        };
        path
    };
    match read_file(&path, IMAGE_MAX, active) {
        Ok(bytes) => match mime(&bytes) {
            Some(mime) => Ok(Reply::bytes(mime, bytes)),
            None => Reply::error("415 Unsupported Media Type", "type"),
        },
        Err(ReadError::Size) => Reply::error("413 Content Too Large", "size"),
        Err(ReadError::Unavailable) => tree::Refusal::Unavailable.reply(),
    }
}

fn resolve(value: &str) -> Option<PathBuf> {
    if value.contains('\0') || value.starts_with("//") {
        return None;
    }
    let path = if let Some(rest) = value.strip_prefix("~/") {
        if Path::new(rest).has_root() || rest.contains(':') && cfg!(windows) {
            return None;
        }
        crate::platform::paths::account_home()?.join(rest)
    } else {
        PathBuf::from(value)
    };
    if !path.is_absolute() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut parts = path.components();
        if !matches!(parts.next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)))
            || parts.any(|part| part.as_os_str().to_string_lossy().contains(':'))
        {
            return None;
        }
    }
    Some(path)
}

fn open(path: &Path) -> io::Result<File> {
    let before = fs::metadata(path)?;
    if !before.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let after = file.metadata()?;
    if !after.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, GetFileType};
        // SAFETY: the File keeps this handle open during the call.
        if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK {
            return Err(io::ErrorKind::InvalidInput.into());
        }
    }
    Ok(file)
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum ReadError {
    Size,
    Unavailable,
}

/// Reads a regular file of at most `max` bytes, stopping when the request is no longer `active`.
pub(super) fn read_file(path: &Path, max: u64, active: impl Fn() -> bool) -> Result<Vec<u8>, ReadError> {
    if !active() {
        return Err(ReadError::Unavailable);
    }
    let file = open(path).map_err(|_| ReadError::Unavailable)?;
    let size = file.metadata().map_err(|_| ReadError::Unavailable)?.len();
    if size > max {
        return Err(ReadError::Size);
    }
    read_bytes(file, size as usize, max, active)
}

fn read_bytes(mut file: impl Read, size: usize, max: u64, active: impl Fn() -> bool) -> Result<Vec<u8>, ReadError> {
    let mut bytes = Vec::with_capacity(size);
    let mut chunk = [0; 64 << 10];
    while active() {
        match file.read(&mut chunk) {
            Ok(0) => return Ok(bytes),
            Ok(n) if (bytes.len() + n) as u64 > max => return Err(ReadError::Size),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    Err(ReadError::Unavailable)
}

fn mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        b if b.starts_with(b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        b if kind(b) == Some("jpeg") => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::{self, Read};

    use super::{IMAGE_MAX, ReadError, read_bytes};

    #[test]
    fn preview_counts_bytes_beyond_the_opening_size() {
        let grew = io::repeat(0).take(IMAGE_MAX + 1);
        assert_eq!(read_bytes(grew, 2, IMAGE_MAX, || true), Err(ReadError::Size));
    }

    #[test]
    fn preview_checks_stop_before_and_between_chunks() {
        let checks = Cell::new(0);
        let active = || {
            checks.set(checks.get() + 1);
            checks.get() == 1
        };
        assert_eq!(read_bytes(io::repeat(0), 2, IMAGE_MAX, active), Err(ReadError::Unavailable));
        assert_eq!(checks.get(), 2);
        assert_eq!(read_bytes(io::empty(), 0, IMAGE_MAX, || false), Err(ReadError::Unavailable));
    }
}
