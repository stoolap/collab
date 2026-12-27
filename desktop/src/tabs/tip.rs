//! A passive app window that draws one tab's tip, outside the row WebView.

use std::sync::{MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tauri::webview::{NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::window::WindowBuilder;
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, PhysicalPosition, Url, Webview, WebviewUrl, Window};

use super::{HEIGHT, ROW, Tabs, marks::Dot};
use crate::transport::{APP_ORIGIN, is_app};

const LABEL: &str = "tab-tip";
pub(crate) const PATH: &str = "/tab-tip.html";
const SHADOW: f64 = if cfg!(any(windows, target_os = "macos")) { 6.0 } else { 0.0 };
#[cfg(target_os = "linux")]
const ENABLED: bool = true;
#[cfg(windows)]
const ENABLED: bool = true;
#[cfg(target_os = "macos")]
const ENABLED: bool = true;

#[derive(Default)]
pub(super) struct Shared {
    epoch: u64,
    sequence: u64,
    paint: Option<String>,
}

impl Shared {
    fn accept(&mut self, epoch: u64, sequence: u64) -> bool {
        if self.epoch != epoch || sequence <= self.sequence {
            return false;
        }
        self.sequence = sequence;
        true
    }

    fn invalidate(&mut self) {
        self.epoch += 1;
        self.paint = None;
    }

    fn reload(&mut self) {
        self.invalidate();
        self.sequence = 0;
    }
}

fn lock(tabs: &Tabs) -> MutexGuard<'_, Shared> {
    tabs.tip.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(any(test, target_os = "linux"))]
fn supports_display(name: Option<&str>) -> bool {
    name == Some("GdkX11Display")
}

fn enabled() -> bool {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::ObjectExt;
        ENABLED && gtk::gdk::Display::default().is_some_and(|display| supports_display(Some(display.type_().name())))
    }
    #[cfg(not(target_os = "linux"))]
    ENABLED
}

pub(super) fn row_loaded(row: &Webview) {
    if enabled() {
        lock(&row.state::<Tabs>()).reload();
        dismiss(row.app_handle());
        let _ = row.eval("window.collabTabTipEnabled(true)");
    }
}

pub(super) fn cancel(app: &AppHandle) {
    if enabled() {
        close(app);
    }
}

pub(super) fn close(app: &AppHandle) {
    dismiss(app);
    if enabled()
        && let Some(row) = app.get_webview(ROW)
    {
        lock(&app.state::<Tabs>()).invalidate();
        let _ = row.eval("window.collabTabTipCancel()");
    }
}

#[derive(Deserialize)]
pub(crate) struct Target {
    label: String,
    left: f64,
    width: f64,
    height: f64,
    dark: bool,
}

impl Target {
    fn valid(&self) -> bool {
        self.left.is_finite() && self.left >= 0. && self.width > 0. && self.width <= 360. && self.height > 0. && self.height <= 512.
    }
}

#[tauri::command]
pub(crate) fn tab_tip(window: Webview, sequence: u64, target: Option<Target>) -> Result<(), &'static str> {
    super::authorize(&window)?;
    if !enabled() {
        return Err("Tab tips are not available on this display");
    }
    if target.as_ref().is_some_and(|target| !target.valid()) {
        return Err("Invalid tab tip bounds");
    }
    let epoch = lock(&window.state::<Tabs>()).epoch;
    super::later(window.app_handle(), move |app| {
        if !lock(&app.state::<Tabs>()).accept(epoch, sequence) {
            return;
        }
        if let Some(target) = target {
            match open(app, &target) {
                Ok(()) => return,
                Err(error) => eprintln!("Could not open the Collab tab tip: {error}"),
            }
        }
        dismiss(app);
    });
    Ok(())
}

