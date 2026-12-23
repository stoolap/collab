use collab::app::WaitKind;
use collab::platform::ipc::project::{Kind, Record};
use collab::runtime::server;

use super::*;

const DOCK: &str = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="dock.line.ed"]')"#;
const MESSAGE: &str = "member wrote while hidden";

#[test]
fn two_supervised_projects_keep_their_own_pages_and_quit() {
    if let Some(project) = std::env::var_os("COLLAB_DESKTOP_TEST_PROJECT") {
        let cli = PathBuf::from(std::env::var_os("COLLAB_DESKTOP_TEST_CLI").unwrap());
        let dir = PathBuf::from(std::env::var_os("COLLAB_DESKTOP_TEST_DIR").unwrap());
        pair(Path::new(&project), &cli, &dir);
        fs::write(dir.join("returned"), []).unwrap();
    } else {
        run_pair(&build_cli(), "lifecycle::tests::process_cases::two_supervised_projects_keep_their_own_pages_and_quit");
    }
}

fn pair(project: &Path, cli: &Path, dir: &Path) {
    let _search = child::find_search_path(|_, _| {}).unwrap();
    let roots = [project.to_owned(), project.with_file_name("other project")];
    let projects = roots.map(|root| Paths::near(&root).unwrap());
    let pair = projects.clone();
    let app = transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .manage(Notifications::default())
        .manage(TestCli(cli.to_owned()))
        .setup(move |app| {
            for project in pair {
                app.state::<Projects>().open(app.handle(), Ok(Some(project.root)))?;
            }
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    let dir = dir.to_owned();
    let fixture = projects.clone();
    let code = app.run_return(move |app, event| match event {
        tauri::RunEvent::ExitRequested { code, api, .. } => app.state::<Projects>().exit_requested(app, code, &api),
        tauri::RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } => app.state::<Projects>().destroyed(&label),
        tauri::RunEvent::Ready => {
            let app = app.clone();
            let dir = dir.clone();
            let fixture = fixture.clone();
            let send = send.clone();
            thread::spawn(move || {
                let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exercise(&app, &fixture, &dir)));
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
    assert_eq!(code, 7);
    for paths in &projects {
        assert!(server::start(paths).is_ok(), "Quit left the project lock held for {}", paths.root.display());
    }
}

fn exercise(app: &tauri::AppHandle, projects: &[Paths; 2], dir: &Path) {
    let [first, second] = projects.each_ref().map(|paths| app.state::<Projects>().project_window(app, &paths.root).unwrap());
    let [one, two] = [&first, &second].map(|window| transport::workspace(window).unwrap().lifecycle.clone());
    let setup = "document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id$=row-0]')";
    let empty = dir.join("pending startup");
    fs::create_dir(&empty).unwrap();
    let (send, pending) = channel();
    let ui = app.clone();
    app.run_on_main_thread(move || {
        let lifecycle = Lifecycle::default();
        let window = transport::worker_window(&ui, "pending", lifecycle.clone(), None).unwrap();
        ui.state::<Projects>().hide(&window).unwrap();
        send.send((window, lifecycle)).unwrap();
    })
    .unwrap();
    let (pending, lifecycle) = pending.recv_timeout(Duration::from_secs(5)).unwrap();
    until(|| !pending.is_visible().unwrap());
    let window = pending.clone();
    let path = empty.clone();
    app.run_on_main_thread(move || lifecycle.open(&window, Ok(Some(path)))).unwrap();
    until(|| pending.is_visible().unwrap());
    page_shows(&pending, "worker-startup-before-close", setup);
    pending.window().close().unwrap();
    until(|| app.get_webview(pending.label()).is_none());
    assert!(!Paths::near(&empty).unwrap().data.join("db").exists());

    first.window().set_focus().unwrap();
    page_shows(&first, "worker-setup", setup);
    screenshot(&first, "worker-setup", setup);
    first
        .eval("window.__TAURI_INTERNALS__.invoke('terminal_command', { action: 'undo' }).catch(error => { document.body.dataset.refused = String(error); })")
        .unwrap();
    page_shows(&first, "worker-has-no-terminal-command", "document.body.dataset.refused === 'Command requires its local Collab page'");
    let shadow = "document.querySelector('.tsp-surface')?.shadowRoot";
    marked_backdrop(
        &first,
        "backdrop-setup",
        &format!("{shadow}?.querySelector('[data-role=\"collab.setup\"]')"),
        "document.documentElement.scrollHeight === document.documentElement.clientHeight",
    );
    first.eval("document.body.dataset.oldPage = '1'; location.reload()").unwrap();
    page_shows(&first, "worker-setup-reloaded", &format!("!document.body.dataset.oldPage && ({setup})"));
    for (window, paths) in [(&first, &projects[0]), (&second, &projects[1])] {
        for (step, suffix) in [("setup", "row-1"), ("first-commit", "actions.shared"), ("trust", "actions.skip")] {
            let button = format!(r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id$="{suffix}"]')"#);
            let name = serde_json::json!(paths.root);
            let condition = match step {
                "setup" => format!(
                    "({button})?.textContent.includes('Claude Code: Ready') && document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes({name})"
                ),
                "first-commit" => button.clone(),
                _ => format!("({button}) && document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes({name})"),
            };
            page_shows(window, &format!("worker-{step}"), &condition);
            if window.label() == first.label() {
                screenshot(window, &format!("worker-{step}"), &condition);
            }
            window.eval(format!("({button}).click()")).unwrap();
        }
        page_shows(window, "worker-running", DOCK);
    }

    let button = "document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('.cb-project-switcher')";
    page_shows(&first, "worker-project-switcher", &format!("({button})?.matches(':not([hidden])') && ({button}).title === 'project <not-html>'"));

    let order = || crate::switcher::rows(app).into_iter().map(|(label, _)| label).collect::<Vec<_>>();
    assert_eq!(order(), [first.label(), second.label()]);
    first.window().hide().unwrap();
    crate::switcher::raise(app, second.label()).unwrap();
    assert_eq!(order(), [first.label(), second.label()], "a hidden project keeps its position");
    crate::switcher::raise(app, first.label()).unwrap();
    until(|| first.is_visible().unwrap());
    assert_eq!(order(), [first.label(), second.label()]);
    crate::switcher::raise(app, "project-999999").unwrap();

    let folders = projects.each_ref().map(|paths| paths.root.file_name().unwrap().to_str().unwrap().to_owned());
    let shown = || {
        let rows = crate::switcher::rows(app).into_iter().map(|(_, row)| row.rsplit_once(" — ").unwrap().0.to_owned());
        ([&first, &second].map(|window| window.title().unwrap()), rows.collect::<Vec<_>>())
    };
    for name in ["Paper \"Kite\"", "Kite 2", folders[0].as_str()] {
        submit(&first, &format!("/rename {}", if name == folders[0] { "-" } else { name }));
        let names = [name.to_owned(), folders[1].clone()];
        until(|| shown() == (names.clone(), names.to_vec()));
        page_shows(&first, &format!("button-{}", name.len()), &format!("({button}).title === '{name}'"));
    }
    // It stays over the restart below.
    submit(&first, "/rename Paper Kite");
    until(|| first.title().unwrap() == "Paper Kite");
    page_shows(&second, "button-other", &format!("({button}).title === '{}'", folders[1]));
    if std::env::var_os("COLLAB_DESKTOP_SHOTS").is_some() {
        second.window().hide().unwrap();
        first.window().set_focus().unwrap();
        switcher_shots(&first, button);
        second.window().show().unwrap();
    }

    for (window, text) in [(&first, "first window"), (&second, "second window")] {
        let id = transport::workspace(window).unwrap().transport.lock().id;
        file_cases::check_own_file(window, text, id);
    }
    assert!(tcp_listeners(std::process::id()).is_empty());
    assert!(tcp_listeners(worker_pid(&one)).is_empty());
    assert!(tcp_listeners(worker_pid(&two)).is_empty());
    local_commands(&first);
    assert!(!dir.join("starts").exists(), "a command without a selected member started one");
    assert!(tcp_listeners(std::process::id()).is_empty());
    assert!(tcp_listeners(worker_pid(&one)).is_empty());
    assert!(tcp_listeners(worker_pid(&two)).is_empty());
    file_cases::exercise(&first, &projects[0], dir);
    submit(&first, "@alice first project");
    submit(&second, "@alice second project");
    until(|| fs::read_to_string(dir.join("starts")).is_ok_and(|starts| starts.lines().count() == 2));

    let workspace = transport::workspace(&first).unwrap();
    let old = end_child_page(&workspace.transport);
    until(|| attached_after(&workspace.transport, old));
    assert!(one.is_running());
    submit(&first, "@alice message after the child's page ended");
    page_shows(
        &first,
        "worker-page-recovered",
        r#"(() => {
        const page = document.querySelector('.tsp-surface')?.shadowRoot?.textContent ?? '';
        return page.includes('@alice first project') && page.includes("message after the child's page ended");
    })()"#,
    );
    // On a slow machine the page above ended too long ago to count with these.
    let old = loop {
        let old = end_child_page(&workspace.transport);
        until(|| workspace.transport.lock().page_ends.needs_reload() || attached_after(&workspace.transport, old));
        if workspace.transport.lock().page_ends.needs_reload() {
            break old;
        }
    };
    let retry = "document.getElementById('connection-reload')";
    let reload = format!("document.getElementById('connection').dataset.state === 'reload-page' && !{retry}.hidden");
    page_shows(&first, "worker-page-needs-reload", &reload);
    screenshot(&first, "worker-page-needs-reload", &reload);
    assert!(!attached_after(&workspace.transport, old));
    first.eval(format!("{retry}.click()")).unwrap();
    until(|| attached_after(&workspace.transport, old));
    page_shows(&first, "worker-reloaded-after-retry-limit", DOCK);

    assert_eq!(Notifications::waiting(&first, 0), 0);
    first.window().close().unwrap();
    until(|| warning_dialog(app, Some(gtk::ResponseType::Cancel)));
    assert!(first.is_visible().unwrap() && one.is_running());
    first.window().close().unwrap();
    until(|| warning_dialog(app, Some(gtk::ResponseType::Accept)));
    until(|| !first.is_visible().unwrap());
    fs::write(dir.join("emit"), []).unwrap();
    until(|| Notifications::waiting(&first, 0) > 0);
    reopen(app, &projects[0].root);
    page_shows(&first, "worker-fresh-after-hide", &format!("document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes('{MESSAGE}')"));
    marked_backdrop(
        &first,
        "backdrop-live",
        &format!("{shadow}?.querySelector('.cb-main-area')"),
        &format!(
            "['.cb-member-bar', '.cb-rail'].every(selector => {{ const part = {shadow}?.querySelector(selector);
            return part && getComputedStyle(part).backgroundColor === 'rgba(0, 0, 0, 0)'; }})"
        ),
    );

    let supervisor = one.lock().worker.as_ref().unwrap().pid;
    let bundled = &app.state::<TestCli>().0;
    assert_eq!(&fs::read_link(format!("/proc/{supervisor}/exe")).unwrap(), bundled);
    let old = workspace.transport.lock().id;
    submit(&first, "/restart");
    let skip = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id$="actions.skip"]')"#;
    page_shows(&first, "worker-restart-needs-trust", skip);
    assert!(!process_is_alive(supervisor), "the old process still owned the project at restart");
    first.eval(format!("({skip}).click()")).unwrap();
    until(|| {
        let state = one.lock();
        state.generation == 1 && state.phase == Phase::Running
    });
    page_shows(&first, "worker-restarted-in-place", DOCK);
    assert_eq!(first.title().unwrap(), "Paper Kite");
    screenshot(&first, "worker-restarted-in-place", DOCK);
    assert!(two.is_running());
    file_cases::check_restarted_files(&first, &projects[0].root, old);

    let first = isolate_project_actions(app, projects, &first, &second, &one, &two);
    let one = transport::workspace(&first).unwrap().lifecycle.clone();
    let supervisor = one.lock().worker.as_ref().unwrap().pid;
    assert_eq!(&fs::read_link(format!("/proc/{supervisor}/exe")).unwrap(), bundled);
    let worker = worker_pid(&one);
    assert_eq!(&fs::read_link(format!("/proc/{worker}/exe")).unwrap(), bundled);
    assert_eq!(fs::read_link(format!("/proc/{worker}/cwd")).unwrap(), projects[0].root);
    edit(&first);
    edit(&second);
    Projects::quit(app);
    until(|| project_dialog_text(app, unsaved::TITLE, Some("2 windows have".into()), Some(gtk::ResponseType::Cancel)));
    assert!(!app.state::<Projects>().quitting() && one.is_running() && two.is_running());
    assert!(Command::new("kill").args(["-STOP", &worker.to_string()]).status().unwrap().success());
    app.exit(7);
    until(|| two.lock().phase == Phase::Stopped);
    assert!(!projects[1].sock.exists(), "B did not finish cleanly");
    assert!(process_is_alive(worker), "A stopped without Force stop");
    let title = "Force stop Paper Kite?";
    until(|| project_dialog_text(app, title, Some("Project: Paper Kite\n".into()), None));
    screenshot(&first, "worker-quit-force", "true");
    assert!(project_dialog(app, title, Some(gtk::ResponseType::Reject)));
    until(|| !process_is_alive(worker));
}

