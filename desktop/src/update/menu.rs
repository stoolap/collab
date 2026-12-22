use tauri::menu::{MenuItem, MenuItemKind};
use tauri::{AppHandle, Manager};

use super::{Action, Updates};
use crate::projects::Projects;

const CHECK: &str = "check-for-updates";

struct CheckItem(MenuItem<tauri::Wry>);

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let missing = || std::io::Error::other("Missing the Collab application menu");
    let menu = app.menu().ok_or_else(missing)?;
    let Some(MenuItemKind::Submenu(application)) = menu.items()?.into_iter().next() else {
        return Err(missing().into());
    };
    let item = MenuItem::with_id(app, CHECK, "Check for Updates…", can_check(app), None::<&str>)?;
    application.insert(&item, 1)?;
    app.manage(CheckItem(item));
    app.on_menu_event(|app, event| {
        if event.id().as_ref() == CHECK && can_check(app) {
            match app.state::<Projects>().open(app, Ok(None)) {
                Ok(()) => Updates::act(app, Action::Check),
                Err(error) => eprintln!("Could not open the Collab start window: {error}"),
            }
        }
    });
    Ok(())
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
