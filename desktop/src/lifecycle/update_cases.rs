use super::*;
use crate::notices::Notifications;
use crate::update::fake_release::{Answer, FakeRelease, PACKAGE, VERSION};
use crate::update::{Action, Status, Updates};

#[test]
fn the_start_window_shows_update_status_and_sends_cancel() {
    const TEST: &str = "lifecycle::tests::update_cases::the_start_window_shows_update_status_and_sends_cancel";
    let Ok(dir) = std::env::var("COLLAB_DESKTOP_TEST_DIR") else {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        run_window_test(TEST, dir.path(), &home, dir.path(), None);
        // WebKit may keep the test's output pipes open until its parent has exited.
        let children = fs::read_to_string(dir.path().join("webkit-children")).unwrap();
        until(|| {
            children.lines().all(|pid| {
                fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|stat| stat.rsplit_once(") ").map(|(_, fields)| !fields.starts_with("Z ")))
                    != Some(true)
            })
        });
        return;
    };
    let app = transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .setup(|app| {
            app.manage(Updates::new(None, app.config()));
            app.state::<Projects>().open(app.handle(), Ok(None))?;
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    app.run_return(move |app, event| {
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let window = app.state::<Projects>().chooser(app).unwrap();
        let (app, send) = (app.clone(), send.clone());
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exercise(&app, &window)));
            send.send((checked, web_processes())).unwrap();
            app.exit(0);
        });
    });
    let (checked, children) = result.try_recv().unwrap();
    if let Err(panic) = checked {
        std::panic::resume_unwind(panic);
    }
    let dir = Path::new(&dir);
    fs::write(dir.join("webkit-children"), children.iter().map(u32::to_string).collect::<Vec<_>>().join("\n")).unwrap();
    fs::write(dir.join("returned"), []).unwrap();
}

#[test]
fn the_app_looks_for_an_update_without_a_click() {
    const TEST: &str = "lifecycle::tests::update_cases::the_app_looks_for_an_update_without_a_click";
    let Ok(dir) = std::env::var("COLLAB_DESKTOP_TEST_DIR") else {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        run_window_test(TEST, dir.path(), &home, dir.path(), None);
        return;
    };
    let server = FakeRelease::start(Answer::Unavailable);
    let mut context: tauri::Context<tauri::Wry> = tauri::tauri_build_context!();
    server.configure(context.config_mut());
    context.package_info_mut().version = "0.1.0".parse().unwrap();
    let app = transport::builder(tauri::Builder::default().any_thread().plugin(tauri_plugin_updater::Builder::new().build()))
        .manage(Projects::default())
        .manage(Notifications::default())
        .setup(|app| {
            app.manage(Updates::new(None, app.config()));
            Ok(())
        })
        .build(context)
        .unwrap();
    let (send, result) = channel();
    let mut server = Some(server);
    app.run_return(move |app, event| {
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let (app, send, server) = (app.clone(), send.clone(), server.take().unwrap());
        thread::spawn(move || {
            send.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check_without_a_click(&app, &server)))).unwrap();
            app.exit(0);
        });
    });
    if let Err(panic) = result.try_recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
    fs::write(Path::new(&dir).join("returned"), []).unwrap();
}

fn check_without_a_click(app: &tauri::AppHandle, server: &FakeRelease) {
    const EVERY: Duration = Duration::from_millis(40);
    let status = || serde_json::to_value(app.state::<Updates>().view()).unwrap()["status"].as_str().unwrap().to_owned();
    let act = |action| {
        let handle = app.clone();
        app.run_on_main_thread(move || Updates::act(&handle, action)).unwrap();
    };
    let asked = |path: &str| server.requests().iter().filter(|request| *request == path).count();
    let more_checks = || {
        let before = asked("/update");
        until(|| asked("/update") >= before + 3);
    };

    // This build turns the updates off, as `COLLAB_NO_UPDATE` does.
    Updates::start(app, EVERY, EVERY);
    thread::sleep(EVERY * 5);
    assert_eq!(server.requests(), [""; 0]);

    // The first answers fail, then name an older version.
    app.state::<Updates>().enable();
    Updates::start(app, EVERY, EVERY);
    more_checks();
    assert_eq!(status(), "idle");
    server.set(Answer::Release("0.0.1", PACKAGE));
    more_checks();
    assert_eq!(status(), "idle");
    assert_eq!(asked("/package"), 0);

    // The timer alone gets to `ready` and sends the notice.
    assert_eq!(Notifications::update_notice(app), None);
    server.set(Answer::Release(VERSION, PACKAGE));
    until(|| status() == "ready");
    until(|| Notifications::update_notice(app) == Some(1));
    let checks = asked("/update");
    thread::sleep(EVERY * 5);
    assert_eq!((asked("/update"), asked("/package")), (checks, 1), "a check ran over an update that is ready");

    // The timer does not offer or load the version that the person cancelled. Their own check does.
    act(Action::Cancel);
    until(|| status() == "cancelled");
    more_checks();
    assert_eq!((status().as_str(), asked("/package")), ("cancelled", 1));
    act(Action::Check);
    until(|| status() == "ready");
    assert_eq!((asked("/package"), Notifications::update_notice(app)), (2, Some(1)));

    // A click during a quiet download shows it and starts no second one.
    server.set(Answer::HeldPackage(VERSION));
    app.state::<Updates>().enable();
    until(|| asked("/package") == 3);
    assert_eq!(status(), "idle");
    let checks = asked("/update");
    act(Action::Check);
    until(|| status() == "checking");
    thread::sleep(EVERY * 5);
    assert_eq!((asked("/update"), asked("/package")), (checks, 3));
    server.set(Answer::Release(VERSION, PACKAGE));
    until(|| status() == "ready");
    thread::sleep(EVERY * 5);
    assert_eq!((asked("/package"), Notifications::update_notice(app)), (3, Some(1)), "a second notice for one version");

    // Closing the dialog keeps the update. Closing it during a check stops the check.
    act(Action::Close);
    act(Action::Cancel);
    until(|| status() == "cancelled");
    server.set(Answer::HeldPackage(VERSION));
    act(Action::Check);
    until(|| asked("/package") == 4);
    assert_eq!(status(), "checking");
    act(Action::Close);
    until(|| status() == "idle");
    server.set(Answer::Release(VERSION, PACKAGE));
    more_checks();
    assert_eq!(status(), "idle");
    app.state::<Updates>().stop();
    thread::sleep(EVERY * 3);
    let checks = asked("/update");
    thread::sleep(EVERY * 5);
    assert_eq!(asked("/update"), checks, "the timer outlived the app");
}

