//! A short-lived upload on a separate connection from the terminal bytes.

use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ring::hmac;
use serde_json::json;

use super::project_files::Reply;
use super::{Shared, auth, wire};
use crate::harness::native::image::{IMAGE_MAX, kind};

const LABEL: &[u8] = b"collab-web.1 attachment";
const PREVIEW_LABEL: &[u8] = b"collab-web.1 image preview";
const FILES_LABEL: &[u8] = b"collab-web.1 files";
const IDLE_LIMIT: Duration = Duration::from_secs(10);
const TOTAL_LIMIT: Duration = Duration::from_secs(90);
const PREFIX: &str = ".collab-upload-";
const SUFFIX: &str = ".part";

pub(super) struct Tab {
    host: String,
    key: hmac::Key,
    pub ready: bool,
    upload: bool,
    preview: bool,
    files: bool,
    transfer: Option<(u64, TcpStream)>,
    /// One file or image the viewer shows; a new read cancels the old one.
    pub(super) reading: Option<(u64, TcpStream)>,
    /// One folder listing; it never cancels a file read.
    pub(super) listing: Option<(u64, TcpStream)>,
    /// One file save; a read or a listing never cancels it.
    saving: Option<(u64, TcpStream)>,
}

/// The tab's request slots: a request takes one and cancels the request that held it.
#[derive(Clone, Copy)]
pub(super) enum Slot {
    Read,
    List,
    Save,
}

impl Tab {
    pub fn new(host: &str, upload: bool, preview: bool, files: bool, reply: &mut serde_json::Value) -> io::Result<Option<Self>> {
        if !upload && !preview && !files {
            return Ok(None);
        }
        let key = hmac::Key::new(hmac::HMAC_SHA256, &auth::random::<32>()?);
        let token = |label| auth::hex(hmac::sign(&key, label).as_ref());
        if upload {
            reply["attachment"] = json!({ "token": token(LABEL), "max_bytes": IMAGE_MAX });
        }
        if preview {
            reply["image_preview"] = json!({ "token": token(PREVIEW_LABEL), "max_bytes": IMAGE_MAX });
        }
        if files {
            reply["files"] = json!({ "token": token(FILES_LABEL), "max_bytes": super::tree::FILE_MAX });
        }
        Ok(Some(Self { host: host.into(), key, ready: false, upload, preview, files, transfer: None, reading: None, listing: None, saving: None }))
    }

    pub fn cancel(&mut self) {
        if let Some((_, socket)) = self.transfer.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.cancel_read(Slot::Read);
        self.cancel_read(Slot::List);
        self.cancel_read(Slot::Save);
    }

    pub(super) fn slot(&mut self, slot: Slot) -> &mut Option<(u64, TcpStream)> {
        match slot {
            Slot::Read => &mut self.reading,
            Slot::List => &mut self.listing,
            Slot::Save => &mut self.saving,
        }
    }

    /// The request that holds the slot.
    pub(super) fn holder(&self, slot: Slot) -> Option<u64> {
        match slot {
            Slot::Read => &self.reading,
            Slot::List => &self.listing,
            Slot::Save => &self.saving,
        }
        .as_ref()
        .map(|(id, _)| *id)
    }

