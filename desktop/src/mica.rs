#[cfg(windows)]
use tauri::{Webview, WebviewWindow, WindowEvent, Wry, window::Color};

fn supports_transparent_window(build: &str) -> bool {
    build.parse::<u32>().is_ok_and(|build| build >= 22000)
}

#[cfg(windows)]
pub fn supported() -> bool {
    windows_registry::LOCAL_MACHINE
        .open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|key| key.get_string("CurrentBuildNumber"))
        .is_ok_and(|build| supports_transparent_window(&build))
}

#[cfg(windows)]
pub fn install(window: &WebviewWindow) -> bool {
    if let Err(error) = window_vibrancy::apply_mica(window, None) {
        eprintln!("Could not set Mica: {error}");
        // A transparent builder gives WebView2 a clear background before DWM
        // answers. Restore its default opaque background on refusal.
        let _ = window.as_ref().set_background_color(None);
        return false;
    }
    let webview = window.as_ref().clone();
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Resized(_) | WindowEvent::Focused(true)) {
            clear(&webview);
        }
    });
    true
}

#[cfg(windows)]
fn clear(webview: &Webview<Wry>) {
    let _ = webview.set_background_color(Some(Color(0, 0, 0, 0)));
}

#[cfg(windows)]
pub fn mark(webview: &Webview<Wry>) {
    clear(webview);
    let _ = webview.eval("if (location.origin === 'http://tauri.localhost') document.documentElement?.setAttribute('data-window-backdrop', 'windows')");
}

#[cfg(windows)]
pub fn caption(window: &WebviewWindow, rgb: Option<[u8; 3]>) -> tauri::Result<()> {
    use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DwmSetWindowAttribute};

    let hwnd = window.hwnd()?;
    let set = |color: u32| {
        // Tauri and Stoolap Desktop offer Mica but no native Windows caption color.
        // The window owns this HWND. DWM reads one COLORREF before returning.
        unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const color).cast(), size_of::<u32>() as u32) }
    };
    let color = rgb.map_or(DWMWA_COLOR_DEFAULT, |[r, g, b]| u32::from_le_bytes([r, g, b, 0]));
    if let Err(error) = set(color) {
        if rgb.is_some() {
            let _ = set(DWMWA_COLOR_DEFAULT);
        }
        eprintln!("Could not set the Mica caption color: {error}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_11_builds_can_create_a_transparent_mica_window() {
        for build in ["", "unknown", "19045", "21999"] {
            assert!(!supports_transparent_window(build), "{build}");
        }
        for build in ["22000", "22621", "26100"] {
            assert!(supports_transparent_window(build), "{build}");
        }
    }
}
