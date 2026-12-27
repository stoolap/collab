//! What the app calls in the place of console.rs on Windows, where it has no terminal tab yet.

use tauri::{AppHandle, Webview};

use crate::lifecycle::Ending;
use crate::tabs;

/// Whether the menus and the keys offer a terminal.
pub(crate) const HERE: bool = false;

pub(crate) fn new_tab(_: &AppHandle) {}

pub(crate) fn close_tab(page: &Webview) {
    tabs::close(page);
}

pub(crate) fn guard(_: &AppHandle, _: Ending, end: impl FnOnce() + Send + 'static) {
    end();
}

pub(crate) fn selected(_: &AppHandle, _: &str) -> bool {
    false
}

pub(crate) fn closed(_: &AppHandle, _: &str) {}

pub(crate) fn stop(_: &AppHandle) {}
