//! Commands for the packaged live page. The shell has no terminal to attach.

use std::collections::{HashMap, hash_map::Entry};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use crate::{files, lifecycle::Lifecycle, placement::Placement, projects, recent};
use collab::platform::ipc::project::{Kind, Queue, Record};
use tauri::ipc::{Channel, InvokeBody, InvokeResponseBody, Request};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{Manager, Url, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};

const CLOSED: &str = "Desktop terminal is closed";
const RELOAD: &str = "Reload project page";

#[derive(Default)]
struct Windows(RwLock<HashMap<String, Arc<Workspace>>>);

pub(crate) struct Workspace {
    pub(crate) lifecycle: Lifecycle,
    pub(crate) transport: Arc<Transport>,
    recent: Option<Arc<RecentPage>>,
    #[cfg(windows)]
    backdrop: Arc<AtomicBool>,
}

impl Workspace {
    /// Drop the page's channels. A dropped channel calls its webview. On macOS the
    /// app panics if the last owner drops it while Tauri removes the window.
    fn end_page(&self) {
        {
            let mut current = self.transport.lock();
            current.retire();
            current.page_ends = PageEnds::default();
        }
        if let Some(recent) = &self.recent {
            let mut updates = recent.updates();
            let _ended = updates.channel.take();
            updates.pending = false;
        }
    }
}

#[derive(Default)]
pub(crate) struct RecentPage {
    rows: Mutex<recent::Snapshot>,
    picking: AtomicBool,
    updates: Mutex<RecentUpdates>,
}

#[derive(Default)]
struct RecentUpdates {
    channel: Option<Channel<()>>,
    pending: bool,
    start: Option<StartAction>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartAction {
    OpenProject,
    #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
    OpenAddress,
    ConnectSsh,
}

impl StartAction {
    fn run(self, start: &WebviewWindow) -> Result<(), String> {
        if recent_page(start).is_err() || start.state::<projects::Projects>().quitting() {
            return Ok(());
        }
        start.state::<projects::Projects>().focus(start).map_err(|error| error.to_string())?;
        match self {
            // The start page may still be refreshing and ignore a button click.
            Self::OpenProject => recent_pick(start.clone()),
            #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
            Self::OpenAddress => start.eval("document.getElementById('open-address')?.click()").map_err(|error| error.to_string()),
            Self::ConnectSsh => start.eval("document.getElementById('open-ssh')?.click()").map_err(|error| error.to_string()),
        }
    }
}

pub(crate) fn open_start_action(app: &tauri::AppHandle, action: StartAction) {
    let result = (|| {
        let projects = app.state::<projects::Projects>();
        projects.open(app, Ok(None)).map_err(|error| error.to_string())?;
        if let Some(start) = projects.chooser(app)
            && let Some(recent) = workspace(&start).and_then(|workspace| workspace.recent.clone())
        {
            let mut updates = recent.updates();
            if updates.channel.is_some() {
                drop(updates);
                action.run(&start)?;
            } else {
                updates.start = Some(action);
            }
        }
        Ok::<_, String>(())
    })();
    if let Err(error) = result {
        eprintln!("Could not show the Collab start action: {error}");
    }
}

pub(crate) fn workspace(window: &WebviewWindow) -> Option<Arc<Workspace>> {
    // Tauri supplies the invoking window. Request data cannot select another project.
    window.state::<Windows>().0.read().unwrap_or_else(PoisonError::into_inner).get(window.label()).cloned()
}

#[derive(Default)]
pub(crate) struct Transport {
    current: Mutex<Current>,
}

#[derive(Default)]
pub(crate) struct Current {
    pub(crate) id: u64,
    generation: u64,
    pub(crate) files: files::State,
    pub(crate) child: Option<Queue>,
    pub(crate) running: bool,
    remote: Option<RemotePage>,
    suspended: bool,
    pub(crate) page_ends: PageEnds,
}

impl Current {
    fn retire(&mut self) {
        if self.remote.take().is_some()
            && let Some(out) = &self.child
        {
            out.retire(self.id);
            let _ = out.send(Record::new(Kind::Detach, self.id, Vec::new()));
        }
        self.files.retire();
    }

    pub(crate) fn live(&self, id: u64) -> bool {
        self.id == id && self.remote.as_ref().is_some_and(|page| page.attached)
    }

