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
        run_case("process-pair", &build_cli(), "lifecycle::tests::process_cases::two_supervised_projects_keep_their_own_pages_and_quit");
    }
}

fn pair(project: &Path, cli: &Path, dir: &Path) {
    let _search = child::find_search_path(|_| {}).unwrap();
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
    reopen(app, &empty);
    let waiting = || app.state::<Projects>().project_window(app, &empty);
    until(|| waiting().is_some());
    let pending = waiting().unwrap();
    page_shows(&pending, "worker-startup-before-close", setup);
    pending.close().unwrap();
    until(|| app.get_webview_window(pending.label()).is_none());
    assert!(!Paths::near(&empty).unwrap().data.join("db").exists());

    first.set_focus().unwrap();
    page_shows(&first, "worker-setup", setup);
    screenshot(&first, "worker-setup", setup);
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

    for (window, text) in [(&first, "first window"), (&second, "second window")] {
        let id = transport::workspace(window).unwrap().transport.lock().id;
        file_cases::check_own_file(window, text, id);
    }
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
    let old = end_child_page(&workspace.transport);
    until(|| attached_after(&workspace.transport, old));
    let old = end_child_page(&workspace.transport);
    let retry = "document.getElementById('connection-reload')";
    let reload = format!("document.getElementById('connection').dataset.state === 'reload-page' && !{retry}.hidden");
    page_shows(&first, "worker-page-needs-reload", &reload);
    screenshot(&first, "worker-page-needs-reload", &reload);
    assert!(!attached_after(&workspace.transport, old));
    first.eval(format!("{retry}.click()")).unwrap();
    until(|| attached_after(&workspace.transport, old));
    page_shows(&first, "worker-reloaded-after-retry-limit", DOCK);

    assert_eq!(Notifications::waiting(&first, 0), 0);
    first.close().unwrap();
    until(|| warning_dialog(app, Some(gtk::ResponseType::Accept)));
    until(|| !first.is_visible().unwrap());
    fs::write(dir.join("emit"), []).unwrap();
    until(|| Notifications::waiting(&first, 0) > 0);
    reopen(app, &projects[0].root);
    page_shows(&first, "worker-fresh-after-hide", &format!("document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes('{MESSAGE}')"));

    let supervisor = one.lock().worker.as_ref().unwrap().pid;
    let bundled = &app.state::<TestCli>().0;
    assert_eq!(&fs::read_link(format!("/proc/{supervisor}/exe")).unwrap(), bundled);
    let (reached, restarting) = channel();
    let (release, resume) = channel();
    one.lock().before_restart = Some(Box::new(move || {
        reached.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(5)).unwrap();
    }));
    submit(&first, "/restart");
    restarting.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!process_is_alive(supervisor), "the old process still owned the project at restart");
    let target = first.clone();
    app.run_on_main_thread(move || target.state::<Projects>().hide(&target).unwrap()).unwrap();
    until(|| !first.is_visible().unwrap());
    release.send(()).unwrap();
    until(|| first.is_visible().unwrap());
    let skip = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id$="actions.skip"]')"#;
    page_shows(&first, "worker-restart-needs-trust", skip);
    first.eval(format!("({skip}).click()")).unwrap();
    until(|| {
        let state = one.lock();
        state.generation == 1 && state.phase == Phase::Running
    });
    page_shows(&first, "worker-restarted-in-place", DOCK);
    screenshot(&first, "worker-restarted-in-place", DOCK);
    assert!(two.is_running());

    let supervisor = one.lock().worker.as_ref().unwrap().pid;
    assert_eq!(&fs::read_link(format!("/proc/{supervisor}/exe")).unwrap(), bundled);
    let children = format!("/proc/{supervisor}/task/{supervisor}/children");
    let worker: u32 = fs::read_to_string(children).unwrap().trim().parse().unwrap();
    assert_eq!(&fs::read_link(format!("/proc/{worker}/exe")).unwrap(), bundled);
    assert_eq!(fs::read_link(format!("/proc/{worker}/cwd")).unwrap(), projects[0].root);
    assert!(Command::new("kill").args(["-STOP", &worker.to_string()]).status().unwrap().success());
    app.exit(7);
    until(|| two.lock().phase == Phase::Stopped);
    assert!(!projects[1].sock.exists(), "B did not finish cleanly");
    assert!(process_is_alive(worker), "A stopped without Force stop");
    let name = projects[0].root.file_name().unwrap().to_string_lossy();
    let title = format!("Force stop {name}?");
    until(|| project_dialog_text(app, &title, Some(format!("Project: {name}\n")), None));
    screenshot(&first, "worker-quit-force", "true");
    assert!(project_dialog(app, &title, Some(gtk::ResponseType::Reject)));
    until(|| !process_is_alive(worker));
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
