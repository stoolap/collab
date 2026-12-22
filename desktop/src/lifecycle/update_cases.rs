use super::*;
use crate::update::{Status, Updates};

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

fn exercise(app: &tauri::AppHandle, window: &WebviewWindow) {
    page_shows(window, "update-disabled", "!document.getElementById('project-empty').hidden && document.getElementById('desktop-update').hidden");
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        window.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
    for (status, scene, text, actions) in [
        (Status::Ready, "update-ready", "Collab 1.2.3 is ready", "install,cancel"),
        (Status::WaitingForProjects, "update-wait-projects", "Stop running projects", "install,cancel"),
        (Status::WaitingForTerminal, "update-wait-terminal", "Close terminal sessions", "install,cancel"),
        (Status::Failed, "update-failed", "Could not install Collab 1.2.3", "check"),
        (Status::Ready, "update-ready-again", "Collab 1.2.3 is ready", "install,cancel"),
    ] {
        Updates::show_fixture(app, status, "1.2.3");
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
}

fn visible(text: &str, actions: &str) -> String {
    format!(
        "!document.getElementById('desktop-update').hidden && document.getElementById('update-detail').textContent.includes('{text}')
         && Array.from(document.querySelectorAll('[data-update]:not([hidden])'), button => button.dataset.update).join(',') === '{actions}'"
    )
}
