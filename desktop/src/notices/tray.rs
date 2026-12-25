//! The Collab item in the Windows tray and the macOS menu bar.

use std::sync::{Mutex, PoisonError};

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
#[cfg(windows)]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use super::logo;
use crate::{projects::Projects, switcher};

const TRAY: &str = "collab";
const SHOW: &str = "collab-tray-show";
const QUIT: &str = "collab-tray-quit";

struct Tray {
    menu: Menu<Wry>,
    /// The window label and the text of each project above the separator.
    projects: Mutex<Vec<(String, String)>>,
}

pub(super) fn setup(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, SHOW, "Open Collab", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit Collab", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let tray = TrayIconBuilder::with_id(TRAY)
        .icon(icon(app, false)?)
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip("Collab")
        .menu(&menu)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(|app, event| match event.id().as_ref() {
            SHOW => crate::show_window(app),
            QUIT => Projects::quit(app),
            label => switcher::raise(app, label),
        });
    #[cfg(windows)]
    let tray = tray.on_tray_icon_event(|tray, event| {
        if matches!(event, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
            crate::show_window(tray.app_handle());
        }
    });
    tray.build(app)?;
    app.manage(Tray { menu, projects: Mutex::default() });
    Ok(())
}

pub(super) fn refresh(app: &AppHandle, projects: Vec<(String, String)>) {
    let Some(tray) = app.try_state::<Tray>() else { return };
    if let Err(error) = tray.refresh(app, projects) {
        eprintln!("Could not update the Collab tray menu: {error}");
    }
}

impl Tray {
    /// Change the menu in place: replacing it closes the one the person has open.
    fn refresh(&self, app: &AppHandle, projects: Vec<(String, String)>) -> tauri::Result<()> {
        let mut shown = self.projects.lock().unwrap_or_else(PoisonError::into_inner);
        if *shown == projects {
            return Ok(());
        }
        if !shown.is_empty() {
            for _ in 0..=shown.len() {
                self.menu.remove_at(0)?;
            }
            shown.clear();
        }
        if !projects.is_empty() {
            self.menu.prepend(&PredefinedMenuItem::separator(app)?)?;
            for (index, (label, text)) in projects.iter().enumerate() {
                self.menu.insert(&MenuItem::with_id(app, label, text, true, None::<&str>)?, index)?;
            }
        }
        *shown = projects;
        Ok(())
    }
}

pub(super) fn badge(app: &AppHandle, count: usize) -> tauri::Result<()> {
    if let Some(tray) = app.tray_by_id(TRAY) {
        let label = match count {
            0 => "Collab".into(),
            1 => "Collab — 1 item waiting".into(),
            _ => format!("Collab — {count} items waiting"),
        };
        tray.set_icon_with_as_template(Some(icon(app, count > 0)?), cfg!(target_os = "macos"))?;
        tray.set_tooltip(Some(label))?;
    }
    Ok(())
}

/// The window's icon is the 256 px entry of `icon.ico`. Windows would shrink it, so draw the tray's own size.
#[cfg(windows)]
fn icon(app: &AppHandle, waiting: bool) -> tauri::Result<Image<'static>> {
    let scale = app.primary_monitor()?.map_or(1.0, |monitor| monitor.scale_factor());
    Ok(logo::colored((16.0 * scale).round() as u32, waiting))
}

#[cfg(target_os = "macos")]
fn icon(_: &AppHandle, waiting: bool) -> tauri::Result<Image<'static>> {
    Ok(logo::template(waiting))
}
