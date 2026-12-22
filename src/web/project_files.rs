//! Results from the file service, independent of the caller's authentication and connection.

use std::io::{self, BufReader};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use serde::Serialize;
use serde_json::json;

use super::{attachment, preview, save, tree, wire};
use crate::runtime::media::image::IMAGE_MAX;

/// A bounded operation. External previews cannot list, read text or write.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FileOperation {
    List,
    Read,
    Save,
    ProjectImage,
    ExternalImage,
    Upload,
}

impl FileOperation {
    pub fn request_limit(self) -> usize {
        match self {
            Self::Save => save::SAVE_REQUEST_MAX,
            Self::Upload => IMAGE_MAX as usize,
            _ => preview::REQUEST_MAX,
        }
    }

    pub fn text_limit() -> u64 {
        tree::FILE_MAX
    }

    pub fn image_limit() -> u64 {
        IMAGE_MAX
    }
}

/// The directories of one running project. The caller owns authorization and cancellation.
pub struct ProjectFiles {
    root: PathBuf,
    attachments: PathBuf,
    closed: AtomicBool,
    write: Mutex<()>,
}

impl ProjectFiles {
    /// Open the project at `root`. Attachments go to a private directory in `data`.
    pub(crate) fn prepare(root: &Path, data: &Path) -> io::Result<Self> {
        Ok(Self { root: root.canonicalize()?, attachments: attachment::prepare(data)?, closed: AtomicBool::new(false), write: Mutex::new(()) })
    }

    pub(crate) fn close(&self) -> bool {
        let _write = self.write.lock().unwrap_or_else(PoisonError::into_inner);
        !self.closed.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn is_attachment(&self, path: &Path) -> bool {
        !self.closed.load(Ordering::Acquire) && attachment::recognized(&self.attachments, path)
    }

    /// `commit` checks the save's lease and renames under the same authorization lock.
    /// `finish_upload` claims a completed upload only if its lease was not canceled.
    pub fn request(
        &self,
        op: FileOperation,
        body: Vec<u8>,
        active: impl Fn() -> bool,
        commit: impl FnOnce(&Path, &Path) -> io::Result<()>,
        finish_upload: impl FnOnce() -> bool,
    ) -> io::Result<Option<Reply>> {
        let active = || !self.closed.load(Ordering::Acquire) && active();
        if !active() {
            return Ok(None);
        }
        if body.is_empty() || body.len() > op.request_limit() {
            return Reply::error("413 Content Too Large", if op == FileOperation::Upload { "size" } else { "request" }).map(Some);
        }
        match op {
            FileOperation::Save => save::edit(&self.root, body, active, |from, to| {
                let _write = self.write.lock().unwrap_or_else(PoisonError::into_inner);
                if self.closed.load(Ordering::Acquire) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                commit(from, to)
            }),
            FileOperation::Upload => attachment::image(&self.attachments, &body, active, || {
                let _write = self.write.lock().unwrap_or_else(PoisonError::into_inner);
                !self.closed.load(Ordering::Acquire) && finish_upload()
            }),
            _ => {
                let Some(path) = preview::path(&body) else { return Reply::error("400 Bad Request", "path").map(Some) };
                let reply = match op {
                    FileOperation::List | FileOperation::Read => tree::view(&self.root, &path, op == FileOperation::List, active),
                    _ => preview::image(Some(&self.root), &path, op == FileOperation::ProjectImage, active),
                }?;
                Ok(active().then_some(reply))
            }
        }
    }
}

pub struct Reply {
    pub status: &'static str,
    pub mime: &'static str,
    pub version: Option<String>,
    pub body: Vec<u8>,
}

impl Reply {
    pub(super) fn bytes(mime: &'static str, body: Vec<u8>) -> Self {
        Self { status: "200 OK", mime, version: None, body }
    }

    pub(super) fn json(status: &'static str, value: &impl Serialize) -> io::Result<Self> {
        Ok(Self { status, ..Self::bytes("application/json", serde_json::to_vec(value)?) })
    }

    pub(super) fn error(status: &'static str, error: &'static str) -> io::Result<Self> {
        Self::json(status, &json!({ "error": error }))
    }

    pub(super) fn send(self, input: &mut BufReader<TcpStream>, request: &wire::Request) -> io::Result<()> {
        let headers = [(save::VERSION_HEADER, self.version.as_deref().unwrap_or_default())];
        let headers = if self.version.is_some() { &headers[..] } else { &[] };
        wire::response_with(input.get_mut(), self.status, self.mime, request.site(), headers, &self.body)
    }
}
