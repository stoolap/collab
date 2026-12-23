//! The windows that show Collab's pages.
//!
//! The other modules hold a page and never its window: what a page needs of its window goes through here.

use tauri::{AppHandle, Manager, Webview};

pub(crate) fn page(app: &AppHandle, label: &str) -> Option<Webview> {
    app.get_webview(label)
}

pub(crate) fn pages(app: &AppHandle) -> Vec<Webview> {
    app.webviews().into_values().collect()
}

/// Show the page again without the focus.
pub(crate) fn show(page: &Webview) -> tauri::Result<()> {
    page.window().show()
}

pub(crate) fn hide(page: &Webview) -> tauri::Result<()> {
    page.window().hide()
}

/// Bring a shown page in front of the person, with the focus.
pub(crate) fn raise(page: &Webview) -> tauri::Result<()> {
    let window = page.window();
    window.unminimize()?;
    window.set_focus()
}

/// Close the page without a question. Its cleanup follows with the `Destroyed` event.
pub(crate) fn close(page: &Webview) -> tauri::Result<()> {
    page.window().destroy()
}

pub(crate) fn title(page: &Webview) -> tauri::Result<String> {
    page.window().title()
}

pub(crate) fn retitle(page: &Webview, title: &str) -> tauri::Result<()> {
    page.window().set_title(title)
}

/// Whether the person can see the page, unless another window covers it.
#[cfg(not(target_os = "linux"))]
pub(crate) fn visible(page: &Webview) -> bool {
    let window = page.window();
    window.is_visible().unwrap_or(true) && !window.is_minimized().unwrap_or(false)
}

/// Whether the person works in the page: its events then need no notification.
pub(crate) fn in_front(page: &Webview) -> bool {
    let window = page.window();
    // On Windows the page holds the keyboard focus, not its window, and a minimized window can still report focus.
    #[cfg(windows)]
    let focused = window.hwnd().map(|window| window.0 == unsafe { ::windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0);
    #[cfg(not(windows))]
    let focused = window.is_focused();
    focused.unwrap_or(true) && window.is_visible().unwrap_or(true)
}
