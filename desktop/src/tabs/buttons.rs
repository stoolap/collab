//! Minimize, Maximize and Close on Windows. The window has no title bar, and the row has the three buttons at its right
//! end. A hidden row is only as wide as they are and stays over the top right corner of the page in front.

/// The width of the three buttons, as in tabs.css.
pub(super) const WIDTH: u8 = 138;
/// Their height while the row is hidden: the page's member bar without its lower line.
#[cfg(any(test, windows))]
const BAR: f64 = 43.0;

#[cfg(any(test, windows))]
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Button {
    Minimize,
    Maximize,
    Close,
}

/// The person pressed a button of the window. `Close` takes the same way as the system's.
#[cfg(any(test, windows))]
#[tauri::command]
pub(crate) fn window_button(window: tauri::Webview, button: Button) -> Result<(), &'static str> {
    use tauri::Manager;
    super::authorize(&window)?;
    super::later(window.app_handle(), move |app| {
        let Some(window) = app.get_window(super::window::LABEL) else { return };
        let done = match button {
            Button::Minimize => window.minimize(),
            Button::Maximize if window.is_maximized().unwrap_or(false) => window.unmaximize(),
            Button::Maximize => window.maximize(),
            Button::Close => window.close(),
        };
        if let Err(error) = done {
            eprintln!("A button of the Collab window failed: {error}");
        }
    });
    Ok(())
}

/// The pointer came on a button. When the window then moves away from it, WebView2 tells the row nothing, so the next
/// `moved` does.
#[cfg(any(test, windows))]
#[tauri::command]
pub(crate) fn window_hover(window: tauri::Webview) -> Result<(), &'static str> {
    use tauri::Manager;
    super::authorize(&window)?;
    window.state::<super::Tabs>().buttons.lock().unwrap_or_else(std::sync::PoisonError::into_inner).hovered = true;
    Ok(())
}

/// What the row last got.
#[cfg(any(test, windows))]
#[derive(Default)]
pub(super) struct Drawn {
    maximized: bool,
    active: bool,
    hovered: bool,
}

#[cfg(any(test, windows))]
impl Drawn {
    /// A resize and a move send many events. Return whether the row must draw for this one.
    fn update(&mut self, maximized: bool, active: bool, moved: bool) -> bool {
        let hovered = moved && self.hovered;
        let changed = (self.maximized, self.active) != (maximized, active) || hovered;
        (self.maximized, self.active) = (maximized, active);
        self.hovered &= !changed;
        changed
    }
}

#[cfg(windows)]
pub(super) use native::{active, loaded, moved, place, raise};

#[cfg(windows)]
mod native {
    use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, Rect, Webview, Window};

    use super::super::{HEIGHT, ROW, Tabs, area, fold, later, window};
    use super::{BAR, Drawn, WIDTH};

    /// Put the row in its place. `changed`: it hides or shows now.
    pub(in super::super) fn place(app: &AppHandle, row: &Webview, window: &Window, changed: bool) -> tauri::Result<()> {
        let full = area(window)?.width;
        let shown = fold::row_height(app) > 0.0;
        let (width, height) = if shown { (full, HEIGHT) } else { (f64::from(WIDTH), BAR) };
        row.set_bounds(Rect { position: LogicalPosition::new(full - width, 0.0).into(), size: LogicalSize::new(width, height).into() })?;
        if changed && !shown {
            raise(app);
        }
        Ok(())
    }

    /// Put the hidden row over the page, and the window's top resize edge over both.
    /// Tauri has no order of pages, but a page that gets its window again comes to the top, and so does a new edge.
    /// Each new page comes to the top, so it calls this too.
    pub(in super::super) fn raise(app: &AppHandle) {
        later(app, |app| {
            let (Some(window), Some(row)) = (app.get_window(window::LABEL), app.get_webview(ROW)) else { return };
            if let Err(error) = row.reparent(&window).and_then(|()| window.set_resizable(false)).and_then(|()| window.set_resizable(true)) {
                eprintln!("Could not put the buttons of the Collab window over its page: {error}");
            }
        });
    }

    /// The window has another size or place.
    pub(in super::super) fn moved(app: &AppHandle) {
        draw(app, |drawn, maximized, active| drawn.update(maximized, active, true));
    }

    /// The window came to the front or went behind. The system changes the window in front only after this event.
    pub(in super::super) fn active(app: &AppHandle) {
        later(app, |app| draw(app, |drawn, maximized, active| drawn.update(maximized, active, false)));
    }

    /// The row's page is new.
    pub(in super::super) fn loaded(app: &AppHandle) {
        draw(app, |drawn, maximized, active| {
            *drawn = Drawn { maximized, active, hovered: false };
            true
        });
    }

    fn draw(app: &AppHandle, update: impl FnOnce(&mut Drawn, bool, bool) -> bool) {
        let (Some(window), Some(row)) = (app.get_window(window::LABEL), app.get_webview(ROW)) else { return };
        let (maximized, active) = (window.is_maximized().unwrap_or(false), window::is_active(&window));
        let changed = update(&mut app.state::<Tabs>().buttons.lock().unwrap_or_else(std::sync::PoisonError::into_inner), maximized, active);
        if changed {
            let _ = row.eval(format!("window.collabWindow?.({maximized}, {active})"));
        }
    }
}

#[test]
fn the_row_draws_only_what_changed_and_loses_the_hover_with_the_next_move() {
    let mut drawn = Drawn::default();
    assert!(drawn.update(false, true, false), "the window came to the front");
    assert!(!drawn.update(false, true, true) && !drawn.update(false, true, true), "a resize goes on");
    assert!(drawn.update(true, true, true) && drawn.update(false, true, true), "maximized and back");

    drawn.hovered = true;
    assert!(!drawn.update(false, true, false), "the keyboard moves between the pages of the window");
    assert!(drawn.update(false, true, true), "the window leaves the pointer");
    assert!(!drawn.update(false, true, true), "once for each entry of the pointer");
}

#[test]
fn the_buttons_have_the_size_of_the_styles() {
    let theme = include_str!("../../../web/src/tsp/theme.css");
    assert!(theme.contains(&format!("--theme-member-bar-height: {}px;", BAR + 1.0)));
    let row = include_str!("../../pages/tabs.css");
    assert!(row.contains(&format!("@media (width < {}px)", WIDTH + 1)), "a page is up to one pixel wider at some scales");
    assert!(row.contains(&format!("#window-buttons > button {{ display: grid; place-items: center; width: {}px;", WIDTH / 3)));
}
