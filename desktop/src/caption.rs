//! A macOS window with AppKit buttons above the page's own title bar.

use std::cell::Cell;

use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSToolbar, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility, NSWindowToolbarStyle};
use objc2_foundation::ns_string;
use tauri::{Manager, TitleBarStyle, Webview, Window, WindowEvent};

use crate::projects::Projects;

fn native_window(window: &Window, _main: MainThreadMarker) -> tauri::Result<&NSWindow> {
    // The Tauri window owns this NSWindow. Borrow it only on the main thread.
    Ok(unsafe { &*window.ns_window()?.cast::<NSWindow>() })
}

pub fn install(page: &Webview) -> tauri::Result<()> {
    let main = MainThreadMarker::new().ok_or_else(|| tauri::Error::Anyhow(std::io::Error::other("The caption requires the main thread").into()))?;
    let window = page.window();
    let native = native_window(&window, main)?;
    use_project_menu(native);
    add_toolbar(native, main);
    watch(page, || true);
    Ok(())
}

pub(crate) fn exclude_from_window_list(window: &Window) -> tauri::Result<()> {
    let main = MainThreadMarker::new().ok_or_else(|| tauri::Error::Anyhow(std::io::Error::other("The Window menu requires the main thread").into()))?;
    use_project_menu(native_window(window, main)?);
    Ok(())
}

fn use_project_menu(native: &NSWindow) {
    // AppKit needs its Window menu registration for placement commands. Exclude only its duplicate window rows.
    native.setExcludedFromWindowsMenu(true);
}

fn add_toolbar(native: &NSWindow, main: MainThreadMarker) {
    let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(main), ns_string!("caption"));
    // Tauri has no macOS toolbar setter.
    native.setToolbar(Some(&toolbar));
    // Tauri has no macOS toolbar style setter.
    native.setToolbarStyle(NSWindowToolbarStyle::Unified);
}

pub(crate) fn remote(window: &Window, overlay: bool) -> tauri::Result<()> {
    let main = MainThreadMarker::new().ok_or_else(|| tauri::Error::Anyhow(std::io::Error::other("The caption requires the main thread").into()))?;
    let native = native_window(window, main)?;
    window.set_title_bar_style(if overlay { TitleBarStyle::Overlay } else { TitleBarStyle::Visible })?;
    if overlay {
        add_toolbar(native, main);
        // Tauri hides the title at creation only. Keep the title for window lists.
        native.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        if window.is_fullscreen().unwrap_or(false)
            && let Some(toolbar) = native.toolbar()
        {
            // Tauri cannot hide just the toolbar in fullscreen.
            toolbar.setVisible(false);
        }
    } else {
        // Tauri has no macOS toolbar setter.
        native.setToolbar(None);
        // Tauri's runtime Visible style leaves FullSizeContentView set.
        native.setStyleMask(native.styleMask() & !NSWindowStyleMask::FullSizeContentView);
        // Tauri cannot restore a hidden title at runtime.
        native.setTitleVisibility(NSWindowTitleVisibility::Visible);
    }
    Ok(())
}

pub(crate) fn watch(page: &Webview, active: impl Fn() -> bool + Send + 'static) {
    let view = page.clone();
    let last = Cell::new(None);
    page.window().on_window_event(move |event| {
        if !active() {
            last.set(None);
            return;
        }
        if matches!(event, WindowEvent::Resized(_))
            && let window = view.window()
            && let Ok(fullscreen) = window.is_fullscreen()
            && last.replace(Some(fullscreen)) != Some(fullscreen)
        {
            // The unified toolbar covers the full-size web view in fullscreen.
            if let Some(main) = MainThreadMarker::new()
                && let Ok(native) = native_window(&window, main)
                && let Some(toolbar) = native.toolbar()
            {
                toolbar.setVisible(!fullscreen);
            }
            let _ = view.eval(script(fullscreen));
        }
    });
}

pub fn page_started(view: &Webview) {
    if let Ok(fullscreen) = view.window().is_fullscreen() {
        let _ = view.eval(script(fullscreen));
    }
    view.state::<Projects>().publish_title(view);
}

pub(crate) fn script(fullscreen: bool) -> &'static str {
    if fullscreen {
        "document.documentElement.removeAttribute('data-window-controls');window.dispatchEvent(new Event('window-controls-change'))"
    } else {
        "document.documentElement.setAttribute('data-window-controls','left');window.dispatchEvent(new Event('window-controls-change'))"
    }
}
