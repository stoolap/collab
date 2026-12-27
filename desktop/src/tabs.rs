//! The app's one window: a row of tabs, and below it the page of the tab in front.
//!
//! Only this module decides which page is in front and whether the window shows.
//! The others use a page's window only for a dialog, a menu or its frame.
//! The row is a page of its own, and only it gets the list of what is open.

use std::collections::HashMap;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

use collab::app::{FailedMember, Waiting};
use serde::Serialize;
use tauri::utils::config::WindowConfig;
use tauri::webview::{NewWindowResponse, WebviewBuilder};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, PhysicalPosition, Position, Rect, Url, Webview, WebviewUrl, Window, Wry};

use crate::projects::{ADDRESS, CONSOLE, Projects};
use crate::{notices::Notifications, remote, transport};

pub(crate) mod buttons;
pub(crate) mod fold;
pub(crate) mod keys;
mod marks;
pub(crate) mod tip;
pub(crate) mod window;
use marks::{Dot, Marks};

const ROW: &str = "tabs";
const ROW_PAGE: &str = "/tabs.html";
pub(crate) const HEIGHT: f64 = if cfg!(target_os = "macos") { 40.0 } else { 36.0 };
/// The left edge of a page that is not in front, in pixels. No screen is this wide, and Windows takes it.
const AWAY: i32 = -16_000;
/// As in a browser tab that no script opened. On Linux and Windows, wry destroys the page's view on
/// `window.close()`, and its tab stays. A page can still take the browser's own function from a frame.
const STAY: &str = "window.close = () => {};";

#[derive(Default)]
pub(crate) struct Tabs {
    state: Mutex<State>,
    turns: OnceLock<Sender<Turn>>,
    window: window::Shared,
    tip: Mutex<tip::Shared>,
    #[cfg(any(test, windows))]
    buttons: Mutex<buttons::Drawn>,
}

type Turn = Box<dyn FnOnce(&AppHandle) + Send>;

#[derive(Default)]
struct State {
    pages: HashMap<String, Page>,
    /// The labels in the row, in their order. A page outside it loads, or its project keeps running.
    row: Vec<String>,
    front: Option<String>,
    visible: bool,
    drawn: Row,
    fold: fold::Fold,
    #[cfg(test)]
    frames: HashMap<String, (Position, LogicalSize<f64>)>,
}

struct Page {
    title: String,
    /// Only for a terminal: its kind and its folder. A program in it can change the title.
    terminal: Option<String>,
    marks: Marks,
    /// It has a member bar on the screen, with the button that shows a hidden row.
    bar: bool,
    told: fold::Told,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
struct Row {
    rows: Vec<Tab>,
    visible: bool,
    /// Whether the button that hides the row works.
    fold: bool,
}

/// What the row draws.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Tab {
    label: String,
    name: String,
    /// Only for a terminal: what its tip says in the place of the name.
    #[serde(skip_serializing_if = "Option::is_none")]
    terminal: Option<String>,
    dot: Option<Dot>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    failed_members: Vec<String>,
    arrival: u32,
    front: bool,
    close: bool,
}

impl Page {
    fn new(label: &str, title: &str) -> Self {
        let terminal = label.starts_with(CONSOLE).then(|| format!("Terminal · {title}"));
        Self { title: title.to_owned(), terminal, marks: Marks::default(), bar: false, told: fold::Told::default() }
    }
}

impl State {
    fn select(&mut self, label: &str) -> Option<String> {
        if let Some(page) = self.pages.get_mut(label) {
            page.marks.open();
        }
        self.front.replace(label.to_owned())
    }

    fn update_marks(&mut self, label: &str, update: impl FnOnce(&mut Marks, bool) -> bool) -> bool {
        let back = self.front.as_deref() != Some(label) && self.row.iter().any(|tab| tab == label);
        let Some(page) = self.pages.get_mut(label) else { return false };
        update(&mut page.marks, back)
    }

    /// Put a page in the row, in the place of `from` or at the end. A page that is there keeps its place.
    /// Return false for a page that closed: a late answer can still ask for it.
    fn put(&mut self, label: &str, from: Option<&str>) -> bool {
        if !self.pages.contains_key(label) {
            return false;
        }
        if !self.row.iter().any(|tab| tab == label) {
            let place = from.and_then(|from| self.row.iter().position(|tab| tab == from)).unwrap_or(self.row.len());
            self.row.insert(place, label.to_owned());
        }
        true
    }

