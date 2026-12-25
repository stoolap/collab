//! `Connect over SSH…` through its own dialog, with a real `ssh` and a private `sshd`.

use std::io::{Read, Write};

use gtk::prelude::ObjectExt;
use serde_json::json;

use super::address_cases::{addresses, opened, run};
use super::*;
use crate::ssh::tests::{CODE, Fake, PHRASE, Server};

/// Like the real page, it listens for the code from a module that comes after the page's text.
const PAGE: &str = "<!doctype html><meta charset=utf-8><title>collab · collab</title><p id=remote>A group's own page<script type=module src=/late.js></script>";
pub(super) const CLOSED: &str = "!document.getElementById('ssh-dialog').open";
pub(super) const LOST: &str = "document.getElementById('connection-title')?.textContent === 'Connection lost' && document.getElementById('connection-message').textContent.startsWith('The connection to trial ended. ')";

/// The retained page cannot navigate, and its title is no longer the window's title.
fn page_title(window: &Webview) -> Option<String> {
    let (send, title) = channel();
    window.with_webview(move |view| send.send(view.inner().property("title")).unwrap()).unwrap();
    title.recv_timeout(Duration::from_secs(3)).unwrap()
}

/// The page's title changes, and the window and its menu row follow it.
fn named(window: &Webview, page: &str, title: &str) {
    window.eval(format!("document.title = {}", json!(page))).unwrap();
    until(|| window.title().unwrap() == title);
    let row = (window.label().to_owned(), format!("{title} — Connected"));
    assert!(crate::switcher::rows(window.app_handle()).contains(&row), "{row:?}");
}

#[test]
fn a_group_opens_over_ssh_and_reconnects() {
    run_ssh("lifecycle::tests::ssh_cases::a_group_opens_over_ssh_and_reconnects", open_case);
}

const START_FOLDER: &str = "document.getElementById('ssh-dialog').dataset.step === 'folder' && document.activeElement.id === 'ssh-folder'";

fn type_folder(start: &Webview, folder: &str) {
    start
        .eval(format!(
            "{{ const field = document.getElementById('ssh-folder'); field.value = {}; field.dispatchEvent(new Event('input')); document.getElementById('ssh-next').click(); }}",
            json!(folder),
        ))
        .unwrap();
}

fn folder_error(start: &Webview, folder: &str, text: &str) -> String {
    let condition = format!(
        "{START_FOLDER} && document.activeElement.value === {} && document.activeElement.ariaInvalid === 'true'
            && document.getElementById('ssh-folder-error').textContent === {}",
        json!(folder),
        json!(text),
    );
    page_shows(start, &marker("folder-error"), &condition);
    condition
}

fn start_notice(start: &Webview, condition: &str, title: &str) -> String {
    let condition = format!("{condition} && document.querySelector('#ssh-notice b')?.textContent === {}", json!(title));
    page_shows(start, &marker("start-notice"), &condition);
    condition
}

#[test]
fn starting_over_ssh_keeps_the_folder_and_shows_only_the_fixed_errors() {
    run_ssh("lifecycle::tests::ssh_cases::starting_over_ssh_keeps_the_folder_and_shows_only_the_fixed_errors", |app, start, server| {
        server.known();
        server.watch_start(&server.cli());
        type_host(start, "trial");
        let empty = format!("{START_FOLDER} && document.getElementById('ssh-detail').textContent.startsWith('No group runs on trial.')");
        page_shows(start, "start-empty", &empty);
        screenshot(start, "ssh-start-D-empty", &empty);
        start.eval("document.getElementById('ssh-cancel').click()").unwrap();
        page_shows(start, "start-cancel-empty", CLOSED);

        server.group_in("moss", PAGE, json!({ "web": true, "connected": false }));
        type_host(start, "trial");
        step(start, "groups");
        screenshot(start, "ssh-start-A-groups", "document.activeElement.closest('#ssh-groups') && !document.getElementById('ssh-start-group').hidden");
        start.eval("document.getElementById('ssh-start-group').click()").unwrap();
        screenshot(start, "ssh-start-C-folder", &format!("{START_FOLDER} && document.getElementById('ssh-next').disabled"));

        type_folder(start, "kite");
        folder_error(start, "kite", "Type a path that starts with / or ~/.");
        let large = format!("/{}", "é".repeat(2048));
        type_folder(start, &large);
        folder_error(start, &large, "This folder does not exist on trial.");
        assert!(server.requests("start").is_empty());

        for (code, text) in [
            ("no_such_folder", "This folder does not exist on trial."),
            ("not_a_folder", "This is not a folder."),
            ("cannot_read_folder", "Collab cannot read this folder on trial."),
        ] {
            server.start_answer(json!({"error": code, "text": "Not for the field."}));
            type_folder(start, "  ~/projects/kit  ");
            let condition = folder_error(start, "~/projects/kit", text);
            if code == "no_such_folder" {
                screenshot(start, "ssh-start-E-error", &condition);
            }
        }
        assert_eq!(server.requests("start").iter().map(|request| request["folder"].as_str().unwrap()).collect::<Vec<_>>(), ["~/projects/kit"; 3]);

        const DETAIL: &str = "<i>Another Collab holds this project.</i> `text`";
        for reply in [
            json!({"error": "could_not_start", "text": DETAIL}),
            json!({"error": "unknown", "text": DETAIL}),
            json!({"error": "request", "text": DETAIL}),
            json!({"id": "bad", "starting": true, "text": DETAIL}),
            json!({"id": "bad", "text": DETAIL}),
        ] {
            server.start_answer(reply);
            type_folder(start, "~/projects/ki<te`");
            let notice = start_notice(start, START_FOLDER, "ki<te` did not start on trial");
            page_shows(
                start,
                &marker("start-detail"),
                &format!(
                    "{notice} && !document.querySelector('#ssh-notice i, #ssh-notice code') && document.querySelector('#ssh-notice .notice-detail')?.textContent === {}",
                    json!(DETAIL),
                ),
            );
        }
        server.start_answer(json!({"error": "could_not_start", "text": "Another Collab holds this project."}));
        type_folder(start, "~/projects/kite");
        let failed = start_notice(start, START_FOLDER, "kite did not start on trial");
        screenshot(start, "ssh-start-H-failed", &failed);

        server.start_answer(json!({"error": "request", "text": "Collab does not know this request."}));
        type_folder(start, "~/projects/kite");
        let old = start_notice(start, START_FOLDER, "Collab on trial cannot start a group yet");
        let old = format!(
            "{old} && [...document.querySelectorAll('#ssh-notice code')].map(part => part.textContent).join(',') === 'collab update,collab web serve DIR'"
        );
        page_shows(start, "start-old", &old);
        screenshot(start, "ssh-start-I-old", &old);
        assert!(server.requests("open").is_empty());
        server.ends(|| start.eval("document.getElementById('ssh-cancel').click()").unwrap());
        app.exit(0);
    });
}

