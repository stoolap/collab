//! The packaged page's file protocol. Only the attached generation can use it.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::thread;

use collab::web::{FileOperation, FileReply, ProjectFiles};
use serde::Serialize;
use tauri::http::{HeaderMap, Method, Request, Response};
use tauri::{Manager, UriSchemeContext, UriSchemeResponder, Url, WebviewWindow, Wry};

use crate::transport::{APP_ORIGIN, Transport, authorize};

const VERSION: &str = "x-collab-version";

#[derive(Serialize)]
pub struct Connected {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Limits>,
}

#[derive(Serialize)]
struct Limits {
    text: u64,
    image: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Stamp {
    page: u64,
    request: u64,
}

#[derive(Default)]
struct Slot {
    last: u64,
    current: Option<Stamp>,
    running: bool,
    next: Option<Job>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) service: Option<Arc<ProjectFiles>>,
    slots: [Slot; 4],
}

impl State {
    pub(crate) fn connected(&self, id: u64) -> Connected {
        Connected { id, files: self.service.as_ref().map(|_| Limits { text: ProjectFiles::text_limit(), image: ProjectFiles::image_limit() }) }
    }

    pub(crate) fn retire(&mut self) {
        self.cancel_all();
        for slot in &mut self.slots {
            slot.last = 0;
        }
    }

    pub(crate) fn cancel_all(&mut self) {
        for slot in &mut self.slots {
            slot.cancel();
        }
    }
}

impl Slot {
    fn cancel(&mut self) {
        self.current = None;
        if let Some(job) = self.next.take() {
            fail(job.responder, 409, "canceled");
        }
    }
}

struct Job {
    stamp: Stamp,
    service: Arc<ProjectFiles>,
    operation: FileOperation,
    body: Vec<u8>,
    responder: UriSchemeResponder,
}

fn route(path: &str, project_image: bool) -> Option<(usize, FileOperation)> {
    Some(match path {
        "/file" => (0, FileOperation::Read),
        "/image-preview" if project_image => (0, FileOperation::ProjectImage),
        "/image-preview" => (0, FileOperation::ExternalImage),
        "/files" => (1, FileOperation::List),
        "/file-save" => (2, FileOperation::Save),
        "/attachment" => (3, FileOperation::Upload),
        _ => return None,
    })
}

fn id(headers: &HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.parse().ok()
}

pub(crate) fn receive(context: UriSchemeContext<'_, Wry>, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let Some(window) = context.app_handle().get_webview_window(context.webview_label()) else { return fail(responder, 403, "forbidden") };
    if request.headers().get("origin").is_none_or(|origin| origin != APP_ORIGIN) {
        return fail(responder, 403, "forbidden");
    }
    let Ok(workspace) = authorize(&window) else { return fail(responder, 403, "forbidden") };
    let uri = request.uri();
    if uri.scheme_str() != Some("collab-files") || uri.authority().is_none_or(|value| value.as_str() != "localhost") || uri.query().is_some() {
        return fail(responder, 404, "unavailable");
    }
    let Some((index, op)) = route(uri.path(), request.headers().contains_key("x-collab-files")) else { return fail(responder, 404, "unavailable") };
    if request.method() == Method::OPTIONS {
        return respond(responder, 204, "text/plain", None, Vec::new());
    }
    if request.method() != Method::POST {
        return fail(responder, 405, "request");
    }
    let Some((page, sequence)) = id(request.headers(), "collab-terminal").zip(id(request.headers(), "collab-request")) else {
        return fail(responder, 403, "forbidden");
    };
    let transport = &workspace.transport;
    let mut current = transport.lock();
    let Some(service) = current.files.service.as_ref().filter(|_| current.live(page)).cloned() else { return fail(responder, 403, "forbidden") };
    if request.body().is_empty() || request.body().len() > op.request_limit() {
        return fail(responder, 413, if op == FileOperation::Upload { "size" } else { "request" });
    }
    let slot = &mut current.files.slots[index];
    if sequence <= slot.last {
        return fail(responder, 409, "canceled");
    }
    if op == FileOperation::Upload && slot.current.is_some() {
        return fail(responder, 409, "busy");
    }
    slot.cancel();
    let stamp = Stamp { page, request: sequence };
    slot.last = sequence;
    slot.current = Some(stamp);
    slot.next = Some(Job { stamp, service, operation: op, body: request.into_body(), responder });
    if !slot.running {
        slot.running = true;
        // At most one worker and one waiting request per slot. A new request replaces the waiting one.
        let worker = transport.clone();
        if thread::Builder::new().name("collab-file".into()).spawn(move || work(&worker, index)).is_err() {
            slot.running = false;
            slot.current = None;
            if let Some(job) = slot.next.take() {
                fail(job.responder, 500, "unavailable");
            }
        }
    }
}