    /// Take a page out of the row. Return the tab that comes to the front in its place.
    fn take(&mut self, label: &str) -> Option<String> {
        let place = self.row.iter().position(|tab| tab == label)?;
        self.row.remove(place);
        if self.front.as_deref() != Some(label) {
            return None;
        }
        self.front = None;
        self.row.get(place).or(self.row.last()).cloned()
    }

    /// Move a tab to `place`, or to the end when the row is shorter by now.
    fn reorder(&mut self, label: &str, place: usize) {
        if let Some(from) = self.row.iter().position(|tab| tab == label) {
            let tab = self.row.remove(from);
            self.row.insert(place.min(self.row.len()), tab);
        }
    }

    /// `chooser` is the label of the Projects tab. It has no close button when it is alone.
    fn tabs(&self, chooser: Option<&str>) -> Vec<Tab> {
        let alone = self.row.len() == 1;
        let tab = |label: &String| {
            let page = self.pages.get(label)?;
            let front = self.front.as_ref() == Some(label);
            let list = chooser == Some(label);
            // The window keeps the app's name while the list is in front. In the row it could be a project's.
            let name = if list { "Projects".to_owned() } else { page.title.clone() };
            Some(Tab {
                label: label.clone(),
                name,
                terminal: page.terminal.clone(),
                dot: page.marks.dot(),
                failed_members: page.marks.failed_members.clone(),
                arrival: page.marks.arrival,
                front,
                close: !alone || !list,
            })
        };
        self.row.iter().filter_map(tab).collect()
    }
}