#[test]
fn starting_over_ssh_waits_for_the_host_and_tries_only_its_id() {
    run_ssh("lifecycle::tests::ssh_cases::starting_over_ssh_waits_for_the_host_and_tries_only_its_id", |app, start, server| {
        server.known();
        server.watch_start(&server.cli());
        server.group_in("moss", PAGE, json!({ "web": true, "connected": false }));
        let absent = "0".repeat(16);
        server.start_answer(json!({"id": absent, "starting": true}));
        server.start_delay(15);
        type_host(start, "trial");
        step(start, "groups");
        start.eval("document.getElementById('ssh-start-group').click()").unwrap();
        type_folder(start, "~/projects/kite");
        step(start, "starting");
        const WAITING: &str = "document.getElementById('ssh-dialog').dataset.step === 'start_waiting' && document.activeElement.id === 'ssh-next'";
        let waiting = start_notice(start, WAITING, "kite is still starting on trial");
        screenshot(start, "ssh-start-G-waiting", &waiting);
        // Activating the focused action is what Enter does. The other row stays untouched.
        start.eval("document.activeElement.click()").unwrap();
        let failed = start_notice(start, START_FOLDER, "kite did not start on trial");
        page_shows(start, "start-retry-folder", &format!("{failed} && document.activeElement.value === '~/projects/kite'"));
        assert_eq!(server.requests("groups").last().unwrap()["id"], absent);
        assert!(server.requests("open").is_empty());

        let kite = server.group_in("kite", PAGE, json!({ "web": true, "connected": false }));
        let id = server.group_id(&kite.root);
        server.start_delay(0);
        server.start_answer(json!({"id": id, "starting": true}));
        type_folder(start, "~/projects/kite");
        start_notice(start, WAITING, "kite is still starting on trial");
        start.eval("document.activeElement.click()").unwrap();
        let window = opened(app);
        page_shows(&window, "started-code", &format!("JSON.stringify(codes) === '[\"{CODE}\"]'"));
        until(|| saved().first().is_some_and(|row| row["id"] == id));
        let row = &saved()[0];
        assert_eq!(
            (row["host"].as_str(), row["folder"].as_str(), row["port"].as_u64()),
            (Some("trial"), kite.root.to_str(), window.url().unwrap().port().map(u64::from))
        );
        let mut fields: Vec<_> = row.as_object().unwrap().keys().map(String::as_str).collect();
        fields.sort_unstable();
        assert_eq!(fields, ["folder", "host", "id", "last_opened", "port"]);
        assert_eq!(server.requests("open")[0]["id"], id);

        server.ends(|| server.kill_ssh());
        page_shows(&window, "started-lost", LOST);
        window.eval("location.href = 'collab-reconnect://group/'").unwrap();
        until(|| server.requests("open").len() == 2);
        assert_eq!(server.requests("open")[1]["id"], id);
        until(|| addresses(app).iter().any(|page| page.label() != window.label() && page.is_front()));
        let reconnected = addresses(app).into_iter().find(|page| page.label() != window.label()).unwrap();
        page_shows(&reconnected, "started-reconnected", "window.codes?.length === 1");
        server.ends(|| close_tab(&reconnected));
        until(|| addresses(app).is_empty());
        app.exit(0);
    });
}