fn switcher_shots(window: &Webview, button: &str) {
    let original = window.window().inner_size().unwrap();
    for (theme, dark) in [("light", false), ("dark", true)] {
        window.eval(format!("for (let i = 0; i < 3 && collabTheme.snapshot().dark !== {dark}; i++) collabTheme.advance()")).unwrap();
        for width in [1440, 390] {
            window.window().set_size(tauri::LogicalSize::new(width, 700)).unwrap();
            let name = if width == 390 { "none" } else { "block" };
            let check = format!(
                "(() => {{
                const button = ({button});
                return innerWidth === {width} && collabTheme.snapshot().dark === {dark}
                    && getComputedStyle(button.querySelector('span')).display === '{name}'
                    && getComputedStyle(button).textDecorationLine === 'none'
                    && button.querySelector('svg').getBoundingClientRect().width > 0
                    && button.getBoundingClientRect().right <= innerWidth;
            }})()"
            );
            screenshot(window, &format!("switcher-{theme}-{width}"), &check);
            if !dark && width == 1440 {
                switcher_popup_shot(window, button);
            }
        }
    }
    window.window().set_size(original).unwrap();
}

fn switcher_popup_shot(window: &Webview, button: &str) {
    window
        .eval(format!(
            "(() => {{
        const button = ({button});
        const box = button.getBoundingClientRect();
        button.focus();
        location.hash = 'switcher-at/' + Math.round(box.x + box.width / 2) + '/' + Math.round(box.y + box.height / 2);
    }})()"
        ))
        .unwrap();
    until(|| window.url().is_ok_and(|url| url.fragment().is_some_and(|hash| hash.starts_with("switcher-at/"))));
    let url = window.url().unwrap();
    let (x, y) = url.fragment().unwrap().strip_prefix("switcher-at/").unwrap().split_once('/').unwrap();
    let origin = window.window().inner_position().unwrap();
    let (x, y) = (origin.x + x.parse::<i32>().unwrap(), origin.y + y.parse::<i32>().unwrap());
    let input = |args: &[&str]| assert!(Command::new("xdotool").args(args).status().unwrap().success());
    input(&["mousemove", &x.to_string(), &y.to_string()]);
    screenshot(window, "switcher-hover", &format!("({button}).matches(':hover') && getComputedStyle({button}).textDecorationLine === 'none'"));
    input(&["search", "--name", "^Paper Kite$", "windowfocus"]);
    window.eval(format!("({button}).focus()")).unwrap();
    page_shows(window, "switcher-keyboard-ready", &format!("document.hasFocus() && ({button}).matches(':focus')"));
    input(&["key", "Return"]);
    until(|| crate::switcher::showing(window));
    screenshot_pixels(std::env::var_os("COLLAB_DESKTOP_SHOTS").unwrap(), "switcher-popup");
    input(&["key", "Escape"]);
    until(|| !crate::switcher::showing(window));
}

