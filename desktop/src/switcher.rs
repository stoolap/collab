//! App-owned rows for menus that switch between open windows.

use tauri::{AppHandle, Manager};

use crate::{projects::Projects, remote, transport};

pub(crate) fn rows(app: &AppHandle) -> Vec<(String, String)> {
    let projects = app.state::<Projects>();
    let local = projects.claimed().into_iter().filter_map(|(_, label)| {
        let (_, active) = transport::live_project(app, &label)?;
        let name = projects.project_name(&label)?;
        Some((label, menu_text(&name, &active.status_text())))
    });
    let address = projects.open_addresses().into_iter().filter_map(|label| {
        let title = app.get_webview_window(&label)?.title().ok()?;
        Some((label, menu_text(&title, "Open")))
    });
    let ssh = remote::open_windows(app).into_iter().filter_map(|(label, name, status)| {
        app.get_webview_window(&label)?;
        Some((label, menu_text(&name, status)))
    });
    let mut rows: Vec<_> = local.chain(address).chain(ssh).collect();
    by_opening(&mut rows);
    rows
}

fn menu_text(title: &str, status: &str) -> String {
    let title = collab::text::plain(title, 512).replace('\n', " ").replace('&', "&&");
    format!("{title} — {status}")
}

fn by_opening(rows: &mut [(String, String)]) {
    // Projects assigns the sequence before it creates a local or remote window.
    rows.sort_unstable_by_key(|(label, _)| label.rsplit_once('-').and_then(|(_, number)| number.parse::<u64>().ok()).unwrap_or(u64::MAX));
}

pub(crate) fn raise(app: &AppHandle, label: &str) -> tauri::Result<()> {
    let projects = app.state::<Projects>();
    if !projects.quitting()
        && let Some(window) = app.get_webview_window(label)
        && (transport::live_project(app, label).is_some()
            || projects.open_addresses().iter().any(|address| address == label)
            || remote::open_windows(app).iter().any(|(remote, _, _)| remote == label))
    {
        projects.focus(&window)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_text_does_not_reorder_the_open_windows() {
        let mut rows =
            [("address-10", "Connected"), ("project-5", "2 waiting"), ("address-3", "Open")].map(|(label, text)| (label.to_owned(), text.to_owned()));
        by_opening(&mut rows);
        assert_eq!(rows.each_ref().map(|row| row.0.as_str()), ["address-3", "project-5", "address-10"]);
        rows[1].1 = "Running".into();
        by_opening(&mut rows);
        assert_eq!(rows.each_ref().map(|row| row.0.as_str()), ["address-3", "project-5", "address-10"]);
    }

    #[test]
    fn a_window_title_cannot_add_a_mnemonic_or_change_direction() {
        assert_eq!(menu_text("one &\"two\n\u{202e}three", "Open"), "one &&\"two three — Open");
        assert_eq!(menu_text(&"a".repeat(600), "Open"), menu_text(&"a".repeat(512), "Open"));
    }
}