impl Tabs {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Run `make` later, in its own turn of the main thread. The turns keep their order.
/// WebView2 hangs when a page is made inside a command or an event of another one (wry 583).
pub(crate) fn later(app: &AppHandle, make: impl FnOnce(&AppHandle) + Send + 'static) {
    // An error means that the app ends.
    let _ = app.state::<Tabs>().turns.get_or_init(|| turns(app.clone())).send(Box::new(make));
}

/// Only another thread gets a new turn: on the main thread, `run_on_main_thread` runs at once.
fn turns(app: AppHandle) -> Sender<Turn> {
    let (send, turns) = channel::<Turn>();
    thread::spawn(move || {
        for make in turns {
            let ui = app.clone();
            if app.run_on_main_thread(move || make(&ui)).is_err() {
                return;
            }
        }
    });
    send
}

/// Make a page outside the row. Call it only in a turn that `later` or another thread asked for.
pub(crate) fn add(app: &AppHandle, title: &str, builder: WebviewBuilder<Wry>, label: &str) -> tauri::Result<Webview> {
    let window = window::get(app)?;
    // The page can call a command before `add_child` returns.
    app.state::<Tabs>().state().pages.insert(label.to_owned(), Page::new(label, title));
    let size = area(&window)?;
    let view = window.add_child(builder.initialization_script(STAY), PhysicalPosition::new(AWAY, 0), size);
    match view {
        Ok(view) => {
            put_away(&view);
            #[cfg(windows)]
            {
                set_keys(&view);
                // The new page is over a hidden row.
                if fold::row_height(app) == 0.0 {
                    buttons::raise(app);
                }
            }
            Ok(view)
        }
        Err(error) => {
            app.state::<Tabs>().state().pages.remove(label);
            Err(error)
        }
    }
}

/// The page opens also when this fails: the row still works with the mouse.
#[cfg(windows)]
fn set_keys(page: &Webview) {
    if let Err(error) = keys::turn_off_browser_keys(page) {
        eprintln!("Could not turn off the browser's keys in a Collab page: {error}");
    }
    if let Err(error) = keys::listen(page) {
        eprintln!("Could not read the tab shortcuts of a Collab page: {error}");
    }
}

/// None after the page was closed, also while its web view still ends.
pub(crate) fn page(app: &AppHandle, label: &str) -> Option<Webview> {
    let known = app.try_state::<Tabs>()?.state().pages.contains_key(label);
    if known { app.get_webview(label) } else { None }
}

/// Whether the page has a tab. A project that keeps running can have its page without one.
pub(crate) fn has_tab(app: &AppHandle, label: &str) -> bool {
    app.state::<Tabs>().state().row.iter().any(|tab| tab == label)
}

pub(crate) fn pages(app: &AppHandle) -> Vec<Webview> {
    let labels: Vec<_> = app.state::<Tabs>().state().pages.keys().cloned().collect();
    labels.iter().filter_map(|label| app.get_webview(label)).collect()
}

#[cfg(target_os = "macos")]
pub(crate) fn row(window: &Window) -> Option<Webview> {
    window.get_webview(ROW)
}

/// The page of the tab in front.
pub(crate) fn front(app: &AppHandle) -> Option<Webview> {
    let label = app.state::<Tabs>().state().front.clone()?;
    page(app, &label)
}

pub(crate) fn in_row(page: &Webview) -> bool {
    page.state::<Tabs>().state().row.iter().any(|tab| tab == page.label())
}

/// The labels of the tabs, in the order of the row.
pub(crate) fn order(app: &AppHandle) -> Vec<String> {
    app.state::<Tabs>().state().row.clone()
}

/// Whether `page` is the only tab.
pub(crate) fn alone(page: &Webview) -> bool {
    page.state::<Tabs>().state().row == [page.label()]
}

/// Put a page back in the row. It comes to the front only when no one looks at another one.
pub(crate) fn show(page: &Webview) {
    on_main(page, |page| {
        let app = page.app_handle();
        if !app.state::<Tabs>().state().put(page.label(), None) {
            return;
        }
        if window::is_open(app) && front(app).is_some() {
            transport::suspend(page, false);
            draw(app);
        } else {
            select(page);
            window::show(app);
        }
    });
}

/// Give the empty row its page. A hidden window stays hidden.
pub(crate) fn fill(page: &Webview) {
    let known = page.state::<Tabs>().state().put(page.label(), None);
    if known {
        select(page);
    }
}

pub(crate) fn is_empty(app: &AppHandle) -> bool {
    app.state::<Tabs>().state().row.is_empty()
}

/// Bring a page in front of the person, with the focus.
pub(crate) fn raise(page: &Webview) {
    raise_from(page, None);
}

/// As `raise`. A page that is not in the row yet takes the place of the tab `from`, which closes.
pub(crate) fn raise_from(page: &Webview, from: Option<Webview>) {
    on_main(page, |page| {
        let app = page.app_handle();
        let from = from.filter(|from| from.label() != page.label());
        if !app.state::<Tabs>().state().put(page.label(), from.as_ref().map(Webview::label)) {
            return;
        }
        select(page);
        window::raise(app);
        focus(page);
        if let Some(from) = from {
            close(&from);
        }
    });
}

/// Put a new page in the row in the place of the tab `old`, which closes, or at the end. It comes to the front only
/// when `old` was there or no page is.
pub(crate) fn replace(page: &Webview, old: Option<Webview>) {
    on_main(page, move |page| {
        let app = page.app_handle();
        let place = old.as_ref().map(Webview::label);
        if !app.state::<Tabs>().state().put(page.label(), place) {
            return;
        }
        let front = app.state::<Tabs>().state().front.clone();
        if front.is_none() || front.as_deref() == place {
            select(page);
        }
        if let Some(old) = &old {
            close(old);
        }
        draw(app);
    });
}

/// Take a page out of the row. Its project keeps running, and its page lives on without updates.
pub(crate) fn hide(page: &Webview) {
    on_main(page, |page| {
        transport::suspend(page, true);
        leave(page, put_away);
    });
}

/// Close the page without a question, and end everything that belongs to it.
pub(crate) fn close(page: &Webview) {
    on_main(page, |page| {
        let app = page.app_handle();
        let known = app.state::<Tabs>().state().pages.remove(page.label()).is_some();
        if !known {
            return;
        }
        ended(app, page.label());
        leave(page, end);
        // The last local project ended while no one looks.
        if !window::is_open(app)
            && let Some(projects) = app.try_state::<Projects>()
            && !projects.quitting()
            && !projects.has_projects()
        {
            let other = app.state::<Tabs>().state().row.iter().any(|tab| tab.starts_with(ADDRESS) || tab.starts_with(CONSOLE));
            if other { window::show(app) } else { app.exit(0) }
        }
    });
}

/// The cleanup of a page. A child page sends no `Destroyed` event.
fn ended(app: &AppHandle, label: &str) {
    Notifications::retire(app, label);
    if let Some(projects) = app.try_state::<Projects>() {
        projects.closed(label);
        remote::closed(app, label);
    }
    transport::closed(app, label);
    #[cfg(all(unix, feature = "trial-console"))]
    crate::console::closed(app, label);
    #[cfg(target_os = "macos")]
    crate::menu::closed(app, label);
    #[cfg(not(target_os = "linux"))]
    Notifications::projects_changed(app);
}

/// Take `page` out of the row and call `gone` when another page is in front, so that the window is never empty.
fn leave(page: &Webview, gone: fn(&Webview)) {
    let app = page.app_handle();
    let (next, empty) = {
        let tabs = app.state::<Tabs>();
        let mut state = tabs.state();
        let had = !state.row.is_empty();
        let next = state.take(page.label());
        (next, had && state.row.is_empty())
    };
    if let Some(next) = next.and_then(|label| self::page(app, &label)) {
        select(&next);
    } else if empty && app.try_state::<Projects>().is_some_and(|projects| !projects.quitting()) {
        // The Projects tab takes the place of the last one.
        let page = page.clone();
        later(app, move |app| {
            if let Err(error) = app.state::<Projects>().fill(app) {
                eprintln!("Could not open the Collab Projects tab: {error}");
            }
            gone(&page);
        });
        return;
    }
    gone(page);
    draw(app);
}

/// Bring a page that is in the row to the front, inside the window only.
fn select(page: &Webview) {
    let app = page.app_handle();
    let Some(window) = app.get_window(window::LABEL) else { return };
    let before = app.state::<Tabs>().state().select(page.label());
    if before.as_deref() != Some(page.label()) {
        tip::cancel(app);
    }
    if let Err(error) = resized(app, &window) {
        eprintln!("Could not place a Collab page: {error}");
    }
    #[cfg(target_os = "linux")]
    show_with_window(page, true);
    #[expect(clippy::disallowed_methods, reason = "this is the page inside its window")]
    let _ = page.show();
    if window::is_open(app) {
        transport::suspend(page, false);
    }
    // Before the other page hides: WebView2 moves the focus inside a page that hides with it, to its first button.
    if window::is_active(&window) {
        focus(page);
    }
    if let Some(before) = before.filter(|before| before != page.label()).and_then(|label| self::page(app, &label)) {
        put_away(&before);
    }
    if let Ok(title) = title(page) {
        name_window(&window, &title);
    }
    transport::recent_shown(page);
    #[cfg(target_os = "macos")]
    crate::menu::fronted(app, page.label());
    draw(app);
}

fn focus(page: &Webview) {
    #[expect(clippy::disallowed_methods, reason = "this is the page inside its window")]
    let _ = page.set_focus();
}

fn end(page: &Webview) {
    #[expect(clippy::disallowed_methods, reason = "this is the page inside its window")]
    let closed = page.close();
    if let Err(error) = closed {
        eprintln!("Could not close a Collab page: {error}");
    }
}

/// The size of the page in front.
fn area(window: &Window) -> tauri::Result<LogicalSize<f64>> {
    let size = window.inner_size()?.to_logical::<f64>(window.scale_factor()?);
    Ok(LogicalSize::new(size.width, (size.height - fold::row_height(window.app_handle())).max(1.0)))
}

// GTK lays the pages out itself: a hidden one takes no room.
fn place(page: &Webview, window: &Window) -> tauri::Result<()> {
    frame(page, LogicalPosition::new(0.0, fold::row_height(window.app_handle())).into(), Some(area(window)?))
}

/// Move a page. Without a size it keeps the one it has.
fn frame(page: &Webview, position: Position, size: Option<LogicalSize<f64>>) -> tauri::Result<()> {
    match size {
        Some(size) => page.set_bounds(Rect { position, size: size.into() })?,
        None => page.set_position(position)?,
    }
    #[cfg(test)]
    {
        let tabs = page.state::<Tabs>();
        let mut state = tabs.state();
        let known = state.frames.entry(page.label().to_owned()).or_insert((position, LogicalSize::default()));
        *known = (position, size.unwrap_or(known.1));
    }
    Ok(())
}

/// The frame that the page last got: GTK does not tell it.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn framed(page: &Webview) -> (Position, LogicalSize<f64>) {
    page.state::<Tabs>().state().frames[page.label()]
}

