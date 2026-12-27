//! The File menu of the macOS menu bar. The tests build it on Linux too.

use std::sync::{Mutex, PoisonError};

use tauri::menu::{MenuItem, PredefinedMenuItem, Submenu, SubmenuBuilder};
use tauri::{AppHandle, Manager, Wry};

use crate::address::saved::readable;
use crate::recent::{self, MenuRow, Target};
use crate::transport::{self, StartAction};
use crate::{address, console, remote, switcher};

const NEW_TAB: &str = "collab-menu-new-tab";
const NEW_TERMINAL: &str = "collab-menu-new-terminal";
const OPEN_FOLDER: &str = "collab-menu-open-folder";
const OPEN_ADDRESS: &str = "collab-menu-open-address";
const CONNECT_SSH: &str = "collab-menu-connect-ssh";
const RECENT: &str = "collab-menu-recent:";
pub(crate) const CLOSE_TAB: &str = "collab-menu-close-tab";
pub(crate) const CLOSE_WINDOW: &str = "collab-menu-close-window";
pub(crate) const STOP: &str = "collab-menu-stop-project";

struct OpenRecent {
    menu: Submenu<Wry>,
    shown: Mutex<Vec<MenuRow>>,
}

/// The menu and its `Stop Project…` item.
pub(crate) fn build(app: &AppHandle) -> tauri::Result<(Submenu<Wry>, MenuItem<Wry>)> {
    let item = |id, text, enabled, key: Option<&str>| MenuItem::with_id(app, id, text, enabled, key);
    let recent = SubmenuBuilder::new(app, "Open Recent").enabled(false).build()?;
    let stop = item(STOP, "Stop Project…", false, None)?;
    let mut file = SubmenuBuilder::new(app, "File").item(&item(NEW_TAB, "New Tab", true, Some("Cmd+N"))?);
    if console::HERE {
        file = file.item(&item(NEW_TERMINAL, "New Terminal", true, Some("Cmd+T"))?);
    }
    let file = file
        .items(&[
            &item(OPEN_FOLDER, "Open Folder…", true, Some("Cmd+O"))?,
            &item(OPEN_ADDRESS, "Open Address…", true, None)?,
            &item(CONNECT_SSH, "Connect over SSH…", true, None)?,
            &recent,
        ])
        .separator()
        .items(&[&item(CLOSE_TAB, "Close Tab", true, Some("Cmd+W"))?, &item(CLOSE_WINDOW, "Close Window", true, Some("Cmd+Shift+W"))?, &stop])
        .build()?;
    app.manage(OpenRecent { menu: recent, shown: Mutex::default() });
    Ok((file, stop))
}

/// Give `Open Recent` the saved rows of the start list. Call it on the main thread.
pub(crate) fn refresh(app: &AppHandle) -> tauri::Result<()> {
    let Some(recent) = app.try_state::<OpenRecent>() else { return Ok(()) };
    let groups = readable("SSH hosts", remote::saved::list);
    let addresses = readable("Collab addresses", address::saved::list);
    let wanted = recent::menu_rows(transport::recent_projects()?, groups, addresses, collab::platform::paths::user_home().as_deref());
    let mut shown = recent.shown.lock().unwrap_or_else(PoisonError::into_inner);
    if *shown == wanted {
        return Ok(());
    }
    // `shown` follows each step, so an error leaves it as the menu is.
    while !shown.is_empty() {
        recent.menu.remove_at(0)?;
        shown.remove(0);
    }
    for row in wanted {
        match &row {
            MenuRow::Heading(text) => recent.menu.append(&MenuItem::new(app, text, false, None::<&str>)?)?,
            MenuRow::Separator => recent.menu.append(&PredefinedMenuItem::separator(app)?)?,
            MenuRow::Open(target, text) => {
                recent.menu.append(&MenuItem::with_id(app, row_id(target), switcher::item_text(text), true, None::<&str>)?)?;
            }
        }
        shown.push(row);
    }
    recent.menu.set_enabled(!shown.is_empty())
}

/// The target names the row, so a list that changes under an open menu cannot open another one.
fn row_id(target: &Target) -> String {
    match target {
        Target::Project(root) => format!("{RECENT}project:{}", root.display()),
        Target::Address(address) => format!("{RECENT}address:{address}"),
        // Two groups can have the same text, so with the id.
        Target::Group(place) => format!("{RECENT}group:{}", serde_json::json!(place)),
    }
}

/// Return false for a row that belongs to the menu bar's own code.
pub(crate) fn selected(app: &AppHandle, id: &str) -> bool {
    match id {
        NEW_TAB => crate::show_projects(app),
        NEW_TERMINAL if console::HERE => console::new_tab(app),
        OPEN_FOLDER => transport::open_start_action(app, StartAction::OpenProject),
        OPEN_ADDRESS => transport::open_start_action(app, StartAction::OpenAddress),
        CONNECT_SSH => transport::open_start_action(app, StartAction::ConnectSsh),
        id if id.starts_with(RECENT) => {
            let recent = app.state::<OpenRecent>();
            let target = recent.shown.lock().unwrap_or_else(PoisonError::into_inner).iter().find_map(|row| match row {
                MenuRow::Open(target, _) if row_id(target) == id => Some(target.clone()),
                _ => None,
            });
            if let Some(target) = target {
                transport::open_recent(app, target);
            }
        }
        _ => return false,
    }
    true
}