#[test]
fn starting_over_ssh_asks_before_replacing_another_window() {
    run_ssh("lifecycle::tests::ssh_cases::starting_over_ssh_asks_before_replacing_another_window", |app, start, server| {
        server.known();
        server.watch_start(&server.cli());
        let kite = server.group_in("kite", PAGE, json!({ "web": true, "connected": true }));
        let id = server.group_id(&kite.root);
        server.start_answer(json!({"id": id}));
        let start_kite = |page: &Webview| {
            type_host(page, "trial");
            step(page, "groups");
            page.eval("document.getElementById('ssh-start-group').click()").unwrap();
            type_folder(page, "~/projects/kite");
        };
        start_kite(start);
        let warning = "document.getElementById('ssh-dialog').dataset.step === 'groups' && document.querySelector('#ssh-groups .group-note')?.textContent === 'Another window is connected. Opening it here disconnects that one.'";
        page_shows(start, "start-takeover-warning", warning);
        assert!(server.requests("open").is_empty());
        screenshot(start, "ssh-start-connected", warning);
        start.eval("document.querySelector('#ssh-groups button').click()").unwrap();
        let tab = opened(app);
        page_shows(&tab, "start-takeover-code", "window.codes?.length === 1");
        assert_eq!(server.requests("open")[0]["id"], id);
        until(|| app.state::<Projects>().chooser(app).is_none());

        let list = new_list(app, "start-again-with-connected-tab");
        start_kite(&list);
        until(|| tab.is_front() && app.state::<Projects>().chooser(app).is_none());
        assert_eq!(addresses(app).len(), 1);
        assert_eq!(server.requests("start").len(), 2);
        assert_eq!(server.requests("open").len(), 1);
        server.ends(|| close_tab(&tab));
        app.exit(0);
    });
}