    fn frame_channel(&mut self, id: u64) -> Option<Channel> {
        if !self.live(id) {
            return None;
        }
        let page = self.remote.as_mut()?;
        if page.deadline.is_some_and(|end| Instant::now() >= end) {
            self.retire();
            return None;
        }
        page.deadline.get_or_insert_with(|| Instant::now() + DELIVERY);
        page.sent += 1;
        Some(page.channel.clone())
    }

    fn page_ended(&mut self, id: u64) -> Option<Channel> {
        if self.id != id || self.suspended {
            return None;
        }
        self.page_ends.record(id, Instant::now());
        let channel = self.remote.as_ref()?.channel.clone();
        self.retire();
        Some(channel)
    }
}

#[derive(Default)]
pub(crate) struct PageEnds {
    last: Option<(u64, Instant)>,
    consecutive: u8,
}

impl PageEnds {
    fn record(&mut self, id: u64, now: Instant) {
        if self.last.is_some_and(|(last, _)| last >= id) {
            return;
        }
        self.consecutive = if self.last.is_some_and(|(_, at)| now.duration_since(at) < 2 * DELIVERY) { self.consecutive + 1 } else { 1 };
        self.last = Some((id, now));
    }

    pub(crate) fn needs_reload(&self) -> bool {
        self.consecutive >= 3
    }
}

struct RemotePage {
    channel: Channel,
    stopped: Channel<()>,
    attached: bool,
    credited: u64,
    sent: u64,
    deadline: Option<Instant>,
}

const DELIVERY: Duration = Duration::from_secs(5);

/// The transport lock. The fields drop in this order: the lock ends before the
/// requests that its holder canceled get their answers.
pub(crate) struct Held<'a> {
    current: MutexGuard<'a, Current>,
    canceled: files::Canceled,
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.canceled = std::mem::take(&mut self.current.files.canceled);
    }
}

impl Deref for Held<'_> {
    type Target = Current;

    fn deref(&self) -> &Current {
        &self.current
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Current {
        &mut self.current
    }
}

impl Transport {
    pub(crate) fn lock(&self) -> Held<'_> {
        Held { current: self.current.lock().unwrap_or_else(PoisonError::into_inner), canceled: files::Canceled::default() }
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

pub(crate) fn is_app(url: &Url, origin: &str) -> bool {
    url.as_str().strip_prefix(origin).is_some_and(|path| path.starts_with('/'))
}

fn can_navigate(url: &Url, origin: &str, windows: bool) -> bool {
    is_app(url, origin) && (!windows || matches!(url.path(), "/shell.html" | "/live.html" | "/projects.html"))
}

pub(crate) fn window_config(app: &impl Manager<Wry>) -> tauri::utils::config::WindowConfig {
    let mut config = app.config().app.windows[0].clone();
    // Let the browser handle dropped files. WebKitGTK does not expose them as DOM files.
    if cfg!(any(windows, target_os = "macos")) {
        config.drag_drop_enabled = false;
    }
    config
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

#[cfg(target_os = "macos")]
#[tauri::command]
fn macos_rail(window: WebviewWindow, expanded: bool, animate: bool) -> Result<(), String> {
    authorize(&window)?;
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if authorize(&target).is_ok() {
                crate::macos_backdrop::rail(target.label(), expanded, animate);
            }
        })
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "macos")]
#[tauri::command]
fn macos_appearance(window: WebviewWindow, dark: Option<bool>) -> Result<(), String> {
    fn allowed(window: &WebviewWindow) -> bool {
        window.url().is_ok_and(|url| is_app(&url, APP_ORIGIN) && matches!(url.path(), "/shell.html" | "/live.html" | "/projects.html"))
            && workspace(window).is_some()
    }
    if !allowed(&window) {
        return Err("Command requires its local Collab page".into());
    }
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if allowed(&target) {
                crate::macos_backdrop::appearance(&target, dark);
            }
        })
        .map_err(|error| error.to_string())
}

#[cfg(any(windows, test))]
fn can_set_windows_caption(label: &str, url: Option<&Url>, mica: bool) -> bool {
    mica && (label == "main" || label.starts_with("project-"))
        && url.is_some_and(|url| is_app(url, app_origin(true, false)) && matches!(url.path(), "/shell.html" | "/live.html" | "/projects.html"))
}

