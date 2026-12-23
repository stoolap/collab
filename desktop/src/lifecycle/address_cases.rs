use std::io::{Read, Write};
use std::net::TcpListener;

use super::*;
use crate::notices::Notifications;
use crate::ssh::Hosts;

#[test]
fn an_address_window_shows_only_its_own_site_and_stops_nothing() {
    run("lifecycle::tests::address_cases::an_address_window_shows_only_its_own_site_and_stops_nothing", 0, site_case);
}

#[test]
fn quit_does_not_wait_for_an_address_window() {
    run("lifecycle::tests::address_cases::quit_does_not_wait_for_an_address_window", 7, quit_case);
}

#[test]
fn a_cancelled_address_shows_no_window() {
    run("lifecycle::tests::address_cases::a_cancelled_address_shows_no_window", 0, cancel_case);
}

#[test]
fn a_saved_address_opens_from_its_row_until_it_is_removed() {
    run("lifecycle::tests::address_cases::a_saved_address_opens_from_its_row_until_it_is_removed", 0, saved_case);
}

#[test]
fn an_address_window_asks_before_it_drops_unsaved_text() {
    run("lifecycle::tests::address_cases::an_address_window_asks_before_it_drops_unsaved_text", 0, unsaved_case);
}

pub(super) fn run(test: &str, exit: i32, case: fn(&tauri::AppHandle, &Webview)) {
    let Ok(dir) = std::env::var("COLLAB_DESKTOP_TEST_DIR") else {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        run_window_test(test, dir.path(), &home, dir.path(), None);
        return;
    };
    let app = transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .manage(crate::notices::Notifications::default())
        .setup(|app| {
            app.state::<Projects>().open(app.handle(), Ok(None))?;
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    let code = app.run_return(move |app, event| match event {
        tauri::RunEvent::ExitRequested { code, api, .. } => app.state::<Projects>().exit_requested(app, code, &api),
        tauri::RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } => {
            app.state::<Projects>().destroyed(&label);
            if app.try_state::<Hosts>().is_some() {
                crate::remote::destroyed(app, &label);
            }
        }
        tauri::RunEvent::Exit => {
            if let Some(hosts) = app.try_state::<Hosts>() {
                hosts.stop();
            }
        }
        tauri::RunEvent::Ready => {
            let start = app.state::<Projects>().chooser(app).unwrap();
            let (app, send) = (app.clone(), send.clone());
            thread::spawn(move || {
                let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| case(&app, &start)));
                if checked.is_err() {
                    app.exit(1);
                }
                send.send(checked).unwrap();
            });
        }
        _ => {}
    });
    if let Err(panic) = result.recv_timeout(Duration::from_secs(3)).unwrap() {
        std::panic::resume_unwind(panic);
    }
    assert_eq!(code, exit);
    fs::write(PathBuf::from(dir).join("returned"), []).unwrap();
}

/// A page on a loopback port that answers each request with `answer`.
fn site(answer: impl Fn() -> String + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut head = [0; 4096];
            // The app's own check connects and sends nothing.
            if stream.read(&mut head).is_ok_and(|read| read > 0) {
                let _ = stream.write_all(answer().as_bytes());
            }
        }
    });
    origin
}