/// A hidden page keeps its size and leaves the window's area: WebKit on macOS
/// gives a dropped file to the topmost page at that point, also to a hidden one.
fn put_away(page: &Webview) {
    #[cfg(target_os = "linux")]
    show_with_window(page, false);
    #[expect(clippy::disallowed_methods, reason = "this is the page inside its window")]
    let hidden = page.hide();
    if let Err(error) = hidden.and_then(|()| frame(page, PhysicalPosition::new(AWAY, 0).into(), None)) {
        eprintln!("Could not hide a Collab page: {error}");
    }
}

/// tao shows a window with GTK's `show_all`, which also shows each hidden page that does not refuse it.
/// Tauri has no setting for it.
#[cfg(target_os = "linux")]
fn show_with_window(page: &Webview, with: bool) {
    let set = page.with_webview(move |view| gtk::prelude::WidgetExt::set_no_show_all(&view.inner(), !with));
    if let Err(error) = set {
        eprintln!("Could not set how a Collab page shows: {error}");
    }
}

/// Lay the window out again after its size or its front page changed.
fn resized(app: &AppHandle, window: &Window) -> tauri::Result<()> {
    // A minimized window on Windows has no size.
    if window.inner_size()?.width == 0 {
        return Ok(());
    }
    let _changed = fold::update(app, window);
    if let Some(row) = app.get_webview(ROW) {
        #[cfg(windows)]
        buttons::place(app, &row, window, _changed)?;
        #[cfg(not(windows))]
        row.set_size(LogicalSize::new(area(window)?.width, HEIGHT))?;
        // A hidden row is above the window.
        #[cfg(target_os = "macos")]
        row.set_position(LogicalPosition::new(0.0, fold::row_height(app) - HEIGHT))?;
        #[cfg(target_os = "linux")]
        if _changed {
            show_in_box(&row, fold::row_height(app) > 0.0)?;
        }
    }
    front(app).map_or(Ok(()), |page| place(&page, window))?;
    fold::tell(app, window);
    Ok(())
}

