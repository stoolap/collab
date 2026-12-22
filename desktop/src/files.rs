//! The packaged page's file protocol. Only the attached generation can use it.

use std::io;

use collab::platform::ipc::project::Queue;
use collab::web::FileOperation;
use serde::Serialize;
use tauri::http::{HeaderMap, Method, Request, Response};
use tauri::{Manager, UriSchemeContext, UriSchemeResponder, Url, WebviewWindow, Wry};

use crate::transport::{APP_ORIGIN, Transport, authorize};

mod pipe;
pub(crate) use pipe::{child_reply, connected_child};

const VERSION: &str = "x-collab-version";

#[derive(Serialize)]
pub struct Connected {
    id: u64,
    files: Limits,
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
pub(crate) struct State {
    pub(crate) canceled: Canceled,
    pipe: pipe::Slots,
}

impl State {
    pub(crate) fn retire(&mut self) {
        self.pipe.cancel_all(None, &mut self.canceled);
        self.pipe = pipe::Slots::default();
    }

    pub(crate) fn cancel_child(&mut self, out: &Queue) {
        self.pipe.cancel_all(Some(out), &mut self.canceled);
    }
}

/// Canceled requests, at most one per slot. The transport lock answers them when it ends.
#[derive(Default)]
pub(crate) struct Canceled(Vec<Responder>);

impl Drop for Canceled {
    fn drop(&mut self) {
        for responder in self.0.drain(..) {
            fail(responder, 409, "canceled");
        }
    }
}

/// Answers one request. On macOS, WebKit makes a call from another thread wait for
/// the main thread, and the main thread takes the transport lock for each page
/// message. Thus no other thread may answer while it holds that lock.
type Responder = Box<dyn FnOnce(Response<Vec<u8>>) + Send>;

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
    let responder: Responder = Box::new(move |response| responder.respond(response));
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
    pipe::send(&workspace.transport, index, Stamp { page, request: sequence }, op, request.into_body(), responder);
}

fn fail(responder: Responder, status: u16, reason: &'static str) {
    respond(responder, status, "application/json", None, format!(r#"{{"error":"{reason}"}}"#).into_bytes());
}

fn respond(responder: Responder, status: u16, mime: &str, version: Option<String>, body: Vec<u8>) {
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
        responder(response);
    }
}

#[tauri::command]
pub(crate) fn file_cancel(window: WebviewWindow, id: u64, sequence: u64, path: &str) -> Result<(), &'static str> {
    let workspace = authorize(&window)?;
    let (index, _) = route(path, false).ok_or("Unknown file operation")?;
    pipe::cancel(&workspace.transport, index, Stamp { page: id, request: sequence });
    Ok(())
}

#[tauri::command]
pub(crate) fn open_external(window: WebviewWindow, id: u64, url: &str) -> Result<(), String> {
    let workspace = authorize(&window)?;
    if !workspace.transport.lock().live(id) {
        return Err("Desktop terminal is closed".into());
    }
    browse(url)
}

const COLLAB_HELP: &str = "https://github.com/stoolap/collab#readme";
const COLLAB_RELEASES: &str = "https://github.com/stoolap/collab/releases";

pub(crate) fn collab_help() -> Result<(), String> {
    browse(COLLAB_HELP)
}

pub(crate) fn collab_releases() -> Result<(), String> {
    browse(COLLAB_RELEASES)
}

pub(crate) fn browse(url: &str) -> Result<(), String> {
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