fn work(transport: &Transport, index: usize) {
    loop {
        let job = {
            let mut current = transport.lock();
            let slot = &mut current.files.slots[index];
            let Some(next) = slot.next.take() else {
                slot.running = false;
                return;
            };
            next
        };
        let Job { stamp, service, operation, body, responder } = job;
        let live = |current: &crate::transport::Current| current.live(stamp.page) && current.files.slots[index].current == Some(stamp);
        let active = || live(&transport.lock());
        let commit = |from: &Path, to: &Path| {
            #[cfg(all(test, target_os = "linux"))]
            fixture::pause(FileOperation::Save, false);
            let current = transport.lock();
            if !live(&current) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            fs::rename(from, to)
        };
        let finish_upload = || {
            #[cfg(all(test, target_os = "linux"))]
            fixture::pause(FileOperation::Upload, false);
            let mut current = transport.lock();
            if !live(&current) {
                return false;
            }
            current.files.slots[index].current = None;
            true
        };
        #[cfg(all(test, target_os = "linux"))]
        fixture::pause(operation, true);
        let result = service.request(operation, body, active, commit, finish_upload);
        let mut current = transport.lock();
        let active = live(&current);
        let slot = &mut current.files.slots[index];
        if slot.current == Some(stamp) {
            slot.current = None;
        }
        match result {
            Ok(Some(reply)) if active || (operation == FileOperation::Upload && reply.status == "201 Created") => complete(responder, reply),
            _ if !active => fail(responder, 409, "canceled"),
            _ => fail(responder, 500, "unavailable"),
        }
    }
}

fn complete(responder: UriSchemeResponder, reply: FileReply) {
    let status = reply.status.get(..3).and_then(|code| code.parse().ok()).unwrap_or(500);
    respond(responder, status, reply.mime, reply.version, reply.body);
}

fn fail(responder: UriSchemeResponder, status: u16, reason: &'static str) {
    respond(responder, status, "application/json", None, format!(r#"{{"error":"{reason}"}}"#).into_bytes());
}

fn respond(responder: UriSchemeResponder, status: u16, mime: &'static str, version: Option<String>, body: Vec<u8>) {
    let mut response = Response::builder()
        .status(status)
        .header("Access-Control-Allow-Origin", APP_ORIGIN)
        .header("Access-Control-Allow-Methods", "POST")
        .header("Access-Control-Allow-Headers", "content-type, collab-terminal, collab-request, x-collab-files, x-collab-image-preview, x-collab-attachment")
        .header("Access-Control-Expose-Headers", VERSION)
        .header("Content-Type", mime)
        .header("Content-Length", body.len())
        .header("Cache-Control", "no-store")
        .header("X-Content-Type-Options", "nosniff");
    if let Some(version) = version {
        response = response.header(VERSION, version);
    }
    if let Ok(response) = response.body(body) {
        responder.respond(response);
    }
}

#[tauri::command]
pub(crate) fn file_cancel(window: WebviewWindow, id: u64, sequence: u64, path: &str) -> Result<(), &'static str> {
    let workspace = authorize(&window)?;
    let (index, _) = route(path, false).ok_or("Unknown file operation")?;
    let mut current = workspace.transport.lock();
    if current.live(id) {
        let slot = &mut current.files.slots[index];
        if sequence >= slot.last {
            slot.last = sequence;
            slot.cancel();
        }
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn open_external(window: WebviewWindow, id: u64, url: &str) -> Result<(), String> {
    let workspace = authorize(&window)?;
    if !workspace.transport.lock().live(id) {
        return Err("Desktop terminal is closed".into());
    }
    let url = Url::parse(url).map_err(|_| "Invalid link")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("Only HTTP(S) links can open in your browser".into());
    }
    #[cfg(target_os = "linux")]
    let result = gtk::gio::AppInfo::launch_default_for_uri(url.as_str(), None::<&gtk::gio::AppLaunchContext>).map_err(|error| error.to_string());
    #[cfg(not(target_os = "linux"))]
    let result = open::that_detached(url.as_str()).map_err(|error| error.to_string());
    result
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod fixture {
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    use super::*;

    struct Barrier {
        operation: FileOperation,
        before_request: bool,
        ready: Sender<()>,
        resume: Receiver<()>,
    }

    static BARRIER: Mutex<Option<Barrier>> = Mutex::new(None);

    pub fn hold(operation: FileOperation) -> (Receiver<()>, Sender<()>) {
        hold_at(operation, false)
    }

    pub fn hold_request(operation: FileOperation) -> (Receiver<()>, Sender<()>) {
        hold_at(operation, true)
    }

    fn hold_at(operation: FileOperation, before_request: bool) -> (Receiver<()>, Sender<()>) {
        let (ready, waiting) = channel();
        let (resume, held) = channel();
        *BARRIER.lock().unwrap() = Some(Barrier { operation, before_request, ready, resume: held });
        (waiting, resume)
    }

    pub(super) fn pause(operation: FileOperation, before_request: bool) {
        let barrier = {
            let mut barrier = BARRIER.lock().unwrap();
            if barrier.as_ref().is_none_or(|b| b.operation != operation || b.before_request != before_request) {
                return;
            }
            barrier.take().unwrap()
        };
        barrier.ready.send(()).unwrap();
        barrier.resume.recv_timeout(Duration::from_secs(10)).ok();
    }

    pub fn canceled(window: &WebviewWindow, route_path: &str) -> bool {
        let (slot, _) = route(route_path, false).unwrap();
        crate::transport::workspace(window).unwrap().transport.lock().files.slots[slot].current.is_none()
    }

    pub fn idle(window: &WebviewWindow, route_path: &str) -> bool {
        let (slot, _) = route(route_path, false).unwrap();
        !crate::transport::workspace(window).unwrap().transport.lock().files.slots[slot].running
    }
}