/// GTK gives a hidden row's place to the page below it.
#[cfg(target_os = "linux")]
fn show_in_box(row: &Webview, shown: bool) -> tauri::Result<()> {
    show_with_window(row, shown);
    #[expect(clippy::disallowed_methods, reason = "this is the page inside its window")]
    let done = if shown { row.show() } else { row.hide() };
    done?;
    // WebKitGTK asks for the height that its page last had. Without this a row that shows again takes the whole window.
    row.with_webview(|view| {
        use gtk::prelude::WidgetExt;
        let view = view.inner();
        view.size_allocate(&gtk::Allocation::new(0, 0, view.allocated_width(), HEIGHT as i32));
    })
}

/// Lay the window out and draw the row, after something else than the window changed.
fn lay_out(app: &AppHandle) {
    let Some(window) = app.get_window(window::LABEL) else { return };
    if let Err(error) = resized(app, &window) {
        eprintln!("Could not lay out the Collab window: {error}");
    }
    draw(app);
}

pub(crate) fn title(page: &Webview) -> tauri::Result<String> {
    page.state::<Tabs>().state().pages.get(page.label()).map(|page| page.title.clone()).ok_or(tauri::Error::WebviewNotFound)
}

/// The name of the page's tab, and of the window while the tab is in front.
pub(crate) fn retitle(page: &Webview, title: &str) {
    let title = title.to_owned();
    on_main(page, move |page| {
        let app = page.app_handle();
        let front = {
            let tabs = app.state::<Tabs>();
            let mut state = tabs.state();
            let Some(known) = state.pages.get_mut(page.label()) else { return };
            known.title.clone_from(&title);
            state.front.as_deref() == Some(page.label())
        };
        if front && let Some(window) = app.get_window(window::LABEL) {
            name_window(&window, &title);
        }
        draw(app);
    });
}

fn name_window(window: &Window, title: &str) {
    if let Err(error) = window.set_title(title) {
        eprintln!("Could not name the Collab window: {error}");
    }
}

fn update_marks(page: &Webview, update: impl FnOnce(&mut Marks, bool) -> bool) {
    let changed = page.state::<Tabs>().state().update_marks(page.label(), update);
    if changed {
        draw(page.app_handle());
    }
}

