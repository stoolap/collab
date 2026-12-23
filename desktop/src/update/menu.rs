use tauri::menu::MenuItem;
use tauri::{AppHandle, Manager};

use super::{Action, Updates};
use crate::projects::Projects;

const CHECK: &str = "check-for-updates";

struct CheckItem(MenuItem<tauri::Wry>);

pub fn item(app: &AppHandle) -> tauri::Result<MenuItem<tauri::Wry>> {
    let item = MenuItem::with_id(app, CHECK, "Check for Updates…", can_check(app), None::<&str>)?;
    app.manage(CheckItem(item.clone()));
    app.on_menu_event(|app, event| {
        if event.id().as_ref() == CHECK && can_check(app) {
            crate::tabs::later(app, |app| match app.state::<Projects>().open(app, Ok(None)) {
                Ok(_) => Updates::act(app, Action::Check),
                Err(error) => eprintln!("Could not open the Collab Projects tab: {error}"),
            });
        }
    });
    Ok(item)
}

pub fn refresh(app: &AppHandle) {
    if let Some(item) = app.try_state::<CheckItem>()
        && let Err(error) = item.0.set_enabled(can_check(app))
    {
        eprintln!("Could not update the Collab menu: {error}");
    }
}

fn can_check(app: &AppHandle) -> bool {
    app.state::<Updates>().view().actions.contains(&Action::Check)
}
