//! The person can hide the tab row. The page in front then has the whole window, and it draws the button
//! that shows the row again. On macOS and Windows it also leaves room for the window's buttons, so each page
//! gets its values first and the row hides only after the page has them.

use tauri::{AppHandle, Manager, Webview, Window};

use super::{HEIGHT, Page, State, Tabs, front, lay_out, on_main, window};

#[derive(Default)]
pub(super) struct Fold {
    /// What the person chose, for every page.
    chosen: bool,
    /// Whether the row is hidden now. A page that cannot show the row again keeps it.
    folded: bool,
    /// The window leaves fullscreen: it is in it until the animation ends, and then its buttons are there at once.
    leaves_fullscreen: bool,
}

/// What a page last got about the row.
#[derive(Default)]
pub(super) struct Told {
    /// The room for the window's buttons while the row is hidden, at its left on macOS and at its right on Windows.
    hidden: Option<u8>,
    /// The room that it surely leaves by now.
    has: Option<u8>,
    /// An answer to earlier values, also of an earlier document, has another turn.
    turn: u64,
}

impl Page {
    /// Whether it has a member bar on the screen, which has the button.
    pub(super) fn can_fold(&self) -> bool {
        self.bar && !self.marks.is_lost()
    }
}

impl State {
    /// Whether the button in the row works.
    pub(super) fn can_fold(&self) -> bool {
        self.front.as_ref().and_then(|front| self.pages.get(front)).is_some_and(Page::can_fold)
    }

    /// Decide whether the row is hidden. Return whether it changed.
    fn fold(&mut self, room: u8) -> bool {
        let ready = |page: &Page| page.can_fold() && page.told.has >= Some(room);
        let folded = self.fold.chosen && self.front.as_ref().and_then(|front| self.pages.get(front)).is_some_and(ready);
        std::mem::replace(&mut self.fold.folded, folded) != folded
    }

    /// The pages that need other values, with the turn of each. A page behind gets them too, so the row does not come back for it.
    fn untold(&mut self, room: u8) -> Vec<(String, Option<u8>, u64)> {
        let chosen = self.fold.chosen;
        let tell = |(label, page): (&String, &mut Page)| {
            let hidden = (chosen && page.can_fold()).then_some(room);
            (page.told.hidden != hidden).then(|| {
                page.told = Told { hidden, has: page.told.has.min(hidden), turn: page.told.turn + 1 };
                (label.clone(), hidden, page.told.turn)
            })
        };
        self.pages.iter_mut().filter_map(tell).collect()
    }

    /// The page draws the values of `turn`. Return false for a late answer.
    fn answer(&mut self, label: &str, turn: u64) -> bool {
        let page = self.pages.get_mut(label).filter(|page| page.told.turn == turn);
        page.map(|page| page.told.has = page.told.hidden).is_some()
    }
}

/// The room for the window's buttons. On macOS the first button of the row is as far to the right as the button of the page.
fn room(app: &AppHandle, window: &Window) -> u8 {
    let buttons = || app.state::<Tabs>().state().fold.leaves_fullscreen || !window.is_fullscreen().unwrap_or(false);
    if cfg!(windows) {
        super::buttons::WIDTH
    } else if cfg!(target_os = "macos") && buttons() {
        88
    } else {
        0
    }
}

/// The height that the row takes.
pub(super) fn row_height(app: &AppHandle) -> f64 {
    if app.state::<Tabs>().state().fold.folded { 0.0 } else { HEIGHT }
}

/// Decide whether the row is hidden. Return whether it changed.
pub(super) fn update(app: &AppHandle, window: &Window) -> bool {
    let room = room(app, window);
    app.state::<Tabs>().state().fold(room)
}

/// Tell the pages what changed for them. Call it after the row is in its place. They learn nothing else about the row.
pub(super) fn tell(app: &AppHandle, window: &Window) {
    let room = room(app, window);
    let pages = app.state::<Tabs>().state().untold(room);
    for (label, hidden, turn) in pages {
        let Some(page) = super::page(app, &label) else { continue };
        let Some(room) = hidden else {
            let _ = page.eval(
                "document.documentElement?.removeAttribute('data-tabs-hidden');for (const room of ['--cb-window-controls', '--cb-window-controls-right']) document.documentElement?.style.removeProperty(room)",
            );
            continue;
        };
        // The page answers with `drawn`. Without an answer the row stays.
        let (left, right) = if cfg!(windows) { (0, room) } else { (room, 0) };
        let _ = page.eval(format!("window.__collabHideTabs?.({left},{turn},{right})"));
    }
}