#[cfg(windows)]
#[tauri::command]
fn windows_caption(window: WebviewWindow, rgb: Option<[u8; 3]>) -> Result<(), String> {
    fn allowed(window: &WebviewWindow) -> bool {
        can_set_windows_caption(window.label(), window.url().ok().as_ref(), workspace(window).is_some_and(|w| w.backdrop.load(Ordering::Acquire)))
    }
    if !allowed(&window) {
        return Err("Command requires its local Collab window with Mica".into());
    }
    let target = window.clone();
    window
        .run_on_main_thread(move || {
            if allowed(&target)
                && let Err(error) = crate::mica::caption(&target, rgb)
            {
                eprintln!("Could not set the Mica caption color: {error}");
            }
        })
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn terminal_connect(window: WebviewWindow, channel: Channel, attachment_stopped: Channel<()>, generation: Option<&str>) -> Result<files::Connected, String> {
    let workspace = authorize(&window)?;
    let transport = &workspace.transport;
    let mut state = transport.lock();
    // A late connect from the old page must not retire the new connection.
    if generation.unwrap_or("0").parse() != Ok(state.generation) {
        return Err(CLOSED.into());
    }
    if state.page_ends.needs_reload() {
        return Err(RELOAD.into());
    }
    if state.suspended || state.child.is_none() {
        return Err(CLOSED.into());
    }
    state.retire();
    state.id += 1;
    state.remote = Some(RemotePage { channel, stopped: attachment_stopped, attached: false, credited: 0, sent: 0, deadline: None });
    Ok(files::connected_child(state.id))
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
    let out = state.child.clone().ok_or(CLOSED)?;
    let id = state.id;
    let page = state.remote.as_mut().ok_or(CLOSED)?;
    if bytes.is_empty() {
        return Ok(());
    }
    if !page.attached {
        out.send(Record::new(Kind::Attach, id, Vec::new())).map_err(|_| CLOSED)?;
        page.attached = true;
    }
    // The WebView has a bounded input queue. Never wait on the app thread.
    if out.send_screen(Kind::Input, id, bytes.to_vec(), Duration::ZERO).is_err() {
        state.retire();
        return Err(CLOSED);
    }
    Ok(())
}

#[tauri::command]
fn terminal_ack(window: WebviewWindow, id: u64, count: u64) -> Result<(), &'static str> {
    let workspace = authorize(&window)?;
    let mut state = workspace.transport.lock();
    if id != state.id {
        return Err(CLOSED);
    }
    let out = state.child.clone().ok_or(CLOSED)?;
    let page = state.remote.as_mut().ok_or(CLOSED)?;
    if count < page.credited || count > page.sent || page.deadline.is_some_and(|end| Instant::now() >= end) {
        state.retire();
        return Err(CLOSED);
    }
    if count != page.credited {
        page.credited = count;
        page.deadline = (page.sent != count).then(|| Instant::now() + DELIVERY);
        out.send(Record::new(Kind::Credit, id, count.to_le_bytes().to_vec())).map_err(|_| CLOSED)?;
    }
    Ok(())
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

pub(crate) fn file_event(window: &WebviewWindow, close: bool) {
    let Some(workspace) = workspace(window) else { return };
    let channel = {
        let mut current = workspace.transport.lock();
        if let Some(out) = current.child.clone() {
            current.files.cancel_child(&out);
        }
        if close {
            current.running = false;
        }
        current.remote.as_ref().map(|page| page.stopped.clone())
    };
    if let Some(channel) = channel {
        let _ = channel.send(());
    }
}

pub(crate) fn install_child(window: &WebviewWindow, child: Option<Queue>) {
    if let Some(workspace) = workspace(window) {
        let mut current = workspace.transport.lock();
        current.retire();
        current.running = false;
        current.child = child;
    }
}

pub(crate) fn child_ready(window: &WebviewWindow) {
    if let Some(workspace) = workspace(window) {
        workspace.transport.lock().running = true;
    }
}

pub(crate) fn suspend(window: &WebviewWindow, suspended: bool) {
    if let Some(workspace) = workspace(window) {
        let mut current = workspace.transport.lock();
        current.suspended = suspended;
        if suspended {
            current.retire();
        }
    }
}

pub(crate) fn frame(window: &WebviewWindow, record: Record) {
    let Some(workspace) = workspace(window) else { return };
    let channel = workspace.transport.lock().frame_channel(record.page);
    let Some(channel) = channel else { return };
    if channel.send(InvokeResponseBody::Raw(record.body)).is_err() {
        let mut current = workspace.transport.lock();
        if current.id == record.page {
            current.retire();
        }
    }
}

pub(crate) fn page_ended(window: &WebviewWindow, id: u64) {
    let Some(workspace) = workspace(window) else { return };
    let channel = workspace.transport.lock().page_ended(id);
    if let Some(channel) = channel {
        let _ = channel.send(InvokeResponseBody::Raw(Vec::new()));
    }
}

pub(crate) fn retire(window: &WebviewWindow) {
    if let Some(workspace) = workspace(window) {
        workspace.transport.lock().retire();
    }
}

pub(crate) fn restart_page(window: &WebviewWindow, generation: u64) -> std::io::Result<()> {
    let workspace = workspace(window).ok_or_else(|| std::io::Error::other(CLOSED))?;
    let mut state = workspace.transport.lock();
    state.retire();
    state.generation = generation;
    Ok(())
}

#[tauri::command]
fn startup_view(window: WebviewWindow) -> Result<Option<String>, &'static str> {
    Ok(page(&window, "/shell.html")?.lifecycle.view())
}

