use std::io::{Read, Write};
use std::net::TcpListener;

use super::*;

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

fn run(test: &str, exit: i32, case: fn(&tauri::AppHandle, &WebviewWindow)) {
    let Ok(dir) = std::env::var("COLLAB_DESKTOP_TEST_DIR") else {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        run_window_test(test, dir.path(), &home, dir.path(), None);
        return;
    };
    let app = transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .setup(|app| {
            app.state::<Projects>().open(app.handle(), Ok(None))?;
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    let code = app.run_return(move |app, event| match event {
        tauri::RunEvent::ExitRequested { code, api, .. } => app.state::<Projects>().exit_requested(app, code, &api),
        tauri::RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } => app.state::<Projects>().destroyed(&label),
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
    let body = "<!doctype html><title>remote-project</title><p id=remote>A group's own page";
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

fn enter(start: &WebviewWindow, address: &str) {
    let address = serde_json::json!(address);
    start
        .eval(format!(
            "if (!document.getElementById('address-dialog').open) document.getElementById('open-address').click();
             document.getElementById('address-field').value = {address};
             document.getElementById('address-open').click();"
        ))
        .unwrap();
}

fn refused(start: &WebviewWindow, marker: &str, text: &str) {
    let text = serde_json::json!(text);
    let shown = format!("(error => !error.hidden && error.textContent.includes({text}))(document.getElementById('address-error'))");
    page_shows(start, marker, &shown);
    screenshot(start, marker, &shown);
}

fn addresses(app: &tauri::AppHandle) -> Vec<WebviewWindow> {
    app.webview_windows().into_values().filter(|window| window.label().starts_with("address-")).collect()
}

fn opened(app: &tauri::AppHandle) -> WebviewWindow {
    until(|| matches!(&addresses(app)[..], [window] if window.is_visible().unwrap()));
    addresses(app).remove(0)
}

const LISTED: &str = "!document.getElementById('project-empty').hidden";
const CLOSED: &str = "!document.getElementById('address-dialog').open";

fn site_case(app: &tauri::AppHandle, start: &WebviewWindow) {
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
    until(|| window.title().unwrap() == format!("{host} — remote-project"));
    page_shows(&window, "remote-page", "document.getElementById('remote')");
    // The tray and the menu bar list the claimed projects.
    assert!(app.state::<Projects>().claimed().is_empty());
    assert!(transport::project_menu(app).unwrap().is_empty());
    for command in ["recent_list", "address_open", "address_cancel", "quit_app", "plugin:window|set_title"] {
        let marker = format!("refused-{}", command.replace([':', '|'], "-"));
        window
            .eval(format!(
                "window.__TAURI_INTERNALS__.invoke('{command}', {{ address: '{remote}', attempt: 1, value: 'x' }}).then(() => {{ window.answered = 'ran' }}, () => {{ window.answered = '{marker}' }})"
            ))
            .unwrap();
        page_shows(&window, &marker, &format!("window.answered === '{marker}'"));
    }
    let other = remote.replace("127.0.0.1", "localhost");
    window.eval(format!("location.href = '{other}/other'")).unwrap();
    // Only HTTP(S) links reach the system browser.
    window.eval("window.opened = String(window.open('mailto:a@collab.example'))").unwrap();
    page_shows(&window, "still-here", "document.getElementById('remote') && window.opened === 'null'");
    assert_eq!(window.url().unwrap().origin().ascii_serialization(), remote);

    enter(start, &remote);
    page_shows(start, "address-raised", CLOSED);
    assert_eq!(addresses(app).iter().map(WebviewWindow::label).collect::<Vec<_>>(), [window.label()]);

    start.close().unwrap();
    until(|| app.state::<Projects>().chooser(app).is_none());
    page_shows(&window, "alone", "document.getElementById('remote')");
    let mut group = std::net::TcpStream::connect(host).unwrap();
    // The last window's close ends the app, as the start window's does.
    window.close().unwrap();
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

fn cancel_case(app: &tauri::AppHandle, start: &WebviewWindow) {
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
    second.close().unwrap();
    until(|| addresses(app).is_empty());

    // Closing the start window cancels too, and then no window is left.
    let (slow, hold, asked) = slow_site();
    enter(start, &slow);
    asked.recv_timeout(WAIT).unwrap();
    start.close().unwrap();
    until(|| app.state::<Projects>().chooser(app).is_none());
    drop(hold);
}

fn quit_case(app: &tauri::AppHandle, start: &WebviewWindow) {
    page_shows(start, "address-start", LISTED);
    enter(start, &site(page));
    opened(app);
    app.exit(7);
}
