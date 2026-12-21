//! A macOS window with AppKit buttons above the page's own title bar.

use std::cell::Cell;

use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSToolbar, NSWindow, NSWindowToolbarStyle};
use objc2_foundation::ns_string;
use tauri::{WebviewWindow, WindowEvent};

pub fn install(window: &WebviewWindow) -> tauri::Result<()> {
    let main = MainThreadMarker::new().ok_or_else(|| tauri::Error::Anyhow(std::io::Error::other("The caption requires the main thread").into()))?;
    // The Tauri window owns this NSWindow, and setup runs on the main thread.
    let native = unsafe { &*window.ns_window()?.cast::<NSWindow>() };
    let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(main), ns_string!("caption"));
    native.setToolbar(Some(&toolbar));
    native.setToolbarStyle(NSWindowToolbarStyle::Unified);

    let view = window.clone();
    let last = Cell::new(None);
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Resized(_))
            && let Ok(fullscreen) = view.is_fullscreen()
            && last.replace(Some(fullscreen)) != Some(fullscreen)
        {
            let _ = view.eval(script(fullscreen));
        }
    });
    Ok(())
}

pub fn page_started(view: &WebviewWindow) {
    if let Ok(fullscreen) = view.is_fullscreen() {
        let _ = view.eval(script(fullscreen));
    }
}

fn script(fullscreen: bool) -> &'static str {
    if fullscreen {
        "document.documentElement.removeAttribute('data-window-controls');window.dispatchEvent(new Event('window-controls-change'))"
    } else {
        "document.documentElement.setAttribute('data-window-controls','left');window.dispatchEvent(new Event('window-controls-change'))"
    }
}