#[test]
fn starting_over_ssh_answers_setup_in_one_paired_tab() {
    // The relay needs a CLI with a real Web page. Package tests and local
    // trials can supply that binary without changing the CLI of other tests.
    let Some(_) = std::env::var_os("COLLAB_DESKTOP_TEST_WEB_CLI") else {
        eprintln!("skipped: set COLLAB_DESKTOP_TEST_WEB_CLI to the CLI with the Web page");
        return;
    };
    run_ssh("lifecycle::tests::ssh_cases::starting_over_ssh_answers_setup_in_one_paired_tab", |app, start, server| {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixStream;

        let home = server.home();
        let project = home.join("projects/kite");
        fs::create_dir_all(&project).unwrap();
        let claude = home.join(".local/bin/claude");
        fs::write(&claude, "#!/bin/sh\n[ \"$*\" = 'auth status' ] && echo '{\"loggedIn\":true}'\n").unwrap();
        fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(home.join(".gitconfig"), "[user]\nname = Test\nemail = test@example.invalid\n").unwrap();
        fs::write(project.join(".mcp.json"), r#"{"mcpServers":{"fixture":{"command":"fixture"}}}"#).unwrap();
        assert!(!project.join(".git").exists());

        // The host group has its own session. Reap only the group of this trial, even on panic.
        struct Group(PathBuf);
        impl Group {
            fn pid(&self) -> Option<u32> {
                let socket = fs::read_dir(&self.0).ok()?.next()?.ok()?.path().join("sock");
                collab::platform::ipc::peer_pid(&UnixStream::connect(socket).ok()?)
            }
        }
        impl Drop for Group {
            fn drop(&mut self) {
                if let Some(pid) = self.pid() {
                    let _ = Command::new("kill").args(["-KILL", &pid.to_string()]).status();
                }
            }
        }
        let group = Group(server.data().join("kite"));
        server.known();
        server.watch_start(Path::new(&std::env::var_os("COLLAB_DESKTOP_TEST_WEB_CLI").unwrap()));
        server.start_delay(15);
        type_host(start, "trial");
        step(start, "folder");
        type_folder(start, "~/projects/kite");
        step(start, "starting");
        until(|| group.pid().is_some());
        server.ends(|| start.eval("document.getElementById('ssh-cancel').click()").unwrap());
        page_shows(start, "start-cancelled", CLOSED);
        let pid = group.pid().expect("the host group survived Cancel");
        assert!(server.requests("open").is_empty());

        server.start_delay(0);
        type_host(start, "trial");
        step(start, "groups");
        page_shows(start, "start-still-listed", "document.querySelector('#ssh-groups button')?.textContent.startsWith('kite')");
        start.eval("document.getElementById('ssh-start-group').click()").unwrap();
        type_folder(start, "~/projects/kite");
        let window = opened(app);
        const ACTIONS: &str = "main.setup.step.actions.";
        let control =
            |surface: &str, id: &str| format!("document.querySelector('[data-tsp-surface=\"{surface}\"]')?.shadowRoot?.querySelector('[data-id=\"{id}\"]')");
        let click = |surface: &str, name: &str| {
            let action = control(surface, &format!("{ACTIONS}{name}"));
            page_shows(&window, &marker(name), &format!("{action}?.getAttribute('aria-disabled') === null"));
            // The surface sends its ack after drawing. Do not press while it is still drawing.
            window.eval("window.didDraw = false; requestAnimationFrame(() => requestAnimationFrame(() => { window.didDraw = true; }));").unwrap();
            page_shows(&window, &marker("drawn"), "window.didDraw === true");
            // The setup screen waits briefly before its actions accept input.
            thread::sleep(Duration::from_millis(350));
            window.eval(format!("{action}?.click()")).unwrap();
        };
        let main = control("start.setup", &format!("{ACTIONS}main"));
        page_shows(&window, "start-provider-ready", &format!("{main}?.textContent.startsWith('Start with Claude Code')"));
        window.eval("window.reopened = false; new MutationObserver(() => { if (document.getElementById('reconnect').open) window.reopened = true; }).observe(document.getElementById('reconnect'), {attributes:true});").unwrap();
        click("start.setup", "main");
        let commit = control("start.first-commit", &format!("{ACTIONS}create"));
        page_shows(&window, "start-first-commit", &commit);
        screenshot(&window, "ssh-start-web-first-commit", &commit);
        click("start.first-commit", "create");
        click("start.trust", "trust");
        let dock = "document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id=\"dock.line\"]')";
        let running = format!("{dock} && window.reopened === false && !document.getElementById('reconnect').open");
        page_shows(&window, "started-project", &running);
        screenshot(&window, "ssh-start-web-project", &running);
        assert!(project.join(".git").exists());
        assert_eq!(group.pid(), Some(pid));
        assert_eq!(server.requests("open").len(), 1);
        server.ends(|| close_tab(&window));
        until(|| addresses(app).is_empty());
        drop(group);
        app.exit(0);
    });
}

#[test]
fn a_menu_row_raises_a_connected_group_or_connects_to_it() {
    run_ssh("lifecycle::tests::ssh_cases::a_menu_row_raises_a_connected_group_or_connects_to_it", |app, start, server| {
        let window = remote_window(app, start, server);
        let (id, text) = super::tab_cases::on_main(app, |app| {
            let (file, _) = crate::file_menu::build(app).unwrap();
            crate::file_menu::refresh(app).unwrap();
            let recent = file.items().unwrap()[4].as_submenu().unwrap().items().unwrap();
            let row = recent.iter().find(|row| row.id().0.starts_with("collab-menu-recent:group:")).unwrap();
            (row.id().0.clone(), row.as_menuitem().unwrap().text().unwrap())
        });
        let folder = saved()[0]["folder"].as_str().unwrap().to_owned();
        assert_eq!(text, format!("{} — trial:{folder}", folder.rsplit('/').next().unwrap()));
        let press = || {
            let id = id.clone();
            assert!(super::tab_cases::on_main(app, move |app| crate::file_menu::selected(app, &id)));
        };

        new_list(app, "list-before-menu");
        press();
        until(|| window.is_front() && app.state::<Projects>().chooser(app).is_none());
        assert_eq!(addresses(app).len(), 1);

        // Without a connection the list connects, and the group takes its place.
        server.ends(|| close_tab(&window));
        until(|| addresses(app).is_empty());
        press();
        let window = opened(app);
        until(|| window.is_front() && app.state::<Projects>().chooser(app).is_none());
        server.ends(|| close_tab(&window));
        app.exit(0);
    });
}

#[test]
fn a_lost_connection_keeps_unsaved_text_and_loads_nothing() {
    run_ssh("lifecycle::tests::ssh_cases::a_lost_connection_keeps_unsaved_text_and_loads_nothing", |app, start, server| {
        let window = remote_window(app, start, server);
        edit(&window);
        let port = window.url().unwrap().port().unwrap();
        // The real page goes back to its address by itself, and its editor can save there.
        window
            .eval(
                "window.tries = 0; window.lost = 0; addEventListener('collab-lost', () => lost++);
                 setInterval(() => {
                    tries++;
                    try { new WebSocket(`ws://${location.host}/live`); } catch {}
                    fetch('/file-save', { method: 'POST', body: 'text' }).catch(() => {});
                    import(`/late.js?${tries}`).catch(() => {});
                    new Image().src = `/image?${tries}`;
                 }, 50);",
            )
            .unwrap();
        named(&window, "collab", "first — trial");
        named(&window, "Paper Kite · collab", "Paper Kite — trial");
        screenshot(&window, "ssh-named", "document.getElementById('remote')");
        let report = "dispatchEvent(new CustomEvent('collab-waiting', {detail:3}))";
        window.eval(report).unwrap();
        until(|| Notifications::total_waiting(app) == 3);
        server.ends(|| server.kill_ssh());
        const LAST: &str = "Paper Kite — trial (Disconnected)";
        until(|| window.title().unwrap() == LAST);
        until(|| Notifications::total_waiting(app) == 0);
        let kept = |mark: &str| {
            window.eval(format!("document.title = document.getElementById('remote') ? '{mark}' : 'gone'")).unwrap();
            until(|| page_title(&window).as_deref() == Some(mark));
            assert_eq!(window.title().unwrap(), LAST);
            assert!(crate::switcher::rows(app).contains(&(window.label().to_owned(), "Paper Kite — trial — Disconnected".to_owned())));
        };
        window.eval(report).unwrap(); // The retained document can no longer add waits.
        kept("one");
        assert_eq!(Notifications::total_waiting(app), 0);
        let foreign = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
        foreign.set_nonblocking(true).unwrap();
        window.eval("window.from = tries; setInterval(() => { if (lost === 1 && tries > from + 20) document.title = 'tried'; }, 50)").unwrap();
        until(|| page_title(&window).as_deref() == Some("tried"));
        assert_eq!(window.title().unwrap(), LAST);
        assert_eq!(foreign.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(foreign);
        window.eval("window.from = Infinity").unwrap();
        // `Reconnect` opens a new tab, and the text stays in this one.
        window.eval("location.href = 'collab-reconnect://group/'").unwrap();
        until(|| addresses(app).iter().any(|new| new.label() != window.label() && new.is_visible().unwrap()));
        let again = addresses(app).into_iter().find(|new| new.label() != window.label()).unwrap();
        page_shows(&again, "again", &format!("JSON.stringify(codes) === '[\"{CODE}\"]'"));
        again.eval(report).unwrap();
        until(|| Notifications::total_waiting(app) == 3);
        server.ends(|| close_tab(&again));
        until(|| Notifications::total_waiting(app) == 0);
        assert!(!project_dialog(app, crate::unsaved::TITLE, None));
        // The page cannot load again, so it asks before its text goes.
        window.eval("location.reload()").unwrap();
        until(|| project_dialog(app, crate::unsaved::TITLE, Some(gtk::ResponseType::Cancel)));
        until(|| !project_dialog(app, crate::unsaved::TITLE, None));
        kept("two");
        window.eval("location.reload()").unwrap();
        until(|| project_dialog(app, crate::unsaved::TITLE, Some(gtk::ResponseType::Reject)));
        page_shows(&window, "dropped", LOST);
        app.exit(0);
    });
}

/// The return of a sign-in on the host reaches it from the browser of this
/// computer, through the tab's own forward. The port ends with the tab.
#[test]
fn a_sign_in_on_the_host_returns_through_the_tab() {
    if let Some(dir) = std::env::var_os("COLLAB_DESKTOP_TEST_DIR") {
        let dir = PathBuf::from(dir);
        file_cases::fake_browser(&dir, &dir.join("home"));
    }
    run_ssh("lifecycle::tests::ssh_cases::a_sign_in_on_the_host_returns_through_the_tab", |app, start, server| {
        let (window, group) = remote_group(app, start, server);
        let browser = PathBuf::from(std::env::var_os("COLLAB_DESKTOP_TEST_DIR").unwrap()).join("opened-url");
        let click = |link: &str| {
            let link = json!(link);
            window
                .eval(format!(
                    "{{ const a = document.createElement('a'); a.href = {link}; a.target = '_blank'; document.body.append(a); a.click(); a.remove(); }}"
                ))
                .unwrap();
            until(|| fs::read_to_string(&browser).is_ok_and(|opened| json!(opened.trim_end()) == link));
        };
        let port = std::iter::repeat_with(|| std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()).find(|&port| port >= 32768);
        let port = port.unwrap();
        let link = |state: &str| {
            format!("https://auth.openai.com/api/accounts/authorize?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fauth%2Fcallback&state={state}")
        };
        let connect = || std::net::TcpStream::connect(("127.0.0.1", port));

        click("https://example.invalid/?state=one");
        assert!(group.state().sign_in.is_empty(), "another link asks nothing");

        click(&link("SECRET-STATE"));
        // The browser opens only after the port does.
        let mut returned = connect().unwrap();
        returned.write_all(b"GET /auth/callback?code=SECRET-CODE&state=SECRET-STATE HTTP/1.1\r\nCookie: LOCAL\r\n\r\n").unwrap();
        let mut page = String::new();
        returned.read_to_string(&mut page).unwrap();
        assert!(page.contains("Sign-in response received."), "{page}");
        let requests = std::mem::take(&mut group.state().sign_in);
        let [connection] = &requests[..] else { panic!("one connection brings both: {requests:?}") };
        let lines: Vec<_> = connection.lines().filter(|line| line.starts_with("GET ")).collect();
        assert_eq!(lines, ["GET /auth/wait?state=SECRET-STATE HTTP/1.1", "GET /auth/callback?code=SECRET-CODE&state=SECRET-STATE HTTP/1.1"]);
        assert!(!connection.contains("LOCAL"));
        until(|| connect().is_err());

        click(&link("SECRET-TWO"));
        assert!(connect().is_ok());
        server.ends(|| close_tab(&window));
        until(|| connect().is_err());
        // Of the app's home and its web data, only the stand-in browser's own file names a sign-in.
        let kept = Command::new("grep").args(["-rlaF", "SECRET-"]).arg(browser.parent().unwrap()).output().unwrap();
        assert_eq!(String::from_utf8(kept.stdout).unwrap().trim_end(), browser.to_str().unwrap());
        app.exit(0);
    });
}

#[test]
fn ssh_ends_with_its_tab() {
    run_ssh("lifecycle::tests::ssh_cases::ssh_ends_with_its_tab", |app, start, server| {
        let window = remote_window(app, start, server);
        page_shows(&window, "ssh-stays", STAYS);
        server.ends(|| close_tab(&window));
        app.exit(0);
    });
}

#[test]
fn ssh_ends_with_quit() {
    run_ssh("lifecycle::tests::ssh_cases::ssh_ends_with_quit", |app, start, server| {
        remote_window(app, start, server);
        server.ends(|| app.exit(0));
    });
}

#[test]
fn ssh_ends_with_its_dialog_and_with_the_projects_tab() {
    run_ssh("lifecycle::tests::ssh_cases::ssh_ends_with_its_dialog_and_with_the_projects_tab", |app, start, server| {
        server.group_in("first", PAGE, json!({ "web": true, "connected": true }));
        // A question that comes while another tab is in front waits in the list.
        let (orders, _) = super::tab_cases::project(app, "orders");
        type_host(start, "trial");
        step(start, "host_key");
        assert!(orders.is_front(), "the question took the front");
        tabs::raise(start);
        app.state::<Projects>().release(&orders);
        tabs::close(&orders);
        step(start, "host_key");
        server.leaves_nothing(|| start.eval("document.getElementById('ssh-cancel').click()").unwrap());
        page_shows(start, "cancelled", CLOSED);
        server.known();
        type_host(start, "trial");
        step(start, "groups");
        server.ends(|| start.eval("document.getElementById('ssh-cancel').click()").unwrap());
        page_shows(start, "list-cancelled", CLOSED);
        type_host(start, "trial");
        step(start, "groups");
        assert!(addresses(app).is_empty());
        // A list that is alone closes the window, and with no local project the app ends.
        server.ends(|| close_tab(start));
    });
}

#[test]
fn the_start_page_keeps_its_bar_and_names_the_host_it_waits_for() {
    run_ssh("lifecycle::tests::ssh_cases::the_start_page_keeps_its_bar_and_names_the_host_it_waits_for", |app, start, _| {
        // The tab row names the app's page, so the bar shows only without that row: its button, the mark and the name.
        page_shows(start, "start-no-bar", "!document.querySelector('.projects-bar').offsetHeight");
        start.eval("document.documentElement.toggleAttribute('data-tabs-hidden', true)").unwrap();
        const NAMED: &str = "(() => { const bar = document.querySelector('.projects-bar'), [show, mark, name] = bar.children, box = part => part.getBoundingClientRect();
            const middle = part => (box(part).top + box(part).bottom) / 2, svg = mark.querySelector('svg');
            return bar.children.length === 3 && box(show).left === 12 && bar.querySelectorAll('svg').length === 1 && svg.querySelectorAll('circle').length === 29
                && box(svg).width === 20 && name.textContent === 'Collab' && box(bar).height === 44
                && box(svg).left === box(show).right + 8 && box(name).left === box(svg).right + 8 && Math.abs(middle(svg) - middle(name)) < 1; })()";
        page_shows(start, "start-named", NAMED);
        // The page's own rows. The bar and the scrolled list never share a line.
        start
            .eval(
                "document.getElementById('project-empty').hidden = true; rows.hidden = false;
                 rows.replaceChildren(...Array.from({ length: 12 }, (_, i) =>
                     item({ id: String(i), name: `project-${i + 1}`, path: `~/src/project-${i + 1}`, state: 'stopped', status: 'Stopped' })));
                 document.querySelector('.projects-scroll').scrollTo(0, 1e6);",
            )
            .unwrap();
        const SCROLLED: &str = "(list => { const bar = document.querySelector('.projects-bar').getBoundingClientRect(), page = document.documentElement;
            return list.scrollTop > 0 && list.scrollTop + list.clientHeight >= list.scrollHeight - 1 && bar.top === 0 && bar.height === 44
                && list.getBoundingClientRect().top === bar.bottom && page.scrollHeight === page.clientHeight
                && document.elementFromPoint(innerWidth / 2, bar.bottom - 2).closest('.projects-bar')
                && document.elementFromPoint(innerWidth / 2, bar.bottom + 2).closest('.projects-scroll'); })(document.querySelector('.projects-scroll'))";
        page_shows(start, "start-scrolled", SCROLLED);
        screenshot(start, "start-scrolled", SCROLLED);

        for (scene, host) in [("ssh-busy", "robin@build.invalid"), ("ssh-busy-long", LONG_HOST)] {
            // No ssh runs: the page alone draws the wait.
            start
                .eval(format!("if (!sshDialog.open) sshDialog.showModal(); ssh = {{ attempt: 0, host: {}, questions: [] }}; showSsh('busy');", json!(host)))
                .unwrap();
            let shown = format!(
                "(() => {{ const box = part => part.getBoundingClientRect(), id = name => document.getElementById(name);
                    const title = id('ssh-title'), detail = id('ssh-detail'), cancel = box(sshCancel), line = parseFloat(getComputedStyle(detail).lineHeight);
                    return title.textContent === 'Connecting…' && box(title).height < 1.5 * parseFloat(getComputedStyle(title).lineHeight)
                        && detail.textContent === {host} && detail.title === {host} && Math.round(box(detail).height / line) === {lines}
                        && document.querySelector('#ssh-dialog .connection-logo svg').checkVisibility()
                        && cancel.top > box(detail).bottom && Math.abs(box(sshDialog).right - cancel.right - 19) < 1; }})()",
                host = json!(host),
                lines = if host == LONG_HOST { 2 } else { 1 }
            );
            page_shows(start, scene, &shown);
            screenshot(start, scene, &shown);
        }
        start.eval("showSsh('host')").unwrap();
        page_shows(
            start,
            "ssh-not-busy",
            "!document.querySelector('#ssh-dialog .connection-logo').checkVisibility() && document.getElementById('ssh-detail').title === ''",
        );
        app.exit(0);
    });
}

