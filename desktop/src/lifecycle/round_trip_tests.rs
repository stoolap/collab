use std::io::Write;
use std::os::unix::net::UnixStream;
use std::process::{Child, ExitStatus, Output};

use collab::app::{WaitKind, Waiting};
use collab::runtime::server;
use collab::store::Session;

use super::*;

const TEST: &str = "lifecycle::tests::round_trip_tests::desktop_and_cli_take_turns_on_the_same_project";
const DESKTOP_POST: &str = "@alice message from the desktop";
const CLI_POST: &str = "@alice message from the CLI";
const SESSION: &str = "fixture-round-trip";

#[test]
fn desktop_and_cli_take_turns_on_the_same_project() {
    if let Ok(stage) = std::env::var("COLLAB_ROUND_TRIP_STAGE") {
        let dir = PathBuf::from(std::env::var_os("COLLAB_ROUND_TRIP_DIR").unwrap());
        let cli = PathBuf::from(std::env::var_os("COLLAB_ROUND_TRIP_CLI").unwrap());
        if stage.starts_with("window-") {
            desktop(&dir, &cli, &stage);
        } else {
            round_trip(&dir, &cli, &stage);
        }
        return;
    }

    let cli = build_cli();
    for stage in ["desktop-first", "cli-first"] {
        let dir = tempfile::tempdir().unwrap();
        let tools = dir.path().join("tools");
        let home = dir.path().join("home");
        let project = dir.path().join("project");
        for path in [&tools, &home, &project] {
            fs::create_dir(path).unwrap();
        }
        let fake = tools.join("claude");
        fs::write(
            &fake,
            r#"#!/bin/sh
case "$*" in
  'auth status'|*' auth status') printf '%s\n' '{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"max"}'; exit 0;;
  '--version') printf '%s\n' '2.2.0 (Claude Code)'; exit 0;;
  '--mcp-config '*) ;;
  *) exit 2;;
esac
resume=fresh
while [ "$#" -gt 0 ]; do
  if [ "$1" = '--resume' ]; then resume=$2; break; fi
  shift