pub(crate) fn local_status(page: &Webview, working: bool, waiting: &[Waiting], failures: &[FailedMember]) {
    update_marks(page, |marks, back| marks.local(back, working, waiting, failures));
}

pub(crate) fn task_finished(page: &Webview) {
    update_marks(page, Marks::finish);
}

pub(crate) fn members_idle(page: &Webview) {
    update_marks(page, Marks::idle);
}

pub(crate) fn reset_marks(page: &Webview) {
    on_main(page, |page| update_marks(page, |marks, _| marks.reset()));
}

/// The page's group sent a notice that no other mark tells of.
pub(crate) fn notice(page: &Webview) {
    update_marks(page, Marks::notify);
}

pub(crate) fn remote_working(page: &Webview, on: bool) {
    if page.label().starts_with(ADDRESS) {
        on_main(page, move |page| update_marks(page, |marks, _| marks.remote_working(on)));
    }
}

pub(crate) fn remote_waiting(page: &Webview, on: bool) {
    update_marks(page, |marks, _| marks.remote_waiting(on));
}

pub(crate) fn remote_is_lost(page: &Webview) -> bool {
    page.state::<Tabs>().state().pages.get(page.label()).is_none_or(|tab| tab.marks.is_lost())
}

pub(crate) fn remote_lost(page: &Webview) {
    on_main(page, |page| {
        update_marks(page, |marks, _| marks.disconnect());
        Notifications::set_page_waiting(page, 0);
        lay_out(page.app_handle());
    });
}

fn show_row(app: &AppHandle, visible: bool) {
    let old = std::mem::replace(&mut app.state::<Tabs>().state().visible, visible);
    if old != visible {
        draw(app);
    }
}

/// Whether the person can see the page, unless another window covers it.
pub(crate) fn visible(page: &Webview) -> bool {
    let front = page.state::<Tabs>().state().front.as_deref() == Some(page.label());
    let window = page.window();
    front && window.is_visible().unwrap_or(true) && !window.is_minimized().unwrap_or(false)
}

/// Whether the person works in the page: its events then need no notification.
pub(crate) fn in_front(page: &Webview) -> bool {
    let front = page.state::<Tabs>().state().front.as_deref() == Some(page.label());
    let window = page.window();
    front && window::is_active(&window) && window.is_visible().unwrap_or(true)
}

fn on_main(page: &Webview, act: impl FnOnce(&Webview) + Send + 'static) {
    let target = page.clone();
    // It runs at once on the main thread. An error means that the app ends.
    let _ = page.run_on_main_thread(move || act(&target));
}

fn draw(app: &AppHandle) {
    let Some(row) = app.get_webview(ROW) else { return };
    let contents = contents(app);
    let _moved = {
        let shared = app.state::<Tabs>();
        let mut state = shared.state();
        if state.drawn == contents {
            return;
        }
        let moved = !state.drawn.rows.iter().map(|tab| &tab.label).eq(contents.rows.iter().map(|tab| &tab.label));
        state.drawn.clone_from(&contents);
        moved
    };
    // The menus have the order of the row.
    #[cfg(not(target_os = "linux"))]
    if _moved {
        Notifications::projects_changed(app);
    }
    // A row that still loads asks for the list itself.
    let _ = row.eval(format!("window.collabTabs?.({})", serde_json::json!(contents)));
}

fn contents(app: &AppHandle) -> Row {
    let chooser = app.try_state::<Projects>().and_then(|projects| projects.chooser(app));
    let tabs = app.state::<Tabs>();
    let state = tabs.state();
    Row { rows: state.tabs(chooser.as_ref().map(Webview::label)), visible: state.visible, fold: state.can_fold() }
}

fn add_row(window: &Window, config: &WindowConfig) -> tauri::Result<Webview> {
    let row = row_page(window.app_handle()).background_color(window::blank(window));
    window.add_child(row, LogicalPosition::new(0.0, 0.0), LogicalSize::new(config.width, HEIGHT))
}

