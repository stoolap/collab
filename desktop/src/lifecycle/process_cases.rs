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
        let page = transport::worker_page(&ui, "pending", lifecycle.clone()).unwrap();
        send.send((page, lifecycle)).unwrap();
    })
    .unwrap();
    let (pending, lifecycle) = pending.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!pending.is_visible().unwrap());
    let window = pending.clone();
    let path = empty.clone();
    app.run_on_main_thread(move || lifecycle.open(&window, Ok(Some(path)))).unwrap();
    until(|| pending.is_visible().unwrap());
    assert!(second.is_front(), "a project that asks for its setup took the front");
    tabs::raise(&pending);
    page_shows(&pending, "worker-startup-before-close", setup);
    close_tab(&pending);
    until(|| app.get_webview(pending.label()).is_none());
    assert!(!Paths::near(&empty).unwrap().data.join("db").exists());

    tabs::raise(&first);
    page_shows(&first, "worker-setup", setup);
    screenshot(&first, "worker-setup", setup);
    first
        .eval("window.__TAURI_INTERNALS__.invoke('terminal_command', { action: 'undo' }).catch(error => { document.body.dataset.refused = String(error); })")
        .unwrap();
    page_shows(&first, "worker-has-no-terminal-command", "document.body.dataset.refused === 'Command requires its local Collab page'");
    let shadow = "document.querySelector('.tsp-surface')?.shadowRoot";
    page_shows(
        &first,
        "worker-setup-fills",
        &format!(
            "{} && document.documentElement.scrollHeight === document.documentElement.clientHeight",
            fills(&format!("{shadow}?.querySelector('.cb-surface:has([data-role=\"collab.setup.dialog\"])')"))
        ),
    );
    first.eval("document.body.dataset.oldPage = '1'; location.reload()").unwrap();
    page_shows(&first, "worker-setup-reloaded", &format!("!document.body.dataset.oldPage && ({setup})"));
    for (window, paths) in [(&first, &projects[0]), (&second, &projects[1])] {
        tabs::raise(window);
        for (step, suffix) in [("setup", "row-1"), ("provider", "actions.main"), ("first-commit", "actions.tail.shared"), ("trust", ".skip")] {
            let button = format!(r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id$="{suffix}"]')"#);
            let name = serde_json::json!(paths.root);
            let condition = match step {
                "setup" => format!(
                    "({button})?.textContent.startsWith('Claude CodeReady') && document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes({name})"
                ),
                "provider" => format!("{shadow}?.querySelector('[data-id$=\"row-1\"]')?.ariaPressed === 'true' && ({button})"),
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

    // A page draws only while its tab is in front. Neither page knows the other project.
    let folders = projects.each_ref().map(|paths| paths.root.file_name().unwrap().to_str().unwrap().to_owned());
    for (window, other) in [(&second, &folders[0]), (&first, &folders[1])] {
        tabs::raise(window);
        page_shows(
            window,
            "worker-knows-only-itself",
            &format!(
                "({DOCK}) && ![document.documentElement, document.querySelector('.tsp-surface').shadowRoot]
                    .some(part => (part.textContent + part.innerHTML).includes({}))",
                serde_json::json!(other)
            ),
        );
    }

    let order = || crate::switcher::rows(app).into_iter().map(|(label, _)| label).collect::<Vec<_>>();
    assert_eq!(order(), [first.label(), second.label()]);
    tabs::hide(&first);
    until(|| !first.is_visible().unwrap());
    crate::switcher::raise(app, second.label());
    assert_eq!(order(), [second.label(), first.label()], "a project without a tab is not last");
    crate::switcher::raise(app, first.label());
    until(|| first.is_front());
    assert_eq!(order(), [second.label(), first.label()], "the rows do not follow the tabs");
    crate::switcher::raise(app, "project-999999");
    // The page opens a new channel when it comes back.
    until(|| {
        let workspace = transport::workspace(&first).unwrap();
        let channel = workspace.transport.lock();
        channel.live(channel.id)
    });

    let shown = || {
        let rows = crate::switcher::rows(app).into_iter().map(|(_, row)| row.rsplit_once(" — ").unwrap().0.to_owned());
        ([&first, &second].map(|window| window.title().unwrap()), rows.collect::<Vec<_>>())
    };
    for name in ["Paper \"Kite\"", "Kite 2", folders[0].as_str()] {
        submit(&first, &format!("/rename {}", if name == folders[0] { "-" } else { name }));
        let names = [name.to_owned(), folders[1].clone()];
        until(|| shown() == (names.clone(), names.iter().rev().cloned().collect()));
        // The window has the name of the tab in front. GTK gets it one turn of its loop later.
        until(|| first.window().title().unwrap() == name);
        // The first project came back as the last tab.
        row_shows(app, &format!("row-{}", name.len()), &format!("NAMES === {}", serde_json::json!(format!("{}|{name}", folders[1]))));
    }
    // It stays over the restart below.
    submit(&first, "/rename Paper Kite");
    until(|| first.title().unwrap() == "Paper Kite");
    screenshot(&first, "tabs-projects", DOCK);

    for (window, text) in [(&first, "first window"), (&second, "second window")] {
        let id = transport::workspace(window).unwrap().transport.lock().id;
        tabs::raise(window);
        file_cases::check_own_file(window, text, id);
    }
    tabs::raise(&first);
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
    close_tab(&first);
    until(|| warning_dialog(app, Some(gtk::ResponseType::Cancel)));
    assert!(first.is_visible().unwrap() && one.is_running());
    close_tab(&first);
    until(|| warning_dialog(app, Some(gtk::ResponseType::Accept)));
    until(|| !first.is_visible().unwrap());
    let suspended = || {
        let current = workspace.transport.lock();
        !current.live(current.id)
    };
    assert!(second.is_front() && suspended(), "the page without a tab still gets updates");
    fs::write(dir.join("emit"), []).unwrap();
    until(|| Notifications::waiting(&first, 0) > 0);
    // The member's message to the person gave a notice of its own beside the ask.
    let told = Notifications::message_notice(app, first.label()).expect("no notice for the message to the person");
    reopen(app, &projects[0].root);
    page_shows(&first, "worker-fresh-after-hide", &format!("document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes('{MESSAGE}')"));
    tab_cases::on_main(app, move |app| Notifications::activate(app, told));
    let opened = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="layer.inbox.foot"]')"#;
    page_shows(&first, "worker-message-opened", opened);
    until(|| Notifications::message_notice(app, first.label()).is_none());
    screenshot(&first, "worker-message-opened", opened);
    first.eval("document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id=\"layer.inbox\"] [aria-label^=Close]').click()").unwrap();
    page_shows(&first, "worker-message-closed", &format!("!({opened})"));
    // The page tells collab when the person leaves it and when they are back.
    first
        .eval(
            "(() => { const page = TextEncoder.prototype, encode = page.encode; page.encode = function (text) {
                const said = text?.match(/\"ev\":\"here\",\"here\":(true|false)/);
                if (said) document.body.dataset.here = said[1];
                return encode.call(this, text); }; })()",
        )
        .unwrap();
    tabs::raise(&second);
    page_shows(&first, "worker-told-away", "document.body.dataset.here === 'false'");
    tabs::raise(&first);
    page_shows(&first, "worker-told-here", "document.body.dataset.here === 'true'");
    // The page looks as in a browser: no frame around the conversation, and the rail has its own color.
    let filled = format!(
        "{} && (() => {{ const [reader, rail, bar, area] = ['.cb-reader', '.cb-rail', '.cb-member-bar', '.cb-main-area'].map(part => getComputedStyle({shadow}.querySelector(part)));
        return bar.backgroundColor === reader.backgroundColor && ![reader.backgroundColor, 'rgba(0, 0, 0, 0)'].includes(rail.backgroundColor)
            && area.borderRadius === '0px' && area.boxShadow === 'none'; }})()",
        fills(&format!("{shadow}?.querySelector('.cb-reader')"))
    );
    page_shows(&first, "worker-fills", &filled);

    let supervisor = one.lock().worker.as_ref().unwrap().pid;
    let bundled = &app.state::<TestCli>().0;
    assert_eq!(&fs::read_link(format!("/proc/{supervisor}/exe")).unwrap(), bundled);
    let old = workspace.transport.lock().id;
    submit(&first, "/restart");
    let skip = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id$=".skip"]')"#;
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
    tab_cases::dark(&first);
    let rail = "document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-rail')";
    for (scene, open) in [("rail-open", true), ("rail-closed", false)] {
        first.eval(format!("{rail}.querySelector('.cb-rail-toggle').click()")).unwrap();
        let settled = format!("!{rail}.dataset.moving && !!{rail}.dataset.expanded === {open}");
        page_shows(&first, scene, &settled);
        page_shows(&first, &format!("{scene}-fills"), &filled);
        screenshot(&first, scene, &settled);
    }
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
    until(|| project_dialog_text(app, unsaved::TITLE, Some("2 tabs have".into()), Some(gtk::ResponseType::Cancel)));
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

