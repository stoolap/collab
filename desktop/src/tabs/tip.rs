//! A passive app window that draws one tab's tip, outside the row WebView.

use serde::Serialize;
use tauri::webview::{NewWindowResponse, WebviewBuilder};
use tauri::window::WindowBuilder;
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, PhysicalPosition, Url, WebviewUrl, Window};

use super::{HEIGHT, marks::Dot};
use crate::transport::{APP_ORIGIN, is_app};

const LABEL: &str = "tab-tip";
pub(crate) const PATH: &str = "/tab-tip.html";
const SHADOW: f64 = if cfg!(windows) { 6.0 } else { 0.0 };

#[derive(Serialize)]
pub(super) struct Tip<'a> {
    pub name: &'a str,
    pub dot: Option<Dot>,
    pub failed_members: &'a [String],
    pub number: Option<u8>,
    pub dark: bool,
    pub mac: bool,
    pub shadow: bool,
}

fn script(tip: &Tip<'_>) -> tauri::Result<String> {
    Ok(format!("window.collabTabTip({})", serde_json::to_string(tip)?))
}

fn when_ready(paint: &str) -> String {
    format!("((draw) => {{ if (window.collabTabTip) draw(); else addEventListener('DOMContentLoaded', draw, {{ once: true }}); }})(() => {paint})")
}

fn position(origin: PhysicalPosition<i32>, scale: f64, inner_width: f64, left: f64, width: f64) -> PhysicalPosition<i32> {
    let x = left.clamp(8.0, (inner_width - width - 8.0).max(8.0)) - SHADOW;
    let y = HEIGHT + 4.0 - SHADOW;
    PhysicalPosition::new(origin.x + (x * scale).round() as i32, origin.y + (y * scale).round() as i32)
}

fn local(url: &Url) -> bool {
    is_app(url, APP_ORIGIN) && url.path() == PATH
}

/// The row will call this when its authorized request is enabled.
#[allow(dead_code)]
pub(super) fn show(parent: &Window, left: f64, width: f64, height: f64, tip: &Tip<'_>) -> tauri::Result<()> {
    let app = parent.app_handle();
    let scale = parent.scale_factor()?;
    let at = position(parent.inner_position()?, scale, parent.inner_size()?.width as f64 / scale, left, width);
    let size = LogicalSize::new(width + 2.0 * SHADOW, height + 2.0 * SHADOW);
    let paint = when_ready(&script(tip)?);
    if let Some(window) = app.get_window(LABEL) {
        window.set_size(size)?;
        window.set_position(at)?;
        return app.get_webview(LABEL).ok_or(tauri::Error::WebviewNotFound)?.eval(paint);
    }

    let logical = at.to_logical::<f64>(scale);
    let builder = WindowBuilder::new(app, LABEL)
        .title("Collab tab tip")
        .parent(parent)?
        .position(logical.x, logical.y)
        .inner_size(size.width, size.height)
        .min_inner_size(1.0, 1.0)
        .decorations(false)
        .shadow(cfg!(target_os = "macos"))
        .resizable(cfg!(target_os = "linux"))
        .skip_taskbar(true)
        .focusable(false)
        .focused(false)
        // On Windows a later show can activate an initially hidden window.
        .visible(cfg!(windows));
    #[cfg(windows)]
    let builder = builder.transparent(true);
    let window = builder.build()?;
    let builder = WebviewBuilder::new(LABEL, WebviewUrl::App(PATH.trim_start_matches('/').into()))
        .focused(false)
        .on_navigation(local)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .initialization_script(paint);
    #[cfg(windows)]
    let builder = builder.transparent(true);
    let result = (|| {
        #[cfg(not(target_os = "linux"))]
        window.set_ignore_cursor_events(true)?;
        let page = window.add_child(builder, LogicalPosition::new(0., 0.), size)?;
        page.set_auto_resize(true)?;
        #[cfg(not(windows))]
        window.show()?;
        // GTK needs a mapped window to set cursor input policy.
        #[cfg(target_os = "linux")]
        window.set_ignore_cursor_events(true)?;
        Ok(())
    })();
    if result.is_err() {
        dismiss(app);
    }
    result
}

pub(crate) fn dismiss(app: &AppHandle) {
    if let Some(window) = app.get_window(LABEL)
        && let Err(error) = window.destroy()
    {
        eprintln!("Could not close the Collab tab tip: {error}");
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn show_for_test(app: &AppHandle, name: &str) -> tauri::Result<tauri::Webview> {
    let parent = app.get_window(super::window::LABEL).ok_or(tauri::Error::WindowNotFound)?;
    show(&parent, 100., 210., 54., &Tip { name, dot: Some(Dot::Working), failed_members: &[], number: Some(2), dark: false, mac: false, shadow: false })?;
    app.get_webview(LABEL).ok_or(tauri::Error::WebviewNotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tip_has_one_position_at_fractional_scale() {
        let origin = PhysicalPosition::new(-1200, 400);
        for (left, x) in [(100.0, 100.0), (380.0, 272.0), (0.0, 8.0)] {
            let at = position(origin, 1.5, 480., left, 200.);
            assert_eq!(at.x, origin.x + ((x - SHADOW) * 1.5).round() as i32);
            assert_eq!(at.y, origin.y + ((HEIGHT + 4. - SHADOW) * 1.5).round() as i32);
        }
    }

    #[test]
    fn tip_payload_is_only_json_and_only_one_tab() {
        let name = "\"\\</script>\u{2028}<b>Beta</b>";
        let members = ["<img>".into()];
        let data = Tip { name, dot: Some(Dot::Failed), failed_members: &members, number: Some(2), dark: true, mac: false, shadow: false };
        let script = script(&data).unwrap();
        let json = script.strip_prefix("window.collabTabTip(").unwrap().strip_suffix(')').unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(json).unwrap(),
            serde_json::json!({
                "name": name, "dot": "failed", "failed_members": members, "number": 2, "dark": true, "mac": false, "shadow": false
            })
        );
        assert!(local(&format!("{APP_ORIGIN}{PATH}").parse().unwrap()));
        assert!(!local(&format!("{APP_ORIGIN}/tabs.html").parse().unwrap()));
        assert!(!local(&"https://example.invalid/tab-tip.html".parse().unwrap()));
    }
}
