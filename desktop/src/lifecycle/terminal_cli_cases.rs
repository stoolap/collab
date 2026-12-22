use super::*;

#[test]
fn the_start_window_shows_a_terminal_cli_without_waiting_for_it() {
    let Ok(dir) = std::env::var("COLLAB_DESKTOP_TEST_DIR") else {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        run_window_test(
            "lifecycle::tests::terminal_cli_cases::the_start_window_shows_a_terminal_cli_without_waiting_for_it",
            dir.path(),
            &home,
            dir.path(),
            None,
        );
        return;
    };
    let dir = PathBuf::from(dir);
    let app = transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .setup(|app| {
            app.state::<Projects>().open(app.handle(), Ok(None))?;
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    let trial = dir.clone();
    app.run_return(move |app, event| {
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let window = app.state::<Projects>().chooser(app).unwrap();
        let (app, send, trial) = (app.clone(), send.clone(), trial.clone());
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exercise(&app, &window, &trial)));
            send.send(checked).unwrap();
            app.exit(0);
        });
    });
    if let Err(panic) = result.try_recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
    fs::write(dir.join("returned"), []).unwrap();
}

fn exercise(app: &tauri::AppHandle, window: &WebviewWindow, dir: &Path) {
    let home = collab::platform::paths::user_home().unwrap();
    let bin = home.join("<standalone>");
    fs::create_dir(&bin).unwrap();
    let standalone = bin.join("collab");
    let bundle = dir.join("paired-cli");
    for file in [&standalone, &bundle] {
        fs::write(file, "not run").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    const PAINTED: &str = "!document.getElementById('project-empty').hidden";
    const NOTICE: &str = "document.getElementById('terminal-cli')";
    const DETAIL: &str = "document.getElementById('terminal-cli-detail')";
    const FOUND: &str = "document.getElementById('terminal-cli-found').textContent === '~/<standalone>/collab'";
    let hidden = format!("{PAINTED} && {NOTICE}.hidden");
    let shown = format!("{PAINTED} && !{NOTICE}.hidden && ({FOUND})");
    page_shows(window, "start-before-cli", &hidden);
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        window.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
    crate::terminal_cli::publish(app, &std::env::join_paths([bin]).unwrap(), &bundle);
    page_shows(window, "terminal-cli-visible", &shown);
    screenshot(window, "terminal-cli-visible", &shown);
    window.eval("document.getElementById('terminal-cli-help').click()").unwrap();
    let detail = format!("{shown} && !{DETAIL}.hidden && {DETAIL}.textContent.includes('paired-cli')");
    screenshot(window, "terminal-cli-how", &detail);
    page_shows(window, "terminal-cli-help-open", &detail);
    window.eval("document.body.dataset.oldPage = '1'; document.getElementById('terminal-cli-dismiss').click(); location.replace('/projects.html')").unwrap();
    page_shows(window, "terminal-cli-dismissed", &format!("!document.body.dataset.oldPage && ({hidden})"));
    window.eval("localStorage.setItem('collab.desktop.dismissed-cli', '/other/cli'); location.replace('/projects.html')").unwrap();
    page_shows(window, "terminal-cli-different-path", &shown);
    assert_eq!(fs::read_to_string(&standalone).unwrap(), "not run");
}
