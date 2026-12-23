//! The macOS menu bar. Predefined items keep their AppKit actions.

use std::sync::{Mutex, PoisonError};

use tauri::menu::{AboutMetadata, HELP_SUBMENU_ID, MenuBuilder, MenuItem, Submenu, SubmenuBuilder, WINDOW_SUBMENU_ID};
use tauri::{AppHandle, Manager, WebviewWindow, WindowEvent, Wry};

use crate::switcher;

const PROJECTS: &str = "collab-menu-projects";
const PREVIOUS: &str = "collab-menu-previous-project";
const HELP: &str = "collab-menu-help";
const RELEASES: &str = "collab-menu-releases";

pub(crate) fn setup(app: &AppHandle) -> tauri::Result<()> {
    let package = app.package_info();
    let bundle = &app.config().bundle;
    let about = AboutMetadata {
        name: Some(package.name.clone()),
        version: Some(package.version.to_string()),
        copyright: bundle.copyright.clone(),
        authors: bundle.publisher.clone().map(|publisher| vec![publisher]),
        ..Default::default()
    };
    let check = crate::update::menu::item(app)?;
    let application = SubmenuBuilder::new(app, &package.name)
        .about(Some(about))
        .item(&check)
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .quit()
        .build()?;
    let file = SubmenuBuilder::new(app, "File").close_window().build()?;
    let edit = SubmenuBuilder::new(app, "Edit").undo().redo().separator().cut().copy().paste().select_all().build()?;
    let view = SubmenuBuilder::new(app, "View").fullscreen_with_text("Enter Full Screen").build()?;
    let projects = MenuItem::with_id(app, PROJECTS, "Projects", true, None::<&str>)?;
    let previous = MenuItem::with_id(app, PREVIOUS, "Previous Project", false, Some("Cmd+Shift+P"))?;
    // Keep registration for AppKit's window placement actions.
    let window = SubmenuBuilder::with_id(app, WINDOW_SUBMENU_ID, "Window")
        .item(&previous)
        .separator()
        .minimize()
        .maximize_with_text("Zoom")
        .separator()
        .item(&projects)
        .separator()
        .bring_all_to_front()
        .build()?;
    let documentation = MenuItem::with_id(app, HELP, "Collab Help", true, Some("CmdOrCtrl+Shift+/"))?;
    let releases = MenuItem::with_id(app, RELEASES, "What's New in Collab?", true, None::<&str>)?;
    // Tauri registers this ID with AppKit so the menu has a command search field.
    let help = SubmenuBuilder::with_id(app, HELP_SUBMENU_ID, "Help").item(&documentation).separator().item(&releases).build()?;
    app.set_menu(MenuBuilder::new(app).items(&[&application, &file, &edit, &view, &window, &help]).build()?)?;
    app.manage(WindowMenu { window, previous, shown: Mutex::default(), history: Mutex::default() });
    app.on_menu_event(|app, event| {
        let result = match event.id().as_ref() {
            PROJECTS => return crate::show_project(app, Ok(None)),
            PREVIOUS => return previous_project(app),
            HELP => crate::files::collab_help(),
            RELEASES => crate::files::collab_releases(),
            _ => return,
        };
        if let Err(error) = result {
            eprintln!("Could not open Collab Help in the browser: {error}");
        }
    });
    Ok(())
}

struct WindowMenu {
    window: Submenu<Wry>,
    previous: MenuItem<Wry>,
    shown: Mutex<Vec<(String, String)>>,
    history: Mutex<Vec<String>>,
}

pub(crate) fn refresh(app: &AppHandle, rows: &[(String, String)]) -> tauri::Result<()> {
    let Some(menu) = app.try_state::<WindowMenu>() else { return Ok(()) };
    let mut shown = menu.shown.lock().unwrap_or_else(PoisonError::into_inner);
    if shown.as_slice() == rows {
        return Ok(());
    }
    // Keep the Collab rows at the start. AppKit can add its own items among the placement actions.
    while !shown.is_empty() {
        menu.window.remove_at(0)?;
        shown.remove(0);
    }
    for (index, (label, text)) in rows.iter().enumerate() {
        let key = (index < 9).then(|| format!("Cmd+{}", index + 1));
        menu.window.insert(&MenuItem::with_id(app, switcher::row_id(label), text, true, key.as_deref())?, index)?;
        shown.push((label.clone(), text.clone()));
    }
    menu.previous.set_enabled(rows.len() > 1)
}

pub(crate) fn watch_focus(window: &WebviewWindow) {
    let app = window.app_handle().clone();
    let label = window.label().to_owned();
    window.on_window_event(move |event| {
        if let Some(menu) = app.try_state::<WindowMenu>() {
            match event {
                WindowEvent::Focused(true) => {
                    let mut history = menu.history.lock().unwrap_or_else(PoisonError::into_inner);
                    if history.first() != Some(&label) {
                        history.retain(|seen| seen != &label);
                        history.insert(0, label.clone());
                    }
                }
                WindowEvent::Destroyed => menu.history.lock().unwrap_or_else(PoisonError::into_inner).retain(|seen| seen != &label),
                _ => {}
            }
        }
    });
}

fn previous_project(app: &AppHandle) {
    let menu = app.state::<WindowMenu>();
    let label = {
        let history = menu.history.lock().unwrap_or_else(PoisonError::into_inner);
        let shown = menu.shown.lock().unwrap_or_else(PoisonError::into_inner);
        history
            .iter()
            .filter(|label| shown.iter().any(|(open, _)| open == *label))
            .find(|label| app.get_webview_window(label).is_some_and(|window| !window.is_focused().unwrap_or(true)))
            .cloned()
    };
    if let Some(label) = label
        && let Err(error) = switcher::raise(app, &label)
    {
        eprintln!("Could not raise the previous Collab project: {error}");
    }
}
