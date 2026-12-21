//! Commands for the packaged live page. The shell has no terminal to attach.

use std::collections::{HashMap, hash_map::Entry};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

use tauri::ipc::{Channel, InvokeBody, Request};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{Manager, Url, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};
use tern_sdk::term::Terminal;

use crate::startup::View;
use crate::terminal::{ChannelTerminal, Peer, Wake};
use crate::{files, lifecycle::Lifecycle};

const CLOSED: &str = "Desktop terminal is closed";
pub type Attach = Box<dyn Fn(Box<dyn Terminal + Send>, Wake) -> bool + Send + Sync>;

#[derive(Default)]
struct Windows(RwLock<HashMap<String, Arc<Workspace>>>);

pub(crate) struct Workspace {
    lifecycle: Lifecycle,
    pub(crate) transport: Arc<Transport>,
}

pub(crate) fn workspace(window: &WebviewWindow) -> Option<Arc<Workspace>> {
    // Tauri supplies the invoking window. Request data cannot select another project.
    window.state::<Windows>().0.read().unwrap_or_else(PoisonError::into_inner).get(window.label()).cloned()
}

pub(crate) struct Transport {
    attach: Option<Attach>,
    current: Mutex<Current>,
}

#[derive(Default)]
pub(crate) struct Current {
    pub(crate) id: u64,
    connection: Option<Connection>,
    abandoned_bytes: usize,
    pub(crate) files: files::State,
}

impl Current {
    fn retire(&mut self) {
        self.files.retire();
        if let Some(connection) = self.connection.take() {
            self.abandoned_bytes = self.abandoned_bytes.saturating_add(connection.peer.close());
        }
    }

    pub(crate) fn live(&self, id: u64) -> bool {
        self.id == id && self.connection.as_ref().is_some_and(|connection| connection.pending.is_none() && connection.peer.is_open())
    }
}

struct Connection {
    peer: Arc<Peer>,
    pending: Option<(ChannelTerminal, Wake)>,
    attachment_stopped: Channel<()>,
}

impl Transport {
    pub(crate) fn lock(&self) -> MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

// Keep useHttpsScheme off: changing it moves the Windows page's local storage to a new origin.
pub(crate) const APP_ORIGIN: &str = app_origin(cfg!(windows), false);

const fn app_origin(windows: bool, use_https_scheme: bool) -> &'static str {
    match (windows, use_https_scheme) {
        (true, false) => "http://tauri.localhost",
        (true, true) => "https://tauri.localhost",
        (false, _) => "tauri://localhost",
    }
}

fn is_app(url: &Url, origin: &str) -> bool {
    url.as_str().strip_prefix(origin).is_some_and(|path| path.starts_with('/'))
}

fn can_navigate(url: &Url, origin: &str, windows: bool) -> bool {
    is_app(url, origin) && (!windows || matches!(url.path(), "/shell.html" | "/live.html"))
}

pub(crate) fn authorize(window: &WebviewWindow) -> Result<Arc<Workspace>, &'static str> {
    page(window, "/live.html")
}

fn page(window: &WebviewWindow, path: &str) -> Result<Arc<Workspace>, &'static str> {
    if window.url().is_ok_and(|url| is_app(&url, APP_ORIGIN) && url.path() == path)
        && let Some(workspace) = workspace(window)
    {
        return Ok(workspace);
    }
    Err("Command requires its local Collab page")
}

#[tauri::command]
fn terminal_connect(window: WebviewWindow, channel: Channel, attachment_stopped: Channel<()>) -> Result<files::Connected, String> {
    let workspace = authorize(&window)?;
    let transport = &workspace.transport;
    if transport.attach.is_none() {
        return Err(CLOSED.into());
    }
    let mut state = transport.lock();
    let (peer, terminal, wake) = Peer::new(channel).map_err(|err| err.to_string())?;
    state.retire();
    state.connection = Some(Connection { peer, pending: Some((terminal, wake)), attachment_stopped });
    state.id += 1;
    Ok(state.files.connected(state.id))
}