pub(crate) fn recent_page(window: &WebviewWindow) -> Result<Arc<RecentPage>, &'static str> {
    page(window, "/projects.html")?.recent.clone().ok_or("Command requires the Collab start window")
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
fn start_help(window: WebviewWindow) -> Result<(), String> {
    recent_page(&window)?;
    files::collab_help()
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
fn start_releases(window: WebviewWindow) -> Result<(), String> {
    recent_page(&window)?;
    files::collab_releases()
}

#[cfg(any(test, not(target_os = "linux")))]
#[tauri::command]
fn desktop_update(window: WebviewWindow, action: crate::update::Action) -> Result<(), String> {
    recent_page(&window)?;
    let app = window.app_handle().clone();
    window.run_on_main_thread(move || crate::update::Updates::act(&app, action)).map_err(|error| error.to_string())
}

impl RecentPage {
    fn rows(&self) -> MutexGuard<'_, recent::Snapshot> {
        self.rows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn updates(&self) -> MutexGuard<'_, RecentUpdates> {
        self.updates.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn notify_recent(recent: &RecentPage, shown: bool) {
    let channel = {
        let mut updates = recent.updates();
        if updates.pending && !shown {
            return;
        }
        updates.pending = true;
        updates.channel.clone()
    };
    if let Some(channel) = channel {
        let _ = channel.send(());
    }
}

pub fn recent_changed(app: &tauri::AppHandle) {
    if let Some(window) = app.try_state::<projects::Projects>().and_then(|projects| projects.chooser(app))
        && let Some(recent) = workspace(&window).and_then(|workspace| workspace.recent.clone())
    {
        notify_recent(&recent, false);
    }
    #[cfg(not(target_os = "linux"))]
    crate::notices::Notifications::projects_changed(app);
}

pub fn recent_shown(window: &WebviewWindow) {
    if let Some(recent) = workspace(window).and_then(|workspace| workspace.recent.clone()) {
        notify_recent(&recent, true);
    }
}

fn recent_projects() -> std::io::Result<Vec<recent::Project>> {
    collab::platform::paths::collab_home().and_then(|home| recent::list(&home))
}

fn live_projects(app: &tauri::AppHandle) -> HashMap<std::path::PathBuf, recent::Active> {
    let claimed = app.state::<projects::Projects>().claimed();
    claimed.into_iter().filter_map(|(root, label)| Some((root, live_project(app, &label)?.1))).collect()
}

/// The window of a project that is starting, running or stopping.
pub fn live_project(app: &tauri::AppHandle, label: &str) -> Option<(WebviewWindow, recent::Active)> {
    let window = app.get_webview_window(label)?;
    let active = workspace(&window)?.lifecycle.recent(&window)?;
    Some((window, active))
}

#[derive(serde::Serialize)]
struct RecentList {
    projects: Vec<recent::Row>,
    addresses: Vec<String>,
    ssh: crate::remote::List,
    version: &'static str,
    show_quit: bool,
    show_help: bool,
    terminal_cli: Option<crate::terminal_cli::Card>,
    #[cfg(any(test, not(target_os = "linux")))]
    update: Option<crate::update::View>,
}

#[tauri::command]
fn recent_watch(window: WebviewWindow, updates: Channel<()>) -> Result<(), &'static str> {
    let start = {
        let recent = recent_page(&window)?;
        let mut current = recent.updates();
        let start = current.start.take();
        *current = RecentUpdates { channel: Some(updates), pending: false, start: None };
        start
    };
    window.state::<crate::remote::Remote>().page_started();
    if let Some(action) = start {
        let start = window.clone();
        window
            .run_on_main_thread(move || {
                if let Err(error) = action.run(&start) {
                    eprintln!("Could not show the Collab start action: {error}");
                }
            })
            .map_err(|_| "The Collab start window closed")?;
    }
    Ok(())
}

#[tauri::command]
fn recent_list(window: WebviewWindow) -> Result<RecentList, String> {
    let recent = recent_page(&window)?;
    recent.updates().pending = false;
    let app = window.app_handle();
    #[cfg(any(test, not(target_os = "linux")))]
    let update = app.try_state::<crate::update::Updates>().map(|updates| updates.view());
    let known = recent_projects().map_err(|error| error.to_string())?;
    let projects = recent.rows().refresh(known, live_projects(app), collab::platform::paths::user_home().as_deref()).map_err(|error| error.to_string())?;
    // An unreadable address record must not hide the projects.
    let addresses = collab::platform::paths::collab_home().and_then(|home| crate::address::saved::list(&home)).unwrap_or_else(|error| {
        eprintln!("Could not read the saved Collab addresses: {error}");
        Vec::new()
    });
    let terminal_cli = app.state::<crate::terminal_cli::Terminal>().card();
    Ok(RecentList {
        projects,
        addresses,
        ssh: crate::remote::list(app),
        version: env!("CARGO_PKG_VERSION"),
        show_quit: !cfg!(target_os = "macos"),
        show_help: !cfg!(target_os = "macos"),
        terminal_cli,
        #[cfg(any(test, not(target_os = "linux")))]
        update,
    })
}

#[tauri::command]
async fn recent_open(window: WebviewWindow, id: String) -> Result<(), String> {
    // WebView2 cannot create a new window inside synchronous IPC dispatch.
    let (reply, mut result) = tauri::async_runtime::channel(1);
    let start = window.clone();
    window
        .run_on_main_thread(move || {
            let _ = reply.try_send(open_row(&start, &id));
        })
        .map_err(|error| error.to_string())?;
    result.recv().await.ok_or_else(|| "The Collab start window closed".to_owned())?
}

fn open_row(window: &WebviewWindow, id: &str) -> Result<(), String> {
    let recent = recent_page(window)?;
    let root = recent.rows().get(id).map_err(|error| error.to_string())?.root.clone();
    let app = window.app_handle();
    let projects = app.state::<projects::Projects>();
    if projects.quitting() {
        return Err("Collab is quitting".into());
    }
    if let Some(window) = projects.project_window(app, &root) {
        return projects.focus(&window).map_err(|error| error.to_string());
    }
    projects.open(app, Ok(Some(root))).map_err(|error| error.to_string())
}

#[tauri::command]
fn recent_stop(window: WebviewWindow, id: String) -> Result<(), &'static str> {
    let recent = recent_page(&window)?;
    if let Some(expected) = recent.rows().active(&id).filter(|active| active.can_stop()).cloned() {
        stop_project(window.app_handle(), expected);
    }
    Ok(())
}