done
printf '%s\n' '{"type":"system","subtype":"init","session_id":"fixture-round-trip","permissionMode":"auto"}'
printf '%s\n' '{"type":"result","subtype":"success"}'
printf '%s\n' "$$" >> "$COLLAB_ROUND_TRIP_DIR/members"
printf '%s\n' "$resume" >> "$COLLAB_ROUND_TRIP_DIR/starts"
exec sleep 60
"#,
        )
        .unwrap();
        fs::set_permissions(fake, fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = test_command(stage);
        command
            .current_dir(project)
            .env("COLLAB_ROUND_TRIP_DIR", dir.path())
            .env("COLLAB_ROUND_TRIP_CLI", &cli)
            .env("COLLAB_HOME", &home)
            .env("HOME", &home)
            .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", dir.path().join("unused-bus").display()))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_STATE_HOME", home.join("state"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .env("USER", "robin")
            .env("TERM", "xterm")
            .env("COLLAB_TSP", "0")
            .env("COLLAB_NO_UPDATE", "1")
            .env("PATH", std::env::join_paths([tools.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap());
        for name in ["COLLAB_MEMBER", "COLLAB_OPENAI_TOKEN", "COLLAB_OPENAI_URL", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "OPENAI_API_KEY"] {
            command.env_remove(name);
        }
        Process(command.spawn().unwrap()).success(stage, Duration::from_secs(80));
    }
}

fn test_command(stage: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args(["--exact", TEST, "--nocapture"]).env("COLLAB_ROUND_TRIP_STAGE", stage);
    command
}

fn round_trip(dir: &Path, cli: &Path, stage: &str) {
    let project = dir.join("project");
    for args in [
        &["init", "-q"][..],
        &["config", "--local", "user.name", "Fixture"],
        &["config", "--local", "user.email", "fixture@example.invalid"],
        &["-c", "commit.gpgSign=false", "commit", "--allow-empty", "-qm", "Start"],
    ] {
        assert!(Command::new("git").args(args).status().unwrap().success());
    }
    let paths = Paths::near(&project).unwrap();
    paths.make_data().unwrap();
    paths.keep_members(&["alice".into()]).unwrap();

    let check_web_processes = |stage| {
        for pid in fs::read_to_string(dir.join(stage)).unwrap().lines() {
            let pid = pid.parse().unwrap();
            until(|| !process_is_alive(pid));
        }
    };
    if stage == "desktop-first" {
        Process(test_command("window-first").spawn().unwrap()).success("window-first", Duration::from_secs(30));
        check_web_processes("window-first");
        check_saved(dir, &paths, &[DESKTOP_POST]);
        let mut terminal = terminal(dir);
        ready(dir, &paths);
        terminal.0.stdin.as_mut().unwrap().write_all(b"/web\r").unwrap();
        until(|| cli_log(dir).contains("To use a browser"));
        assert!(history(cli).contains(DESKTOP_POST));
        say(cli, CLI_POST);
        until(|| starts(dir).lines().count() == 2);
        quit(&mut terminal, dir);
    } else {
        assert_eq!(stage, "cli-first");
        let mut terminal = terminal(dir);
        ready(dir, &paths);
        say(cli, CLI_POST);
        until(|| starts(dir).lines().count() == 1);
        let before = history(cli);
        let launch = starts(dir);
        rejected(&paths);
        let recency = paths.data.join("desktop-recent.json");
        let old = br#"{"last_opened":7,"removed":false}"#;
        fs::write(&recency, old).unwrap();
        let desktop = Process(test_command("window-retry").spawn().unwrap());
        until(|| dir.join("desktop-denied").is_file());
        assert_eq!(history(cli), before, "the rejected desktop changed the running group's messages");
        assert_eq!(starts(dir), launch, "the rejected desktop started a member");
        assert_eq!(fs::read(&recency).unwrap(), old, "the rejected desktop changed the last opened time");
        quit(&mut terminal, dir);
        check_saved(dir, &paths, &[CLI_POST]);
        fs::write(dir.join("retry-desktop"), []).unwrap();
        desktop.success("window-retry", Duration::from_secs(30));
        check_web_processes("window-retry");
        assert_ne!(fs::read(recency).unwrap(), old, "the successful retry did not update the last opened time");
    }
    check_saved(dir, &paths, &[DESKTOP_POST, CLI_POST]);
    assert_eq!(starts(dir).lines().collect::<Vec<_>>(), ["fresh", SESSION]);
    let projects: Vec<_> = fs::read_dir(paths.data.parent().unwrap()).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(projects, [paths.data]);
}

fn desktop(dir: &Path, cli: &Path, stage: &str) {
    let _search = child::find_search_path(|_, _| {}).unwrap();
    let project = dir.join("project");
    let lifecycle = Lifecycle::default();
    let view = lifecycle.clone();
    let app = crate::transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .manage(Notifications::default())
        .manage(TestCli(cli.to_owned()))
        .setup(move |app| {
            let window = crate::transport::worker_page(app.handle(), "main", view.clone())?;
            tabs::raise(&window);
            view.open(&window, Ok(Some(project.clone())));
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    let dir = dir.to_owned();
    let cli = cli.to_owned();
    let stage = stage.to_owned();
    app.run_return(move |app, event| {
        if let tauri::RunEvent::ExitRequested { code, api, .. } = &event {
            app.state::<Projects>().exit_requested(app, *code, api);
        }
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let app = app.clone();
        let window = app.get_webview("main").unwrap();
        let (lifecycle, send, dir, cli, stage) = (lifecycle.clone(), send.clone(), dir.clone(), cli.clone(), stage.clone());
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let paths = Paths::near(&dir.join("project")).unwrap();
                if stage == "window-retry" {
                    until(|| lifecycle.lock().phase == Phase::Stopped);
                    let text = serde_json::to_string(&conflict_message(&paths)).unwrap();
                    page_shows(&window, "project-already-running", &format!("document.getElementById('connection-message')?.textContent.includes({text})"));
                    screenshot(&window, "project-already-running", &format!("document.getElementById('connection-message')?.textContent.includes({text})"));
                    fs::write(dir.join("desktop-denied"), []).unwrap();
                    until(|| dir.join("retry-desktop").is_file());
                    reopen(&app, &paths.root);
                    until(|| app.get_webview("project-1").is_some());
                    let resumed = app.get_webview("project-1").unwrap();
                    let post = serde_json::to_string(CLI_POST).unwrap();
                    page_shows(&resumed, "previous-cli-message", &format!("document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes({post})"));
                    close_tab(&window);
                    until(|| app.get_webview("main").is_none());
                    let ui = app.clone();
                    let project = paths.root.clone();
                    let (opened, routed) = channel();
                    app.run_on_main_thread(move || {
                        ui.state::<Projects>().open(&ui, Ok(Some(project))).unwrap();
                        opened.send(ui.get_webview("project-2").is_none()).unwrap();
                    })
                    .unwrap();
                    assert!(routed.recv_timeout(Duration::from_secs(5)).unwrap(), "closing the error tab released the running project's claim");
                    submit(&resumed, DESKTOP_POST);
                    until(|| starts(&dir).lines().count() == 2);
                    assert!(history(&cli).contains(DESKTOP_POST));
                    return;
                }
                until(|| lifecycle.lock().phase == Phase::Running);
                page_shows(&window, "round-trip-ready", r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="dock.line.ed"]')"#);
                submit(&window, DESKTOP_POST);
                until(|| starts(&dir).lines().count() == 1);
                assert!(history(&cli).contains(DESKTOP_POST));
                let post = serde_json::to_string(DESKTOP_POST).unwrap();
                window.eval("document.body.dataset.oldPage = '1'; location.reload()").unwrap();
                page_shows(
                    &window,
                    "worker-reloaded",
                    &format!("!document.body.dataset.oldPage && document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes({post})"),
                );
                if stage == "window-first" {
                    check_start_screen(&app, &window, &dir);
                    let before = history(&cli);
                    let launch = starts(&dir);
                    rejected(&paths);
                    let mut second = terminal(&dir);
                    let status = second.wait("rejected CLI", Duration::from_secs(10));
                    assert_eq!(status.code(), Some(1), "{}", cli_log(&dir));
                    assert!(cli_log(&dir).contains(&conflict_message(&paths)), "{}", cli_log(&dir));
                    assert_eq!(history(&cli), before, "the rejected CLI changed the running group's messages");
                    assert_eq!(starts(&dir), launch, "the rejected CLI started a member");
                }
            }));
            let ok = checked.is_ok();
            if !ok {
                eprintln!("{}: member starts {:?}", stage, starts(&dir));
            }
            fs::write(dir.join(&stage), web_processes().iter().map(u32::to_string).collect::<Vec<_>>().join("\n")).unwrap();
            send.send(checked).unwrap();
            if ok {
                if stage == "window-first" {
                    app.state::<Projects>().chooser(&app).unwrap().eval("document.getElementById('quit-collab').click()").unwrap();
                } else {
                    // The project ends, and the Projects tab takes its place in the window.
                    submit(&app.get_webview("project-1").unwrap(), "/quit");
                    until(|| app.state::<Projects>().chooser(&app).is_some_and(|start| start.is_front()) && !app.state::<Projects>().has_projects());
                    close_window(&app);
                }
            } else {
                app.exit(1);
            }
        });
    });
    if let Err(panic) = result.try_recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
}

