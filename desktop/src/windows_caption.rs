//! The Windows title bar has the color of the tab row below it.

use tauri::Window;
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DwmSetWindowAttribute};

/// `None` gives the color back to the system.
pub fn color(window: &Window, rgb: Option<[u8; 3]>) -> tauri::Result<()> {
    let color = rgb.map_or(DWMWA_COLOR_DEFAULT, |[r, g, b]| u32::from_le_bytes([r, g, b, 0]));
    let hwnd = window.hwnd()?;
    // Tauri has no setter for the caption color. Windows 10 has no such color: it refuses the call and keeps its own.
    // The window owns this HWND. DWM reads one COLORREF before returning.
    let _ = unsafe { DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, (&raw const color).cast(), size_of::<u32>() as u32) };
    Ok(())
}