fn isolate_project_actions(app: &tauri::AppHandle, projects: &[Paths; 2], first: &Webview, second: &Webview, one: &Lifecycle, two: &Lifecycle) -> Webview {
    let [a, b] = projects;
    let b_worker = worker_pid(two);
    until(|| matches!(Notifications::waiting_keys(second).as_slice(), [(WaitKind::Permission, _)]));
    let pending = Notifications::waiting_keys(second);
    // The call also leaves a process without a parent: the supervisor adopts it.
    submit(
        second,
        "$ (sleep 300 >/dev/null 2>&1 & echo $! > orphan); printf '%s\\n' \"$$\" > call-running; while [ ! -e release-call ]; do sleep .05; done; touch call-ended",
    );
    let pid = |file: &str| fs::read_to_string(b.root.join(file)).ok()?.trim().parse::<u32>().ok();
    let call = || pid("call-running");
    until(|| call().is_some());
    let call_pid = call().unwrap();
    let orphan = pid("orphan").unwrap();
    until(|| children(two).contains(&orphan));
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
    crate::switcher::raise(app, first.label());

    let (forced, lifecycle) = reopen_ready(app, a);
    let worker = worker_pid(&lifecycle);
    assert!(Command::new("kill").args(["-STOP", &worker.to_string()]).status().unwrap().success());
    assert!(lifecycle.stop(&forced));
    close_tab(&forced);
    until(|| project_dialog(app, "Force stop Paper Kite?", Some(gtk::ResponseType::Reject)));
    until(|| !process_is_alive(worker) && lifecycle.lock().phase == Phase::Stopped);
    isolated("Force stop");
    assert!(server::start(a).is_ok(), "Force stop left A's project lock held");
    close_tab(&forced);
    until(|| app.get_webview(forced.label()).is_none());

    let (aborted, lifecycle) = reopen_ready(app, a);
    let worker = worker_pid(&lifecycle);
    assert!(Command::new("kill").args(["-ABRT", &worker.to_string()]).status().unwrap().success());
    until(|| !process_is_alive(worker) && lifecycle.lock().phase == Phase::Stopped);
    isolated("abort");
    close_tab(&aborted);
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
    let skip = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id$=".skip"]')"#;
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

/// The supervisor starts the worker first. Later children are orphans that it adopted.
fn worker_pid(lifecycle: &Lifecycle) -> u32 {
    children(lifecycle)[0]
}

fn children(lifecycle: &Lifecycle) -> Vec<u32> {
    let supervisor = lifecycle.lock().worker.as_ref().unwrap().pid;
    let pids = fs::read_to_string(format!("/proc/{supervisor}/task/{supervisor}/children")).unwrap();
    pids.split_whitespace().map(|pid| pid.parse().unwrap()).collect()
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