fn check_start_screen(app: &tauri::AppHandle, running: &Webview, dir: &Path) {
    assert_eq!(running.title().unwrap(), "project");
    let idle = dir.join("home/Storage performance and cross-platform benchmark fixtures");
    fs::create_dir(&idle).unwrap();
    let known = |root: &Path| {
        let paths = Paths::for_dir(root).unwrap();
        paths.make_data().unwrap();
        fs::write(paths.data.join("root"), format!("{}\n", paths.root.display())).unwrap();
        paths
    };
    known(&idle);
    let missing = dir.join("Archive prototype");
    let paths = {
        fs::create_dir(&missing).unwrap();
        let paths = known(&missing);
        fs::remove_dir(&missing).unwrap();
        paths
    };
    fs::write(paths.data.join("saved"), b"keep this").unwrap();

    submit(running, "/rename Kite 2");
    until(|| running.title().unwrap() == "Kite 2");
    // The Projects tab takes the place of the last tab.
    close_tab(running);
    until(|| warning_dialog(app, Some(gtk::ResponseType::Accept)));
    until(|| !running.is_visible().unwrap() && app.state::<Projects>().chooser(app).is_some_and(|start| start.is_front()));
    let start = app.state::<Projects>().chooser(app).unwrap();
    let window = start.window();
    app.run_on_main_thread(move || {
        if let Some(theme) = std::env::var_os("COLLAB_DESKTOP_SHOT_THEME") {
            window.gtk_window().unwrap().settings().unwrap().set_gtk_application_prefer_dark_theme(theme == "dark");
        }
        if let Ok(size) = std::env::var("COLLAB_DESKTOP_SHOT_SIZE") {
            let (width, height) = size.split_once('x').unwrap();
            window.set_size(tauri::PhysicalSize::new(width.parse::<u32>().unwrap(), height.parse::<u32>().unwrap())).unwrap();
        }
    })
    .unwrap();
    let drawn = r#"document.querySelectorAll('#project-rows li').length === 3 && document.querySelector('.project-status')?.dataset.state === 'running' && document.querySelector('.remove-project')"#;
    page_shows(&start, "start-list", drawn);
    assert!(!running.is_visible().unwrap(), "opening the list showed the hidden project");
    page_shows(
        &start,
        "start-actions",
        "!document.getElementById('quit-collab').hidden && document.getElementById('app-version').textContent.startsWith('v') && document.querySelector('.stop-project')",
    );
    fits_every_width(&start);
    // The open list follows a changed name, and the row's path stays. A hidden project has no page to type /rename in.
    let data = Paths::for_dir(&dir.join("project")).unwrap().data;
    for (marker, name) in [("start-row", "Kite 2"), ("start-row-renamed", "Paper Kite")] {
        let row = "document.querySelector('.project-row')";
        page_shows(
            &start,
            marker,
            &format!(
                "{row}?.querySelector('.project-name')?.textContent === '{name}' && {row}.querySelector('.project-path')?.textContent.endsWith('project')"
            ),
        );
        let target = running.clone();
        fs::write(data.join("name"), "Paper Kite").unwrap();
        app.run_on_main_thread(move || target.state::<Projects>().rename(&target, Some("Paper Kite".into()))).unwrap();
    }
    let pending = "document.querySelector('.project-status')?.textContent === '2 waiting' && [...document.querySelectorAll('.project-path')].some(path => path.textContent.startsWith('~/'))";
    let target = running.clone();
    app.run_on_main_thread(move || {
        let waiting = [WaitKind::Permission, WaitKind::Question].map(|kind| Waiting { kind, key: 1, member: "alice".into(), text: "Fixture".into() });
        Notifications::change(&target, 0, "project", StatusEvent::Changed, &waiting);
    })
    .unwrap();
    page_shows(&start, "pending-on-start", pending);
    screenshot(&start, "start-projects", pending);
    marked_backdrop(
        &start,
        "backdrop-projects",
        "(() => {
            const probe = document.createElement('span');
            probe.style.backgroundColor = matchMedia('(prefers-reduced-transparency: reduce)').matches
                ? 'var(--theme-docked-panel)' : 'var(--projects-native-frame)';
            document.body.append(probe);
            const tint = getComputedStyle(probe).backgroundColor, clear = 'rgba(0, 0, 0, 0)';
            probe.remove();
            const card = getComputedStyle(document.querySelector('.projects'));
            return tint !== clear && getComputedStyle(document.documentElement).backgroundColor === tint
                && getComputedStyle(document.body).backgroundColor === clear
                && card.backgroundColor !== clear && parseFloat(card.borderStartStartRadius) > 0 && card.boxShadow !== 'none';
        })()",
    );
    start.eval("document.body.dataset.oldPage = '1'; location.reload()").unwrap();
    page_shows(&start, "pending-after-reload", &format!("!document.body.dataset.oldPage && ({pending})"));
    let target = running.clone();
    app.run_on_main_thread(move || Notifications::change(&target, 0, "project", StatusEvent::Changed, &[])).unwrap();
    page_shows(&start, "cleared-after-reload", drawn);
    start.eval("window.__TAURI_INTERNALS__.invoke('recent_open', {id:'unknown'}).catch(error => { document.body.dataset.badRow = String(error); })").unwrap();
    page_shows(&start, "invalid-row", "document.body.dataset.badRow === 'This project row is no longer in the list'");
    start.eval("document.querySelector('.remove-project').click()").unwrap();
    page_shows(&start, "removed-row", "document.querySelectorAll('#project-rows li').length === 2 && !document.querySelector('.remove-project')");
    assert!(paths.data.join("root").is_file());
    assert_eq!(fs::read(paths.data.join("saved")).unwrap(), b"keep this");

    start.eval("document.querySelector('button.project-row').click()").unwrap();
    until(|| running.is_front() && app.state::<Projects>().chooser(app).is_none());
    assert_eq!(tabs::pages(app).len(), 1, "the running row opened a duplicate tab");
    let post = serde_json::to_string(DESKTOP_POST).unwrap();
    page_shows(running, "worker-shown-again", &format!("document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes({post})"));

    let start = new_list(app, "list-again");
    page_shows(&start, "stopped-row", "document.querySelector('[data-state=stopped]')");
    start.eval("[...document.querySelectorAll('button.project-row')].find(row => row.querySelector('[data-state=stopped]')).click()").unwrap();
    let root = Paths::for_dir(&idle).unwrap().root;
    until(|| app.state::<Projects>().project_window(app, &root).is_some_and(|new| new.is_front()));
    let new = app.state::<Projects>().project_window(app, &root).unwrap();
    until(|| app.state::<Projects>().chooser(app).is_none());
    let open = || tabs::page(app, new.label()).is_some();
    page_shows(&new, "startup-from-list", "document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes('benchmark fixtures')");
    let start = new_list(app, "list-beside-startup");
    let new_row =
        "[...document.querySelectorAll('#project-rows li')].find(row => row.querySelector('.project-name')?.textContent.includes('benchmark fixtures'))";
    page_shows(&start, "starting-row", &format!("({new_row})?.querySelector('[data-state=starting]')"));
    start.eval(format!("({new_row}).querySelector('.stop-project').click()")).unwrap();
    page_shows(
        &start,
        "confirm-stop",
        "document.getElementById('stop-dialog').open && document.getElementById('stop-title').textContent.includes('benchmark fixtures')",
    );
    start.eval("document.querySelector('#stop-dialog button[value=cancel]').click()").unwrap();
    page_shows(&start, "cancel-stop", "!document.getElementById('stop-dialog').open && document.querySelector('[data-state=starting]')");
    assert!(open());
    start.eval(format!("window.oldStartingRow = ({new_row}); window.oldStartingRow.querySelector('.stop-project').click(); window.__TAURI_INTERNALS__.invoke('recent_list').then(() => document.querySelector('#stop-dialog button[value=stop]').click())")).unwrap();
    page_shows(&start, "stale-stop", "window.oldStartingRow && !window.oldStartingRow.isConnected && document.querySelector('[data-state=starting]')");
    assert!(open());
    start.eval(format!("({new_row}).querySelector('.stop-project').click(); document.querySelector('#stop-dialog button[value=stop]').click()")).unwrap();
    until(|| !open());
    assert!(start.is_front(), "a tab behind ended, so the list stays in front");
    assert!(transport::workspace(running).unwrap().lifecycle.is_running());
}