fn exercise(app: &tauri::AppHandle, window: &Webview) {
    page_shows(window, "update-disabled", "!document.getElementById('project-empty').hidden && document.getElementById('desktop-update').hidden");
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        window.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
    Updates::show_fixture(app, Status::Idle, None, None);
    let idle = nothing_to_do("");
    page_shows(window, "update-idle", &idle);
    screenshot(window, "update-idle", &idle);
    for (status, scene, text, actions) in [
        (Status::Ready, "update-ready", "Collab 1.2.3 is ready", "install,cancel"),
        (Status::WaitingForProjects, "update-wait-projects", "Stop running projects", "install,cancel"),
        (Status::WaitingForTerminal, "update-wait-terminal", "Close terminal sessions", "install,cancel"),
        (Status::Failed, "update-failed", "Could not install Collab 1.2.3", "check"),
        (Status::Ready, "update-ready-again", "Collab 1.2.3 is ready", "install,cancel"),
    ] {
        Updates::show_fixture(app, status, Some("1.2.3"), None);
        let condition = visible(text, actions);
        page_shows(window, scene, &condition);
        if scene == "update-ready-again" {
            screenshot(window, "update-ready", &condition);
        } else if status != Status::Ready {
            screenshot(window, scene, &condition);
        }
    }
    window.eval("document.querySelector('[data-update=cancel]').click()").unwrap();
    let cancelled = visible("Update cancelled", "check");
    page_shows(window, "update-cancelled", &cancelled);
    screenshot(window, "update-cancelled", &cancelled);

    // The person's own check, with each way that it ends. A new number opens the dialog again.
    let status = || serde_json::to_value(app.state::<Updates>().view()).unwrap()["status"].as_str().unwrap().to_owned();
    for (asked, ended, version, scene, title, buttons, closed) in [
        (1, Status::Checking, None, "update-dialog-checking", "Checking for updates…", "Cancel", "idle"),
        (2, Status::Current, None, "update-dialog-current", "Collab is up to date", "Close", "current"),
        (3, Status::Failed, None, "update-dialog-failed", "Check for updates", "Try again,Close", "idle"),
        (4, Status::Ready, Some("1.2.3"), "update-dialog-ready", "Collab 1.2.3 is ready to install", "Restart to update,Later", "ready"),
    ] {
        window.eval("document.getElementById('check-updates').focus()").unwrap();
        // The first check runs when the page draws it. The others have ended before.
        Updates::show_fixture(app, ended, version, Some(asked));
        let shown = format!(
            "document.getElementById('desktop-update').hidden && document.querySelector('#update-dialog:modal #update-dialog-title')?.textContent === '{title}'
             && document.activeElement.id === 'update-close'
             && document.querySelector('#update-dialog .connection-logo svg').checkVisibility() === {checking}
             && document.getElementById('update-notice').checkVisibility() === {failed}
             && Array.from(document.querySelectorAll('#update-dialog button:not([hidden])'), button => button.textContent).join(',') === '{buttons}'
             && {form}",
            checking = ended == Status::Checking,
            failed = ended == Status::Failed,
            form = start_button_cases::dialog_form("update"),
        );
        page_shows(window, scene, &shown);
        screenshot(window, scene, &shown);
        window.eval("document.activeElement.click()").unwrap();
        until(|| status() == closed);
        let after = match ended {
            Status::Ready => format!("{} && document.activeElement.dataset.update === 'install'", visible("Collab 1.2.3 is ready", "install,cancel")),
            Status::Current => format!("{} && document.activeElement.dataset.update === 'check'", nothing_to_do("Up to date")),
            _ => format!("{} && document.activeElement.dataset.update === 'check'", nothing_to_do("")),
        };
        let after = format!("!document.querySelector('dialog[open]') && {after}");
        page_shows(window, &format!("{scene}-closed"), &after);
        if ended == Status::Current {
            screenshot(window, "update-current", &after);
        }
    }
}

/// No card, `beside` next to the version, and the button of the foot row.
fn nothing_to_do(beside: &str) -> String {
    format!(
        "document.getElementById('desktop-update').hidden && document.getElementById('update-current').textContent === '{beside}'
         && document.getElementById('check-updates').offsetWidth > 0"
    )
}

fn visible(text: &str, actions: &str) -> String {
    format!(
        "!document.getElementById('desktop-update').hidden && document.getElementById('update-detail').textContent.includes('{text}')
         && Array.from(document.querySelectorAll('#desktop-update [data-update]:not([hidden])'), button => button.dataset.update).join(',') === '{actions}'"
    )
}
