use tauri::{Manager, Webview};
use webview2_com::AcceleratorKeyPressedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_PHYSICAL_KEY_STATUS, ICoreWebView2AcceleratorKeyPressedEventArgs,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT};

use super::{Held, Shortcut, shortcut, windows_key};

/// Read the shortcuts while `page` has the keyboard. WebView2 releases the handler when the page closes.
/// The browser takes the keys of its own process, so the window gets none, and Tauri has no event for one.
pub(in crate::tabs) fn listen(page: &Webview) -> tauri::Result<()> {
    let app = page.app_handle().clone();
    page.with_webview(move |view| {
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            // WebView2 waits for this handler: only read the key and return.
            // SAFETY: WebView2 calls the handler on the page's own thread, and `args` lives for the call.
            if let Some((shortcut, repeated)) = unsafe { read(&args)? } {
                unsafe { args.SetHandled(true)? };
                if !repeated {
                    shortcut.run(&app);
                }
            }
            Ok(())
        }));
        let mut token = 0;
        // SAFETY: `with_webview` runs on the page's own thread.
        if let Err(error) = unsafe { view.controller().add_AcceleratorKeyPressed(&handler, &raw mut token) } {
            eprintln!("Could not read the tab shortcuts of a Collab page: {error}");
        }
    })
}

/// The shortcut, and whether its key was down before.
unsafe fn read(args: &ICoreWebView2AcceleratorKeyPressedEventArgs) -> windows::core::Result<Option<(Shortcut, bool)>> {
    let (mut kind, mut key, mut status) = (COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, 0, COREWEBVIEW2_PHYSICAL_KEY_STATUS::default());
    unsafe {
        args.KeyEventKind(&raw mut kind)?;
        args.VirtualKey(&raw mut key)?;
        args.PhysicalKeyStatus(&raw mut status)?;
    }
    if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
        return Ok(None);
    }
    let Some(key) = windows_key(key) else { return Ok(None) };
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(key.0)) } < 0;
    let held = Held { ctrl: down(VK_CONTROL), alt: down(VK_MENU), shift: down(VK_SHIFT) };
    Ok(shortcut(key, &held).map(|shortcut| (shortcut, status.WasKeyDown.as_bool())))
}
