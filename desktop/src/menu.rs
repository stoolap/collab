//! The macOS menu bar. Predefined items keep their AppKit actions.

use tauri::AppHandle;
use tauri::menu::{AboutMetadata, HELP_SUBMENU_ID, MenuBuilder, MenuItem, SubmenuBuilder, WINDOW_SUBMENU_ID};

const PROJECTS: &str = "collab-menu-projects";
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
    // Tauri registers this ID as the AppKit Window menu when it installs the menu bar.
    let window = SubmenuBuilder::with_id(app, WINDOW_SUBMENU_ID, "Window")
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
    app.on_menu_event(|app, event| {
        let result = match event.id().as_ref() {
            PROJECTS => return crate::show_project(app, Ok(None)),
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
