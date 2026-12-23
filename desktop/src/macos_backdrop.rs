//! The window has AppKit's own window color behind its clear pages.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor, NSWindow};
use tauri::{Webview, Window};

fn with_window(window: &Window, use_window: impl FnOnce(&NSWindow)) -> bool {
    let Some(_main) = MainThreadMarker::new() else { return false };
    let Ok(native) = window.ns_window() else { return false };
    // The Tauri window owns this NSWindow. Use it only on the main thread.
    use_window(unsafe { &*native.cast::<NSWindow>() });
    true
}

pub fn install(window: &Window) -> bool {
    // Tauri makes the background of a transparent window clear.
    with_window(window, |native| native.setBackgroundColor(Some(&NSColor::windowBackgroundColor())))
}

pub fn appearance(window: &Window, dark: Option<bool>) {
    with_window(window, |native| {
        // These AppKit appearance names are immutable framework constants.
        let appearance = dark.and_then(|dark| NSAppearance::appearanceNamed(unsafe { if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } }));
        native.setAppearance(appearance.as_deref());
    });
}

pub fn mark(window: &Webview) {
    let _ =
        window.eval("if(location.protocol==='tauri:'&&location.hostname==='localhost')document.documentElement?.setAttribute('data-window-backdrop','macos')");
}