fn isolate_project_actions(app: &tauri::AppHandle, projects: &[Paths; 2], first: &Webview, second: &Webview, one: &Lifecycle, two: &Lifecycle) -> Webview {
    let [a, b] = projects;
    let b_worker = worker_pid(two);
    until(|| matches!(Notifications::waiting_keys(second).as_slice(), [(WaitKind::Permission, _)]));
    let pending = Notifications::waiting_keys(second);
    submit(second, "$ printf '%s\\n' \"$$\" > call-running; while [ ! -e release-call ]; do sleep .05; done; touch call-ended");
    let call = || fs::read_to_string(b.root.join("call-running")).ok()?.trim().parse::<u32>().ok();
    until(|| call().is_some());
    let call_pid = call().unwrap();
    let isolated = |step: &str| {
        assert!(two.is_running(), "{step}: B stopped");
        assert_eq!(worker_pid(two), b_worker, "{step}: B changed workers");
        assert_eq!(call(), Some(call_pid), "{step}: B changed calls");
        assert!(process_is_alive(call_pid) && !b.root.join("call-ended").exists(), "{step}: B's call ended");
        assert_eq!(Notifications::waiting_keys(second), pending, "{step}: B's waiting permission changed");
    };
    isolated("before A's actions");
    submit(first, "/clear");
    page_shows(
        first,
        "worker-cleared",
        "document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes('Cleared: every member starts a new conversation')",
    );
    isolated("/clear");

    // Stop ends the page, so it asks about unsaved text first.
    edit(first);
    for answer in [gtk::ResponseType::Cancel, gtk::ResponseType::Reject] {
        assert!(one.is_running());
        let (lifecycle, target) = (one.clone(), first.clone());
        app.run_on_main_thread(move || {
            let generation = lifecycle.lock().generation;
            lifecycle.finish_close(&target, generation, DialogChoice::Stop);
        })
        .unwrap();
        until(|| project_dialog(app, unsaved::TITLE, Some(answer)));
    }
    until(|| app.get_webview(first.label()).is_none());
    isolated("normal Stop");
    assert_eq!(crate::switcher::rows(app).iter().map(|(label, _)| label.as_str()).collect::<Vec<_>>(), [second.label()]);
    crate::switcher::raise(app, first.label()).unwrap();

    let (forced, lifecycle) = reopen_ready(app, a);
    let worker = worker_pid(&lifecycle);
    assert!(Command::new("kill").args(["-STOP", &worker.to_string()]).status().unwrap().success());
    assert!(lifecycle.stop(&forced));
    forced.window().close().unwrap();
    until(|| project_dialog(app, "Force stop Paper Kite?", Some(gtk::ResponseType::Reject)));
    until(|| !process_is_alive(worker) && lifecycle.lock().phase == Phase::Stopped);
    isolated("Force stop");
    assert!(server::start(a).is_ok(), "Force stop left A's project lock held");
    forced.window().close().unwrap();
    until(|| app.get_webview(forced.label()).is_none());

    let (aborted, lifecycle) = reopen_ready(app, a);
    let worker = worker_pid(&lifecycle);
    assert!(Command::new("kill").args(["-ABRT", &worker.to_string()]).status().unwrap().success());
    until(|| !process_is_alive(worker) && lifecycle.lock().phase == Phase::Stopped);
    isolated("abort");
    aborted.window().close().unwrap();
    until(|| app.get_webview(aborted.label()).is_none());

    fs::write(b.root.join("release-call"), []).unwrap();
    until(|| b.root.join("call-ended").exists());
    reopen_ready(app, a).0
}