fn open(app: &AppHandle, target: &Target) -> tauri::Result<()> {
    let parent = app.get_window(super::window::LABEL).ok_or(tauri::Error::WindowNotFound)?;
    if !parent.is_visible()? || parent.is_minimized()? || !super::window::is_active(&parent) {
        return Err(tauri::Error::WindowNotFound);
    }
    let tabs = super::contents(app);
    let (number, tab) = selected(&tabs, &target.label).ok_or(tauri::Error::WebviewNotFound)?;
    let tip = Tip {
        name: tab.terminal.as_ref().unwrap_or(&tab.name),
        dot: tab.dot,
        failed_members: &tab.failed_members,
        number,
        dark: target.dark,
        mac: cfg!(target_os = "macos"),
        shadow: SHADOW > 0.0,
    };
    show(&parent, target.left, target.width, target.height, &tip)
}

fn selected<'a>(row: &'a super::Row, label: &str) -> Option<(Option<u8>, &'a super::Tab)> {
    if !row.visible {
        return None;
    }
    let (at, tab) = row.rows.iter().enumerate().find(|(_, tab)| tab.label == label)?;
    Some(((at < 9).then(|| at as u8 + 1), tab))
}

#[derive(Serialize)]
struct Tip<'a> {
    name: &'a str,
    dot: Option<Dot>,
    failed_members: &'a [String],
    number: Option<u8>,
    dark: bool,
    mac: bool,
    shadow: bool,
}

fn script(tip: &Tip<'_>) -> tauri::Result<String> {
    Ok(format!("window.collabTabTip?.({})", serde_json::to_string(tip)?))
}

fn position(origin: PhysicalPosition<i32>, scale: f64, inner_width: f64, left: f64, width: f64) -> PhysicalPosition<i32> {
    let x = left.clamp(8.0, (inner_width - width - 8.0).max(8.0)) - SHADOW;
    let y = HEIGHT + 4.0 - SHADOW;
    PhysicalPosition::new(origin.x + (x * scale).round() as i32, origin.y + (y * scale).round() as i32)
}

fn local(url: &Url) -> bool {
    is_app(url, APP_ORIGIN) && url.path() == PATH
}

