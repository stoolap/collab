//! The macOS window has AppKit's buttons above the tab row.

use std::cell::Cell;

use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSToolbar, NSWindow, NSWindowToolbarStyle};
use objc2_foundation::ns_string;
use tauri::{Webview, Window, WindowEvent};

use crate::tabs;

fn native_window(window: &Window, _main: MainThreadMarker) -> tauri::Result<&NSWindow> {
    // The Tauri window owns this NSWindow. Borrow it only on the main thread.
    Ok(unsafe { &*window.ns_window()?.cast::<NSWindow>() })
}

pub fn install(window: &Window) -> tauri::Result<()> {
    let main = MainThreadMarker::new().ok_or_else(|| tauri::Error::Anyhow(std::io::Error::other("The caption requires the main thread").into()))?;
    let native = native_window(window, main)?;
    // AppKit needs its Window menu registration for placement commands. Exclude only its duplicate window rows.
    native.setExcludedFromWindowsMenu(true);
    // Tauri has no macOS toolbar setter. An empty toolbar moves the buttons down to the middle of the row.
    native.setToolbar(Some(&NSToolbar::initWithIdentifier(NSToolbar::alloc(main), ns_string!("caption"))));
    // Tauri has no macOS toolbar style setter. This is the style that is as high as the row.
    native.setToolbarStyle(NSWindowToolbarStyle::UnifiedCompact);
    let target = window.clone();
    let last = Cell::new(None);
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Resized(_))
            && let Ok(fullscreen) = target.is_fullscreen()
            && last.replace(Some(fullscreen)) != Some(fullscreen)
        {
            // The toolbar covers the pages in fullscreen. Tauri cannot hide it.
            if let Some(main) = MainThreadMarker::new()
                && let Ok(native) = native_window(&target, main)
                && let Some(toolbar) = native.toolbar()
            {
                toolbar.setVisible(!fullscreen);
            }
            if let Some(row) = tabs::row(&target) {
                let _ = row.eval(script(fullscreen));
            }
        }
    });
    Ok(())
}

/// Give this window its theme. Tauri's setter gives it to the whole app. `None` follows the system.
pub fn appearance(window: &Window, dark: Option<bool>) {
    let Some(main) = MainThreadMarker::new() else { return };
    let Ok(native) = native_window(window, main) else { return };
    // These AppKit appearance names are immutable framework constants.
    let appearance = dark.and_then(|dark| NSAppearance::appearanceNamed(unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } }));
    native.setAppearance(appearance.as_deref());
}

/// Tell the loaded row to leave room for the buttons.
pub fn row_loaded(row: &Webview) {
    if let Ok(fullscreen) = row.window().is_fullscreen() {
        let _ = row.eval(script(fullscreen));
    }
}

fn script(fullscreen: bool) -> &'static str {
    if fullscreen {
        "document.documentElement.removeAttribute('data-window-controls')"
    } else {
        "document.documentElement.setAttribute('data-window-controls','left')"
    }
}
