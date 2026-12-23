//! The File menu of the macOS menu bar. It has no bar on Linux, so the test presses its rows by their IDs.

use super::address_cases::{addresses, opened, page, run, site};
use super::tab_cases::{on_main, project};
use super::*;
use crate::file_menu;
use tauri::menu::{MenuItemKind, Submenu};

fn rows(menu: &Submenu<tauri::Wry>) -> Vec<(String, bool)> {
    let row = |item| match item {
        MenuItemKind::MenuItem(item) => (item.text().unwrap(), item.is_enabled().unwrap()),
        MenuItemKind::Submenu(menu) => (menu.text().unwrap(), menu.is_enabled().unwrap()),
        _ => ("-".to_owned(), true),
    };
    menu.items().unwrap().into_iter().map(row).collect()
}

/// The project folder `name` as an earlier run left it.
fn used(name: &str, last_opened: u64) {
    let root = collab::platform::paths::collab_home().unwrap().join("work").join(name);
    fs::create_dir_all(&root).unwrap();
    let data = Paths::for_dir(&root).unwrap().data;
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("root"), format!("{}\n", root.display())).unwrap();
    fs::write(data.join("desktop-recent.json"), format!(r#"{{"last_opened":{last_opened},"removed":false}}"#)).unwrap();
}

#[test]
fn the_file_menu_opens_a_tab_and_each_recent_project() {
    run("lifecycle::tests::file_menu_cases::the_file_menu_opens_a_tab_and_each_recent_project", 0, |app, start| {
        page_shows(start, "start-ready", "!document.getElementById('project-empty').hidden");
        let file = on_main(app, |app| {
            let (file, _) = file_menu::build(app).unwrap();
            file_menu::refresh(app).unwrap();
            file
        });
        let on = |text: &str| (text.to_owned(), true);
        let off = |text: &str| (text.to_owned(), false);
        let mut wanted = [
            on("New Tab"),
            on("Open Folder…"),
            on("Open Address…"),
            on("Connect over SSH…"),
            off("Open Recent"),
            on("-"),
            on("Close Tab"),
            on("Close Window"),
            off("Stop Project…"),
        ];
        assert_eq!(rows(&file), wanted);

        for (age, name) in ["gone", "website", "orders"].into_iter().enumerate() {
            used(name, age as u64);
        }
        fs::remove_dir(collab::platform::paths::collab_home().unwrap().join("work/gone")).unwrap();
        on_main(app, |app| file_menu::refresh(app).unwrap());
        wanted[4].1 = true;
        assert_eq!(rows(&file), wanted);
        let recent = file.items().unwrap()[4].as_submenu().unwrap().clone();
        let row = |name: &str| {
            let root = collab::platform::paths::collab_home().unwrap().join("work").join(name);
            on(&format!("{name} — {}", crate::recent::display_path(&root, collab::platform::paths::user_home().as_deref())))
        };
        assert_eq!(rows(&recent), [row("orders"), row("website"), row("gone")]);

        let row_ids = || -> Vec<String> { recent.items().unwrap().iter().map(|item| item.id().0.clone()).collect() };
        let ids = row_ids();
        let press = |id: &str| {
            let id = id.to_owned();
            assert!(on_main(app, move |app| file_menu::selected(app, &id)));
        };
        let list = || app.state::<Projects>().chooser(app);
        let front = || tabs::front(app).map(|page| page.label().to_owned());

        // An open project comes to the front. The list stays when it was behind.
        let (orders, _) = project(app, "orders");
        let (other, _) = project(app, "other");
        press(&ids[0]);
        until(|| orders.is_front());
        assert!(list().is_some());

        // New Tab brings the one list back, and its place goes to the project that opens from it.
        press("collab-menu-new-tab");
        until(|| list().is_some_and(|list| list.is_front()));
        press(&ids[0]);
        until(|| orders.is_front() && list().is_none());

        // A stopped project opens in a tab of its own.
        let before = tabs::order(app).len();
        press(&ids[1]);
        until(|| tabs::order(app).len() == before + 1 && front().is_some_and(|label| label != orders.label() && label != other.label()));
        assert!(list().is_none());

        // The error of a missing folder shows in the list, and it stays there when the list refreshes.
        press(&ids[2]);
        until(|| list().is_some_and(|list| list.is_front()));
        let start = list().unwrap();
        let problem = "!document.getElementById('projects-error').hidden && /No such file/.test(document.getElementById('projects-error').textContent)";
        page_shows(&start, "gone-problem", problem);
        start.eval("refreshed = false; act().then(() => { refreshed = true; })").unwrap();
        page_shows(&start, "gone-problem-stays", &format!("window.refreshed && {problem}"));

        // A row that is no longer in the menu does nothing.
        fs::remove_file(Paths::for_dir(&collab::platform::paths::collab_home().unwrap().join("work/website")).unwrap().data.join("root")).unwrap();
        on_main(app, |app| file_menu::refresh(app).unwrap());
        assert_eq!(rows(&recent), [row("orders"), row("gone")]);
        press(&ids[1]);
        on_main(app, |_| ());
        assert_eq!(front().as_deref(), Some(start.label()));

        // An address opens through the list, which shows why one does not open. An open address only comes to the front.
        let live = site(page);
        let dead = format!("http://{}", std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap());
        let saved = serde_json::json!([{ "address": dead, "last_opened": u32::MAX }, { "address": live, "last_opened": u32::MAX - 1 }]);
        fs::write(collab::platform::paths::collab_home().unwrap().join("desktop-addresses.json"), saved.to_string()).unwrap();
        on_main(app, |app| file_menu::refresh(app).unwrap());
        assert_eq!(rows(&recent)[..2], [on(&dead), on(&live)]);
        let ids = row_ids();
        press(&ids[0]);
        page_shows(&start, "menu-no-answer", "/^Nothing answers at/.test(document.getElementById('address-error').textContent)");
        press(&ids[1]);
        let address = opened(app);
        until(|| address.is_front() && list().is_none());
        press("collab-menu-new-tab");
        until(|| list().is_some_and(|list| list.is_front()));
        press(&ids[1]);
        until(|| address.is_front() && list().is_none());
        assert_eq!(addresses(app).len(), 1);

        app.state::<Projects>().release(&orders);
        app.state::<Projects>().release(&other);
        app.exit(0);
    });
}