pub(crate) fn stop_project(app: &tauri::AppHandle, expected: recent::Active) {
    if !app.state::<projects::Projects>().quitting()
        && let Some(target) = app.get_webview_window(&expected.label)
        && let Some(workspace) = workspace(&target)
        && workspace.lifecycle.matches_stop(target.label(), &expected)
    {
        let lifecycle = workspace.lifecycle.clone();
        let label = expected.label.clone();
        crate::unsaved::guard(app, &label, vec![target.clone()], move || lifecycle.stop_recent(&target, &expected));
    }
}

#[tauri::command]
fn recent_remove(window: WebviewWindow, id: String) -> Result<(), String> {
    let recent = recent_page(&window)?;
    let rows = recent.rows();
    let project = rows.get(&id).map_err(|error| error.to_string())?;
    project.remove().map_err(|error| error.to_string())
}

#[tauri::command]
fn recent_pick(window: WebviewWindow) -> Result<(), String> {
    let recent = recent_page(&window)?;
    if window.state::<projects::Projects>().quitting() {
        return Err("Collab is quitting".into());
    }
    if !recent.picking.swap(true, Ordering::Relaxed) {
        pick_folder(&window, move |window, choice| {
            recent.picking.store(false, Ordering::Relaxed);
            if !matches!(choice, Ok(None)) {
                let app = window.app_handle();
                if let Err(error) = app.state::<projects::Projects>().open(app, choice) {
                    eprintln!("Could not open a Collab window: {error}");
                }
            }
        });
    }
    Ok(())
}