/// The animation out of fullscreen starts or is over. At its start only the pages change: a hidden row stays hidden.
#[cfg(target_os = "macos")]
pub(super) fn leaves_fullscreen(app: &AppHandle, window: &Window, starts: bool) {
    app.state::<Tabs>().state().fold.leaves_fullscreen = starts;
    if starts {
        tell(app, window);
    }
}

/// The values of `turn` are on the screen. Before that the window's buttons would stand over the content for a moment.
pub(crate) fn drawn(page: &Webview, turn: u64) {
    on_main(page, move |page| {
        let app = page.app_handle();
        let known = app.state::<Tabs>().state().answer(page.label(), turn);
        if known {
            lay_out(app);
        }
    });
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

/// Whether the page is in front with the row hidden, so that its bar acts for the window.
pub(crate) fn has_window(page: &Webview) -> bool {
    let folded = page.state::<Tabs>().state().fold.folded;
    folded && front(page.app_handle()).is_some_and(|front| front.label() == page.label())
}

/// The person pressed the button in the page. It only shows the row.
pub(crate) fn show_from(page: &Webview) {
    on_main(page, |page| {
        // With the row on the screen there is no such button, and the page must not take the keyboard from the row.
        if has_window(page) {
            choose(page.app_handle(), false);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_hides_only_after_the_page_in_front_has_its_room() {
        let page = |bar| Page { title: String::new(), marks: Default::default(), bar, told: Told::default() };
        let mut state = State {
            pages: [("a".to_owned(), page(true)), ("b".to_owned(), page(true)), ("old".to_owned(), page(false))].into(),
            front: Some("a".into()),
            ..State::default()
        };
        assert!(!state.fold(88) && state.untold(88).is_empty(), "nobody hid it");

        state.fold.chosen = true;
        assert!(!state.fold(88));
        let mut told = state.untold(88);
        told.sort();
        assert_eq!(told, [("a".into(), Some(88), 1), ("b".into(), Some(88), 1)]);
        assert!(!state.fold(88) && state.untold(88).is_empty(), "it waits for the answer");
        assert!(state.answer("a", 1) && state.fold(88) && state.fold.folded);

        // A page behind gives its answer by itself, and a page without a bar never does.
        state.front = Some("b".into());
        assert!(state.fold(88) && !state.fold.folded);
        assert!(state.answer("b", 1) && state.fold(88) && state.fold.folded);
        state.front = Some("old".into());
        assert!(state.fold(88) && !state.fold.folded);

        // The new document has no values, and the answer of the old one comes late.
        state.front = Some("a".into());
        assert!(state.fold(88) && state.fold.folded);
        state.pages.get_mut("a").unwrap().bar = false;
        assert!(state.fold(88) && !state.fold.folded);
        assert_eq!(state.untold(88), [("a".into(), None, 2)]);
        state.pages.get_mut("a").unwrap().bar = true;
        assert_eq!(state.untold(88), [("a".into(), Some(88), 3)]);
        assert!(!state.answer("a", 1) && !state.fold(88), "a late answer");
        assert!(state.answer("a", 3) && state.fold(88) && state.fold.folded);

        // The window's buttons go with fullscreen, and the page needs its room before they come back.
        assert!(!state.fold(0));
        assert!(state.untold(0).contains(&("a".into(), Some(0), 4)) && !state.fold(0));
        assert!(state.answer("a", 4) && !state.fold(0) && state.fold.folded);
        assert!(state.fold(88) && !state.fold.folded);
        assert!(state.untold(88).contains(&("a".into(), Some(88), 5)) && !state.fold(88));
        assert!(state.answer("a", 5) && state.fold(88) && state.fold.folded);

        assert!(!state.answer("closed", 1));
    }
}