fn show(parent: &Window, left: f64, width: f64, height: f64, tip: &Tip<'_>) -> tauri::Result<()> {
    let app = parent.app_handle();
    let scale = parent.scale_factor()?;
    let at = position(parent.inner_position()?, scale, parent.inner_size()?.width as f64 / scale, left, width);
    let size = LogicalSize::new(width + 2.0 * SHADOW, height + 2.0 * SHADOW);
    let paint = script(tip)?;
    lock(&app.state::<Tabs>()).paint = Some(paint.clone());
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
        .shadow(false)
        .resizable(cfg!(target_os = "linux"))
        .skip_taskbar(true)
        .focusable(false)
        .focused(false)
        // On Windows a later show can activate an initially hidden window.
        .visible(cfg!(windows));
    #[cfg(not(target_os = "linux"))]
    let builder = builder.transparent(true);
    let window = builder.build()?;
    let builder = WebviewBuilder::new(LABEL, WebviewUrl::App(PATH.trim_start_matches('/').into()))
        .focused(false)
        .on_navigation(local)
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .on_page_load(|page, payload| {
            if payload.event() == PageLoadEvent::Finished
                && let Some(paint) = lock(&page.state::<Tabs>()).paint.clone()
            {
                let _ = page.eval(paint);
            }
        });
    #[cfg(not(target_os = "linux"))]
    let builder = builder.transparent(true);
    let result = (|| {
        #[cfg(not(target_os = "linux"))]
        window.set_ignore_cursor_events(true)?;
        #[cfg(target_os = "linux")]
        {
            use gtk::prelude::WidgetExt;
            window.gtk_window()?.connect_size_allocate(|native, bounds| {
                native.shape_combine_region(Some(&rounded_region(bounds.width(), bounds.height())));
            });
        }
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

/// X11 without a compositor cannot show transparent corners. Clip the window
/// to the same 8 logical px radius as the CSS, without changing its input shape.
#[cfg(target_os = "linux")]
fn rounded_region(width: i32, height: i32) -> gtk::cairo::Region {
    use gtk::cairo::{RectangleInt, Region};

    let radius = 8.min(width / 2).min(height / 2);
    let mut strips = Vec::with_capacity((2 * radius + 1) as usize);
    for y in 0..radius {
        let dy = 2 * (radius - y) - 1;
        let inset = (0..radius)
            .find(|x| {
                let dx = 2 * (radius - x) - 1;
                dx * dx + dy * dy <= 4 * radius * radius
            })
            .unwrap_or(radius);
        strips.push(RectangleInt::new(inset, y, width - 2 * inset, 1));
        strips.push(RectangleInt::new(inset, height - y - 1, width - 2 * inset, 1));
    }
    strips.push(RectangleInt::new(0, radius, width, height - 2 * radius));
    Region::create_rectangles(&strips)
}

pub(crate) fn dismiss(app: &AppHandle) {
    lock(&app.state::<Tabs>()).paint = None;
    if let Some(window) = app.get_window(LABEL)
        && let Err(error) = window.destroy()
    {
        eprintln!("Could not close the Collab tab tip: {error}");
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn show_for_test(app: &AppHandle, name: &str, (width, height): (f64, f64)) -> tauri::Result<tauri::Webview> {
    let parent = app.get_window(super::window::LABEL).ok_or(tauri::Error::WindowNotFound)?;
    show(&parent, 100., width, height, &Tip { name, dot: Some(Dot::Working), failed_members: &[], number: Some(2), dark: false, mac: false, shadow: false })?;
    app.get_webview(LABEL).ok_or(tauri::Error::WebviewNotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn tab_tip_clips_all_four_corners_at_each_size() {
        for (width, height) in [(102, 34), (360, 70)] {
            let region = rounded_region(width, height);
            for x in [0, width - 1] {
                assert!(region.contains_point(x, height / 2));
                for y in [0, height - 1] {
                    assert!(!region.contains_point(x, y));
                    assert!(region.contains_point(width / 2, y));
                }
            }
        }
        assert!(rounded_region(1, 1).contains_point(0, 0));
    }

    #[test]
    fn tab_tip_drops_stale_requests_and_accepts_a_fresh_row() {
        let mut tip = Shared::default();
        assert!(tip.accept(0, 2));
        assert!(!tip.accept(0, 1));
        tip.invalidate();
        assert!(!tip.accept(0, 3));
        assert!(tip.accept(1, 3));
        tip.reload();
        assert!(!tip.accept(1, 4));
        assert!(tip.accept(2, 1));
    }

    #[test]
    fn tab_tip_uses_title_outside_x11_and_refuses_invalid_bounds() {
        assert!(supports_display(Some("GdkX11Display")));
        assert!(!supports_display(Some("GdkWaylandDisplay")) && !supports_display(None));
        let mut target = Target { label: "beta".into(), left: 0., width: 360., height: 512., dark: false };
        assert!(target.valid());
        for left in [-1., f64::NAN, f64::INFINITY] {
            target.left = left;
            assert!(!target.valid());
        }
        target.left = 0.;
        target.width = 360.01;
        assert!(!target.valid());
        target.width = 360.;
        target.height = 0.;
        assert!(!target.valid());
        target.height = 513.;
        assert!(!target.valid());
    }

    #[test]
    fn tab_tip_names_only_a_visible_current_tab_and_keys_to_nine() {
        use super::super::{Row, Tab};
        let tab = |n: u8| Tab {
            label: n.to_string(),
            name: format!("Project {n}"),
            terminal: None,
            dot: None,
            failed_members: Vec::new(),
            arrival: 0,
            front: n == 0,
            close: true,
        };
        let mut row = Row { visible: true, fold: true, rows: (0..10).map(tab).collect() };
        assert_eq!(selected(&row, "8").map(|(key, tab)| (key, tab.name.as_str())), Some((Some(9), "Project 8")));
        assert_eq!(selected(&row, "9").map(|(key, tab)| (key, tab.name.as_str())), Some((None, "Project 9")));
        assert!(selected(&row, "gone").is_none());
        row.visible = false;
        assert!(selected(&row, "8").is_none());
    }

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
        let json = script.strip_prefix("window.collabTabTip?.(").unwrap().strip_suffix(')').unwrap();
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