fn page() -> String {
    let body = "<!doctype html><title>collab</title><p id=remote>A group's own page";
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

fn enter(start: &Webview, address: &str) {
    let address = serde_json::json!(address);
    start
        .eval(format!(
            "if (!document.getElementById('address-dialog').open) document.getElementById('open-address').click();
             document.getElementById('address-field').value = {address};
             document.getElementById('address-open').click();"
        ))
        .unwrap();
}

fn refused(start: &Webview, marker: &str, text: &str) {
    let text = serde_json::json!(text);
    let shown = format!("(error => !error.hidden && error.textContent.includes({text}))(document.getElementById('address-error'))");
    page_shows(start, marker, &shown);
    screenshot(start, marker, &shown);
}

pub(super) fn addresses(app: &tauri::AppHandle) -> Vec<Webview> {
    tabs::pages(app).into_iter().filter(|window| window.label().starts_with("address-")).collect()
}

pub(super) fn opened(app: &tauri::AppHandle) -> Webview {
    until(|| matches!(&addresses(app)[..], [window] if window.is_visible().unwrap()));
    addresses(app).remove(0)
}

const LISTED: &str = "!document.getElementById('project-empty').hidden";
const CLOSED: &str = "!document.getElementById('address-dialog').open";

fn site_case(app: &tauri::AppHandle, start: &Webview) {
    page_shows(start, "address-start", LISTED);
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        start.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
    screenshot(start, "address-start", LISTED);
    enter(start, "http://collab.example/");
    refused(start, "address-form", "https://collab.example:8443");

    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    enter(start, &format!("http://{free}/"));
    refused(start, "address-no-answer", &format!("Nothing answers at http://{free}."));
    assert!(addresses(app).is_empty());

    let remote = site(page);
    let target = remote.replace("127.0.0.1", "localhost");
    let sign_in = site(move || format!("HTTP/1.1 302 Found\r\nLocation: {target}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
    enter(start, &sign_in);
    refused(start, "address-sign-in", "sends you to localhost");
    until(|| addresses(app).is_empty());

    enter(start, &format!("{remote}/"));
    let window = opened(app);
    page_shows(start, "address-dialog-closed", CLOSED);
    let host = remote.strip_prefix("http://").unwrap();
    assert_eq!(window.title().unwrap(), host);
    window.eval("document.title = 'remote-project · collab'").unwrap();
    until(|| window.title().unwrap() == format!("remote-project — {host}"));
    page_shows(&window, "remote-page", "document.getElementById('remote')");
    context_menu_probe(&window, true);
    screenshot(&window, "address-window", "document.getElementById('remote')");
    // The switcher lists this window without treating it as a local project.
    assert!(app.state::<Projects>().claimed().is_empty());
    assert_eq!(crate::switcher::rows(app), [(window.label().to_owned(), format!("remote-project — {host} — Open"))]);
    window.window().hide().unwrap();
    crate::switcher::raise(app, window.label()).unwrap();
    until(|| window.is_visible().unwrap());
    let ssh = ["ssh_connect", "ssh_answer", "ssh_open", "ssh_cancel", "ssh_remove"];
    let others = [
        "recent_list",
        "address_open",
        "address_cancel",
        "address_remove",
        "terminal_command",
        "quit_app",
        "start_help",
        "start_releases",
        "plugin:window|set_title",
        "project_switcher",
    ];
    for command in others.into_iter().chain(ssh) {
        let marker = format!("refused-{}", command.replace([':', '|'], "-"));
        window
            .eval(format!(
                "window.__TAURI_INTERNALS__.invoke('{command}', {{ address: '{remote}', attempt: 1, action: 'undo', value: 'x', host: 'x', steps: '__CHANNEL__:1', question: 1, answer: true, id: 'x', place: {{ host: 'x', folder: 'x' }} }}).then(() => {{ window.answered = 'ran' }}, () => {{ window.answered = '{marker}' }})"
            ))
            .unwrap();
        page_shows(&window, &marker, &format!("window.answered === '{marker}'"));
    }
    // Only the address that opened is saved, and its page could not remove it.
    assert_eq!(saved(), [remote.as_str()]);
    let other = remote.replace("127.0.0.1", "localhost");
    window.eval(format!("location.href = '{other}/other'")).unwrap();
    // Only HTTP(S) links reach the system browser.
    window.eval("window.opened = String(window.open('mailto:a@collab.example'))").unwrap();
    page_shows(&window, "still-here", "document.getElementById('remote') && window.opened === 'null'");
    assert_eq!(window.url().unwrap().origin().ascii_serialization(), remote);

    // A click on the page's notification raises the window and reaches the page, which stays through many of them.
    window.window().hide().unwrap();
    let notify = |i: u32| window.eval(format!("new Notification('Notice', {{ body: 'text' }}).onclick = () => {{ window.clicked = {i}; }}")).unwrap();
    let open = || Notifications::page_notice(app, window.label());
    for i in 1..=6 {
        let before = open();
        notify(i);
        until(|| open() != before);
    }
    // These are over the limit, so the sixth stays and its own handler runs.
    let sixth = open().unwrap();
    (7..=10).for_each(notify);
    page_shows(&window, "notified", "document.getElementById('remote')");
    assert_eq!(open(), Some(sixth));
    Notifications::activate(app, sixth);
    page_shows(&window, "notice-clicked", "window.clicked === 6");
    assert!(window.is_visible().unwrap());

    enter(start, &remote);
    page_shows(start, "address-raised", CLOSED);
    assert_eq!(addresses(app).iter().map(Webview::label).collect::<Vec<_>>(), [window.label()]);

    start.window().close().unwrap();
    until(|| app.state::<Projects>().chooser(app).is_none());
    page_shows(&window, "alone", "document.getElementById('remote')");
    let mut group = std::net::TcpStream::connect(host).unwrap();
    // The last window's close ends the app, as the start window's does.
    window.window().close().unwrap();
    group.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    let mut answer = String::new();
    group.read_to_string(&mut answer).unwrap();
    assert!(answer.contains("A group's own page"));
}

/// A site that answers only after the returned sender is dropped, and tells when it is asked.
fn slow_site() -> (String, std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
    let (hold, held) = channel::<()>();
    let (ask, asked) = channel();
    let origin = site(move || {
        let _ = ask.send(());
        let _ = held.recv();
        page()
    });
    (origin, hold, asked)
}

fn cancel_case(app: &tauri::AppHandle, start: &Webview) {
    const WAIT: Duration = Duration::from_secs(10);
    const PENDING: &str = "document.getElementById('address-open').disabled && document.getElementById('address-field').readOnly";
    const READY: &str = "document.getElementById('address-dialog').open && document.getElementById('address-error').hidden
        && !document.getElementById('address-open').disabled && document.getElementById('address-field').value === 'next'";
    page_shows(start, "address-start", LISTED);
    let (slow, hold, asked) = slow_site();
    enter(start, &slow);
    asked.recv_timeout(WAIT).unwrap();
    page_shows(start, "address-pending", PENDING);
    let first = addresses(app).remove(0);
    assert!(!first.is_visible().unwrap());
    start.eval("document.getElementById('address-cancel').click()").unwrap();
    page_shows(start, "address-cancelled", &format!("{CLOSED} && !document.getElementById('address-open').disabled"));

    // The late answer neither shows the window nor touches the dialog that is open again.
    start.eval("document.getElementById('open-address').click(); document.getElementById('address-field').value = 'next'").unwrap();
    page_shows(start, "address-again", READY);
    drop(hold);
    until(|| {
        assert!(!addresses(app).iter().any(|window| window.is_visible().unwrap_or(false)));
        addresses(app).is_empty()
    });
    page_shows(start, "address-kept", READY);
    assert!(saved().is_empty(), "a cancelled address was saved");

    // A cancelled attempt does not take the next one's window for the same address with it.
    let (slow, hold, asked) = slow_site();
    enter(start, &slow);
    asked.recv_timeout(WAIT).unwrap();
    let first = addresses(app).remove(0);
    start.eval("document.getElementById('address-dialog').close()").unwrap();
    page_shows(start, "address-escaped", &format!("{CLOSED} && !document.getElementById('address-open').disabled"));
    enter(start, &slow);
    until(|| addresses(app).len() == 2);
    drop(hold);
    let second = opened(app);
    assert_ne!(second.label(), first.label());
    page_shows(start, "address-opened", CLOSED);
    second.window().close().unwrap();
    until(|| addresses(app).is_empty());

    // Closing the start window cancels too, and then no window is left.
    let (slow, hold, asked) = slow_site();
    enter(start, &slow);
    asked.recv_timeout(WAIT).unwrap();
    start.window().close().unwrap();
    until(|| app.state::<Projects>().chooser(app).is_none());
    drop(hold);
}

fn home() -> PathBuf {
    collab::platform::paths::collab_home().unwrap()
}

fn saved() -> Vec<String> {
    crate::address::saved::list(&home()).unwrap()
}

/// The start screen shows these address rows, in this order.
fn rows_show(start: &Webview, marker: &str, addresses: &[&str]) {
    let names = serde_json::json!(addresses);
    page_shows(
        start,
        marker,
        &format!("JSON.stringify([...document.querySelectorAll('#address-rows .project-name')].map(name => name.textContent)) === JSON.stringify({names})"),
    );
}

fn saved_case(app: &tauri::AppHandle, start: &Webview) {
    const FIRST_ROW: &str = "document.querySelector('#address-rows .project-row').click()";
    page_shows(start, "saved-start", LISTED);
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        start.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
    let live = site(page);
    let gone = format!("http://{}", TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap());
    let record = home().join("desktop-addresses.json");
    let write = |rows: [(&str, u64); 2]| {
        let rows: Vec<_> = rows.iter().map(|(address, last_opened)| serde_json::json!({ "address": address, "last_opened": last_opened })).collect();
        fs::write(&record, serde_json::to_vec(&rows).unwrap()).unwrap();
        transport::recent_changed(app);
    };
    write([(&live, 1), (&gone, 2)]);
    rows_show(start, "saved-rows", &[&gone, &live]);
    let only = "document.getElementById('projects-title').textContent === 'Open a project' && !document.getElementById('project-empty').hidden
        && [...document.querySelectorAll('#address-rows .project-status')].every(status => status.textContent === 'Address' && !status.dataset.state)";
    page_shows(start, "saved-only", only);
    screenshot(start, "saved-only", only);

    for name in ["orders", "website"] {
        let (root, data) = (home().join("work").join(name), home().join(name).join("12345678"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("root"), format!("{}\n", root.display())).unwrap();
    }
    transport::recent_changed(app);
    let both = "document.querySelectorAll('#project-rows li').length === 2 && document.getElementById('projects-title').textContent === 'Your projects'";
    page_shows(start, "saved-both", both);
    screenshot(start, "saved-both", both);

    start.eval(FIRST_ROW).unwrap();
    refused(start, "saved-no-answer", &format!("Nothing answers at {gone}."));
    start.eval("document.getElementById('address-cancel').click()").unwrap();
    page_shows(start, "saved-closed", CLOSED);
    assert_eq!(saved(), [gone.as_str(), &live], "an address that did not open moved up");

    write([(&live, 3), (&gone, 2)]);
    rows_show(start, "saved-live-first", &[&live, &gone]);
    start.eval(FIRST_ROW).unwrap();
    let window = opened(app);
    page_shows(start, "saved-opened", CLOSED);
    // Raising the open window counts as an opening too.
    write([(&live, 1), (&gone, 2)]);
    rows_show(start, "saved-gone-first", &[&gone, &live]);
    enter(start, &live);
    rows_show(start, "saved-raised", &[&live, &gone]);
    page_shows(start, "saved-raised-closed", CLOSED);

    start.eval("document.querySelector('#address-rows .remove-project').click()").unwrap();
    rows_show(start, "saved-removed", &[&gone]);
    assert_eq!(saved(), [gone.as_str()]);
    assert_eq!(addresses(app).len(), 1, "Remove closed the open window");
    start.eval("document.querySelector('#address-rows .remove-project').click()").unwrap();
    page_shows(start, "saved-none", "document.getElementById('saved-addresses').hidden");
    window.window().close().unwrap();
    until(|| addresses(app).is_empty());

    // An address opens although its record cannot be written or read.
    fs::remove_file(&record).unwrap();
    fs::create_dir(&record).unwrap();
    enter(start, &live);
    let window = opened(app);
    page_shows(start, "saved-unwritten", &format!("{CLOSED} && document.querySelectorAll('#project-rows li').length === 2"));
    start.window().close().unwrap();
    until(|| app.state::<Projects>().chooser(app).is_none());
    window.window().close().unwrap();
}

fn unsaved_case(app: &tauri::AppHandle, start: &Webview) {
    const CANCEL: Option<gtk::ResponseType> = Some(gtk::ResponseType::Cancel);
    const DISCARD: Option<gtk::ResponseType> = Some(gtk::ResponseType::Reject);
    let asks = |answer| until(|| project_dialog(app, crate::unsaved::TITLE, answer));
    page_shows(start, "unsaved-start", LISTED);
    let remote = site(page);

    // A page that hangs closes without a question after the limit.
    enter(start, &remote);
    let window = opened(app);
    edit(&window);
    window.eval("for (const end = Date.now() + 2000; Date.now() < end;);").unwrap();
    let asked = std::time::Instant::now();
    window.window().close().unwrap();
    until(|| addresses(app).is_empty());
    let waited = asked.elapsed();
    println!("a page that hangs closed after {waited:?}");
    assert!(waited >= Duration::from_secs(1) && waited < Duration::from_secs(2), "{waited:?}");

    enter(start, &remote);
    let window = opened(app);
    edit(&window);
    window.window().close().unwrap();
    asks(None);
    screenshot(&window, "unsaved-close", "true");
    // One question at a time, and Cancel keeps the page as it is.
    window.window().close().unwrap();
    asks(CANCEL);
    until(|| !project_dialog(app, crate::unsaved::TITLE, None));
    page_shows(&window, "unsaved-kept", "document.getElementById('remote')");

    // Quit asks too, for a window that is not in front.
    window.window().hide().unwrap();
    Projects::quit(app);
    asks(CANCEL);
    assert!(!app.state::<Projects>().quitting() && window.is_visible().unwrap());

    window.window().close().unwrap();
    asks(DISCARD);
    until(|| addresses(app).is_empty());

    enter(start, &remote);
    edit(&opened(app));
    Projects::quit(app);
    asks(DISCARD);
}

fn quit_case(app: &tauri::AppHandle, start: &Webview) {
    page_shows(start, "address-start", LISTED);
    enter(start, &site(page));
    opened(app);
    app.exit(7);
}