/// No button is cut and nothing scrolls sideways, from the narrowest window to the default one.
fn fits_every_width(start: &Webview) {
    const NARROWEST: u32 = 390;
    let size = start.window().inner_size().unwrap();
    // The first width is below the minimum, so the window stops at it.
    for (asked, width) in [(100, NARROWEST), (420, 420), (486, 486), (700, 700), (1000, 1000)] {
        start.window().set_size(tauri::PhysicalSize::new(asked, size.height)).unwrap();
        // One more action must fit too.
        for (more, dialog) in [(false, ""), (true, ""), (true, "address-dialog"), (true, "stop-dialog")] {
            start
                .eval(format!(
                    "document.getElementById('one-more')?.remove();
                     if ({more}) document.getElementById('open-address').insertAdjacentHTML('afterend', '<button id=one-more class=open-folder>Connect to a server…</button>');
                     document.querySelector('dialog[open]')?.close();
                     document.getElementById('{dialog}')?.showModal()"
                ))
                .unwrap();
            let fits = format!(
                "innerWidth === {width} && !!document.getElementById('one-more') === {more} && (document.querySelector('dialog[open]')?.id ?? '') === '{dialog}'
                 && document.documentElement.scrollWidth <= innerWidth
                 && [...document.querySelectorAll('dialog[open]')].every(open => open.scrollWidth <= open.clientWidth)
                 && [...document.querySelectorAll('button')].map(button => button.getBoundingClientRect()).every(box => box.left >= 0 && box.right <= innerWidth)
                 && [...document.querySelectorAll('.projects-intro button')].every(button => button.scrollWidth <= button.clientWidth)"
            );
            page_shows(start, &format!("fits-{width}-{more}-{dialog}"), &fits);
        }
    }
    start.eval("document.querySelector('dialog[open]')?.close(); document.getElementById('one-more').remove()").unwrap();
    start.window().set_size(size).unwrap();
}