#[tauri::command]
async fn terminal_command(window: WebviewWindow, action: crate::terminal_cli::Action) -> Result<(), String> {
    recent_page(&window)?;
    let app = window.app_handle().clone();
    let change = move || app.state::<crate::terminal_cli::Terminal>().act(action);
    tauri::async_runtime::spawn_blocking(change).await.map_err(|error| error.to_string())?
}

#[tauri::command]
fn quit_app(window: WebviewWindow) -> Result<(), &'static str> {
    recent_page(&window)?;
    projects::Projects::quit(window.app_handle());
    Ok(())
}

type FolderChoice = std::io::Result<Option<std::path::PathBuf>>;

#[cfg(target_os = "linux")]
fn pick_folder(window: &WebviewWindow, chosen: impl FnOnce(&WebviewWindow, FolderChoice)) {
    use gtk::prelude::*;

    let result = window.gtk_window().map_err(std::io::Error::other).map(|parent| {
        let chooser = gtk::FileChooserNative::new(Some("Open a project"), Some(&parent), gtk::FileChooserAction::SelectFolder, Some("Open"), Some("Cancel"));
        chooser.set_local_only(true);
        if chooser.run() == gtk::ResponseType::Accept { chooser.filename() } else { None }
    });
    chosen(window, result);
}

#[cfg(not(target_os = "linux"))]
fn pick_folder(window: &WebviewWindow, chosen: impl FnOnce(&WebviewWindow, FolderChoice) + Send + 'static) {
    use tauri_plugin_dialog::DialogExt;

    let app = window.app_handle().clone();
    let label = window.label().to_owned();
    window.dialog().file().set_title("Open a project").set_parent(window).pick_folder(move |choice| {
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(window) = ui.get_webview_window(&label) {
                let path = choice.map(|path| path.into_path()).transpose().map_err(std::io::Error::other);
                chosen(&window, path);
            }
        });
    });
}