    pub(super) fn cancel_read(&mut self, slot: Slot) {
        if let Some((_, socket)) = self.slot(slot).take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    pub fn upload_enabled(&self) -> bool {
        self.upload
    }

    pub fn permits_preview(&self, request: &wire::Request) -> bool {
        self.preview && self.permits(request, "x-collab-image-preview", PREVIEW_LABEL)
    }

    pub fn permits_files(&self, request: &wire::Request) -> bool {
        self.files && self.permits(request, "x-collab-files", FILES_LABEL)
    }

    fn permits(&self, request: &wire::Request, header: &str, label: &[u8]) -> bool {
        self.ready
            && self.host == request.host
            && request.check_origin().is_ok()
            && auth::unhex(request.header(header)).is_some_and(|token| hmac::verify(&self.key, label, &token).is_ok())
    }

    #[cfg(test)]
    pub fn receiving(&self) -> bool {
        self.transfer.is_some()
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) fn prepare(data: &Path) -> io::Result<PathBuf> {
    let dir = data.canonicalize()?.join("attachments");
    crate::mcp_config::private_dir(&dir)?;
    crate::platform::files::check_private_dir(&dir)?;
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_file() && name.to_str().is_some_and(|name| name.starts_with(PREFIX) && name.ends_with(SUFFIX)) {
            fs::remove_file(entry.path())?;
        }
        // A stop between making an upload's folder and moving the image into it leaves the folder empty.
        if entry.file_type()?.is_dir() && name.to_str().is_some_and(upload_folder) && fs::read_dir(entry.path())?.next().is_none() {
            fs::remove_dir(entry.path())?;
        }
    }
    Ok(dir)
}

/// An upload's folder, or an older upload's flat name, has 24 random hex digits.
pub(super) fn upload_folder(name: &str) -> bool {
    name.len() == 24 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn recognized(dir: &Path, path: &Path) -> bool {
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    // An upload is `<random hex>/image.<kind>`; older ones lie flat as `image-<random hex>.<kind>`.
    // Neither the image nor its folder may be a symbolic link.
    let real = |path: &Path, dir: bool| fs::symlink_metadata(path).is_ok_and(|meta| if dir { meta.is_dir() } else { meta.is_file() });
    let current = matches!(name, "image.png" | "image.jpeg")
        && path
            .parent()
            .is_some_and(|folder| folder.parent() == Some(dir) && folder.file_name().and_then(|f| f.to_str()).is_some_and(upload_folder) && real(folder, true));
    let flat = path.parent() == Some(dir)
        && name.strip_prefix("image-").and_then(|rest| rest.strip_suffix(".png").or_else(|| rest.strip_suffix(".jpeg"))).is_some_and(upload_folder);
    (current || flat) && real(path, false)
}

pub(super) fn reject(input: &mut BufReader<TcpStream>, request: &wire::Request, status: &str, reason: &str) -> io::Result<()> {
    let body = serde_json::to_vec(&json!({ "error": reason }))?;
    wire::response(input.get_mut(), status, "application/json", request.site(), &body)
}

/// Only the current transfer can release its slot. A canceled worker must
/// not clear a transfer that started after /stop or in a replacement tab.
struct Upload<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Upload<'_> {
    fn active(&self) -> bool {
        self.shared.lock().active.as_ref().is_some_and(|active| {
            !active.peer.is_closed() && active.attachment.as_ref().and_then(|tab| tab.transfer.as_ref()).is_some_and(|(id, _)| *id == self.id)
        })
    }

    fn read(&self, input: &mut impl Read, length: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; length];
        let mut at = 0;
        let end = Instant::now() + TOTAL_LIMIT;
        let mut idle = Instant::now() + IDLE_LIMIT;
        while at < length {
            if !self.active() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if Instant::now() >= idle.min(end) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match input.read(&mut bytes[at..]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    at += n;
                    idle = Instant::now() + IDLE_LIMIT;
                }
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(bytes)
    }

    fn release(&self) -> bool {
        if let Some(active) = &mut self.shared.lock().active
            && let Some(tab) = &mut active.attachment
            && tab.transfer.as_ref().is_some_and(|(id, _)| *id == self.id)
        {
            tab.transfer.take();
            !active.peer.is_closed()
        } else {
            false
        }
    }
}

impl Drop for Upload<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

fn store(dir: &Path, bytes: &[u8], kind: &str, active: impl Fn() -> bool, finish: impl FnOnce() -> bool) -> io::Result<PathBuf> {
    crate::platform::files::check_private_dir(dir)?;
    let mut pending = tempfile::Builder::new().prefix(PREFIX).suffix(SUFFIX).tempfile_in(dir)?;
    crate::platform::files::protect_on_windows(pending.path(), false)?;
    for chunk in bytes.chunks(64 << 10) {
        if !active() {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        pending.write_all(chunk)?;
    }
    pending.as_file().sync_all()?;
    if !active() {
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    // Each image has its own folder, so its name stays short in the composer's mark.
    let folder = dir.join(auth::hex(&auth::random::<12>()?));
    let path = folder.join(format!("image.{kind}"));
    if path.to_str().is_none() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    crate::mcp_config::private_dir(&folder)?;
    if let Err(e) = pending.persist_noclobber(&path) {
        let _ = fs::remove_dir(&folder);
        return Err(e.error);
    }
    if !finish() {
        fs::remove_file(&path)?;
        fs::remove_dir(&folder)?;
        return Err(io::ErrorKind::ConnectionAborted.into());
    }
    Ok(path)
}

pub(super) fn image(dir: &Path, bytes: &[u8], active: impl Fn() -> bool, finish: impl FnOnce() -> bool) -> io::Result<Option<Reply>> {
    let Some(kind) = kind(bytes) else { return Reply::error("415 Unsupported Media Type", "type").map(Some) };
    let path = match store(dir, bytes, kind, &active, finish) {
        Ok(path) => path,
        Err(_) if !active() => return Ok(None),
        Err(_) => return Reply::error("500 Internal Server Error", "save").map(Some),
    };
    Reply::json("201 Created", &json!({ "path": path })).map(Some)
}

pub(super) fn receive(input: &mut BufReader<TcpStream>, shared: &Shared, id: u64, request: &wire::Request, length: usize) -> io::Result<()> {
    let Some(dir) = &shared.attachments else { return reject(input, request, "404 Not Found", "unavailable") };
    {
        let mut state = shared.lock();
        if !state.waiting.iter().any(|(waiting, _)| *waiting == id) {
            return Ok(());
        }
        let tab = state.active.as_mut().filter(|active| !active.peer.is_closed()).and_then(|active| active.attachment.as_mut());
        let Some(tab) = tab.filter(|tab| tab.upload && tab.permits(request, "x-collab-attachment", LABEL)) else {
            drop(state);
            return reject(input, request, "403 Forbidden", "forbidden");
        };
        if length == 0 || length as u64 > IMAGE_MAX {
            drop(state);
            return reject(input, request, "413 Content Too Large", "size");
        }
        if tab.transfer.is_some() {
            drop(state);
            return reject(input, request, "409 Conflict", "busy");
        }
        tab.transfer = Some((id, input.get_ref().try_clone()?));
        state.waiting.retain(|(n, _)| *n != id);
    }
    let upload = Upload { shared, id };
    let bytes = match upload.read(input, length) {
        Ok(bytes) => bytes,
        Err(_) if !upload.active() => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::TimedOut => return reject(input, request, "408 Request Timeout", "timeout"),
        Err(_) => return reject(input, request, "400 Bad Request", "incomplete"),
    };
    match image(dir, &bytes, || upload.active(), || upload.release())? {
        Some(reply) => reply.send(input, request),
        None => Ok(()),
    }
}