#[tauri::command]
fn terminal_input(window: WebviewWindow, request: Request<'_>) -> Result<(), &'static str> {
    let workspace = authorize(&window)?;
    let transport = &workspace.transport;
    let id = request.headers().get("collab-terminal").and_then(|value| value.to_str().ok()).and_then(|id| id.parse::<u64>().ok());
    let InvokeBody::Raw(bytes) = request.body() else { return Err("Desktop terminal input must be binary") };
    let mut state = transport.lock();
    if id != Some(state.id) {
        return Err(CLOSED);
    }
    let connection = state.connection.as_mut().ok_or(CLOSED)?;
    if !connection.peer.receive(bytes) {
        state.retire();
        return Err(CLOSED);
    }
    // As with the WebSocket, the page sends its hello before the terminal attaches.
    if !bytes.is_empty()
        && let Some((terminal, wake)) = connection.pending.take()
        && !transport.attach.as_ref().is_some_and(|attach| attach(Box::new(terminal), wake))
    {
        state.retire();
        return Err(CLOSED);
    }
    Ok(())
}

#[tauri::command]
fn terminal_ack(window: WebviewWindow, id: u64, count: u64) -> Result<(), &'static str> {
    let workspace = authorize(&window)?;
    let state = workspace.transport.lock();
    if id == state.id && state.connection.as_ref().is_some_and(|connection| connection.peer.acknowledge(count)) { Ok(()) } else { Err(CLOSED) }
}

#[tauri::command]
fn terminal_disconnect(window: WebviewWindow, id: u64) -> Result<(), &'static str> {
    let workspace = authorize(&window)?;
    let mut state = workspace.transport.lock();
    if id == state.id {
        state.retire();
    }
    Ok(())
}

pub(crate) fn file_event(window: &WebviewWindow, event: collab::tui::FileEvent) {
    let Some(workspace) = workspace(window) else { return };
    let channel = {
        let mut current = workspace.transport.lock();
        current.files.cancel_all();
        if matches!(event, collab::tui::FileEvent::Close) {
            current.files.service = None;
        }
        current.connection.as_ref().map(|connection| connection.attachment_stopped.clone())
    };
    if let Some(channel) = channel {
        let _ = channel.send(());
    }
}

pub(crate) fn install_files(window: &WebviewWindow, files: Option<Arc<collab::web::ProjectFiles>>) {
    if let Some(workspace) = workspace(window) {
        workspace.transport.lock().files.service = files;
    }
}

pub(crate) fn retire(window: &WebviewWindow) {
    if let Some(workspace) = workspace(window) {
        workspace.transport.lock().retire();
    }
}

#[tauri::command]
fn startup_view(window: WebviewWindow) -> Result<Option<View>, &'static str> {
    Ok(page(&window, "/shell.html")?.lifecycle.view())
}

#[tauri::command]
fn startup_answer(window: WebviewWindow, id: u64, code: &str) -> Result<(), &'static str> {
    page(&window, "/shell.html")?.lifecycle.answer(id, code)
}

pub fn builder(builder: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    builder
        .manage(Windows::default())
        .on_window_event(|window, event| {
            if matches!(event, WindowEvent::Destroyed) {
                let workspace = window.state::<Windows>().0.write().unwrap_or_else(PoisonError::into_inner).remove(window.label());
                if let Some(workspace) = workspace {
                    workspace.transport.lock().retire();
                }
            }
        })
        .register_asynchronous_uri_scheme_protocol("collab-files", files::receive)
        .invoke_handler(tauri::generate_handler![
            terminal_connect,
            terminal_input,
            terminal_ack,
            terminal_disconnect,
            files::file_cancel,
            files::open_external,
            startup_view,
            startup_answer
        ])
}

