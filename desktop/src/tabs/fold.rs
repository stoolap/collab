//! The person can hide the tab row. The page in front then has the whole window, and it draws the button
//! that shows the row again.

use tauri::{AppHandle, Manager, Webview, Window};

use super::{HEIGHT, State, Tabs, front, lay_out, on_main, window};

#[derive(Default)]
pub(super) struct Fold {
    /// What the person chose, for every page.
    chosen: bool,
    /// Whether the row is hidden now. A page that cannot show the row again keeps it.
    folded: bool,
}

impl State {
    /// Whether the page in front has a member bar on the screen, which has the button.
    fn can_fold(&self) -> bool {
        self.front.as_ref().and_then(|front| self.pages.get(front)).is_some_and(|page| page.bar && !page.marks.is_lost())
    }
}

/// The macOS window has its buttons in the row, but not in fullscreen.
fn possible(window: &Window) -> bool {
    !cfg!(target_os = "macos") || window.is_fullscreen().unwrap_or(false)
}

/// Whether the button in the row works, or None for a window without it.
pub(super) fn button(app: &AppHandle) -> Option<bool> {
    let window = app.get_window(window::LABEL)?;
    possible(&window).then(|| app.state::<Tabs>().state().can_fold())
}

/// The height that the row takes.
pub(super) fn row_height(app: &AppHandle) -> f64 {
    if app.state::<Tabs>().state().fold.folded { 0.0 } else { HEIGHT }
}

/// Decide whether the row is hidden, and tell the page in front. Return whether it changed.
/// The page learns nothing else about the row.
pub(super) fn update(app: &AppHandle, window: &Window) -> bool {
    let possible = possible(window);
    let (folded, changed) = {
        let tabs = app.state::<Tabs>();
        let mut state = tabs.state();
        let folded = possible && state.fold.chosen && state.can_fold();
        (folded, std::mem::replace(&mut state.fold.folded, folded) != folded)
    };
    if let Some(page) = front(app) {
        let _ = page.eval(format!("document.documentElement?.toggleAttribute('data-tabs-hidden', {folded})"));
    }
    changed
}

/// The choice of an earlier start.
pub(super) fn restore(app: &AppHandle, hidden: bool) {
    app.state::<Tabs>().state().fold.chosen = hidden;
}

/// The page has a member bar on the screen, or it has none any more.
pub(crate) fn bar(page: &Webview, on: bool) {
    on_main(page, move |page| {
        let app = page.app_handle();
        let changed = app.state::<Tabs>().state().pages.get_mut(page.label()).is_some_and(|known| std::mem::replace(&mut known.bar, on) != on);
        if changed {
            lay_out(app);
        }
    });
}

/// The person pressed the button in the page. It only shows the row.
pub(crate) fn show_from(page: &Webview) {
    on_main(page, |page| {
        let app = page.app_handle();
        // With the row on the screen there is no such button, and the page must not take the keyboard from the row.
        let folded = app.state::<Tabs>().state().fold.folded;
        if folded && front(app).is_some_and(|front| front.label() == page.label()) {
            choose(app, false);
        }
    });
}

/// The person hides or shows the row.
pub(super) fn choose(app: &AppHandle, hidden: bool) {
    app.state::<Tabs>().state().fold.chosen = hidden;
    window::keep_row_hidden(app, hidden);
    lay_out(app);
    // The button had the focus after a press from the keyboard.
    front(app).iter().for_each(super::focus);
}
