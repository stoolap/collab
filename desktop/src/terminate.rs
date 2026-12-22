//! Send each native macOS quit through Tauri's exit request.
//!
//! The Dock, the menu and a logout call `terminate:`. Tao's application delegate
//! does not answer `applicationShouldTerminate:`, so AppKit would end the process
//! before the projects stop.

use std::io;
use std::sync::OnceLock;

use objc2::runtime::{AnyObject, Imp, Sel};
use objc2::{MainThreadMarker, ffi, sel};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
use tauri::AppHandle;

use crate::projects::Projects;

static APP: OnceLock<AppHandle> = OnceLock::new();

/// Add the missing answer to the class of the delegate that Tao installed.
pub fn install(app: &AppHandle) -> io::Result<()> {
    let main = MainThreadMarker::new().ok_or_else(|| io::Error::other("The quit handler requires the main thread"))?;
    let delegate = NSApplication::sharedApplication(main).delegate().ok_or_else(|| io::Error::other("The application delegate is missing"))?;
    let delegate: &AnyObject = (*delegate).as_ref();
    APP.get_or_init(|| app.clone());
    let answer: unsafe extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> NSApplicationTerminateReply = should_terminate;
    // The type string is NSUInteger (id, SEL, id): the signature of `answer`.
    let added = unsafe {
        let answer = std::mem::transmute::<unsafe extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> NSApplicationTerminateReply, Imp>(answer);
        ffi::class_addMethod(std::ptr::from_ref(delegate.class()).cast_mut(), sel!(applicationShouldTerminate:), answer, c"Q@:@".as_ptr())
    };
    if added.as_bool() { Ok(()) } else { Err(io::Error::other("The application delegate already answers a quit request")) }
}

/// Refuse the native end: the exit request ends the app after its projects stop.
unsafe extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: *mut AnyObject) -> NSApplicationTerminateReply {
    if let Some(app) = APP.get() {
        Projects::quit(app);
    }
    NSApplicationTerminateReply::TerminateCancel
}