/// 60 characters.
const LONG_HOST: &str = "robin@build-server-with-a-long-name.internal.example.invalid";

pub(super) fn run_ssh(test: &str, case: fn(&tauri::AppHandle, &Webview, &Server)) {
    if std::env::var_os("COLLAB_DESKTOP_TEST_DIR").is_none() {
        // SAFETY: nextest runs each test in its own process, and this one has no other thread yet.
        unsafe { std::env::set_var("COLLAB_DESKTOP_TEST_CLI", build_cli()) };
    }
    CASE.set(case).unwrap();
    run(test, 0, |app, start| {
        let Some(server) = Server::start("sh", "") else { return app.exit(0) };
        app.manage(server.hosts());
        page_shows(start, "ssh-start", "!document.getElementById('open-ssh').hidden");
        if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
            start.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
        }
        CASE.get().unwrap()(app, start, &server);
    });
}

type Case = fn(&tauri::AppHandle, &Webview, &Server);
static CASE: std::sync::OnceLock<Case> = std::sync::OnceLock::new();

pub(super) fn type_host(start: &Webview, host: &str) {
    let host = json!(host);
    start
        .eval(format!(
            "if (!document.getElementById('ssh-dialog').open) document.getElementById('open-ssh').click();
             document.getElementById('ssh-host').value = {host};
             document.getElementById('ssh-next').click();"
        ))
        .unwrap();
}

