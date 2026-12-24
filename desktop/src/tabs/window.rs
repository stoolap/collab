//! The one window itself: how it is made, where it stands, and how it hides and returns.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
#[cfg(target_os = "macos")]
use std::sync::{Mutex, MutexGuard, PoisonError};

use tauri::window::{Color, WindowBuilder};
use tauri::{AppHandle, Manager, Theme, Window, WindowEvent};

use super::Tabs;
use crate::placement::Keeper;
use crate::projects::Projects;
use crate::transport;

pub(crate) const LABEL: &str = "collab";

/// The exit animation takes less than a second.
#[cfg(target_os = "macos")]
const FULLSCREEN_EXIT: std::time::Duration = std::time::Duration::from_secs(3);

#[derive(Default)]
pub(super) struct Shared {
    /// The person closed the window, and its projects keep running.
    hidden: AtomicBool,
    keeper: OnceLock<Arc<Keeper>>,
    #[cfg(target_os = "macos")]
    leaving: Mutex<Leaving>,
}

/// The window hides when it is out of fullscreen. macOS keeps the empty
/// Space of a window that hides in fullscreen.
#[cfg(any(test, target_os = "macos"))]
#[derive(Default)]
struct Leaving {
    turn: u64,
    open: bool,
}

#[cfg(any(test, target_os = "macos"))]
impl Leaving {
    /// Return no turn while the window waits already.
    fn begin(&mut self) -> Option<u64> {
        if std::mem::replace(&mut self.open, true) {
            return None;
        }
        self.turn += 1;
        Some(self.turn)
    }

    /// The window is out of fullscreen, or the person wants it back. Return whether it waited.
    fn end(&mut self) -> bool {
        std::mem::take(&mut self.open)
    }

    /// The limit of one wait passed. Return whether that wait is still open.
    fn time_out(&mut self, turn: u64) -> bool {
        self.turn == turn && self.end()
    }
}

#[cfg(target_os = "macos")]
fn leaving(app: &AppHandle) -> MutexGuard<'_, Leaving> {
    app.state::<Tabs>().inner().window.leaving.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `--theme-page` in web/src/tsp/theme.css, light and dark.
const PAGE: [[u8; 3]; 2] = [[0xff, 0xff, 0xff], [0x0d, 0x11, 0x17]];

/// The color of a page that has not drawn yet. A web view starts white, also in a dark window.
pub(crate) fn blank(window: &Window) -> Color {
    let [r, g, b] = PAGE[usize::from(window.theme().is_ok_and(|theme| theme == Theme::Dark))];
    Color(r, g, b, 255)
}

pub(crate) fn get(app: &AppHandle) -> tauri::Result<Window> {
    app.get_window(LABEL).map_or_else(|| build(app), Ok)
}

/// It stays hidden until its first page is there.
fn build(app: &AppHandle) -> tauri::Result<Window> {
    let mut config = transport::window_config(app);
    config.label = LABEL.to_owned();
    config.visible = false;
    #[cfg(target_os = "macos")]
    {
        config.title_bar_style = tauri::TitleBarStyle::Overlay;
        config.hidden_title = true;
    }
    #[cfg(windows)]
    {
        config.decorations = false;
    }
    let window = WindowBuilder::from_config(app, &config)?.build()?;
    #[cfg_attr(target_os = "macos", expect(unused_variables, reason = "only Linux and Windows set up its keys here"))]
    let row = super::add_row(&window, &config)?;
    // Tauri gives a window without a title bar its top resize edge at this call, and not when a child page is added.
    #[cfg(windows)]
    window.set_decorations(false)?;
    #[cfg(target_os = "linux")]
    {
        pin_row(&row)?;
        super::keys::listen(&window)?;
        super::keys::keep_focus_at_release(&row)?;
    }
    #[cfg(windows)]
    super::set_keys(&row);
    #[cfg(target_os = "macos")]
    crate::caption::install(&window)?;
    match collab::platform::paths::collab_home() {
        Ok(home) => {
            let keeper = app.state::<Tabs>().inner().window.keeper.get_or_init(|| Keeper::new(home)).clone();
            if let Some(place) = keeper.placement()
                && let Err(error) = place.apply(&window)
            {
                eprintln!("Could not restore the Collab window's place: {error}");
            }
            super::fold::restore(app, keeper.tabs_hidden());
            keeper.watch(&window);
        }
        Err(error) => eprintln!("Could not read the Collab window's place: {error}"),
    }
    #[cfg(target_os = "macos")]
    {
        let (starts, target) = (app.clone(), app.clone());
        if let Err(error) = crate::placement::watch_fullscreen_exit(&window, move || leaves_fullscreen(&starts), move || left_fullscreen(&target)) {
            eprintln!("Could not watch the Collab window's fullscreen: {error}");
        }
    }
    let app = app.clone();
    window.on_window_event(move |event| match event {
        WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
            super::tip::cancel(&app);
            super::lay_out(&app);
            #[cfg(windows)]
            super::buttons::moved(&app);
        }
        WindowEvent::Moved(_) => {
            super::tip::cancel(&app);
            #[cfg(windows)]
            super::buttons::moved(&app);
        }
        WindowEvent::Focused(active) => {
            if !active {
                super::tip::cancel(&app);
            }
            #[cfg(windows)]
            super::buttons::active(&app);
            #[cfg(target_os = "macos")]
            crate::menu::refresh_stop(&app);
        }
        WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            super::tip::close(&app);
            if let Some(projects) = app.try_state::<Projects>() {
                projects.close_window(&app);
            }
        }
        WindowEvent::Destroyed => {
            super::tip::dismiss(&app);
            let labels: Vec<_> = {
                let tabs = app.state::<Tabs>();
                let mut state = tabs.state();
                (state.row, state.front) = (Vec::new(), None);
                state.pages.drain().map(|(label, _)| label).collect()
            };
            labels.iter().for_each(|label| super::ended(&app, label));
        }
        _ => {}
    });
    Ok(window)
}

