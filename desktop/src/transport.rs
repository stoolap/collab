//! Commands for the packaged live page. The shell has no terminal to attach.

use std::collections::{HashMap, hash_map::Entry};
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use crate::{files, lifecycle::Lifecycle, page_requests, projects, recent, tabs};
use collab::platform::ipc::project::{Kind, Queue, Record};
use tauri::ipc::{Channel, InvokeBody, InvokeResponseBody, Request};
use tauri::webview::{NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::{Manager, Url, Webview, WebviewUrl, Wry};

const CLOSED: &str = "Desktop terminal is closed";
const RELOAD: &str = "Reload project page";

#[derive(Default)]
struct Windows(RwLock<HashMap<String, Arc<Workspace>>>);

pub(crate) struct Workspace {
    pub(crate) lifecycle: Lifecycle,
    pub(crate) transport: Arc<Transport>,
    recent: Option<Arc<RecentPage>>,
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

pub(crate) enum StartAction {
    OpenProject,
    #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
    OpenAddress,
    ConnectSsh,
    /// Open a saved address, as a click on its row.
    #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
    Address(String),
    /// Connect to a saved group, as a click on its row.
    #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
    Group(crate::remote::Place),
    /// Show why a folder did not open.
    #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
    Problem(String),
}

impl StartAction {
    fn run(self, start: &Webview) -> Result<(), String> {
        if recent_page(start).is_err() || start.state::<projects::Projects>().quitting() {
            return Ok(());
        }
        tabs::raise(start);
        match self {
            // The start page may still be refreshing and ignore a button click.
            Self::OpenProject => recent_pick(start.clone()),
            #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
            Self::OpenAddress => start.eval("document.getElementById('open-address')?.click()").map_err(|error| error.to_string()),
            Self::ConnectSsh => start.eval("document.getElementById('open-ssh')?.click()").map_err(|error| error.to_string()),
            #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
            Self::Address(address) => start.eval(format!("openAddress({})", serde_json::json!(address))).map_err(|error| error.to_string()),
            #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
            Self::Group(place) => start.eval(format!("connectSaved({})", serde_json::json!(place))).map_err(|error| error.to_string()),
            #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
            Self::Problem(problem) => show_problem(start, &problem).map_err(|error| error.to_string()),
        }
    }
}

fn show_problem(start: &Webview, problem: &str) -> tauri::Result<()> {
    start.eval(format!("showProblem({})", serde_json::json!(problem)))
}

/// Open a saved row from a menu. The Projects tab in front gives its place, as when its own row opens it.
/// That tab shows how an address or a group connects: ssh can ask for the password there.
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
pub(crate) fn open_recent(app: &tauri::AppHandle, target: recent::Target) {
    tabs::later(app, move |app| {
        let projects = app.state::<projects::Projects>();
        if projects.quitting() {
            return;
        }
        let front = tabs::front(app);
        let start = projects.chooser(app).filter(|list| front.is_some_and(|front| front.label() == list.label()));
        let action = match target {
            recent::Target::Project(root) => open_root(app, start, root).err().map(StartAction::Problem),
            recent::Target::Address(address) => (!crate::address::raise(app, &address, start)).then_some(StartAction::Address(address)),
            recent::Target::Group(place) => (!crate::remote::raise(app, &place, start)).then_some(StartAction::Group(place)),
        };
        if let Some(action) = action {
            open_start_action(app, action);
        }
    });
}

pub(crate) fn open_start_action(app: &tauri::AppHandle, action: StartAction) {
    tabs::later(app, move |app| {
        let result = (|| {
            let start = app.state::<projects::Projects>().open(app, Ok(None)).map_err(|error| error.to_string())?;
            if let Some(recent) = workspace(&start).and_then(|workspace| workspace.recent.clone()) {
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
    });
}

pub(crate) fn workspace(window: &Webview) -> Option<Arc<Workspace>> {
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

/// The page of a terminal tab. No other page can become one.
pub(crate) const CONSOLE_PAGE: &str = "/console.html";

fn can_navigate(url: &Url, origin: &str, windows: bool) -> bool {
    is_app(url, origin)
        && !matches!(url.path(), tabs::tip::PATH | CONSOLE_PAGE)
        && (!windows || matches!(url.path(), "/shell.html" | "/live.html" | "/projects.html"))
}

pub(crate) fn window_config(app: &impl Manager<Wry>) -> tauri::utils::config::WindowConfig {
    let mut config = app.config().app.windows[0].clone();
    // Let the browser handle dropped files. WebKitGTK does not expose them as DOM files.
    if cfg!(any(windows, target_os = "macos")) {
        config.drag_drop_enabled = false;
    }
    config
}

pub(crate) fn authorize(window: &Webview) -> Result<Arc<Workspace>, &'static str> {
    page(window, "/live.html")
}

fn page(window: &Webview, path: &str) -> Result<Arc<Workspace>, &'static str> {
    if window.url().is_ok_and(|url| is_app(&url, APP_ORIGIN) && url.path() == path)
        && let Some(workspace) = workspace(window)
    {
        return Ok(workspace);
    }
    Err("Command requires its local Collab page")
}

/// The row speaks for the theme of the whole window.
#[cfg(target_os = "macos")]
#[tauri::command]
fn macos_appearance(window: Webview, dark: Option<bool>) -> Result<(), String> {
    tabs::authorize(&window)?;
    let target = window.window();
    window.run_on_main_thread(move || crate::caption::appearance(&target, dark)).map_err(|error| error.to_string())
}

#[tauri::command]
fn terminal_connect(window: Webview, channel: Channel, attachment_stopped: Channel<()>, generation: Option<&str>) -> Result<files::Connected, String> {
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
fn terminal_input(window: Webview, request: Request<'_>) -> Result<(), &'static str> {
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
fn terminal_ack(window: Webview, id: u64, count: u64) -> Result<(), &'static str> {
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
fn terminal_disconnect(window: Webview, id: u64) -> Result<(), &'static str> {
    let workspace = authorize(&window)?;
    let mut state = workspace.transport.lock();
    if id == state.id {
        state.retire();
    }
    Ok(())
}

pub(crate) fn file_event(window: &Webview, close: bool) {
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

pub(crate) fn install_child(window: &Webview, child: Option<Queue>) {
    if let Some(workspace) = workspace(window) {
        let mut current = workspace.transport.lock();
        current.retire();
        current.running = false;
        current.child = child;
    }
}

pub(crate) fn child_ready(window: &Webview) {
    if let Some(workspace) = workspace(window) {
        workspace.transport.lock().running = true;
    }
}

pub(crate) fn suspend(window: &Webview, suspended: bool) {
    if let Some(workspace) = workspace(window) {
        let mut current = workspace.transport.lock();
        current.suspended = suspended;
        if suspended {
            current.retire();
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn is_suspended(window: &Webview) -> bool {
    workspace(window).is_some_and(|workspace| workspace.transport.lock().suspended)
}

pub(crate) fn frame(window: &Webview, record: Record) {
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

pub(crate) fn page_ended(window: &Webview, id: u64) {
    let Some(workspace) = workspace(window) else { return };
    let channel = workspace.transport.lock().page_ended(id);
    if let Some(channel) = channel {
        let _ = channel.send(InvokeResponseBody::Raw(Vec::new()));
    }
}

pub(crate) fn retire(window: &Webview) {
    if let Some(workspace) = workspace(window) {
        workspace.transport.lock().retire();
    }
}

/// The page `label` is gone, so nothing may reach it, and its project cannot live on.
pub(crate) fn closed(app: &tauri::AppHandle, label: &str) {
    let workspace = app.state::<Windows>().0.write().unwrap_or_else(PoisonError::into_inner).remove(label);
    if let Some(workspace) = workspace {
        workspace.end_page();
        workspace.lifecycle.abandon();
    }
}

pub(crate) fn restart_page(window: &Webview, generation: u64) -> std::io::Result<()> {
    let workspace = workspace(window).ok_or_else(|| std::io::Error::other(CLOSED))?;
    let mut state = workspace.transport.lock();
    state.retire();
    state.generation = generation;
    Ok(())
}

#[tauri::command]
fn startup_view(window: Webview) -> Result<Option<String>, &'static str> {
    Ok(page(&window, "/shell.html")?.lifecycle.view())
}

pub(crate) fn recent_page(window: &Webview) -> Result<Arc<RecentPage>, &'static str> {
    page(window, "/projects.html")?.recent.clone().ok_or("Command requires the Collab start window")
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
fn start_help(window: Webview) -> Result<(), String> {
    recent_page(&window)?;
    files::collab_help()
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
fn start_releases(window: Webview) -> Result<(), String> {
    recent_page(&window)?;
    files::collab_releases()
}

#[cfg(any(test, not(target_os = "linux")))]
#[tauri::command]
fn desktop_update(window: Webview, action: crate::update::Action) -> Result<(), String> {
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

pub fn recent_shown(window: &Webview) {
    if let Some(recent) = workspace(window).and_then(|workspace| workspace.recent.clone()) {
        notify_recent(&recent, true);
        #[cfg(unix)]
        crate::docker::look(window.app_handle());
    }
}

pub(crate) fn recent_projects() -> std::io::Result<Vec<recent::Project>> {
    collab::platform::paths::collab_home().and_then(|home| recent::list(&home))
}

fn live_projects(app: &tauri::AppHandle) -> HashMap<std::path::PathBuf, recent::Active> {
    let claimed = app.state::<projects::Projects>().claimed();
    claimed.into_iter().filter_map(|(root, label)| Some((root, live_project(app, &label)?.1))).collect()
}

/// The window of a project that is starting, running or stopping.
pub fn live_project(app: &tauri::AppHandle, label: &str) -> Option<(Webview, recent::Active)> {
    let window = tabs::page(app, label)?;
    let active = workspace(&window)?.lifecycle.recent(&window)?;
    Some((window, active))
}

const SHOW_QUIT: bool = cfg!(target_os = "linux");

#[derive(serde::Serialize)]
struct RecentList {
    projects: Vec<recent::Row>,
    addresses: Vec<String>,
    address_waiting: HashMap<String, usize>,
    ssh: crate::remote::List,
    #[cfg(unix)]
    docker: crate::docker::List,
    version: &'static str,
    show_quit: bool,
    show_help: bool,
    terminal_cli: Option<crate::terminal_cli::Card>,
    #[cfg(any(test, not(target_os = "linux")))]
    update: Option<crate::update::View>,
}

#[tauri::command]
fn recent_watch(window: Webview, updates: Channel<()>) -> Result<(), &'static str> {
    let start = {
        let recent = recent_page(&window)?;
        let mut current = recent.updates();
        let start = current.start.take();
        *current = RecentUpdates { channel: Some(updates), pending: false, start: None };
        start
    };
    window.state::<crate::remote::Remote>().page_started();
    #[cfg(unix)]
    {
        // A page that loads knows no start.
        window.state::<crate::docker::Docker>().cancel(None);
        crate::docker::look(window.app_handle());
    }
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
fn recent_list(window: Webview) -> Result<RecentList, String> {
    let recent = recent_page(&window)?;
    recent.updates().pending = false;
    let app = window.app_handle();
    #[cfg(any(test, not(target_os = "linux")))]
    let update = app.try_state::<crate::update::Updates>().map(|updates| updates.view());
    let known = recent_projects().map_err(|error| error.to_string())?;
    let projects = recent.rows().refresh(known, live_projects(app), collab::platform::paths::user_home().as_deref()).map_err(|error| error.to_string())?;
    let addresses = crate::address::saved::readable("Collab addresses", crate::address::saved::list);
    let address_waiting = addresses
        .iter()
        .filter_map(|address| {
            let page = app.state::<projects::Projects>().address_window(app, &Url::parse(address).ok()?)?;
            let count = crate::notices::Notifications::page_waiting(app, page.label());
            (count != 0).then(|| (address.clone(), count))
        })
        .collect();
    let terminal_cli = app.state::<crate::terminal_cli::Terminal>().card();
    Ok(RecentList {
        projects,
        addresses,
        address_waiting,
        ssh: crate::remote::list(app),
        #[cfg(unix)]
        docker: crate::docker::list(app),
        version: env!("CARGO_PKG_VERSION"),
        show_quit: SHOW_QUIT,
        show_help: !cfg!(target_os = "macos"),
        terminal_cli,
        #[cfg(any(test, not(target_os = "linux")))]
        update,
    })
}

#[tauri::command]
async fn recent_open(window: Webview, id: String) -> Result<(), String> {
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

fn open_row(window: &Webview, id: &str) -> Result<(), String> {
    let recent = recent_page(window)?;
    let root = recent.rows().get(id).map_err(|error| error.to_string())?.root.clone();
    open_root(window.app_handle(), Some(window.clone()), root)
}

/// Bring the tab of an open project to the front, or open the project.
fn open_root(app: &tauri::AppHandle, start: Option<Webview>, root: std::path::PathBuf) -> Result<(), String> {
    let projects = app.state::<projects::Projects>();
    if projects.quitting() {
        return Err("Collab is quitting".into());
    }
    if let Some(page) = projects.project_window(app, &root) {
        tabs::raise_from(&page, start);
        return Ok(());
    }
    projects.open_from(app, start, root).map_err(|error| error.to_string())
}

#[tauri::command]
fn recent_stop(window: Webview, id: String) -> Result<(), &'static str> {
    let recent = recent_page(&window)?;
    // Release the rows before the stop reaches the project's window.
    let expected = recent.rows().active(&id).filter(|active| active.can_stop()).cloned();
    if let Some(expected) = expected {
        stop_project(window.app_handle(), expected);
    }
    Ok(())
}

pub(crate) fn stop_project(app: &tauri::AppHandle, expected: recent::Active) {
    if !app.state::<projects::Projects>().quitting()
        && let Some(target) = tabs::page(app, &expected.label)
        && let Some(workspace) = workspace(&target)
        && workspace.lifecycle.matches_stop(target.label(), &expected)
    {
        let lifecycle = workspace.lifecycle.clone();
        let label = expected.label.clone();
        crate::unsaved::guard(app, &label, vec![target.clone()], move || lifecycle.stop_recent(&target, &expected));
    }
}

#[tauri::command]
fn recent_remove(window: Webview, id: String) -> Result<(), String> {
    let recent = recent_page(&window)?;
    recent.rows().get(&id).and_then(recent::Project::remove).map_err(|error| error.to_string())?;
    recent_changed(window.app_handle());
    Ok(())
}

#[tauri::command]
fn recent_pick(window: Webview) -> Result<(), String> {
    let recent = recent_page(&window)?;
    if window.state::<projects::Projects>().quitting() {
        return Err("Collab is quitting".into());
    }
    if !recent.picking.swap(true, Ordering::Relaxed) {
        pick_folder(&window, move |window, choice| {
            recent.picking.store(false, Ordering::Relaxed);
            let start = window.clone();
            tabs::later(window.app_handle(), move |app| {
                let opened = choice.map_err(tauri::Error::from).and_then(|root| match root {
                    Some(root) => app.state::<projects::Projects>().open_from(app, Some(start.clone()), root),
                    None => Ok(()),
                });
                if let Err(error) = opened {
                    let _ = show_problem(&start, &error.to_string());
                }
            });
        });
    }
    Ok(())
}

#[tauri::command]
async fn terminal_command(window: Webview, action: crate::terminal_cli::Action) -> Result<(), String> {
    recent_page(&window)?;
    let app = window.app_handle().clone();
    let change = move || app.state::<crate::terminal_cli::Terminal>().act(action);
    tauri::async_runtime::spawn_blocking(change).await.map_err(|error| error.to_string())?
}

#[tauri::command]
fn quit_app(window: Webview) -> Result<(), &'static str> {
    recent_page(&window)?;
    projects::Projects::quit(window.app_handle());
    Ok(())
}

type FolderChoice = std::io::Result<Option<std::path::PathBuf>>;

#[cfg(target_os = "linux")]
pub(crate) fn pick_folder(window: &Webview, chosen: impl FnOnce(&Webview, FolderChoice)) {
    use gtk::prelude::*;

    let result = window.window().gtk_window().map_err(std::io::Error::other).map(|parent| {
        let chooser = gtk::FileChooserNative::new(Some("Open a project"), Some(&parent), gtk::FileChooserAction::SelectFolder, Some("Open"), Some("Cancel"));
        chooser.set_local_only(true);
        if chooser.run() == gtk::ResponseType::Accept { chooser.filename() } else { None }
    });
    chosen(window, result);
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn pick_folder(window: &Webview, chosen: impl FnOnce(&Webview, FolderChoice) + Send + 'static) {
    use tauri_plugin_dialog::DialogExt;

    let app = window.app_handle().clone();
    let label = window.label().to_owned();
    window.dialog().file().set_title("Open a project").set_parent(&window.window()).pick_folder(move |choice| {
        let ui = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(window) = tabs::page(&ui, &label) {
                let path = choice.map(|path| path.into_path()).transpose().map_err(std::io::Error::other);
                chosen(&window, path);
            }
        });
    });
}

pub fn builder(builder: tauri::Builder<Wry>) -> tauri::Builder<Wry> {
    #[cfg(unix)]
    let builder = builder.manage(crate::docker::Docker::default());
    #[cfg(all(unix, feature = "trial-console"))]
    let builder = builder.manage(crate::console::Consoles::default());
    builder
        .manage(crate::remote::Remote::default())
        .manage(Windows::default())
        .manage(crate::terminal_cli::Terminal::default())
        .manage(crate::switcher::Switcher::default())
        .manage(tabs::Tabs::default())
        .on_menu_event(crate::switcher::selected)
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
            crate::remote::ssh_start,
            crate::remote::ssh_start_retry,
            crate::remote::ssh_cancel,
            crate::remote::ssh_remove,
            #[cfg(unix)]
            crate::docker::docker_check,
            #[cfg(unix)]
            crate::docker::docker_pick,
            #[cfg(unix)]
            crate::docker::docker_start,
            #[cfg(unix)]
            crate::docker::docker_cancel,
            #[cfg(unix)]
            crate::docker::docker_stop,
            #[cfg(unix)]
            crate::docker::docker_restart,
            #[cfg(unix)]
            crate::docker::docker_remove,
            #[cfg(all(unix, feature = "trial-console"))]
            crate::console::console_open,
            #[cfg(all(unix, feature = "trial-console"))]
            crate::console::console_next,
            #[cfg(all(unix, feature = "trial-console"))]
            crate::console::console_input,
            #[cfg(all(unix, feature = "trial-console"))]
            crate::console::console_resize,
            #[cfg(all(unix, feature = "trial-console"))]
            crate::console::console_title,
            #[cfg(all(unix, feature = "trial-console"))]
            crate::console::console_link,
            #[cfg(all(unix, feature = "trial-console"))]
            crate::console::console_menu,
            #[cfg(all(unix, feature = "trial-console"))]
            crate::console::console_close,
            crate::switcher::tab_menu,
            tabs::tab_list,
            tabs::tip::tab_tip,
            tabs::tab_show,
            tabs::tab_close,
            tabs::tab_drag,
            tabs::tab_move,
            tabs::tab_new,
            tabs::tab_fold,
            #[cfg(any(test, windows))]
            tabs::buttons::window_button,
            #[cfg(any(test, windows))]
            tabs::buttons::window_hover,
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
            macos_appearance,
            #[cfg(any(test, not(target_os = "linux")))]
            desktop_update,
            quit_app
        ])
}

pub fn worker_page(app: &tauri::AppHandle, label: &str, lifecycle: Lifecycle) -> tauri::Result<Webview> {
    page_for(app, label, lifecycle, None)
}

pub fn start_page(app: &tauri::AppHandle, label: &str) -> tauri::Result<Webview> {
    page_for(app, label, Lifecycle::default(), Some(RecentPage::default()))
}

pub(crate) fn context_menu_script() -> String {
    // WebView2 includes Print and Import passwords even in its selection and edit menus.
    format!("({})({});", include_str!("../pages/context-menu.js"), !cfg!(windows))
}

fn page_for(app: &tauri::AppHandle, label: &str, lifecycle: Lifecycle, recent: Option<RecentPage>) -> tauri::Result<Webview> {
    let mut config = window_config(app);
    config.label = label.to_owned();
    if recent.is_some() {
        config.url = WebviewUrl::App("projects.html".into());
    }
    let blank = tabs::window::blank(&tabs::window::get(app)?);
    let builder = WebviewBuilder::from_config(&config).background_color(blank).initialization_script_for_all_frames(context_menu_script());
    // theme-preference.js reads this mark: the row gives the window the person's choice, and the page's own query then reports it.
    #[cfg(not(target_os = "linux"))]
    let builder = builder.initialization_script("window.collabWindowTheme = true;");
    let workspace = Arc::new(Workspace { lifecycle, transport: Arc::default(), recent: recent.map(Arc::new) });
    let windows = app.state::<Windows>();
    // The first page can invoke commands as soon as the builder creates the webview.
    {
        let mut active = windows.0.write().unwrap_or_else(PoisonError::into_inner);
        match active.entry(config.label) {
            Entry::Vacant(entry) => {
                entry.insert(workspace.clone());
            }
            Entry::Occupied(_) => return Err(tauri::Error::WebviewLabelAlreadyExists(label.to_owned())),
        }
    }
    let (ui, own) = (app.clone(), label.to_owned());
    let builder = builder
        .initialization_script(page_requests::SCRIPT)
        .on_navigation(move |url| !page_requests::take(&ui, &own, url) && can_navigate(url, APP_ORIGIN, cfg!(windows)))
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_page_load(move |page, payload| {
            if payload.event() == PageLoadEvent::Started {
                workspace.end_page();
                tabs::fold::bar(&page, false);
            }
        });
    tabs::add(app, "Collab", builder, label).inspect_err(|_| {
        windows.0.write().unwrap_or_else(PoisonError::into_inner).remove(label);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_linux_shows_quit_on_the_projects_page() {
        let expected = match std::env::consts::OS {
            "linux" => true,
            "windows" | "macos" => false,
            other => panic!("No Projects quit policy for {other}"),
        };
        assert_eq!(SHOW_QUIT, expected);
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
        let workspace = Arc::new(Workspace { lifecycle: Lifecycle::default(), transport: Arc::default(), recent: Some(Arc::new(recent)) });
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
        for own in ["tab-tip.html", "console.html", "console.html?again#here"] {
            assert!(!can_navigate(&format!("tauri://localhost/{own}").parse().unwrap(), unix, false), "{own}");
        }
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
