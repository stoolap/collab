//! The macOS window has AppKit's buttons above the tab row, or above the page's bar while the row is hidden.

use std::cell::Cell;
use std::time::Instant;

use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSEvent, NSToolbar, NSWindow, NSWindowToolbarStyle,
};
use objc2_foundation::ns_string;
use tauri::{Webview, Window, WindowEvent};

use crate::page_requests::{Press, Request};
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

/// The person pressed an empty part of the page's bar, which has the place of the hidden row.
pub(crate) fn pressed(page: &Webview, request: &Request) {
    thread_local!(
        static ZOOMED: Cell<Option<Instant>> = const { Cell::new(None) };
    );
    let window = page.window();
    let press = Press {
        has_window: tabs::fold::has_window(page),
        active: window.is_focused().unwrap_or(false),
        fullscreen: window.is_fullscreen().unwrap_or(true),
        // Tauri cannot tell which buttons are down.
        held: NSEvent::pressedMouseButtons() & 1 == 1,
        zoomed: ZOOMED.get().map(|last| last.elapsed()),
    };
    if !press.moves(request) {
        return;
    }
    let done = if *request == Request::Drag {
        window.start_dragging()
    } else {
        ZOOMED.set(Some(Instant::now()));
        zoom(&window)
    };
    if let Err(error) = done {
        eprintln!("Could not move the Collab window from its page: {error}");
    }
}

/// As Tauri does for a double click on the row.
fn zoom(window: &Window) -> tauri::Result<()> {
    if !window.is_resizable()? {
        Ok(())
    } else if window.is_maximized()? {
        window.unmaximize()
    } else if window.is_maximizable()? {
        window.maximize()
    } else {
        Ok(())
    }
}

/// Tell the loaded row to leave room for the buttons.
pub fn row_loaded(row: &Webview) {
    if let Ok(fullscreen) = row.window().is_fullscreen() {
        let _ = row.eval(script(fullscreen));
    }
}

/// The row leaves the room for the window's buttons before they come back.
pub fn leave_room(row: &Webview) {
    let _ = row.eval(script(false));
}

fn script(fullscreen: bool) -> &'static str {
    if fullscreen {
        "document.documentElement.removeAttribute('data-window-controls')"
    } else {
        "document.documentElement.setAttribute('data-window-controls','left')"
    }
}
