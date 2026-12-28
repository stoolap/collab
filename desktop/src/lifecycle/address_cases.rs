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
fn a_tab_with_unsaved_editor_changes_asks_before_it_closes_also_from_behind() {
    run("lifecycle::tests::address_cases::a_tab_with_unsaved_editor_changes_asks_before_it_closes_also_from_behind", 0, unsaved_case);
}

#[test]
#[cfg(target_os = "linux")]
fn a_load_that_failed_does_not_take_the_place_of_the_next_page() {
    run("lifecycle::tests::address_cases::a_load_that_failed_does_not_take_the_place_of_the_next_page", 0, failed_load_case);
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
        tauri::RunEvent::Exit => {
            if let Some(hosts) = app.try_state::<Hosts>() {
                hosts.stop();
            }
            crate::console::stop(app);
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
    // GTK runs on a libtest worker here. WebKitGTK can hang when that thread
    // exits after its event loop is gone. The parent checks this process instead.
    std::process::exit(0);
}

/// A page on a loopback port that answers each request with `answer`.
pub(super) fn site(answer: impl Fn() -> String + Send + 'static) -> String {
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

pub(super) fn page() -> String {
    let body = "<!doctype html><title>collab</title><p id=remote>A group's own page";
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

pub(super) fn enter(start: &Webview, address: &str) {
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

/// The app answers each request of `page-requests.js`, also one that it does not know, and the page stays.
fn requests_answered(page: &Webview, marker: &str) {
    page.eval(
        "window.requests = [];
         for (const [kind, address] of Object.entries({ notice: 'other/', bar: 'bar/?on=1', tabs: 'tabs/', press: 'drag/' }))
           __collabRequest(kind, `collab-caption://${address}`, open => window.requests.push(kind + open));",
    )
    .unwrap();
    page_shows(page, marker, "window.requests.join() === 'noticefalse,pressfalse,tabsfalse,barfalse'");
}

fn site_case(app: &tauri::AppHandle, start: &Webview) {
    page_shows(start, "address-start", LISTED);
    requests_answered(start, "list-requests");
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
    until(|| window.is_front() && app.state::<Projects>().chooser(app).is_none());
    let host = remote.strip_prefix("http://").unwrap();
    assert_eq!(window.title().unwrap(), host);
    window.eval("document.title = 'remote-project · collab'").unwrap();
    until(|| window.title().unwrap() == format!("remote-project — {host}"));
    page_shows(&window, "remote-page", "document.getElementById('remote')");
    requests_answered(&window, "remote-requests");
    context_menu_probe(&window, true);
    screenshot(&window, "address-window", "document.getElementById('remote')");
    // The switcher lists this page without treating it as a local project.
    assert!(app.state::<Projects>().claimed().is_empty());
    assert_eq!(crate::switcher::rows(app), [(window.label().to_owned(), format!("remote-project — {host} — Open"))]);
    let start = &new_list(app, "list-beside-address");
    crate::switcher::raise(app, window.label());
    until(|| window.is_front());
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
        "tab_menu",
        "tab_list",
        "tab_show",
        "tab_close",
        "tab_drag",
        "tab_move",
        "tab_new",
        "tab_fold",
        "window_button",
        "window_hover",
        "plugin:window|start_dragging",
        "plugin:window|set_theme",
        "plugin:webview|create_webview",
    ];
    for command in others.into_iter().chain(ssh) {
        let marker = format!("refused-{}", command.replace([':', '|'], "-"));
        window
            .eval(format!(
                "window.__TAURI_INTERNALS__.invoke('{command}', {{ address: '{remote}', attempt: 1, action: 'undo', value: 'x', host: 'x', label: 'x', left: 0, to: 0, steps: '__CHANNEL__:1', question: 1, answer: true, button: 'close', id: 'x', place: {{ host: 'x', folder: 'x' }} }}).then(() => {{ window.answered = 'ran' }}, () => {{ window.answered = '{marker}' }})"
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

    // A click on the page's notification raises the tab and reaches the page, which stays through many of them.
    tabs::raise(start);
    until(|| start.is_front());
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
    assert!(window.is_front());

    // The address is open already: its tab comes to the front, and the list closes.
    enter(start, &remote);
    until(|| app.state::<Projects>().chooser(app).is_none());
    assert!(window.is_front());
    assert_eq!(addresses(app).iter().map(Webview::label).collect::<Vec<_>>(), [window.label()]);

    let mut group = std::net::TcpStream::connect(host).unwrap();
    // The last tab gives its place to the list. With no local project, the window's close ends the app.
    close_tab(&window);
    until(|| addresses(app).is_empty() && app.state::<Projects>().chooser(app).is_some_and(|list| list.is_visible().unwrap() && tabs::alone(&list)));
    close_window(app);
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

    // The late answer neither shows the page nor touches the dialog that is open again.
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
    until(|| app.state::<Projects>().chooser(app).is_none());

    // Closing the list cancels too.
    let start = &new_list(app, "list-to-close");
    let (slow, hold, asked) = slow_site();
    enter(start, &slow);
    asked.recv_timeout(WAIT).unwrap();
    close_tab(start);
    until(|| app.state::<Projects>().chooser(app).is_none());
    drop(hold);
    until(|| addresses(app).len() == 1);
    assert!(second.is_front());
    app.exit(0);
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
        &format!("JSON.stringify([...document.querySelectorAll('#address-rows .project-path')].map(name => name.textContent)) === JSON.stringify({names})"),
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
        && !document.querySelector('#address-rows .project-status')";
    page_shows(start, "saved-only", only);
    screenshot(start, "saved-only", only);

    for name in ["orders", "website"] {
        let (root, data) = (home().join("work").join(name), home().join(name).join("12345678"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("root"), format!("{}\n", root.display())).unwrap();
    }
    transport::recent_changed(app);
    let both = "document.querySelectorAll('#project-rows li').length === 2 && document.getElementById('projects-title').textContent === 'Projects'";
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
    // Raising the open tab counts as an opening too.
    write([(&live, 1), (&gone, 2)]);
    until(|| app.state::<Projects>().chooser(app).is_none());
    let start = &new_list(app, "list-after-open");
    rows_show(start, "saved-gone-first", &[&gone, &live]);
    enter(start, &live);
    until(|| app.state::<Projects>().chooser(app).is_none());
    let start = &new_list(app, "list-after-raise");
    rows_show(start, "saved-raised", &[&live, &gone]);

    start.eval("document.querySelector('#address-rows .remove-project').click()").unwrap();
    rows_show(start, "saved-removed", &[&gone]);
    assert_eq!(saved(), [gone.as_str()]);
    assert_eq!(addresses(app).len(), 1, "Remove closed the open tab");
    start.eval("document.querySelector('#address-rows .remove-project').click()").unwrap();
    page_shows(start, "saved-none", "document.getElementById('saved-addresses').hidden");
    close_tab(&window);
    until(|| addresses(app).is_empty());

    // An address opens although its record cannot be written or read.
    fs::remove_file(&record).unwrap();
    fs::create_dir(&record).unwrap();
    enter(start, &live);
    opened(app);
    until(|| app.state::<Projects>().chooser(app).is_none());
    let start = &new_list(app, "list-unwritten");
    page_shows(start, "saved-unwritten", "document.querySelectorAll('#project-rows li').length === 2");
    app.exit(0);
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
    close_tab(&window);
    until(|| addresses(app).is_empty());
    let waited = asked.elapsed();
    println!("a page that hangs closed after {waited:?}");
    assert!(waited >= Duration::from_secs(1) && waited < Duration::from_secs(2), "{waited:?}");

    enter(&new_list(app, "unsaved-list-1"), &remote);
    let window = opened(app);
    edit(&window);
    close_tab(&window);
    asks(None);
    screenshot(&window, "unsaved-close", "true");
    // One question at a time, and Cancel keeps the page as it is.
    close_tab(&window);
    asks(CANCEL);
    until(|| !project_dialog(app, crate::unsaved::TITLE, None));
    page_shows(&window, "unsaved-kept", "document.getElementById('remote')");

    // Quit asks too, for a tab that is not in front. The question brings it there.
    let start = &new_list(app, "unsaved-list-2");
    Projects::quit(app);
    asks(CANCEL);
    assert!(!app.state::<Projects>().quitting() && window.is_front());

    // Its own close button is the same, from behind another tab.
    tabs::raise(start);
    until(|| start.is_front());
    close_tab(&window);
    asks(None);
    assert!(window.is_front());
    asks(DISCARD);
    until(|| addresses(app).is_empty());

    enter(start, &remote);
    edit(&opened(app));
    Projects::quit(app);
    asks(DISCARD);
}

/// The app thread hears of the failure only after it asked for the next page, as when a page loads itself
/// again while its connection ends.
#[cfg(target_os = "linux")]
fn failed_load_case(app: &tauri::AppHandle, start: &Webview) {
    use webkit2gtk::{LoadEvent, WebViewExt};
    page_shows(start, "address-start", LISTED);
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let (fail, failed) = channel();
    let origin = site(move || match asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
        // The connection ends without an answer.
        1 => {
            let _ = fail.send(());
            String::new()
        }
        _ => page(),
    });
    // As an SSH tab, but one that may go to the app's page at any time.
    let title = Some(("kite — trial".into(), Box::new(|_: &tauri::AppHandle, _: &str, _: Option<&str>| None) as _));
    let site = crate::address::Site { home: origin.parse().unwrap(), name: "trial".into(), title, rule: |_, _, _| Some(true) };
    let tab = crate::address::load(app, site).unwrap();
    let first = std::cell::Cell::new(true);
    tab.with_webview(move |view| {
        view.inner().connect_load_changed(move |view, event| {
            if event == LoadEvent::Started && first.replace(false) {
                failed.recv_timeout(Duration::from_secs(10)).unwrap();
                // The page's process hears of it, and its message waits for this thread.
                thread::sleep(Duration::from_millis(500));
                view.load_uri(&format!("{}/lost.html?host=trial&folder=kite", transport::APP_ORIGIN));
            }
        });
    })
    .unwrap();
    tab.eval("location.reload()").unwrap();
    page_shows(&tab, "lost-stays", super::ssh_cases::LOST);
    app.exit(0);
}

fn quit_case(app: &tauri::AppHandle, start: &Webview) {
    page_shows(start, "address-start", LISTED);
    enter(start, &site(page));
    opened(app);
    app.exit(7);
}
