//! The Collab item in the Windows tray and the macOS menu bar.

#[cfg(windows)]
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
#[cfg(windows)]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::{projects::Projects, transport};

const TRAY: &str = "collab";
const SHOW: &str = "collab-tray-show";
const QUIT: &str = "collab-tray-quit";

struct Tray {
    menu: Menu<Wry>,
    /// The window label and the text of each project above the separator.
    projects: Mutex<Vec<(String, String)>>,
    pending: AtomicBool,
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
            SHOW => crate::show_project(app, Ok(None)),
            QUIT => Projects::quit(app),
            label => show_live(app, label),
        });
    #[cfg(windows)]
    let tray = tray.on_tray_icon_event(|tray, event| {
        if matches!(event, TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
            crate::show_project(tray.app_handle(), Ok(None));
        }
    });
    tray.build(app)?;
    app.manage(Tray { menu, projects: Mutex::default(), pending: AtomicBool::new(false) });
    Ok(())
}

fn show_live(app: &AppHandle, label: &str) {
    let projects = app.state::<Projects>();
    if !projects.quitting()
        && let Some((window, _)) = transport::live_project(app, label)
        && let Err(error) = projects.focus(&window)
    {
        eprintln!("Could not raise the Collab project window: {error}");
    }
}

pub(super) fn projects_changed(app: &AppHandle) {
    let Some(tray) = app.try_state::<Tray>() else { return };
    if !tray.pending.swap(true, Ordering::Relaxed) {
        let target = app.clone();
        let _ = app.run_on_main_thread(move || {
            let tray = target.state::<Tray>();
            tray.pending.store(false, Ordering::Relaxed);
            if let Err(error) = tray.refresh(&target) {
                eprintln!("Could not update the Collab tray menu: {error}");
            }
        });
    }
}

impl Tray {
    /// Change the menu in place: replacing it closes the one the person has open.
    fn refresh(&self, app: &AppHandle) -> tauri::Result<()> {
        let projects = transport::project_menu(app)?;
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

#[cfg(windows)]
fn icon(app: &AppHandle, waiting: bool) -> io::Result<Image<'_>> {
    let icon = app.default_window_icon().ok_or_else(|| io::Error::other("Missing Collab icon"))?;
    Ok(if waiting { mark(icon) } else { icon.clone() })
}

#[cfg(windows)]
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

/// The logo's dots as a template image, which macOS colors for its menu bar.
#[cfg(target_os = "macos")]
fn icon(_: &AppHandle, waiting: bool) -> std::io::Result<Image<'static>> {
    // AppKit draws the image 18 pt high: 2 px a point, with a 1 pt margin.
    const SIZE: u32 = 36;
    const SCALE: f32 = 32.0 / 72.0;
    let dots: Vec<[f32; 3]> = include_str!("../../../src/app/logo.svg")
        .lines()
        .filter(|line| line.contains("<circle"))
        .filter_map(|line| {
            let mut values = line.split('"').skip(1).step_by(2).map_while(|value| value.parse::<f32>().ok());
            // The logo is 72 by 68.
            Some([18.0 + (values.next()? - 36.0) * SCALE, 18.0 + (values.next()? - 34.0) * SCALE, values.next()? * SCALE])
        })
        .collect();
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let cover = |[cx, cy, radius]: [f32; 3]| (radius - (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) + 0.5).clamp(0.0, 1.0);
            let mut alpha = dots.iter().copied().map(cover).fold(0.0, f32::max);
            if waiting {
                alpha = (alpha * (1.0 - cover([29.0, 29.0, 8.0]))).max(cover([29.0, 29.0, 6.0]));
            }
            rgba.extend([0, 0, 0, (alpha * 255.0).round() as u8]);
        }
    }
    Ok(Image::new_owned(rgba, SIZE, SIZE))
}