pub fn project_window(app: &impl Manager<Wry>, label: &str, lifecycle: Lifecycle, attach: Option<Attach>) -> tauri::Result<WebviewWindow> {
    let mut config = app.config().app.windows[0].clone();
    config.label = label.to_owned();
    #[cfg(target_os = "macos")]
    let config = tauri::utils::config::WindowConfig { title_bar_style: tauri::TitleBarStyle::Overlay, hidden_title: true, ..config };
    let builder = WebviewWindowBuilder::from_config(app, &config)?;
    let workspace = Arc::new(Workspace { lifecycle, transport: Arc::new(Transport { attach, current: Mutex::default() }) });
    let windows = app.state::<Windows>();
    // The first page can invoke commands as soon as the builder creates the webview.
    {
        let mut active = windows.0.write().unwrap_or_else(PoisonError::into_inner);
        match active.entry(config.label) {
            Entry::Vacant(entry) => {
                entry.insert(workspace.clone());
            }
            Entry::Occupied(_) => return Err(tauri::Error::WindowLabelAlreadyExists(label.to_owned())),
        }
    }
    let window = builder
        .on_navigation(|url| can_navigate(url, APP_ORIGIN, cfg!(windows)))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_page_load(move |_window, payload| {
            if payload.event() == PageLoadEvent::Started {
                workspace.transport.lock().retire();
                #[cfg(target_os = "macos")]
                if matches!(payload.url().path(), "/shell.html" | "/live.html") {
                    crate::caption::page_started(&_window);
                }
            }
        })
        .build();
    let window = match window {
        Ok(window) => window,
        Err(error) => {
            windows.0.write().unwrap_or_else(PoisonError::into_inner).remove(label);
            return Err(error);
        }
    };
    #[cfg(target_os = "macos")]
    crate::caption::install(&window)?;
    Ok(window)
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;
    use tauri::ipc::{CallbackFn, InvokeResponse};
    use tauri::webview::InvokeRequest;

    fn input_local(window: &WebviewWindow, id: u64) -> InvokeResponse {
        input(window, &format!("{APP_ORIGIN}/live.html"), id)
    }

    fn recording() -> impl Iterator<Item = Vec<u8>> {
        include_str!("../../web/fixtures/recorded-changes.jsonl").lines().filter_map(|line| {
            let (header, body) = line.split_once(",\"body\":")?;
            if !header.contains(r#""dir":"out""#) {
                return None;
            }
            let verb = header.split_once(r#""verb":""#)?.1.split_once('"')?.0;
            Some(format!("\x1b_tsp;{verb};{}\x1b\\", body.strip_suffix('}')?).into_bytes())
        })
    }

    fn until(terminal: &mut dyn Terminal, needle: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut input = Vec::new();
        let mut buffer = [0; 1024];
        while Instant::now() < deadline {
            match terminal.read(&mut buffer, Some(deadline.saturating_duration_since(Instant::now()))).unwrap() {
                None => continue,
                Some(0) => break,
                Some(n) => input.extend_from_slice(&buffer[..n]),
            }
            if String::from_utf8_lossy(&input).contains(needle) {
                return String::from_utf8(input).unwrap();
            }
        }
        panic!("no {needle}: {:?}", String::from_utf8_lossy(&input));
    }

    #[test]
    fn the_main_webview_replays_and_reattaches_when_reloaded() {
        let (term, receiver) = std::sync::mpsc::channel();
        let mut context: tauri::Context<Wry> = tauri::tauri_build_context!();
        context.config_mut().app.windows[0].url = tauri::WebviewUrl::App("live.html".into());
        let app = builder(tauri::Builder::default().any_thread())
            .setup(move |app| {
                let term = term.clone();
                project_window(app, "main", Lifecycle::default(), Some(Box::new(move |terminal, _| term.send(terminal).is_ok())))?;
                Ok(())
            })
            .build(context)
            .unwrap();
        let mut receiver = Some(receiver);
        let (completed, result) = std::sync::mpsc::channel();
        app.run_return(move |app, event| {
            if !matches!(event, tauri::RunEvent::Ready) {
                return;
            }
            let receiver = receiver.take().unwrap();
            let window = app.get_webview_window("main").unwrap();
            let app = app.clone();
            let completed = completed.clone();
            thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    for id in 1..=4 {
                        let mut terminal = receiver.recv_timeout(Duration::from_secs(8)).expect("packaged live page connects");
                        assert!(until(&mut *terminal, "\"term\":\"collab-web\"").starts_with("\x1b_tsp;r;"));
                        for frame in recording() {
                            terminal.write(&frame).unwrap();
                        }
                        assert!(until(&mut *terminal, "\"ev\":\"ack\"").contains("\"sf\":\"s1\""));
                        assert_eq!(workspace(&window).unwrap().transport.lock().id, id);
                        if id == 1 {
                            leave_pending_channel_payload(&window, &mut *terminal, id);
                            window.reload().unwrap();
                            // `on_page_load` closes the old input even when pagehide does not arrive.
                            until_closed(&mut *terminal, Duration::from_secs(3));
                        } else if id == 2 {
                            assert!(workspace(&window).unwrap().transport.lock().abandoned_bytes >= 8000);
                            assert!(matches!(input_local(&window, 1), InvokeResponse::Err(_)));
                            assert!(matches!(input(&window, "https://outside.invalid/", 2), InvokeResponse::Err(_)));
                            assert!(matches!(input_local(&window, 2), InvokeResponse::Ok(_)));
                            assert!(until(&mut *terminal, "key marker").ends_with("key marker"));
                            withhold_delivery_ack(&window, &mut *terminal);
                        } else if id == 3 {
                            // No subsequent write: the health probe detects one lost frame.
                            leave_pending_channel_payload(&window, &mut *terminal, id);
                            until_closed(&mut *terminal, Duration::from_secs(8));
                        } else {
                            // The same probes keep an idle connection open past the delivery deadline.
                            thread::sleep(Duration::from_secs(6));
                            assert_eq!(workspace(&window).unwrap().transport.lock().id, id);
                            assert!(matches!(input_local(&window, id), InvokeResponse::Ok(_)));
                            assert!(until(&mut *terminal, "key marker").ends_with("key marker"));
                        }
                    }
                    window.eval("location.assign('https://outside.invalid/')").unwrap();
                    thread::sleep(Duration::from_millis(100));
                    assert!(is_app(&window.url().unwrap(), APP_ORIGIN));
                }));
                completed.send(result).unwrap();
                app.exit(0);
            });
        });
        if let Err(panic) = result.try_recv().unwrap() {
            std::panic::resume_unwind(panic);
        }
    }

    fn leave_pending_channel_payload(window: &WebviewWindow, terminal: &mut dyn Terminal, id: u64) {
        window
            .eval(format!(
                "{{ const fetchChannel = window.fetch.bind(window);
                 const note = text => window.__TAURI_INTERNALS__.invoke('terminal_input', new TextEncoder().encode(text),
                    {{ headers: {{ 'collab-terminal': '{id}' }} }});
                 window.fetch = (url, options) => {{
                   if (!String(url).includes('__TAURI_CHANNEL__')) return fetchChannel(url, options);
                   window.fetch = fetchChannel;
                   note('pending fetch');
                   return new Promise(() => {{}});
                 }};
                 note('holding fetch'); }}",
            ))
            .unwrap();
        until(terminal, "holding fetch");
        terminal.write(&[b' '; 8000]).unwrap();
        until(terminal, "pending fetch");
    }

    fn withhold_delivery_ack(window: &WebviewWindow, terminal: &mut dyn Terminal) {
        window
            .eval(
                "const raf = window.requestAnimationFrame, held = [];
                 window.requestAnimationFrame = callback => held.push(callback);
                 window.resumeFrames = () => {
                   window.requestAnimationFrame = raf;
                   for (const callback of held) raf(callback);
                 };
                 window.__TAURI_INTERNALS__.invoke('terminal_input', new TextEncoder().encode('paused RAF'),
                    { headers: { 'collab-terminal': '2' } });",
            )
            .unwrap();
        until(terminal, "paused RAF");
        // ASCII outside an escape packet does not change the TSP scene.
        // A callback already scheduled before the pause can confirm one more window.
        for _ in 0..=128 {
            match terminal.write(&[b' '; 124]) {
                Ok(()) => continue,
                Err(err) => {
                    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
                    window.eval("window.resumeFrames()").unwrap();
                    return;
                }
            }
        }
        panic!("the terminal outlived its credit window without an acknowledgement");
    }

    fn input(window: &WebviewWindow, origin: &str, id: u64) -> InvokeResponse {
        let (result, response) = std::sync::mpsc::channel();
        let webview = window.as_ref().clone();
        let request = InvokeRequest {
            cmd: "terminal_input".into(),
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: origin.parse().unwrap(),
            body: InvokeBody::Raw(b"key marker".to_vec()),
            headers: [("collab-terminal".parse().unwrap(), id.to_string().parse().unwrap())].into_iter().collect(),
            invoke_key: window.app_handle().invoke_key().to_owned(),
        };
        window.run_on_main_thread(move || webview.on_message(request, Box::new(move |_, _, reply, _, _| result.send(reply).unwrap()))).unwrap();
        response.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    fn until_closed(terminal: &mut dyn Terminal, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if terminal.read(&mut [0; 1024], Some(Duration::from_millis(50))).unwrap() == Some(0) {
                return;
            }
        }
        panic!("old terminal did not close");
    }

    #[test]
    fn only_the_packaged_origin_is_local() {
        let unix = app_origin(false, false);
        assert!(is_app(&"tauri://localhost/live.html".parse().unwrap(), unix));
        for other in
            ["https://localhost/live.html", "tauri://localhost.outside.invalid/live.html", "tauri://localhost:2/live.html", "http://tauri.localhost/live.html"]
        {
            assert!(!is_app(&other.parse().unwrap(), unix), "{other}");
        }

        let windows = app_origin(true, false);
        for page in ["shell.html", "live.html"] {
            let url = format!("http://tauri.localhost/{page}").parse().unwrap();
            assert!(can_navigate(&url, windows, true));
            assert!(!can_navigate(&url, app_origin(true, true), true));
        }
        for other in [
            "https://tauri.localhost/shell.html",
            "http://tauri.localhost:8080/shell.html",
            "http://tauri.localhost.outside.invalid/live.html",
            "http://user:password@tauri.localhost/live.html",
            "http://tauri.localhost@outside.invalid/live.html",
            "tauri://localhost/live.html",
        ] {
            assert!(!is_app(&other.parse().unwrap(), windows), "{other}");
        }
        assert!(!can_navigate(&"http://tauri.localhost/other.html".parse().unwrap(), windows, true));
        assert!(can_navigate(&"https://tauri.localhost/live.html".parse().unwrap(), app_origin(true, true), true));
    }

    #[test]
    fn csp_uses_only_the_target_ipc_and_file_origins() {
        let common: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let windows: serde_json::Value = serde_json::from_str(include_str!("../tauri.windows.conf.json")).unwrap();
        let setting = |value: &serde_json::Value| value["app"]["windows"][0]["useHttpsScheme"].as_bool();
        let windows_https = setting(&windows).or_else(|| setting(&common)).unwrap_or(false);
        assert!(!windows_https, "Changing the Windows origin also moves its local storage");
        let windows_origin = app_origin(true, windows_https);
        let scheme = windows_origin.split_once("://").unwrap().0;
        let csp = |value: serde_json::Value| value["app"]["security"]["csp"].as_str().unwrap().to_owned();
        let common_csp = csp(common);
        let windows_csp = csp(windows);
        assert_eq!(
            windows_csp,
            common_csp.replace("ipc:", &format!("{scheme}://ipc.localhost")).replace("collab-files://localhost", &format!("{scheme}://collab-files.localhost"))
        );

        let context: tauri::Context<Wry> = tauri::tauri_build_context!();
        assert_eq!(app_origin(cfg!(windows), context.config().app.windows[0].use_https_scheme), APP_ORIGIN);
        let tauri::utils::config::Csp::Policy(actual) = context.config().app.security.csp.as_ref().unwrap() else { panic!("expected one CSP policy") };
        assert_eq!(actual, if cfg!(windows) { &windows_csp } else { &common_csp });
    }
}