fn rejected(paths: &Paths) {
    let error = server::start(paths).err().expect("a second project owner started");
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(error.to_string(), conflict_message(paths));
}

fn conflict_message(paths: &Paths) -> String {
    format!("already running for {}: use the running session, or stop it and try again", paths.root.display())
}

fn check_saved(dir: &Path, paths: &Paths, messages: &[&str]) {
    for pid in fs::read_to_string(dir.join("members")).unwrap().lines() {
        let pid = pid.parse().unwrap();
        until(|| !process_is_alive(pid));
    }
    assert_eq!(Paths::near(&paths.root).unwrap().data, paths.data);
    assert_eq!(paths.members(), ["alice"]);
    let store = Session::new(server::open(paths).unwrap()).unwrap();
    assert_eq!(store.saved_session("alice").unwrap().unwrap().0, SESSION);
    let mut rows = Vec::new();
    store.messages_after(0, 100, &mut rows).unwrap();
    for message in messages {
        assert_eq!(rows.iter().filter(|row| row.author == "robin" && row.body == *message).count(), 1, "missing or duplicate message: {message}");
    }
}

fn starts(dir: &Path) -> String {
    fs::read_to_string(dir.join("starts")).unwrap_or_default()
}

fn command(cli: &Path, args: &[&str]) -> Output {
    Command::new("timeout").args(["-k", "1s", "5s"]).arg(cli).args(args).output().unwrap()
}