pub fn builder(builder: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    builder
        .manage(crate::remote::Remote::default())
        .manage(Windows::default())
        .manage(crate::terminal_cli::Terminal::default())
        .manage(crate::switcher::Switcher::default())
        .on_menu_event(crate::switcher::selected)
        .on_window_event(|window, event| {
            #[cfg(target_os = "macos")]
            if matches!(event, WindowEvent::Focused(_)) {
                crate::menu::refresh_stop(window.app_handle());
            }
            if matches!(event, WindowEvent::Destroyed) {
                #[cfg(target_os = "macos")]
                if objc2::MainThreadMarker::new().is_some() {
                    crate::macos_backdrop::forget(window.label());
                } else {
                    let label = window.label().to_owned();
                    let _ = window.run_on_main_thread(move || crate::macos_backdrop::forget(&label));
                }
                let workspace = window.state::<Windows>().0.write().unwrap_or_else(PoisonError::into_inner).remove(window.label());
                if let Some(workspace) = workspace {
                    workspace.end_page();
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
            crate::address::address_open,
            crate::address::address_cancel,
            crate::address::address_remove,
            crate::remote::ssh_connect,
            crate::remote::ssh_answer,
            crate::remote::ssh_open,
            crate::remote::ssh_cancel,
            crate::remote::ssh_remove,
            crate::switcher::project_switcher,
            startup_view,
            recent_watch,
            recent_list,
            recent_open,
            recent_stop,
            recent_remove,
            recent_pick,
            terminal_command,
            #[cfg(not(target_os = "macos"))]
            start_help,
            #[cfg(not(target_os = "macos"))]
            start_releases,
            #[cfg(target_os = "macos")]
            macos_rail,
            #[cfg(target_os = "macos")]
            macos_appearance,
            #[cfg(windows)]
            windows_caption,
            #[cfg(any(test, not(target_os = "linux")))]
            desktop_update,
            quit_app
        ])
}

pub fn worker_window(app: &impl Manager<Wry>, label: &str, lifecycle: Lifecycle, place: Option<Placement>) -> tauri::Result<WebviewWindow> {
    window_for(app, label, lifecycle, None, place)
}

pub fn start_window(app: &impl Manager<Wry>, label: &str) -> tauri::Result<WebviewWindow> {
    window_for(app, label, Lifecycle::default(), Some(RecentPage::default()), None)
}

pub(crate) fn context_menu_script() -> String {
    // WebView2 includes Print and Import passwords even in its selection and edit menus.
    format!("({})({});", include_str!("../context-menu.js"), !cfg!(windows))
}

fn window_for(
    app: &impl Manager<Wry>,
    label: &str,
    lifecycle: Lifecycle,
    recent: Option<RecentPage>,
    place: Option<Placement>,
) -> tauri::Result<WebviewWindow> {
    let mut config = window_config(app);
    config.label = label.to_owned();
    // A window shown before it has its saved size opens at the default size and then jumps.
    config.visible = place.is_none();
    if recent.is_some() {
        config.url = tauri::WebviewUrl::App("projects.html".into());
    }
    #[cfg(target_os = "macos")]
    {
        config.title_bar_style = tauri::TitleBarStyle::Overlay;
        config.hidden_title = true;
        config.visible = false;
        config.transparent = true;
    }
    #[cfg(windows)]
    let transparent = crate::mica::supported();
    #[cfg(windows)]
    if transparent {
        config.visible = false;
        config.transparent = true;
    }
    #[cfg(any(windows, target_os = "macos"))]
    let backdrop = Arc::new(AtomicBool::new(false));
    let hidden = !config.visible;
    let builder = WebviewWindowBuilder::from_config(app, &config)?.initialization_script_for_all_frames(context_menu_script());
    #[cfg(windows)]
    let builder = builder.initialization_script(include_str!("../window-theme.js"));
    #[cfg(target_os = "macos")]
    let builder = builder.initialization_script(include_str!("../macos-theme.js"));
    #[cfg(any(windows, target_os = "macos"))]
    let page_backdrop = backdrop.clone();
    #[cfg(target_os = "macos")]
    let project = recent.is_none();
    let workspace = Arc::new(Workspace {
        lifecycle,
        transport: Arc::default(),
        recent: recent.map(Arc::new),
        #[cfg(windows)]
        backdrop: backdrop.clone(),
    });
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
                workspace.end_page();
                #[cfg(target_os = "macos")]
                {
                    crate::macos_backdrop::collapse(_window.label());
                    if matches!(payload.url().path(), "/shell.html" | "/live.html" | "/projects.html") {
                        crate::caption::page_started(&_window);
                    }
                }
            }
            #[cfg(windows)]
            if payload.event() == PageLoadEvent::Finished && page_backdrop.load(Ordering::Acquire) {
                crate::mica::mark(_window.as_ref());
            }
            #[cfg(not(target_os = "macos"))]
            if payload.event() == PageLoadEvent::Finished && payload.url().path() == "/live.html" {
                _window.state::<projects::Projects>().publish_title(&_window);
            }
            #[cfg(target_os = "macos")]
            if payload.event() == PageLoadEvent::Finished && page_backdrop.load(Ordering::Acquire) {
                crate::macos_backdrop::mark(&_window);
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
    #[cfg(target_os = "macos")]
    if project {
        crate::menu::watch_focus(&window);
    }
    #[cfg(windows)]
    if transparent && crate::mica::install(&window) {
        backdrop.store(true, Ordering::Release);
        crate::mica::mark(window.as_ref());
    }
    #[cfg(target_os = "macos")]
    if crate::macos_backdrop::install(&window) {
        backdrop.store(true, Ordering::Release);
        crate::macos_backdrop::mark(&window);
    } else {
        let _ = window.as_ref().set_background_color(Some(tauri::window::Color(255, 255, 255, 255)));
    }
    if let Some(place) = place
        && let Err(error) = place.apply(&window)
    {
        eprintln!("Could not restore the Collab project window's place: {error}");
    }
    if hidden {
        window.show()?;
    }
    Ok(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_local_window_with_mica_can_set_its_caption() {
        let local = Url::parse("http://tauri.localhost/live.html").unwrap();
        let remote = Url::parse("http://127.0.0.1:9000/live.html").unwrap();
        assert!(can_set_windows_caption("main", Some(&local), true));
        assert!(can_set_windows_caption("project-1", Some(&local), true));
        assert!(!can_set_windows_caption("main", Some(&local), false));
        assert!(!can_set_windows_caption("address-1", Some(&local), true));
        assert!(!can_set_windows_caption("project-1", Some(&remote), true));
    }

    #[test]
    fn a_child_page_closure_cannot_end_its_replacement_or_deliver_more_frames() {
        let page = || RemotePage { channel: Channel::new(|_| Ok(())), stopped: Channel::new(|_| Ok(())), attached: true, credited: 0, sent: 0, deadline: None };
        let mut current = Current { id: 1, remote: Some(page()), ..Current::default() };
        assert!(current.frame_channel(1).is_some());
        assert!(current.page_ended(1).is_some());
        assert!(current.frame_channel(1).is_none());

        current.id = 2;
        current.remote = Some(page());
        assert!(current.page_ended(1).is_none());
        assert!(current.frame_channel(1).is_none());
        assert!(current.frame_channel(2).is_some());
    }

    #[test]
    fn an_ended_page_drops_its_channels_while_the_window_still_owns_the_workspace() {
        fn channel<T>(open: &Arc<()>) -> Channel<T> {
            let open = open.clone();
            Channel::new(move |_| {
                let _open = &open;
                Ok(())
            })
        }
        let open = Arc::new(());
        let recent = RecentPage { updates: Mutex::new(RecentUpdates { channel: Some(channel(&open)), pending: true, start: None }), ..RecentPage::default() };
        let workspace = Arc::new(Workspace {
            lifecycle: Lifecycle::default(),
            transport: Arc::default(),
            recent: Some(Arc::new(recent)),
            #[cfg(windows)]
            backdrop: Arc::default(),
        });
        let page = RemotePage { channel: channel(&open), stopped: channel(&open), attached: true, credited: 0, sent: 0, deadline: None };
        workspace.transport.lock().remote = Some(page);
        assert_eq!(Arc::strong_count(&open), 4);
        let window = workspace.clone();
        workspace.end_page();
        assert_eq!(Arc::strong_count(&open), 1);
        drop(window);
    }

    #[test]
    fn only_three_distinct_consecutive_page_closures_require_a_reload() {
        let at = Instant::now();
        let mut pages = PageEnds::default();
        pages.record(1, at);
        pages.record(2, at + DELIVERY);
        pages.record(1, at + DELIVERY);
        pages.record(2, at + DELIVERY);
        assert!(!pages.needs_reload());
        pages.record(3, at + 3 * DELIVERY);
        pages.record(4, at + 3 * DELIVERY);
        assert!(!pages.needs_reload());
        pages.record(5, at + 3 * DELIVERY);
        assert!(pages.needs_reload());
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
        for page in ["shell.html", "live.html", "projects.html"] {
            let url = format!("http://tauri.localhost/{page}").parse().unwrap();
            assert!(can_navigate(&url, windows, true));
            assert!(!can_navigate(&url, app_origin(true, true), true));
        }
        assert!(can_navigate(&"http://tauri.localhost/live.html?generation=1".parse().unwrap(), windows, true));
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
    fn the_web_page_knows_each_packaged_origin() {
        let page = include_str!("../../web/src/link/live.ts");
        for origin in [app_origin(false, false), app_origin(true, false), app_origin(true, true)] {
            assert!(page.contains(&format!("\"{origin}\"")), "web/src/link/live.ts would open a WebSocket on {origin}");
        }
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