fn row_page(app: &AppHandle) -> WebviewBuilder<Wry> {
    let mut config = transport::window_config(app);
    config.label = ROW.to_owned();
    config.url = WebviewUrl::App(ROW_PAGE.trim_start_matches('/').into());
    let builder = WebviewBuilder::from_config(&config).initialization_script_for_all_frames(transport::context_menu_script()).initialization_script(STAY);
    #[cfg(windows)]
    let builder = builder.initialization_script(include_str!("../pages/window-theme.js"));
    #[cfg(target_os = "macos")]
    let builder = builder.initialization_script(include_str!("../pages/macos-theme.js"));
    builder
        .on_navigation(|url| transport::is_app(url, transport::APP_ORIGIN) && url.path() == ROW_PAGE)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_page_load(|row, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                tip::row_loaded(&row);
                #[cfg(target_os = "macos")]
                crate::caption::row_loaded(&row);
                #[cfg(windows)]
                buttons::loaded(row.app_handle());
            }
        })
}

/// Refuse every page but the row. The window is no proof: each page is in it.
pub(crate) fn authorize(view: &Webview) -> Result<(), &'static str> {
    if is_row(view.label(), view.url().ok().as_ref()) { Ok(()) } else { Err("Command requires the Collab tab row") }
}

fn is_row(label: &str, url: Option<&Url>) -> bool {
    label == ROW && url.is_some_and(|url| transport::is_app(url, transport::APP_ORIGIN) && url.path() == ROW_PAGE)
}

#[tauri::command]
pub(crate) fn tab_list(window: Webview) -> Result<serde_json::Value, &'static str> {
    authorize(&window)?;
    Ok(serde_json::json!(contents(window.app_handle())))
}

/// The row can still draw a tab that is gone, so an unknown label does nothing.
fn act(window: &Webview, label: String, act: impl FnOnce(&Webview) + Send + 'static) -> Result<(), &'static str> {
    authorize(window)?;
    // Not inside the row's own command: a close can make the next page.
    later(window.app_handle(), move |app| {
        if let Some(page) = page(app, &label).filter(in_row)
            && app.try_state::<Projects>().is_some_and(|projects| !projects.quitting())
        {
            act(&page);
        }
    });
    Ok(())
}

#[tauri::command]
pub(crate) fn tab_show(window: Webview, label: String) -> Result<(), &'static str> {
    act(&window, label, raise)
}

#[tauri::command]
pub(crate) fn tab_close(window: Webview, label: String) -> Result<(), &'static str> {
    act(&window, label, |page| {
        // A click can give the keyboard to the row. Closing a tab behind does not select a page.
        if let Some(front) = front(page.app_handle()).filter(|front| front.label() != page.label()) {
            focus(&front);
        }
        Projects::close_tab(page);
    })
}

/// The person drags a tab along the row. Until `tab_move` the row has the keyboard, so that it gets `Esc`.
#[tauri::command]
pub(crate) fn tab_drag(window: Webview) -> Result<(), &'static str> {
    authorize(&window)?;
    // The press before it brings its tab to the front, with the keyboard, in a turn of its own.
    let row = window.clone();
    later(window.app_handle(), move |_| focus(&row));
    Ok(())
}

/// The drag ended with the tab at the place `to`, counted from 0. After `Esc` it is the old one.
#[tauri::command]
pub(crate) fn tab_move(window: Webview, label: String, to: usize) -> Result<(), &'static str> {
    act(&window, label, move |page| {
        let app = page.app_handle();
        app.state::<Tabs>().state().reorder(page.label(), to);
        draw(app);
        front(app).iter().for_each(focus);
    })
}

#[tauri::command]
pub(crate) fn tab_new(window: Webview) -> Result<(), &'static str> {
    authorize(&window)?;
    crate::show_projects(window.app_handle());
    Ok(())
}