/// GTK packs the pages into one box and shares its height between them, so the row needs its own height.
/// Tauri has no setting for it.
#[cfg(target_os = "linux")]
fn pin_row(row: &tauri::Webview) -> tauri::Result<()> {
    row.with_webview(|view| {
        use gtk::prelude::*;
        let view = view.inner();
        view.set_size_request(-1, super::HEIGHT as i32);
        if let Some(parent) = view.parent().and_then(|parent| parent.downcast::<gtk::Box>().ok()) {
            parent.set_child_packing(&view, false, false, 0, gtk::PackType::Start);
        }
    })
}

/// Whether the person did not close the window. It can still be minimized.
pub(crate) fn is_open(app: &AppHandle) -> bool {
    !app.state::<Tabs>().window.hidden.load(Ordering::Relaxed)
}

/// Whether the window has the keyboard.
pub(super) fn is_active(window: &Window) -> bool {
    // On Windows the page holds the keyboard focus, not its window, and a minimized window can still report focus.
    #[cfg(windows)]
    let active = window.hwnd().map(|window| window.0 == unsafe { ::windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0);
    #[cfg(not(windows))]
    let active = window.is_focused();
    active.unwrap_or(true)
}

pub(crate) fn save(app: &AppHandle) {
    if let (Some(keeper), Some(window)) = (app.state::<Tabs>().window.keeper.get(), app.get_window(LABEL)) {
        keeper.save(&window);
    }
}

/// Keep the choice for the next start.
pub(super) fn keep_row_hidden(app: &AppHandle, hidden: bool) {
    if let Some(keeper) = app.state::<Tabs>().window.keeper.get() {
        keeper.hide_tabs(hidden);
    }
}

/// Show the window. The person can work in another app, which keeps the focus.
pub(super) fn show(app: &AppHandle) {
    reveal(app, false);
}

fn reveal(app: &AppHandle, focus: bool) {
    #[cfg(target_os = "macos")]
    leaving(app).end();
    let Some(window) = app.get_window(LABEL) else { return };
    if app.state::<Tabs>().window.hidden.swap(false, Ordering::Relaxed) {
        super::pages(app).iter().filter(|page| super::in_row(page)).for_each(|page| transport::suspend(page, false));
        if let Some(front) = super::front(app) {
            transport::recent_shown(&front);
        }
    }
    if let Err(error) = show_with(&window, focus) {
        eprintln!("Could not show the Collab window: {error}");
    } else {
        super::show_row(app, true);
    }
}

/// tao shows a window without the focus only when it makes it.
#[cfg(target_os = "linux")]
fn show_with(window: &Window, focus: bool) -> tauri::Result<()> {
    // tao shows the window in a later turn, so the setting stays until the next show.
    gtk::prelude::GtkWindowExt::set_focus_on_map(&window.gtk_window()?, focus);
    window.show()
}

/// Windows activates a window that shows, also from behind another app, unless it cannot take the focus.
/// Such a window has no taskbar button, so this lasts only for the show.
#[cfg(windows)]
fn show_with(window: &Window, focus: bool) -> tauri::Result<()> {
    if focus {
        return window.show();
    }
    window.set_focusable(false)?;
    let shown = window.show();
    window.set_focusable(true)?;
    shown
}

/// AppKit gives the window the keyboard only inside its own app, and does not activate the app.
#[cfg(target_os = "macos")]
fn show_with(window: &Window, _focus: bool) -> tauri::Result<()> {
    window.show()
}

/// Show the window with its tabs in front of the person, with the focus. Return false when there is none.
pub(crate) fn raise(app: &AppHandle) -> bool {
    let Some(window) = app.get_window(LABEL) else { return false };
    reveal(app, true);
    if let Err(error) = window.unminimize().and_then(|()| window.set_focus()) {
        eprintln!("Could not raise the Collab window: {error}");
    }
    true
}

/// Hide the window with its tabs. The projects and the remote connections stay.
pub(crate) fn hide(app: &AppHandle) {
    super::tip::close(app);
    #[cfg(target_os = "macos")]
    if leave_fullscreen(app) {
        return;
    }
    save(app);
    conceal(app);
}

fn conceal(app: &AppHandle) {
    let Some(window) = app.get_window(LABEL) else { return };
    if let Err(error) = window.hide() {
        eprintln!("Could not hide the Collab window: {error}");
        return;
    }
    app.state::<Tabs>().window.hidden.store(true, Ordering::Relaxed);
    super::show_row(app, false);
    super::pages(app).iter().for_each(|page| transport::suspend(page, true));
}

/// Return whether the window hides later, when it is out of fullscreen.
#[cfg(target_os = "macos")]
fn leave_fullscreen(app: &AppHandle) -> bool {
    let Some(window) = app.get_window(LABEL).filter(|window| window.is_fullscreen().unwrap_or(false)) else {
        return leaving(app).open;
    };
    let Some(turn) = leaving(app).begin() else { return true };
    let target = app.clone();
    let started = std::thread::Builder::new().name("fullscreen-exit".into()).spawn(move || {
        std::thread::sleep(FULLSCREEN_EXIT);
        let app = target.clone();
        let _ = target.run_on_main_thread(move || {
            // The window can still have the bounds of the screen, so its place is not saved.
            let open = leaving(&app).time_out(turn);
            if open {
                conceal(&app);
            }
        });
    });
    if let Err(error) = started.map_err(tauri::Error::from).and_then(|_| window.set_fullscreen(false)) {
        eprintln!("Could not take the Collab window out of fullscreen: {error}");
        leaving(app).end();
        return false;
    }
    true
}

/// The window's buttons come back with the end of the animation, so the row and the pages leave their room before it.
#[cfg(target_os = "macos")]
fn leaves_fullscreen(app: &AppHandle) {
    if let Some(row) = app.get_webview(super::ROW) {
        crate::caption::leave_room(&row);
        super::fold::leaves_fullscreen(app, &row.window(), true);
    }
}

#[cfg(target_os = "macos")]
fn left_fullscreen(app: &AppHandle) {
    if let Some(row) = app.get_webview(super::ROW) {
        super::fold::leaves_fullscreen(app, &row.window(), false);
    }
    let waited = leaving(app).end();
    if waited {
        save(app);
        conceal(app);
    }
}

#[test]
fn a_page_that_has_not_drawn_has_the_themes_page_color() {
    let [light, dark] = PAGE.map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"));
    let theme = include_str!("../../../web/src/tsp/theme.css");
    assert!(theme.contains(&format!("--theme-page: light-dark({light}, {dark});")));
}

#[test]
fn the_window_hides_once_after_fullscreen_or_after_the_limit() {
    let mut leaving = Leaving::default();
    let first = leaving.begin().unwrap();
    assert_eq!(leaving.begin(), None, "a second close starts no second wait");
    assert!(leaving.end(), "the exit ended");
    assert!(!leaving.end() && !leaving.time_out(first), "it hides once");

    let shown = leaving.begin().unwrap();
    assert!(leaving.end(), "the person opened it again");
    let late = leaving.begin().unwrap();
    assert!(!leaving.time_out(shown), "the limit of an old wait does not end a new one");
    assert!(leaving.time_out(late), "no exit came");
    assert!(!leaving.end(), "a late exit does not hide it again");
}