fn reopen_ready(app: &tauri::AppHandle, paths: &Paths) -> (Webview, Lifecycle) {
    reopen(app, &paths.root);
    until(|| app.state::<Projects>().project_window(app, &paths.root).is_some());
    let window = app.state::<Projects>().project_window(app, &paths.root).unwrap();
    let lifecycle = transport::workspace(&window).unwrap().lifecycle.clone();
    let skip = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id$="actions.skip"]')"#;
    page_shows(&window, "worker-reopened", &format!("({skip}) || ({DOCK})"));
    window.eval(format!("({skip})?.click()")).unwrap();
    page_shows(&window, "worker-reopened-ready", DOCK);
    until(|| lifecycle.is_running());
    (window, lifecycle)
}

fn local_commands(window: &Webview) {
    const SURFACE: &str = "document.querySelector('.tsp-surface')?.shadowRoot";
    for (command, reply) in [
        ("/model", "/model @name MODEL"),
        ("/stop", "/stop @name or /stop @all"),
        ("/compact", "/compact @name or /compact @all"),
        ("/rewind", "/rewind @name: that member's messages"),
    ] {
        submit(window, command);
        let reply = serde_json::to_string(reply).unwrap();
        page_shows(window, &format!("worker-command-{}", &command[1..]), &format!("{SURFACE}?.textContent.includes({reply})"));
    }
    submit(window, "/context @alice");
    let close = format!("{SURFACE}?.querySelector('[data-role=\"collab.context\"] button[data-v=\"close\"]')");
    page_shows(window, "worker-command-context", &close);
    window.eval(format!("({close}).click()")).unwrap();
    page_shows(window, "worker-command-context-closed", &format!("!({close}) && ({DOCK})"));

    submit(window, "/web");
    page_shows(
        window,
        "worker-command-web",
        &format!("{SURFACE}?.textContent.includes('This project is open in Collab Desktop.') && !{SURFACE}?.textContent.includes('collab web serve')"),
    );
}

fn worker_pid(lifecycle: &Lifecycle) -> u32 {
    let supervisor = lifecycle.lock().worker.as_ref().unwrap().pid;
    fs::read_to_string(format!("/proc/{supervisor}/task/{supervisor}/children")).unwrap().trim().parse().unwrap()
}

fn end_child_page(transport: &transport::Transport) -> u64 {
    let id = transport.lock().id;
    until(|| {
        let current = transport.lock();
        if !current.live(id) {
            return true;
        }
        // The child rejects this credit. Retry if a WebView ACK replaces it in the queue.
        current.child.as_ref().unwrap().send(Record::new(Kind::Credit, id, u64::MAX.to_le_bytes().to_vec())).unwrap();
        false
    });
    id
}

fn attached_after(transport: &transport::Transport, old: u64) -> bool {
    let current = transport.lock();
    current.id > old && current.live(current.id)
}