/// The row can only hide itself: the page in front has the button that shows it.
#[tauri::command]
pub(crate) fn tab_fold(window: Webview) -> Result<(), &'static str> {
    authorize(&window)?;
    later(window.app_handle(), |app| {
        let can_fold = app.state::<Tabs>().state().can_fold();
        if can_fold {
            fold::choose(app, true);
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(row: &[&str], front: &str) -> State {
        let page = |label: &&str| ((*label).to_owned(), Page::new(label, &label.to_uppercase()));
        State {
            pages: row.iter().map(page).collect(),
            row: row.iter().map(|label| (*label).to_owned()).collect(),
            front: Some(front.to_owned()),
            ..State::default()
        }
    }

    #[test]
    fn a_new_tab_goes_last_or_takes_the_place_of_the_list_it_came_from() {
        let mut state = state(&["a", "list", "b", "c", "d"], "list");
        state.row.truncate(3);
        assert!(state.put("c", None) && state.put("d", Some("list")) && state.put("a", Some("list")));
        assert_eq!(state.row, ["a", "d", "list", "b", "c"], "an open tab keeps its place");
        assert!(!state.put("closed", None) && state.row.len() == 5, "a closed page came back");
        assert_eq!(state.take("list").as_deref(), Some("b"));
    }

    #[test]
    fn the_next_tab_comes_to_the_front_only_when_the_front_one_leaves() {
        let mut state = state(&["a", "b", "c"], "b");
        assert_eq!(state.take("a"), None);
        assert_eq!(state.front.as_deref(), Some("b"));
        assert_eq!(state.take("b").as_deref(), Some("c"));
        state.front = Some("c".into());
        assert_eq!(state.take("c"), None, "the row is empty");
        assert_eq!((state.front.as_deref(), state.row.len()), (None, 0));
        assert_eq!(state.take("c"), None, "a page outside the row changes nothing");
    }

    #[test]
    fn a_moved_tab_takes_its_new_place_and_the_front_stays() {
        let mut state = state(&["a", "b", "c", "d"], "b");
        let mut moved = |label, place| {
            state.reorder(label, place);
            state.row.concat()
        };
        assert_eq!([moved("a", 2), moved("a", 0), moved("d", 1), moved("d", 9)], ["bcad", "abcd", "adbc", "abcd"]);
        assert_eq!([moved("c", 2), moved("closed", 0)], ["abcd", "abcd"]);
        assert_eq!(state.front.as_deref(), Some("b"));
    }

    #[test]
    fn only_a_projects_tab_that_is_alone_has_no_close_button() {
        let closes = |state: &State, chooser| state.tabs(chooser).iter().map(|tab| tab.close).collect::<Vec<_>>();
        assert_eq!(closes(&state(&["list"], "list"), Some("list")), [false]);
        assert_eq!(closes(&state(&["project"], "project"), None), [true]);
        let both = state(&["list", "project"], "list");
        assert_eq!(closes(&both, Some("list")), [true, true]);
        assert_eq!(both.tabs(Some("list")).iter().map(|tab| tab.name.as_str()).collect::<Vec<_>>(), ["Projects", "PROJECT"]);
    }

    #[test]
    fn only_a_terminal_says_what_it_is_and_keeps_its_folder_under_a_title() {
        let mut state = state(&["console-1", "project-1"], "console-1");
        state.pages.get_mut("console-1").unwrap().title = "vim".into();
        let rows = serde_json::to_value(state.tabs(None)).unwrap();
        assert_eq!((rows[0]["name"].as_str(), rows[0]["terminal"].as_str()), (Some("vim"), Some("Terminal · CONSOLE-1")));
        assert!(rows[1].get("terminal").is_none());
    }

    #[test]
    fn only_the_row_page_speaks_for_the_window() {
        let at = |path: &str| Url::parse(&format!("{}{path}", transport::APP_ORIGIN)).unwrap();
        assert!(is_row(ROW, Some(&at(ROW_PAGE))));
        assert!(!is_row("project-1", Some(&at(ROW_PAGE))));
        assert!(!is_row("address-1", Some(&at(ROW_PAGE))));
        assert!(!is_row(ROW, Some(&at("/live.html"))) && !is_row(ROW, None));
        assert!(!is_row(ROW, Some(&Url::parse("http://127.0.0.1:9000/tabs.html").unwrap())));
    }

    #[test]
    fn pages_are_made_and_shown_only_in_this_module() {
        fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    sources(&path, found);
                } else if path.extension().is_some_and(|kind| kind == "rs") {
                    found.push(path);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        sources(&root, &mut files);
        let child = concat!(".add_", "child(");
        let window = concat!("Webview", "WindowBuilder");
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            // The tip's local page is the only child outside the main window.
            let owns_pages = path == root.join("tabs.rs") || path == root.join("tabs/tip.rs");
            assert!(owns_pages || !text.contains(child), "{} makes a page", path.display());
            assert!(!text.contains(window), "{} makes a second window", path.display());
        }
    }
}
