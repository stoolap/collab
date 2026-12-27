//! App-owned rows for menus that switch between open projects.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::{AppHandle, LogicalPosition, Manager, Webview};

use crate::{console, notices::Notifications, projects::Projects, recent, remote, tabs, transport};

const ROW: &str = "switcher-row:";
const PROJECTS: &str = "switcher-projects";
const OPEN: &str = "switcher-open";
const SSH: &str = "switcher-ssh";
const TERMINAL: &str = "switcher-terminal";

#[derive(Default)]
pub(crate) struct Switcher(AtomicBool);

pub(crate) fn row_id(label: &str) -> String {
    format!("{ROW}{label}")
}

/// The menu of every open project, for the tab row only. It opens below the row, `left` from its start.
#[tauri::command]
pub(crate) fn tab_menu(window: Webview, left: f64) -> Result<(), &'static str> {
    tabs::authorize(&window)?;
    let row = window.clone();
    // The menu holds its turn until it closes, so it is not inside the row's own command.
    tabs::later(window.app_handle(), move |_| {
        if let Err(error) = show(&row, Some(LogicalPosition::new(left, tabs::HEIGHT)), menu) {
            eprintln!("Could not show the Collab project menu: {error}");
        }
    });
    Ok(())
}

/// Show a menu at `place` in the window, or at the pointer, and return when it closed. There is one at a time.
pub(crate) fn show(page: &Webview, place: Option<LogicalPosition<f64>>, menu: impl FnOnce(&AppHandle) -> tauri::Result<Menu<tauri::Wry>>) -> tauri::Result<()> {
    let showing = page.state::<Switcher>();
    if page.state::<Projects>().quitting() || showing.0.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    let result = menu(page.app_handle()).and_then(|menu| match place {
        Some(place) => page.window().popup_menu_at(&menu, place),
        None => page.window().popup_menu(&menu),
    });
    showing.0.store(false, Ordering::Relaxed);
    result
}

pub(crate) fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    let rows = rows(app);
    let front = tabs::front(app);
    for (label, text) in &rows {
        let id = row_id(label);
        if front.as_ref().is_some_and(|front| front.label() == label) {
            menu.append(&CheckMenuItem::with_id(app, id, text, true, true, None::<&str>)?)?;
        } else {
            menu.append(&MenuItem::with_id(app, id, text, true, None::<&str>)?)?;
        }
    }
    if !rows.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    for (id, text) in [(PROJECTS, "Projects…"), (OPEN, "Open Project…"), (SSH, "Connect over SSH…")] {
        menu.append(&MenuItem::with_id(app, id, text, true, None::<&str>)?)?;
    }
    if let Some(text) = terminal_row() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        menu.append(&MenuItem::with_id(app, TERMINAL, text, true, None::<&str>)?)?;
    }
    Ok(menu)
}

fn terminal_row() -> Option<&'static str> {
    // A menu that opens in a page shows no key of its own on Linux.
    let text = if cfg!(target_os = "macos") { "New Terminal" } else { "New Terminal (Ctrl+Shift+T)" };
    console::HERE.then_some(text)
}

pub(crate) fn selected(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        PROJECTS => crate::show_projects(app),
        OPEN => transport::open_start_action(app, transport::StartAction::OpenProject),
        SSH => transport::open_start_action(app, transport::StartAction::ConnectSsh),
        TERMINAL => console::new_tab(app),
        id if console::selected(app, id) => {}
        id => {
            if let Some(label) = id.strip_prefix(ROW) {
                raise(app, label);
            }
        }
    }
}

/// The open projects in the order of the tab row, then the running ones without a tab.
pub(crate) fn rows(app: &AppHandle) -> Vec<(String, String)> {
    let projects = app.state::<Projects>();
    let local = projects.claimed().into_iter().filter_map(|(_, label)| {
        let (_, active) = transport::live_project(app, &label)?;
        let name = projects.project_name(&label)?;
        Some((label, menu_text(&name, &active.status_text())))
    });
    let address = projects.open_addresses().into_iter().filter_map(|label| {
        let title = tabs::title(&tabs::page(app, &label)?).ok()?;
        let status = recent::remote_status(Notifications::page_waiting(app, &label), "Open");
        Some((label, menu_text(&title, &status)))
    });
    let ssh = remote::open_windows(app).into_iter().filter_map(|(label, name, status)| {
        tabs::page(app, &label)?;
        let status = recent::remote_status(Notifications::page_waiting(app, &label), status);
        Some((label, menu_text(&name, &status)))
    });
    let mut rows: Vec<_> = local.chain(address).chain(ssh).collect();
    by_place(&mut rows, &tabs::order(app));
    rows
}

fn menu_text(title: &str, status: &str) -> String {
    format!("{} — {status}", item_text(title))
}

/// A name as a menu item shows it. A single `&` would mark a key.
pub(crate) fn item_text(name: &str) -> String {
    collab::text::plain(name, 512).replace('\n', " ").replace('&', "&&")
}

fn by_place(rows: &mut [(String, String)], order: &[String]) {
    // Projects assigns the number before it creates a local or remote page.
    let opened = |label: &str| label.rsplit_once('-').and_then(|(_, number)| number.parse::<u64>().ok()).unwrap_or(u64::MAX);
    rows.sort_unstable_by_key(|(label, _)| (order.iter().position(|tab| tab == label).unwrap_or(usize::MAX), opened(label)));
}

pub(crate) fn raise(app: &AppHandle, label: &str) {
    let projects = app.state::<Projects>();
    if !projects.quitting()
        && let Some(window) = tabs::page(app, label)
        && (transport::live_project(app, label).is_some()
            || projects.open_addresses().iter().any(|address| address == label)
            || remote::open_windows(app).iter().any(|(remote, _, _)| remote == label))
    {
        tabs::raise(&window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_follow_the_tabs_and_a_project_without_a_tab_goes_last() {
        let mut rows = ["address-10", "project-5", "address-3", "project-4"].map(|label| (label.to_owned(), "Open".to_owned()));
        by_place(&mut rows, &["project-5", "list-1", "address-3"].map(String::from));
        assert_eq!(rows.each_ref().map(|row| row.0.as_str()), ["project-5", "address-3", "project-4", "address-10"]);
        rows[0].1 = "2 waiting".into();
        by_place(&mut rows, &[]);
        assert_eq!(rows.each_ref().map(|row| row.0.as_str()), ["address-3", "project-4", "project-5", "address-10"]);
    }

    /// The window trial has to pass on Windows first.
    #[test]
    fn the_menu_offers_a_terminal_except_on_windows() {
        assert_eq!(terminal_row().is_some(), cfg!(unix));
    }

    #[test]
    fn a_window_title_cannot_add_a_mnemonic_or_change_direction() {
        assert_eq!(menu_text("one &\"two\n\u{202e}three", "Open"), "one &&\"two three — Open");
        assert_eq!(menu_text(&"a".repeat(600), "Open"), menu_text(&"a".repeat(512), "Open"));
    }
}