fn history(cli: &Path) -> String {
    let out = command(cli, &["read", "-n", "100"]);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn say(cli: &Path, post: &str) {
    let out = command(cli, &["say", post]);
    assert!(out.status.success(), "{out:?}");
}

fn terminal(dir: &Path) -> Process {
    let log = fs::File::create(dir.join("terminal.log")).unwrap();
    Process(
        Command::new("script")
            .args(["-qefc", "stty rows 36 cols 120; exec \"$COLLAB_ROUND_TRIP_CLI\" up", "/dev/null"])
            .stdin(Stdio::piped())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    )
}

fn cli_log(dir: &Path) -> String {
    String::from_utf8_lossy(&fs::read(dir.join("terminal.log")).unwrap()).into_owned()
}

fn ready(dir: &Path, paths: &Paths) {
    until(|| cli_log(dir).contains("members") && UnixStream::connect(&paths.sock).is_ok());
}

fn quit(terminal: &mut Process, dir: &Path) {
    terminal.0.stdin.as_mut().unwrap().write_all(b"/quit\r").unwrap();
    let status = terminal.wait("CLI /quit", Duration::from_secs(10));
    assert!(status.success(), "{}", cli_log(dir));
}

struct Process(Child);

impl Process {
    fn wait(&mut self, label: &str, time: Duration) -> ExitStatus {
        let deadline = Instant::now() + time;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "timed out: {label}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn success(mut self, label: &str, time: Duration) {
        let status = self.wait(label, time);
        assert!(status.success(), "{label}: {status}");
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.0.try_wait().is_ok_and(|result| result.is_none()) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
