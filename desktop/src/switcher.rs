//! App-owned rows for menus that switch between open windows.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::{projects::Projects, remote, transport};

const ROW: &str = "switcher-row:";
const PROJECTS: &str = "switcher-projects";
const OPEN: &str = "switcher-open";
const SSH: &str = "switcher-ssh";

#[derive(Default)]
pub(crate) struct Switcher(AtomicBool);

pub(crate) fn row_id(label: &str) -> String {
    format!("{ROW}{label}")
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn showing(window: &WebviewWindow) -> bool {
    window.state::<Switcher>().0.load(Ordering::Relaxed)
}

#[tauri::command]
pub(crate) fn project_switcher(window: WebviewWindow) -> Result<(), String> {
    transport::authorize(&window)?;
    let ui = window.clone();
    window
        .run_on_main_thread(move || {
            if transport::authorize(&ui).is_ok()
                && ui.state::<Projects>().project_name(ui.label()).is_some()
                && let Err(error) = popup(&ui)
            {
                eprintln!("Could not show the Collab project menu: {error}");
            }
        })
        .map_err(|error| error.to_string())
}

fn popup(window: &WebviewWindow) -> tauri::Result<()> {
    let showing = window.state::<Switcher>();
    if window.state::<Projects>().quitting() || showing.0.swap(true, Ordering::Relaxed) {
        return Ok(());
    }
    let result = menu(window).and_then(|menu| window.popup_menu(&menu));
    showing.0.store(false, Ordering::Relaxed);
    result
}

fn menu(window: &WebviewWindow) -> tauri::Result<Menu<tauri::Wry>> {
    let app = window.app_handle();
    let menu = Menu::new(app)?;
    let rows = rows(app);
    for (label, text) in &rows {
        let id = row_id(label);
        if label == window.label() {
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
    Ok(menu)
}

pub(crate) fn selected(app: &AppHandle, event: MenuEvent) {
    match event.id().as_ref() {
        PROJECTS => crate::show_project(app, Ok(None)),
        OPEN => transport::open_start_action(app, transport::StartAction::OpenProject),
        SSH => transport::open_start_action(app, transport::StartAction::ConnectSsh),
        id => {
            if let Some(label) = id.strip_prefix(ROW)
                && let Err(error) = raise(app, label)
            {
                eprintln!("Could not raise the Collab window: {error}");
            }
        }
    }
}

pub(crate) fn rows(app: &AppHandle) -> Vec<(String, String)> {
    let projects = app.state::<Projects>();
    let local = projects.claimed().into_iter().filter_map(|(_, label)| {
        let (_, active) = transport::live_project(app, &label)?;
        let name = projects.project_name(&label)?;
        Some((label, menu_text(&name, &active.status_text())))
    });
    let address = projects.open_addresses().into_iter().filter_map(|label| {
        let title = app.get_webview_window(&label)?.title().ok()?;
        Some((label, menu_text(&title, "Open")))
    });
    let ssh = remote::open_windows(app).into_iter().filter_map(|(label, name, status)| {
        app.get_webview_window(&label)?;
        Some((label, menu_text(&name, status)))
    });
    let mut rows: Vec<_> = local.chain(address).chain(ssh).collect();
    by_opening(&mut rows);
    rows
}

fn menu_text(title: &str, status: &str) -> String {
    let title = collab::text::plain(title, 512).replace('\n', " ").replace('&', "&&");
    format!("{title} — {status}")
}

fn by_opening(rows: &mut [(String, String)]) {
    // Projects assigns the sequence before it creates a local or remote window.
    rows.sort_unstable_by_key(|(label, _)| label.rsplit_once('-').and_then(|(_, number)| number.parse::<u64>().ok()).unwrap_or(u64::MAX));
}

pub(crate) fn raise(app: &AppHandle, label: &str) -> tauri::Result<()> {
    let projects = app.state::<Projects>();
    if !projects.quitting()
        && let Some(window) = app.get_webview_window(label)
        && (transport::live_project(app, label).is_some()
            || projects.open_addresses().iter().any(|address| address == label)
            || remote::open_windows(app).iter().any(|(remote, _, _)| remote == label))
    {
        projects.focus(&window)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_text_does_not_reorder_the_open_windows() {
        let mut rows =
            [("address-10", "Connected"), ("project-5", "2 waiting"), ("address-3", "Open")].map(|(label, text)| (label.to_owned(), text.to_owned()));
        by_opening(&mut rows);
        assert_eq!(rows.each_ref().map(|row| row.0.as_str()), ["address-3", "project-5", "address-10"]);
        rows[1].1 = "Running".into();
        by_opening(&mut rows);
        assert_eq!(rows.each_ref().map(|row| row.0.as_str()), ["address-3", "project-5", "address-10"]);
    }

    #[test]
    fn a_window_title_cannot_add_a_mnemonic_or_change_direction() {
        assert_eq!(menu_text("one &\"two\n\u{202e}three", "Open"), "one &&\"two three — Open");
        assert_eq!(menu_text(&"a".repeat(600), "Open"), menu_text(&"a".repeat(512), "Open"));
    }
}
