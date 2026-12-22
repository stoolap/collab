//! AppKit animates a zoom as a live resize: about 20 steps, and the window is not zoomed in most of them.
//! So the bounds count only before and after a live resize.

use std::ptr::NonNull;

use block2::RcBlock;
use dispatch2::MainThreadBound;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSWindow, NSWindowDidEndLiveResizeNotification, NSWindowWillStartLiveResizeNotification};
use objc2_foundation::{NSNotification, NSNotificationCenter};
use tauri::{WebviewWindow, WindowEvent};

/// Call on the main thread, and do not keep the result past the window.
fn native(window: &WebviewWindow) -> tauri::Result<&NSWindow> {
    // The Tauri window owns this NSWindow.
    Ok(unsafe { &*window.ns_window()?.cast::<NSWindow>() })
}

pub fn in_live_resize(window: &WebviewWindow) -> tauri::Result<bool> {
    Ok(native(window)?.inLiveResize())
}

/// Tauri queues the zoom, so the window would show at its smaller size first.
pub fn maximize(window: &WebviewWindow) -> tauri::Result<()> {
    let native = native(window)?;
    if !native.isZoomed() {
        native.zoom(None);
    }
    Ok(())
}

/// Call `changed` when a live resize starts and when it ends, until the window is destroyed.
pub fn watch_live_resize(window: &WebviewWindow, changed: impl Fn() + 'static) -> tauri::Result<()> {
    let main = MainThreadMarker::new().ok_or_else(|| tauri::Error::Anyhow(std::io::Error::other("The window place requires the main thread").into()))?;
    let native = native(window)?;
    let block = RcBlock::new(move |_: NonNull<NSNotification>| changed());
    let center = NSNotificationCenter::defaultCenter();
    // AppKit posts both on the main thread, and no queue moves them off it.
    let observers = unsafe {
        [NSWindowWillStartLiveResizeNotification, NSWindowDidEndLiveResizeNotification]
            .map(|name| center.addObserverForName_object_queue_usingBlock(Some(name), Some(native), None, &block))
    };
    let observers = MainThreadBound::new(observers, main);
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed)
            && let Some(main) = MainThreadMarker::new()
        {
            for observer in observers.get(main) {
                unsafe { NSNotificationCenter::defaultCenter().removeObserver((**observer).as_ref()) };
            }
        }
    });
    Ok(())
}
