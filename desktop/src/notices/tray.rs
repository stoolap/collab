use std::io;

use tauri::AppHandle;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

const TRAY: &str = "collab";
const SHOW: &str = "collab-tray-show";
const QUIT: &str = "collab-tray-quit";

pub(super) fn setup(app: &AppHandle) -> tauri::Result<()> {
    let icon = app.default_window_icon().ok_or_else(|| io::Error::other("Missing Collab icon"))?;
    let show = MenuItem::with_id(app, SHOW, "Open Collab", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, QUIT, "Quit Collab", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    TrayIconBuilder::with_id(TRAY)
        .icon(icon.clone())
        .tooltip("Collab")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            SHOW => crate::show_project(app, Ok(None)),
            QUIT => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(event, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
                crate::show_project(tray.app_handle(), Ok(None));
            }
        })
        .build(app)?;
    Ok(())
}

pub(super) fn badge(app: &AppHandle, count: usize) -> tauri::Result<()> {
    if let Some(tray) = app.tray_by_id(TRAY)
        && let Some(icon) = app.default_window_icon()
    {
        let label = match count {
            0 => "Collab".into(),
            1 => "Collab — 1 item waiting".into(),
            _ => format!("Collab — {count} items waiting"),
        };
        tray.set_icon(Some(if count == 0 { icon.clone() } else { mark(icon) }))?;
        tray.set_tooltip(Some(label))?;
    }
    Ok(())
}

fn mark(icon: &Image<'_>) -> Image<'static> {
    let (width, height) = (icon.width(), icon.height());
    let radius = (width.min(height) / 5).max(1);
    let mut rgba = icon.rgba().to_vec();
    let (cx, cy) = (width.saturating_sub(radius + 1), height.saturating_sub(radius + 1));
    for y in cy.saturating_sub(radius)..height {
        for x in cx.saturating_sub(radius)..width {
            let distance = x.abs_diff(cx).pow(2) + y.abs_diff(cy).pow(2);
            if distance <= radius.pow(2) {
                let offset = ((y * width + x) * 4) as usize;
                let color = if distance <= radius.saturating_sub(1).pow(2) { [255, 194, 51, 255] } else { [42, 28, 2, 255] };
                rgba[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }
    Image::new_owned(rgba, width, height)
}