/// The dialog is at this step.
#[track_caller]
pub(super) fn step(start: &Webview, name: &str) {
    page_shows(start, &marker(name), &format!("document.getElementById('ssh-dialog').dataset.step === '{name}'"));
}

/// A name for `page_shows` that no other check has.
pub(super) fn marker(name: &str) -> String {
    static MARKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    format!("{name}-{}", MARKERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

fn answer(start: &Webview, secret: &str) {
    let secret = json!(secret);
    start.eval(format!("document.getElementById('ssh-secret').value = {secret}; document.getElementById('ssh-next').click();")).unwrap();
}

/// The dialog says `text`: in its notice, or under the field for a host that the app refuses.
fn failed(start: &Webview, marker: &str, field: bool, text: &str) {
    let text = json!(text);
    let (place, other) = if field { ("ssh-error", "ssh-notice") } else { ("ssh-notice", "ssh-error") };
    let shown = format!(
        "document.getElementById('{other}').hidden && document.activeElement.id === 'ssh-host' && document.activeElement.ariaInvalid === '{field}'
         && (error => !error.hidden && error.textContent.includes({text}))(document.getElementById('{place}'))"
    );
    page_shows(start, marker, &shown);
    screenshot(start, marker, &shown);
}

/// The group's page in the place of the list, through the dialog.
fn remote_window(app: &tauri::AppHandle, start: &Webview, server: &Server) -> Webview {
    remote_group(app, start, server).0
}

fn remote_group(app: &tauri::AppHandle, start: &Webview, server: &Server) -> (Webview, Fake) {
    server.known();
    let group = server.group_in("first", PAGE, json!({ "web": true, "connected": false }));
    type_host(start, "trial");
    step(start, "groups");
    start.eval("document.querySelector('#ssh-groups button').click()").unwrap();
    let window = opened(app);
    until(|| app.state::<Projects>().chooser(app).is_none());
    (window, group)
}

/// The rows of `desktop-hosts.json`.
pub(super) fn saved() -> Vec<serde_json::Value> {
    let file = collab::platform::paths::collab_home().unwrap().join("desktop-hosts.json");
    fs::read(file).map_or_else(|_| Vec::new(), |bytes| serde_json::from_slice(&bytes).unwrap())
}

fn open_case(app: &tauri::AppHandle, start: &Webview, server: &Server) {
    server.group_in("orders", "never", json!({ "web": true, "connected": true }));
    server.group_in("collab", PAGE, json!({ "web": true, "connected": false }));
    server.group_in("terminal", "never", json!({ "web": false, "connected": false, "why": "This group runs in a terminal without Web." }));
    screenshot(start, "ssh-page", "!document.getElementById('open-ssh').hidden");
    start.eval("document.getElementById('open-ssh').click()").unwrap();
    screenshot(start, "ssh-host", "document.getElementById('ssh-dialog').dataset.step === 'host'");
    type_host(start, "-oProxyCommand=true");
    failed(start, "ssh-bad-host", true, "Type a host as for ssh");

    type_host(start, "trial");
    const KEY: &str = "document.getElementById('ssh-prompt').textContent.includes('SHA256:') && document.getElementById('ssh-secret').hidden
        && document.getElementById('ssh-title').textContent === 'Trust trial?' && document.getElementById('ssh-next').textContent === 'Trust and connect'
        && document.activeElement.id === 'ssh-cancel'
        && (line => line.textContent.startsWith('SHA256:') && line.offsetHeight < 1.5 * parseFloat(getComputedStyle(line).lineHeight))
            (document.querySelector('#ssh-prompt span'))";
    step(start, "host_key");
    page_shows(start, "ssh-key", KEY);
    screenshot(start, "ssh-key", KEY);
    start.eval("document.getElementById('ssh-next').click()").unwrap();

    const SECRET: &str = "document.getElementById('ssh-prompt').textContent.startsWith('Enter passphrase for key')
        && document.getElementById('ssh-secret').type === 'password' && document.getElementById('ssh-secret').value === ''
        && document.getElementById('ssh-title').textContent === 'Sign in to trial' && document.activeElement.id === 'ssh-secret'";
    page_shows(start, "ssh-secret", SECRET);
    screenshot(start, "ssh-secret", SECRET);
    // ssh asks three times. Each question is a new one.
    for i in 1..=3 {
        page_shows(start, &format!("ssh-try-{i}"), &format!("ssh?.questions[0]?.question === {}", i + 1));
        answer(start, "wrong");
    }
    failed(start, "ssh-denied", false, "trial did not accept the sign-in");

    type_host(start, "trial");
    step(start, "secret");
    answer(start, PHRASE);
    const GROUPS: &str = "document.getElementById('ssh-title').textContent === 'Groups on trial'
        && document.querySelectorAll('#ssh-groups button').length === 2 && document.querySelectorAll('#ssh-groups div').length === 1
        && document.getElementById('ssh-groups').textContent.includes('Opening it here disconnects that one.')
        && document.getElementById('ssh-groups').textContent.includes('This group runs in a terminal without Web.')";
    page_shows(start, "ssh-groups", GROUPS);
    screenshot(start, "ssh-groups", GROUPS);
    let wide = start.window().inner_size().unwrap();
    start.window().set_size(tauri::PhysicalSize::new(390, 700)).unwrap();
    let narrow = "innerWidth <= 390 && document.documentElement.scrollWidth <= innerWidth
        && [...document.querySelectorAll('.projects-intro button:not([hidden]), #ssh-dialog, #ssh-dialog button:not([hidden])')]
            .every(part => { const box = part.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth; })";
    page_shows(start, "ssh-narrow", narrow);
    screenshot(start, "ssh-narrow", narrow);
    start.window().set_size(wide).unwrap();
    assert!(saved().is_empty() && addresses(app).is_empty());
    let row = |name: &str| format!("[...document.querySelectorAll('#ssh-groups button')].find(row => row.textContent.startsWith('{name}'))");
    start.eval(format!("{}.click()", row("collab"))).unwrap();
    let window = opened(app);
    until(|| window.is_front() && app.state::<Projects>().chooser(app).is_none());
    assert_eq!(window.title().unwrap(), "collab — trial");
    assert_eq!(crate::switcher::rows(app), [(window.label().to_owned(), "collab — trial — Connected".to_owned())]);
    page_shows(&window, "ssh-paired", &format!("JSON.stringify(codes) === '[\"{CODE}\"]'"));
    // A `/rename`, another one, names that try to hide or replace the host, a page with no name yet, and a cleared name.
    for (page, title) in [
        ("Kite · collab", "Kite — trial".to_owned()),
        // WebKit makes a line end a space. The unit test of `address_title` has one that stays.
        ("a\u{202e}\n</script>\"b · collab", "a </script>\"b — trial".to_owned()),
        ("orders — ultra", "orders — ultra — trial".to_owned()),
        (&"n".repeat(300), format!("{} — trial", "n".repeat(120))),
        ("collab", "collab — trial".to_owned()),
        ("Paper Kite · collab", "Paper Kite — trial".to_owned()),
    ] {
        named(&window, page, &title);
    }
    screenshot(&window, "ssh-window", "document.getElementById('remote')");
    let url = window.url().unwrap();
    assert!(!url.as_str().contains(CODE), "{url}");
    let port = url.port().unwrap();
    let rows = saved();
    assert_eq!((rows.len(), rows[0]["host"].as_str(), rows[0]["port"].as_u64()), (1, Some("trial"), Some(port.into())));
    let folder = rows[0]["folder"].as_str().unwrap().to_owned();

    const ROW: &str = "document.querySelector('#host-rows .project-row')";
    let listed = format!("{ROW}?.textContent.includes('trial') && {ROW}.textContent.includes({})", json!(folder));
    let start = &new_list(app, "list-beside-ssh");
    page_shows(start, "ssh-row", &listed);
    // The tab is still connected, so its row raises it.
    screenshot(start, "ssh-row", &listed);
    start.eval(format!("{ROW}.click()")).unwrap();
    until(|| window.is_front() && app.state::<Projects>().chooser(app).is_none());

    server.ends(|| server.kill_ssh());
    page_shows(&window, "ssh-lost", LOST);
    screenshot(&window, "ssh-lost", LOST);
    assert_eq!(window.title().unwrap(), "Paper Kite — trial (Disconnected)");
    assert_eq!(crate::switcher::rows(app), [(window.label().to_owned(), "Paper Kite — trial — Disconnected".to_owned())]);
    // Another program has the port now, and no page asks it for anything.
    let foreign = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    foreign.set_nonblocking(true).unwrap();
    window.eval(format!("location.href = 'http://127.0.0.1:{port}/'")).unwrap();
    window.eval("history.back()").unwrap();
    page_shows(&window, "ssh-still-lost", LOST);
    assert_eq!(foreign.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    drop(foreign);

    // Reconnect asks ssh's question again and opens the same group on the same port.
    window.eval("document.getElementById('connection-reload').click()").unwrap();
    until(|| app.state::<Projects>().chooser(app).is_some_and(|list| list.is_front()));
    let start = &app.state::<Projects>().chooser(app).unwrap();
    step(start, "secret");
    answer(start, PHRASE);
    until(|| matches!(&addresses(app)[..], [new] if new.label() != window.label() && new.is_visible().unwrap()));
    let window = addresses(app).remove(0);
    page_shows(&window, "ssh-again", &format!("JSON.stringify(codes) === '[\"{CODE}\"]'"));
    assert_eq!(window.url().unwrap().port(), Some(port));
    until(|| app.state::<Projects>().chooser(app).is_none());

    let start = &new_list(app, "list-to-remove");
    page_shows(start, "ssh-row-again", &listed);
    start.eval("document.querySelector('#host-rows .remove-project').click()").unwrap();
    page_shows(start, "ssh-removed", "document.getElementById('saved-hosts').hidden");
    assert!(saved().is_empty() && addresses(app).len() == 1);
    server.ends(|| close_tab(&window));
    for secret in [CODE, PHRASE] {
        assert!(!server.holds(secret), "{secret} is in a file");
    }
    app.exit(0);
}
