//! The File menu of the macOS menu bar. It has no bar on Linux, so the test presses its rows by their IDs.

use super::address_cases::{addresses, opened, page, run, site};
use super::tab_cases::{on_main, project};
use super::*;
use crate::file_menu;
use tauri::menu::{MenuItemKind, Submenu};

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Item(String, bool),
    Menu(String, bool),
    /// Tauri gives no enabled state for it. A separator has no text.
    Predefined(String),
}

fn on(text: &str) -> Row {
    Row::Item(text.to_owned(), true)
}

fn off(text: &str) -> Row {
    Row::Item(text.to_owned(), false)
}

fn separator() -> Row {
    Row::Predefined(String::new())
}

fn rows(menu: &Submenu<tauri::Wry>) -> Vec<Row> {
    let row = |item| match item {
        MenuItemKind::MenuItem(item) => Row::Item(item.text().unwrap(), item.is_enabled().unwrap()),
        MenuItemKind::Submenu(menu) => Row::Menu(menu.text().unwrap(), menu.is_enabled().unwrap()),
        MenuItemKind::Predefined(item) => Row::Predefined(item.text().unwrap()),
        _ => panic!("the File menu has a check or icon item"),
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
fn open_recent_shows_headings_only_between_groups() {
    run("lifecycle::tests::file_menu_cases::open_recent_shows_headings_only_between_groups", 0, |app, _| {
        let home = collab::platform::paths::collab_home().unwrap();
        let save = |file: &str, rows: serde_json::Value| fs::write(home.join(file), rows.to_string()).unwrap();
        let recent = on_main(app, |app| {
            let (file, _) = file_menu::build(app).unwrap();
            file_menu::refresh(app).unwrap();
            file.items().unwrap()[4].as_submenu().unwrap().clone()
        });
        let shown = || {
            on_main(app, |app| file_menu::refresh(app).unwrap());
            rows(&recent)
        };
        let ids = || -> Vec<String> { recent.items().unwrap().iter().map(|item| item.id().0.clone()).collect() };
        assert_eq!(shown(), []);
        assert!(!recent.is_enabled().unwrap());

        save("desktop-hosts.json", serde_json::json!([{ "host": "robin@mac", "folder": "/work/site", "last_opened": 2 }]));
        assert_eq!(shown(), [on("site — robin@mac:/work/site")]);
        assert!(recent.is_enabled().unwrap());

        used("orders", 1);
        save("desktop-addresses.json", serde_json::json!([{ "address": "https://collab.example", "last_opened": 3 }]));
        let path = crate::recent::display_path(&home.join("work/orders"), collab::platform::paths::user_home().as_deref());
        let grouped = [
            off("Projects"),
            on(&format!("orders — {path}")),
            separator(),
            off("Groups over SSH"),
            on("site — robin@mac:/work/site"),
            separator(),
            off("Saved addresses"),
            on("https://collab.example"),
        ];
        assert_eq!(shown(), grouped);

        // The IDs of the headings and separators are new at each rebuild.
        let before = ids();
        assert_eq!(shown(), grouped);
        assert_eq!(ids(), before, "an unchanged list rebuilt the menu");
        for index in [0, 2, 3, 5, 6] {
            let id = before[index].clone();
            assert!(!on_main(app, move |app| file_menu::selected(app, &id)), "{}", before[index]);
        }

        fs::remove_file(home.join("desktop-hosts.json")).unwrap();
        fs::remove_file(home.join("desktop-addresses.json")).unwrap();
        assert_eq!(shown(), [on(&format!("orders — {path}"))]);
        fs::remove_file(Paths::for_dir(&home.join("work/orders")).unwrap().data.join("root")).unwrap();
        assert_eq!(shown(), []);
        assert!(!recent.is_enabled().unwrap());
        app.exit(0);
    });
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
        let mut wanted = [
            on("New Tab"),
            on("Open Folder…"),
            on("Open Address…"),
            on("Connect over SSH…"),
            Row::Menu("Open Recent".to_owned(), false),
            separator(),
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
        wanted[4] = Row::Menu("Open Recent".to_owned(), true);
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
        let grouped = [off("Projects"), row("orders"), row("gone"), separator(), off("Saved addresses"), on(&dead), on(&live)];
        assert_eq!(rows(&recent), grouped);
        let ids = row_ids().split_off(5);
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
