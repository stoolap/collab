//! The macOS menu bar. Predefined items keep their AppKit actions.

use std::sync::{Mutex, PoisonError};

use objc2::{MainThreadMarker, sel};
use objc2_app_kit::NSApplication;
use tauri::menu::{AboutMetadata, HELP_SUBMENU_ID, MenuBuilder, MenuItem, Submenu, SubmenuBuilder, WINDOW_SUBMENU_ID};
use tauri::{AppHandle, Manager, Webview, Wry};

use crate::lifecycle::{DialogChoice, STOP_DETAIL, close_dialog};
use crate::projects::Projects;
use crate::recent::{Active, Status};
use crate::tabs::keys::Shortcut;
use crate::transport::{self, StartAction};
use crate::{switcher, tabs};

const PROJECTS: &str = "collab-menu-projects";
const PREVIOUS: &str = "collab-menu-previous-project";
const PREVIOUS_TAB: &str = "collab-menu-previous-tab";
const NEXT_TAB: &str = "collab-menu-next-tab";
const HELP: &str = "collab-menu-help";
const RELEASES: &str = "collab-menu-releases";
const OPEN_FOLDER: &str = "collab-menu-open-folder";
const OPEN_ADDRESS: &str = "collab-menu-open-address";
const CONNECT_SSH: &str = "collab-menu-connect-ssh";
const CLOSE_TAB: &str = "collab-menu-close-tab";
const CLOSE_WINDOW: &str = "collab-menu-close-window";
const STOP: &str = "collab-menu-stop-project";
const UNDO: &str = "collab-menu-undo";
const REDO: &str = "collab-menu-redo";
const SELECT_ALL: &str = "collab-menu-select-all";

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
    let open_folder = MenuItem::with_id(app, OPEN_FOLDER, "Open Folder…", true, Some("Cmd+O"))?;
    let open_address = MenuItem::with_id(app, OPEN_ADDRESS, "Open Address…", true, None::<&str>)?;
    let connect_ssh = MenuItem::with_id(app, CONNECT_SSH, "Connect over SSH…", true, None::<&str>)?;
    let stop = MenuItem::with_id(app, STOP, "Stop Project…", false, None::<&str>)?;
    let close_tab = MenuItem::with_id(app, CLOSE_TAB, "Close Tab", true, Some("Cmd+W"))?;
    let close_window = MenuItem::with_id(app, CLOSE_WINDOW, "Close Window", true, Some("Cmd+Shift+W"))?;
    let file =
        SubmenuBuilder::new(app, "File").items(&[&open_folder, &open_address, &connect_ssh]).separator().items(&[&close_tab, &close_window, &stop]).build()?;
    let undo = MenuItem::with_id(app, UNDO, "Undo", true, Some("Cmd+Z"))?;
    let redo = MenuItem::with_id(app, REDO, "Redo", true, Some("Cmd+Shift+Z"))?;
    let select_all = MenuItem::with_id(app, SELECT_ALL, "Select All", true, Some("Cmd+A"))?;
    let edit = SubmenuBuilder::new(app, "Edit").items(&[&undo, &redo]).separator().cut().copy().paste().item(&select_all).build()?;
    let view = SubmenuBuilder::new(app, "View").fullscreen_with_text("Enter Full Screen").build()?;
    let previous = MenuItem::with_id(app, PREVIOUS, "Previous Project", false, Some("Cmd+Shift+P"))?;
    let steps = [
        MenuItem::with_id(app, PREVIOUS_TAB, "Previous Tab", false, Some("Cmd+Shift+["))?,
        MenuItem::with_id(app, NEXT_TAB, "Next Tab", false, Some("Cmd+Shift+]"))?,
    ];
    // Keep registration for AppKit's window placement actions.
    let window = SubmenuBuilder::with_id(app, WINDOW_SUBMENU_ID, "Window")
        .items(&[&previous, &steps[0], &steps[1]])
        .separator()
        .minimize()
        .maximize_with_text("Zoom")
        .separator()
        .bring_all_to_front()
        .build()?;
    let documentation = MenuItem::with_id(app, HELP, "Collab Help", true, Some("CmdOrCtrl+Shift+/"))?;
    let releases = MenuItem::with_id(app, RELEASES, "What's New in Collab?", true, None::<&str>)?;
    // Tauri registers this ID with AppKit so the menu has a command search field.
    let help = SubmenuBuilder::with_id(app, HELP_SUBMENU_ID, "Help").item(&documentation).separator().item(&releases).build()?;
    app.set_menu(MenuBuilder::new(app).items(&[&application, &file, &edit, &view, &window, &help]).build()?)?;
    app.manage(WindowMenu { window, previous, steps, shown: Mutex::default(), history: Mutex::default() });
    app.manage(StopItem(stop));
    app.on_menu_event(|app, event| {
        let result = match event.id().as_ref() {
            PROJECTS => return crate::show_projects(app),
            CLOSE_TAB => return on_tabs(app, Shortcut::Close),
            CLOSE_WINDOW => {
                if front(app).is_some() {
                    app.state::<Projects>().close_window(app);
                }
                return;
            }
            PREVIOUS => return previous_project(app),
            PREVIOUS_TAB => return on_tabs(app, Shortcut::Previous),
            NEXT_TAB => return on_tabs(app, Shortcut::Next),
            OPEN_FOLDER => return transport::open_start_action(app, StartAction::OpenProject),
            OPEN_ADDRESS => return transport::open_start_action(app, StartAction::OpenAddress),
            CONNECT_SSH => return transport::open_start_action(app, StartAction::ConnectSsh),
            STOP => return confirm_stop(app),
            UNDO => return Edit::Undo.apply(app),
            REDO => return Edit::Redo.apply(app),
            SELECT_ALL => return Edit::SelectAll.apply(app),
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

fn on_tabs(app: &AppHandle, shortcut: Shortcut) {
    if front(app).is_some() {
        shortcut.run(app);
    }
}

struct StopItem(MenuItem<Wry>);

/// The tab in front, while the Collab window has the keyboard. A panel as About takes it.
fn front(app: &AppHandle) -> Option<Webview> {
    tabs::front(app).filter(|page| page.window().is_focused().unwrap_or(false))
}

enum Edit {
    Undo,
    Redo,
    SelectAll,
}

impl Edit {
    fn apply(self, app: &AppHandle) {
        let Some(main) = MainThreadMarker::new() else { return };
        let native = NSApplication::sharedApplication(main);
        let has_panel = native.modalWindow().is_some() || native.keyWindow().is_some_and(|key| key.attachedSheet().is_some());
        if !has_panel && let Some(page) = front(app) {
            let command = match self {
                Self::Undo => "undo",
                Self::Redo => "redo",
                Self::SelectAll => "selectAll",
            };
            let _ = page.eval(format!("({})({command:?})", include_str!("../edit-menu.js")));
        } else {
            let action = match self {
                Self::Undo => sel!(undo:),
                Self::Redo => sel!(redo:),
                Self::SelectAll => sel!(selectAll:),
            };
            // SAFETY: These are the predefined Edit menu selectors. AppKit finds their target in the active responder chain.
            unsafe { native.sendAction_to_from(action, None, None) };
        }
    }
}

/// The running project whose tab the person sees.
fn front_project(app: &AppHandle) -> Option<(Webview, Active)> {
    if app.state::<Projects>().quitting() {
        return None;
    }
    let front = front(app)?;
    let active = transport::workspace(&front)?.lifecycle.recent(&front)?;
    (active.state == Status::Running).then_some((front, active))
}

pub(crate) fn refresh_stop(app: &AppHandle) {
    if let Some(stop) = app.try_state::<StopItem>()
        && let Err(error) = stop.0.set_enabled(front_project(app).is_some())
    {
        eprintln!("Could not update Stop Project in the Collab File menu: {error}");
    }
}

fn confirm_stop(app: &AppHandle) {
    let projects = app.state::<Projects>();
    let Some((window, expected)) = front_project(app) else { return };
    let Some(name) = projects.project_name(window.label()) else { return };
    if !projects.begin_question(window.label()) {
        return;
    }
    let app = app.clone();
    close_dialog(&window, &format!("Stop {name}?"), STOP_DETAIL, &[DialogChoice::Stop], move |choice| {
        app.state::<Projects>().finish_question(&expected.label);
        if choice == DialogChoice::Stop {
            transport::stop_project(&app, expected);
        }
    });
}

struct WindowMenu {
    window: Submenu<Wry>,
    previous: MenuItem<Wry>,
    /// The previous and the next tab.
    steps: [MenuItem<Wry>; 2],
    shown: Mutex<Vec<Row>>,
    history: Mutex<Vec<String>>,
}

/// A row at the start of the Window menu.
#[derive(PartialEq, Eq)]
struct Row {
    id: String,
    text: String,
    /// The place of its tab. A project without a tab has none.
    tab: Option<usize>,
}

pub(crate) fn refresh(app: &AppHandle, rows: &[(String, String)]) -> tauri::Result<()> {
    refresh_stop(app);
    let Some(menu) = app.try_state::<WindowMenu>() else { return Ok(()) };
    let order = tabs::order(app);
    let place = |label: &str| order.iter().position(|tab| tab == label);
    let mut wanted: Vec<_> = rows.iter().map(|(label, text)| Row { id: switcher::row_id(label), text: text.clone(), tab: place(label) }).collect();
    let list = app.state::<Projects>().chooser(app).and_then(|list| place(list.label()));
    wanted.push(Row { id: PROJECTS.to_owned(), text: "Projects".to_owned(), tab: list });
    wanted.sort_by_key(|row| row.tab.unwrap_or(usize::MAX));
    let mut shown = menu.shown.lock().unwrap_or_else(PoisonError::into_inner);
    if *shown == wanted {
        return Ok(());
    }
    // Keep the Collab rows at the start. AppKit can add its own items among the placement actions.
    while !shown.is_empty() {
        menu.window.remove_at(0)?;
        shown.remove(0);
    }
    // Tauri cannot take a key from an item, so each change makes the rows again.
    for (index, row) in wanted.into_iter().enumerate() {
        let key = row.tab.filter(|place| *place < 9).map(|place| format!("Cmd+{}", place + 1));
        menu.window.insert(&MenuItem::with_id(app, &row.id, &row.text, true, key.as_deref())?, index)?;
        shown.push(row);
    }
    menu.steps.iter().try_for_each(|step| step.set_enabled(order.len() > 1))?;
    menu.previous.set_enabled(rows.len() > 1)
}

/// The tab `label` came to the front.
pub(crate) fn fronted(app: &AppHandle, label: &str) {
    if let Some(menu) = app.try_state::<WindowMenu>() {
        let mut history = menu.history.lock().unwrap_or_else(PoisonError::into_inner);
        history.retain(|seen| seen != label);
        history.insert(0, label.to_owned());
    }
    refresh_stop(app);
}

pub(crate) fn closed(app: &AppHandle, label: &str) {
    if let Some(menu) = app.try_state::<WindowMenu>() {
        menu.history.lock().unwrap_or_else(PoisonError::into_inner).retain(|seen| seen != label);
    }
}

fn previous_project(app: &AppHandle) {
    let menu = app.state::<WindowMenu>();
    let front = tabs::front(app);
    let label = {
        let history = menu.history.lock().unwrap_or_else(PoisonError::into_inner);
        let shown = menu.shown.lock().unwrap_or_else(PoisonError::into_inner);
        history
            .iter()
            .filter(|label| front.as_ref().is_none_or(|front| front.label() != label.as_str()))
            .find(|label| shown.iter().any(|row| row.id == switcher::row_id(label)))
            .cloned()
    };
    if let Some(label) = label {
        switcher::raise(app, &label);
    }
}
