//! Projects in Docker through the commands of the Projects page, with a fake
//! `docker`. Its `exec` runs the real `collab web remote` for a group that
//! answers on its socket.

use std::io::{Read, Write};

use collab::platform::paths::project_id;
use serde_json::{Value, json};

use super::address_cases::{addresses, opened, run};
use super::ssh_cases::marker;
use super::*;
use crate::docker::tests::Trial;
use crate::ssh::Hosts;
use crate::ssh::tests::{CODE, group_at};

const PAGE: &str = "<!doctype html><meta charset=utf-8><title>collab</title><p id=remote>A group's own page<script type=module src=/late.js></script>";
const KEEP: Option<gtk::ResponseType> = Some(gtk::ResponseType::Accept);
const STOP: Option<gtk::ResponseType> = Some(gtk::ResponseType::Reject);
const TITLE: &str = "kite — Docker";
const FIRST: [&str; 4] = ["build --tag", "volume create", "network create", "run --detach"];
const NEW: [&str; 2] = ["network create", "run --detach"];

type Case = fn(&tauri::AppHandle, &Webview, &Trial);
static CASE: std::sync::OnceLock<Case> = std::sync::OnceLock::new();

fn run_docker(test: &str, exit: i32, case: Case) {
    if std::env::var_os("COLLAB_DESKTOP_TEST_DIR").is_none() {
        // SAFETY: nextest runs each test in its own process, and this one has no other thread yet.
        unsafe { std::env::set_var("COLLAB_DESKTOP_TEST_CLI", build_cli()) };
    }
    CASE.set(case).unwrap();
    run(test, exit, |app, start| {
        let trial = Trial::within(Path::new(&std::env::var_os("COLLAB_DESKTOP_TEST_DIR").unwrap()));
        let home = trial.path("data").display().to_string();
        let group = group_at(Path::new(&home), "kite", PAGE, json!({ "web": true, "connected": false }));
        // The relay sees the container's paths and its fixed port, and no other test has them.
        let [wanted, own] = [Path::new("/work/kite"), &group.root].map(|root| format!("{:016x}", project_id(root)));
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let cli = build_cli();
        let relay = format!(
            "sed -u 's/{wanted}/{own}/g;s/\"port\":18377/\"port\":{port}/' \
             | env -u COLLAB_MEMBER COLLAB_CONTAINER=1 COLLAB_HOME='{home}' '{}' web remote \
             | sed -u 's/{own}/{wanted}/g'",
            cli.display()
        );
        trial.serve(app, &relay, port);
        app.manage(Hosts::with("/nowhere/ssh".into(), trial.path("app"), cli));
        page_shows(start, "docker-page", "typeof busy !== 'undefined' && !busy");
        if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
            start.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
        }
        CASE.get().unwrap()(app, start, &trial);
    });
}

/// The page asks for a start and keeps each step.
fn start(list: &Webview, target: &Value) {
    list.eval(format!(
        "window.steps = []; window.attempt = (window.attempt ?? 0) + 1;
         window.__TAURI_INTERNALS__.invoke('docker_start', {{ target: {target}, attempt, steps: `__CHANNEL__:${{window.__TAURI_INTERNALS__.transformCallback(
             ({{ message }}) => {{ if (message) steps.push(message); }})}}` }});"
    ))
    .unwrap();
}

fn invoke(list: &Webview, command: &str, args: &Value) {
    list.eval(format!(
        "window.answer = undefined;
         window.__TAURI_INTERNALS__.invoke('{command}', {args}).then(value => answer = {{ ok: value }}, problem => answer = {{ failed: problem }});"
    ))
    .unwrap();
}

#[track_caller]
fn shows(page: &Webview, condition: &str) {
    page_shows(page, &marker("docker"), condition);
}

/// The start ended with this reason and a detail that has `text`.
#[track_caller]
fn failed(list: &Webview, reason: &str, text: &str) {
    let last = "steps.at(-1)";
    shows(list, &format!("{last}?.step === 'failed' && {last}.reason === '{reason}' && {last}.detail.includes({})", json!(text)));
}

fn folder(trial: &Trial) -> Value {
    json!({ "folder": trial.path("kite") })
}

fn rows(app: &tauri::AppHandle) -> Vec<Value> {
    serde_json::to_value(crate::docker::list(app)).unwrap()["projects"].as_array().unwrap().clone()
}

fn row(app: &tauri::AppHandle) -> Value {
    rows(app).remove(0)
}

/// The project's id, in the form of a target.
fn project(app: &tauri::AppHandle) -> Value {
    json!({ "project": row(app)["project"] })
}

/// The group's page has the code that the container gave.
#[track_caller]
fn paired(page: &Webview) {
    shows(page, &format!("JSON.stringify(codes) === '[\"{CODE}\"]'"));
}

/// The project's first start, from the list.
fn first(app: &tauri::AppHandle, list: &Webview, trial: &Trial) -> Webview {
    start(list, &folder(trial));
    let page = opened(app);
    paired(&page);
    until(|| page.is_front() && app.state::<Projects>().chooser(app).is_none());
    assert_eq!(trial.changes(), FIRST);
    page
}

/// The project's new page, in the place of `old`.
#[track_caller]
fn again(app: &tauri::AppHandle, old: &Webview) -> Webview {
    until(|| matches!(&addresses(app)[..], [page] if page.label() != old.label() && page.is_visible().unwrap()));
    let page = addresses(app).remove(0);
    paired(&page);
    page
}

fn is_gone(trial: &Trial) -> bool {
    trial.has("container").is_empty() && trial.has("network").is_empty()
}

fn card(title: &str, button: &str) -> String {
    format!(
        "document.getElementById('connection-title')?.textContent === {} && (button => button.hidden ? '' : button.textContent)(document.getElementById('connection-reload')) === '{button}'",
        json!(title)
    )
}

fn press(page: &Webview) {
    page.eval("document.getElementById('connection-reload').click()").unwrap();
}

#[test]
fn a_project_opens_in_docker_and_goes_on_without_its_tab() {
    run_docker("lifecycle::tests::docker_cases::a_project_opens_in_docker_and_goes_on_without_its_tab", 0, |app, list, trial| {
        let page = first(app, list, trial);
        assert_eq!(page.title().unwrap(), TITLE);
        assert_eq!((row(app)["state"].as_str(), row(app)["name"].as_str()), (Some("running"), Some("kite")));
        page.eval("document.title = 'Paper Kite · collab'").unwrap();
        until(|| page.title().unwrap() == "Paper Kite — Docker" && row(app)["name"] == "Paper Kite");
        assert!(crate::switcher::rows(app).contains(&(page.label().to_owned(), "Paper Kite — Docker — Connected".into())));

        // Only the connection ends.
        trial.cut_off();
        let lost = format!("{} && document.getElementById('connection-message').textContent.includes('still runs')", card("Connection lost", "Reconnect"));
        shows(&page, &lost);
        screenshot(&page, "docker-lost", &lost);
        assert_eq!(page.title().unwrap(), "Paper Kite — Docker (Disconnected)");
        assert_eq!(row(app)["state"], "running");
        press(&page);
        let page = again(app, &page);
        assert_eq!((trial.changes(), page.title().unwrap()), (Vec::<String>::new(), TITLE.to_owned()));

        close_tab(&page);
        until(|| warning_dialog(app, KEEP));
        until(|| !page.is_visible().unwrap());
        assert_eq!(row(app)["state"], "running");
        let list = &new_list(app, "docker-kept");
        start(list, &project(app));
        until(|| page.is_front() && app.state::<Projects>().chooser(app).is_none());
        assert_eq!((trial.changes(), addresses(app).len()), (Vec::<String>::new(), 1));

        // The question about a closed tab comes once, so the list stops it.
        let list = &new_list(app, "docker-to-stop");
        invoke(list, "docker_stop", &project(app));
        until(|| addresses(app).is_empty());
        assert_eq!(trial.changes(), ["stop collab-kite-", "rm --force", "network rm"].map(|start| with_name(trial, start)));
        assert!(is_gone(trial) && trial.has("volume").len() == 1 && row(app)["state"].is_null());

        // An open after a stop has the same volume and the same port.
        trial.log();
        start(list, &project(app));
        let page = opened(app);
        paired(&page);
        let log = trial.log();
        let port = page.url().unwrap().port().unwrap();
        assert!(log.iter().any(|line| line.starts_with("run") && line.contains(&format!("--publish 127.0.0.1:{port}:18377"))), "{log:?}");
        assert!(!log.iter().any(|line| line.starts_with("volume create") || line.starts_with("build")));
        app.exit(0);
        until(|| is_gone(trial));
    });
}

#[test]
fn the_projects_page_starts_stops_and_removes_its_docker_group() {
    run_docker("lifecycle::tests::docker_cases::the_projects_page_starts_stops_and_removes_its_docker_group", 0, |app, list, trial| {
        if std::env::var_os("COLLAB_DESKTOP_SHOTS").is_some() {
            additional_docker_scenes(list);
        }
        trial.says("fail-info", "Cannot connect to the Docker daemon.\n");
        click(list, "#open-docker");
        docker_scene(list, "C-engine-not-running", "engine", "docker-next");
        trial.quiet("fail-info");
        click(list, "#docker-next");
        docker_pick(list, &trial.path("kite"));
        docker_scene(list, "A-confirm", "confirm", "docker-next");

        trial.says("build-waits", "");
        trial.says("warn-build", "Get:1 https://mirror.example.invalid/debian trixie/main amd64 git amd64 1:2.47.3-0+deb13u1 [8912 kB]\n");
        click(list, "#docker-next");
        shows(
            list,
            "element('docker-lines').children.length === 3 && element('docker-lines').scrollHeight === element('docker-lines').clientHeight && [...element('docker-lines').children].some(line => line.scrollWidth > line.clientWidth)",
        );
        docker_scene(list, "D-building", "building", "docker-cancel");
        until(|| trial.path("state/build").exists());
        click(list, "#docker-cancel");
        until(|| !app.state::<Projects>().has_projects());
        assert!(rows(app).is_empty() && is_gone(trial) && trial.has("volume").is_empty());
        trial.quiet("build-waits");
        trial.quiet("warn-build");

        click(list, "#open-docker");
        docker_pick(list, &trial.path("kite"));
        docker_scene(list, "A-confirm", "confirm", "docker-next");
        trial.says("build-error", "Error: curl: (6) Could not resolve host\n");
        click(list, "#docker-next");
        docker_scene(list, "F-build", "failed", "docker-next");
        trial.quiet("build-error");
        trial.says("wait-run", "");
        click(list, "#docker-next");
        docker_scene(list, "E-starting", "starting", "docker-cancel");
        trial.quiet("wait-run");
        let page = opened(app);
        paired(&page);
        until(|| app.state::<Projects>().chooser(app).is_none());

        let list = &new_list(app, "docker-ui-running");
        click(list, "#docker-rows .stop-project");
        docker_scene(list, "G-stop", "stop", "docker-cancel");
        click(list, "#docker-next");
        until(|| addresses(app).is_empty() && is_gone(trial));
        click(list, "#docker-rows .remove-project");
        docker_scene(list, "H-keep-volume", "remove", "docker-cancel");
        click(list, "#docker-volume");
        shows(list, "document.getElementById('docker-next').textContent === 'Remove and delete'");
        screenshot(list, "docker-I-delete-volume", "document.getElementById('docker-volume').checked");
        click(list, "#docker-volume");
        click(list, "#docker-next");
        until(|| rows(app).is_empty());
        assert!(trial.path("kite").is_dir() && trial.has("volume").len() == 1);
        app.exit(0);
    });
}

/// The return of a sign-in in the container reaches it through its published
/// port. The return port ends with the tab, also when the container goes on.
#[test]
fn a_sign_in_in_the_container_returns_through_the_tab() {
    if let Some(dir) = std::env::var_os("COLLAB_DESKTOP_TEST_DIR") {
        let dir = PathBuf::from(dir);
        file_cases::fake_browser(&dir, &dir.join("home"));
    }
    run_docker("lifecycle::tests::docker_cases::a_sign_in_in_the_container_returns_through_the_tab", 0, |app, list, trial| {
        let browser = PathBuf::from(std::env::var_os("COLLAB_DESKTOP_TEST_DIR").unwrap()).join("opened-url");
        let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let port = std::iter::repeat_with(free).find(|&port| port >= 32768).unwrap();
        let connect = || std::net::TcpStream::connect(("127.0.0.1", port));
        // The browser opens only after the port does.
        let waits = |page: &Webview, state: &str| {
            let link =
                json!(format!("https://auth.openai.com/api/accounts/authorize?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Fauth%2Fcallback&state={state}"));
            page.eval(format!(
                "{{ const a = document.createElement('a'); a.href = {link}; a.target = '_blank'; document.body.append(a); a.click(); a.remove(); }}"
            ))
            .unwrap();
            until(|| fs::read_to_string(&browser).is_ok_and(|opened| json!(opened.trim_end()) == link));
            connect().unwrap()
        };
        let closes = || until(|| connect().is_err());

        let page = first(app, list, trial);
        let mut returned = waits(&page, "one");
        returned.write_all(b"GET /auth/callback?code=SECRET&state=one HTTP/1.1\r\n\r\n").unwrap();
        let mut answer = String::new();
        returned.read_to_string(&mut answer).unwrap();
        assert!(answer.contains("Sign-in response received."), "{answer}");
        closes();

        let list = &new_list(app, "docker-sign-in");
        waits(&page, "two");
        invoke(list, "docker_restart", &project(app));
        closes();
        let page = again(app, &page);

        waits(&page, "three");
        trial.ends(76, "");
        closes();
        let page = again(app, &page);

        waits(&page, "four");
        trial.log();
        close_tab(&page);
        until(|| warning_dialog(app, KEEP));
        closes();
        assert_eq!((row(app)["state"].as_str(), trial.changes()), (Some("running"), Vec::new()));

        start(list, &project(app));
        until(|| page.is_front());
        waits(&page, "five");
        let list = &new_list(app, "docker-sign-in-stop");
        invoke(list, "docker_stop", &project(app));
        closes();
        until(|| addresses(app).is_empty());
        app.exit(0);
    });
}

/// Draw the answers that are hard to get at will, in the same Projects window.
fn additional_docker_scenes(list: &Webview) {
    list.eval("element('docker-projects').hidden = false; element('docker-rows').replaceChildren(...[{ name: 'kite', project: 'kite', path: '/tmp/trial/kite', state: 'running' }, { name: 'moss', project: 'moss', path: '/tmp/trial/moss' }].map(dockerItem))").unwrap();
    screenshot(list, "docker-P-projects", "document.querySelectorAll('#docker-rows li').length === 2");
    list.eval(
        "element('docker-projects').hidden = true; element('docker-rows').replaceChildren(); showDocker({ step: 'checking', title: 'Checking Docker…' })",
    )
    .unwrap();
    docker_scene(list, "checking", "checking", "docker-cancel");
    for (reason, detail) in [("no_engine", ""), ("remote", "DOCKER_HOST")] {
        list.eval(format!("dockerEngineError({{ reason: '{reason}', detail: {} }})", json!(detail))).unwrap();
        docker_scene(list, &format!("C-{reason}"), "engine", "docker-next");
    }
    for (reason, detail, name, place) in [
        ("inside_repository", "/tmp/trial", "kite", "/tmp/trial/kite"),
        ("other_folder", "", "kite", "/tmp/trial/kite"),
        ("characters", "", "kite,", "/tmp/trial/kite,"),
        ("link", ".git/hooks", "kite", "/tmp/trial/kite"),
        ("runs_here", "", "kite", "/tmp/trial/kite"),
        ("folder", "Permission denied", "kite", "/tmp/trial/kite"),
        ("folder", "Could not open the folder picker", "the folder", ""),
    ] {
        list.eval(format!("showDockerFolderError({{}}, {{ reason: '{reason}', detail: {} }}, {}, {})", json!(detail), json!(name), json!(place))).unwrap();
        docker_scene(list, &format!("B-{reason}-{}", if place.is_empty() { "picker" } else { "folder" }), "folder_error", "docker-next");
    }
    for (reason, detail) in
        [("unprotected", "User namespaces are open"), ("run", "run · exit 1 · Port is in use"), ("still_starting", ""), ("other_engine", "")]
    {
        list.eval(format!("showDocker({{ step: 'failed', title: 'Start kite in Docker?', place: '/tmp/trial/kite', next: 'Start' }}); dockerNotice({{ reason: '{reason}', detail: {} }}, 'kite')", json!(detail))).unwrap();
        docker_scene(list, &format!("F-{reason}"), "failed", "docker-next");
    }
    list.eval("dockerRemoved('moss', [{ path: '/home/collab/trial/mira', command: 'git -c core.fsmonitor=false -c core.hooksPath=/dev/null -C /tmp/trial/moss worktree remove --force --force -- /home/collab/trial/mira' }])").unwrap();
    docker_scene(list, "removed-worktrees", "removed", "docker-cancel");
    list.eval("dockerRemoveError('moss', { reason: 'stop', detail: 'The Docker engine did not remove the volume.' })").unwrap();
    docker_scene(list, "remove-error", "remove_error", "docker-cancel");
    list.eval("closeDocker()").unwrap();
    shows(list, "!document.getElementById('docker-dialog').open");
}

fn click(page: &Webview, selector: &str) {
    let part = format!("document.querySelector({})", json!(selector));
    shows(page, &format!("{part}?.checkVisibility() && !{part}.disabled"));
    page.eval(format!("{part}.click()")).unwrap();
}

fn docker_scene(page: &Webview, scene: &str, step: &str, focus: &str) {
    let drawn = format!(
        "document.getElementById('docker-dialog').open && document.getElementById('docker-dialog').dataset.step === '{step}' && document.activeElement.id === '{focus}'"
    );
    shows(page, &drawn);
    screenshot(page, &format!("docker-{scene}"), &drawn);
}

fn docker_pick(page: &Webview, folder: &Path) {
    until(|| {
        let (send, receive) = channel();
        let folder = folder.to_owned();
        let page = page.clone();
        gtk::glib::MainContext::default().invoke_with_priority(gtk::glib::Priority::DEFAULT, move || {
            let parent = page.window().gtk_window().unwrap().upcast::<gtk::Window>();
            let picker = gtk::Window::list_toplevels()
                .into_iter()
                .filter_map(|window| window.downcast::<gtk::FileChooserDialog>().ok())
                .find(|dialog| dialog.is_visible() && dialog.transient_for().as_ref() == Some(&parent));
            if let Some(picker) = &picker {
                if picker.filename().as_deref() == Some(folder.as_path()) {
                    picker.response(gtk::ResponseType::Accept);
                    send.send(true).unwrap();
                    return;
                }
                picker.set_filename(&folder);
            }
            send.send(false).unwrap();
        });
        receive.recv_timeout(LIMIT).unwrap()
    });
}

/// A command whose second word is the container's name.
fn with_name(trial: &Trial, start: &str) -> String {
    let name = &trial.has("volume")[0];
    start.replace("collab-kite-", name)
}

#[test]
fn a_container_that_ends_says_how_or_starts_again() {
    run_docker("lifecycle::tests::docker_cases::a_container_that_ends_says_how_or_starts_again", 0, |app, list, trial| {
        let page = first(app, list, trial);
        trial.ends(3, "one\nthe disk is full\n");
        let stopped =
            |detail: &str| format!("{} && document.getElementById('connection-hint').textContent === '{detail}'", card("kite stopped", "Start again"));
        shows(&page, &stopped("exit 3 · the disk is full"));
        screenshot(&page, "docker-stopped", &stopped("exit 3 · the disk is full"));
        assert!(is_gone(trial));
        assert_eq!((&row(app)["state"], &row(app)["trouble"]), (&Value::Null, &json!({ "reason": "ended", "detail": "exit 3 · the disk is full" })));

        trial.log();
        trial.says("fail-run", "Error: no space left\n");
        press(&page);
        let failed = card("kite did not start in Docker", "Start again");
        shows(&page, &failed);
        screenshot(&page, "docker-failed", &failed);
        assert_eq!(row(app)["trouble"]["detail"], "run · exit 125 · Error: no space left");
        trial.quiet("fail-run");
        trial.log();
        press(&page);
        let page = again(app, &page);
        assert_eq!(trial.changes(), NEW);
        assert!(row(app)["trouble"].is_null());

        // After the first commit of its repository the group asks for a new container.
        trial.says("wait-run", "");
        trial.ends(76, "");
        let starting = format!(
            "{} && document.getElementById('connection-message').textContent.endsWith('/kite') && document.querySelector('.connection-logo').dataset.turn === ''",
            card("Starting…", "")
        );
        shows(&page, &starting);
        screenshot(&page, "docker-starting", &starting);
        trial.quiet("wait-run");
        let page = again(app, &page);
        assert_eq!(trial.changes(), ["rm --force", "network rm", "network create", "run --detach"]);
        // The next one asks too, and that is no loop.
        trial.ends(76, "");
        shows(&page, &stopped("exit 76"));
        assert_eq!(trial.changes(), ["rm --force", "network rm"]);
        press(&page);
        let page = again(app, &page);

        new_list(app, "docker-before-end");
        trial.ends(0, "bye\n");
        // The tab leaves the list before its web view ends.
        until(|| addresses(app).is_empty() && app.get_webview(page.label()).is_none());
        assert!(is_gone(trial) && row(app)["trouble"].is_null());
        app.exit(0);
    });
}

#[test]
fn a_start_that_fails_says_why_and_a_cancelled_one_leaves_nothing() {
    run_docker("lifecycle::tests::docker_cases::a_start_that_fails_says_why_and_a_cancelled_one_leaves_nothing", 0, |app, list, trial| {
        trial.says("fail-info", "Cannot connect to the Docker daemon\n");
        invoke(list, "docker_check", &json!({}));
        shows(list, "answer?.failed?.reason === 'not_running'");
        start(list, &folder(trial));
        failed(list, "not_running", "Cannot connect");
        trial.quiet("fail-info");
        invoke(list, "docker_check", &json!({}));
        shows(list, "answer && 'ok' in answer");

        trial.says("build-error", "Error: curl: (6) Could not resolve host\n");
        start(list, &folder(trial));
        failed(list, "build", "build · exit 100 · Error: curl: (6) Could not resolve host");
        shows(list, "steps.some(({ step, line }) => step === 'building' && line === 'STEP 2/3: RUN apt-get')");
        trial.quiet("build-error");
        assert!(rows(app).is_empty() && trial.has("volume").is_empty());

        fs::create_dir(trial.path("kite/.git")).unwrap();
        std::os::unix::fs::symlink("/etc", trial.path("kite/.git/hooks")).unwrap();
        trial.log();
        start(list, &folder(trial));
        failed(list, "link", ".git/hooks");
        assert_eq!(trial.changes(), Vec::<String>::new());
        fs::remove_dir_all(trial.path("kite/.git")).unwrap();

        trial.says("probe", "exit 0");
        start(list, &folder(trial));
        failed(list, "unprotected", "user namespaces are open");
        assert_eq!(trial.changes(), [&FIRST[..], &[&with_name(trial, "stop collab-kite-"), "rm --force", "network rm"]].concat());
        assert!(is_gone(trial) && addresses(app).is_empty());
        trial.quiet("probe");
        let project = project(app);
        invoke(list, "docker_remove", &json!({ "project": project["project"], "volume": true }));
        shows(list, "answer?.ok?.length === 0");
        fs::remove_file(trial.path("state/image").join(&trial.has("image")[0])).unwrap();

        // During the build, and while the container starts. A file that was there stays.
        let common = trial.path("kite/.git/commondir");
        fs::create_dir(trial.path("kite/.git")).unwrap();
        for (waits, step, own) in [("build-waits", "building", true), ("wait-run", "starting", true), ("wait-run", "starting", false)] {
            if own {
                fs::write(&common, ".\n").unwrap();
            } else {
                fs::remove_file(&common).unwrap();
            }
            trial.log();
            trial.says(waits, "");
            start(list, &folder(trial));
            shows(list, &format!("steps.at(-1)?.step === '{step}'"));
            if waits == "build-waits" {
                until(|| trial.path("state/build").exists());
            } else {
                until(|| trial.log().iter().any(|line| line.starts_with("run")));
                assert!(common.exists());
            }
            invoke(list, "docker_cancel", &json!({ "attempt": 1 }));
            shows(list, "answer && 'ok' in answer");
            list.eval("window.__TAURI_INTERNALS__.invoke('docker_cancel', { attempt })").unwrap();
            until(|| !app.state::<Projects>().has_projects());
            trial.quiet(waits);
            assert!(rows(app).is_empty() && is_gone(trial) && trial.has("volume").is_empty(), "{step}");
            assert_eq!(common.exists(), own, "{step}");
            shows(list, &format!("steps.at(-1).step === '{step}'"));
        }
        assert!(addresses(app).is_empty());
        app.exit(0);
    });
}

#[test]
fn a_closed_window_stops_the_containers_and_forces_one_that_stays() {
    run_docker("lifecycle::tests::docker_cases::a_closed_window_stops_the_containers_and_forces_one_that_stays", 0, |app, list, trial| {
        first(app, list, trial);
        trial.says("stop-hangs", "");
        close_window(app);
        until(|| project_dialog_text(app, CLOSE_WINDOW_TITLE, Some("1 project is running".into()), STOP));
        until(|| project_dialog(app, "Force stop kite?", STOP));
        until(|| is_gone(trial));
        assert_eq!(trial.has("volume").len(), 1);
    });
}

#[test]
fn a_closed_tab_can_stop_its_container() {
    run_docker("lifecycle::tests::docker_cases::a_closed_tab_can_stop_its_container", 0, |app, list, trial| {
        let page = first(app, list, trial);
        new_list(app, "docker-beside");
        edit(&page);
        close_tab(&page);
        until(|| warning_dialog(app, STOP));
        // The page has unsaved text.
        until(|| project_dialog(app, crate::unsaved::TITLE, STOP));
        until(|| addresses(app).is_empty());
        assert!(is_gone(trial) && row(app)["state"].is_null());
        app.exit(0);
    });
}

#[test]
fn an_unconfirmed_stop_can_be_retried_or_the_project_opened() {
    run_docker("lifecycle::tests::docker_cases::an_unconfirmed_stop_can_be_retried_or_the_project_opened", 0, |app, list, trial| {
        const STOP: &str = "#docker-rows button[aria-label='Stop kite']";
        const WARNING: &str = "document.querySelector('#docker-rows .project-status')?.textContent === 'Stop not confirmed' && !document.querySelector('#docker-rows .remove-project')";
        const OFFLINE: &str = "Cannot connect to the Docker daemon.";
        first(app, list, trial);
        let list = &new_list(app, "docker-stop-failed");
        if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
            list.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
        }
        let notice = |title: &str, next: &str, detail: &str| {
            shows(
                list,
                &format!(
                    "JSON.stringify([...element('docker-notice').children].map(part => part.textContent)) === JSON.stringify({})",
                    json!([title, next, detail])
                ),
            );
        };
        let stop = |list| {
            click(list, STOP);
            click(list, "#docker-next");
        };
        trial.says("fail-stop", "Cannot stop the container.\n");
        trial.says("fail-rm", "Error: cannot remove the container.\nDo not show this line.\n");
        stop(list);
        shows(list, WARNING);
        assert_eq!(row(app)["state"], "running");
        assert!(!is_gone(trial));
        screenshot(list, "docker-stop-unconfirmed-row", WARNING);
        click(list, STOP);
        notice("Collab could not confirm that kite stopped", "Stop it again.", "rm · exit 125 · Error: cannot remove the container.");
        docker_scene(list, "stop-unconfirmed-dialog", "stop", "docker-cancel");
        trial.log();
        click(list, "#docker-cancel");
        shows(list, "!element('docker-dialog').open");
        assert!(trial.changes().is_empty());
        trial.quiet("fail-stop");
        trial.quiet("fail-rm");

        trial.says("fail-info", OFFLINE);
        stop(list);
        until(|| row(app)["state"].is_null() && row(app)["stop_failed"] == true && addresses(app).is_empty());
        assert_eq!(trial.has("container").len(), 1);
        shows(list, WARNING);
        click(list, STOP);
        notice("Docker is not running", "Start Docker, then try again.", OFFLINE);
        docker_scene(list, "stop-unconfirmed-offline", "stop", "docker-cancel");
        // Stop must work from the list even when no tab or held project remains.
        trial.quiet("fail-info");
        trial.says("wait-stop", "");
        click(list, "#docker-next");
        shows(list, "document.querySelector('#docker-rows .project-status')?.textContent === 'Stopping…'");
        trial.quiet("wait-stop");
        shows(list, "document.querySelector('#docker-rows .remove-project')?.checkVisibility() && !document.querySelector('#docker-rows .project-status')");
        assert!(is_gone(trial) && addresses(app).is_empty() && row(app)["stop_failed"] == false && row(app)["trouble"].is_null());

        click(list, "#docker-rows .project-row");
        paired(&opened(app));
        until(|| app.state::<Projects>().chooser(app).is_none());
        let list = &new_list(app, "docker-stop-reopen");
        trial.says("fail-info", OFFLINE);
        stop(list);
        until(|| row(app)["state"].is_null() && row(app)["stop_failed"] == true && addresses(app).is_empty());
        shows(list, WARNING);
        trial.quiet("fail-info");
        click(list, "#docker-rows .project-row");
        paired(&opened(app));
        assert!(row(app)["state"] == "running" && row(app)["stop_failed"] == false && row(app)["trouble"].is_null());
        app.exit(0);
        until(|| is_gone(trial));
    });
}

#[test]
fn a_lost_protection_shows_once_and_restart_brings_it_back() {
    run_docker("lifecycle::tests::docker_cases::a_lost_protection_shows_once_and_restart_brings_it_back", 0, |app, list, trial| {
        let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(trial.path("kite")).args(args).status().unwrap().success());
        git(&["init", "--quiet"]);
        let page = first(app, list, trial);
        let project = project(app);
        let id = project["project"].as_str().unwrap();
        let notice = || Notifications::unprotected_notice(app, id);
        thread::sleep(Duration::from_millis(1500));
        assert!(row(app)["replaced"].is_null() && notice().is_none(), "an unchanged project lost its protection");

        // git writes a new file and puts it in the place of the old one.
        git(&["config", "kite.color", "red"]);
        until(|| row(app)["replaced"] == ".git/config" && notice().is_some());
        let shown = notice();
        git(&["config", "kite.color", "blue"]);
        thread::sleep(Duration::from_millis(1500));
        assert_eq!(notice(), shown, "it was said again");
        assert_eq!(trial.changes(), Vec::<String>::new(), "a container was stopped by itself");

        let list = &new_list(app, "docker-unprotected");
        let warning = "document.querySelector('#docker-rows .project-status')?.textContent === 'Not protected'";
        shows(list, warning);
        screenshot(list, "docker-J-not-protected", warning);
        trial.log();
        click(list, "#docker-rows button[aria-label='Restart kite']");
        docker_scene(list, "K-restart", "restart", "docker-cancel");
        shows(list, "document.querySelector('#docker-detail code')?.textContent === '.git/config'");
        click(list, "#docker-cancel");
        shows(list, "!document.getElementById('docker-dialog').open");
        assert!(trial.changes().is_empty(), "Cancel did not restart the container");
        click(list, "#docker-rows button[aria-label='Restart kite']");
        click(list, "#docker-next");
        let page = again(app, &page);
        let log = trial.log();
        let changes: Vec<_> =
            log.iter().filter_map(|line| ["stop", "rm", "network rm", "network create", "run"].into_iter().find(|word| line.starts_with(word))).collect();
        assert_eq!(changes, ["stop", "rm", "network rm", "network create", "run"]);
        assert!(log.iter().any(|line| line.contains(".git/config,readonly")));
        until(|| row(app)["replaced"].is_null() && notice().is_none());
        shows(list, "document.querySelector('#docker-rows .project-status')?.textContent === 'Running'");
        assert!(list.is_front(), "a restart from the list took the front");
        // Its next start sees a change that nobody told it: the container is not used again.
        close_tab(&page);
        until(|| warning_dialog(app, KEEP));
        app.exit(0);
        until(|| is_gone(trial));
    });
}

#[test]
fn a_removed_project_keeps_its_folder_and_only_its_own_engine_deletes() {
    run_docker("lifecycle::tests::docker_cases::a_removed_project_keeps_its_folder_and_only_its_own_engine_deletes", 0, |app, list, trial| {
        // A project that runs since before this start of the app.
        trial.left();
        list.eval("location.reload()").unwrap();
        until(|| rows(app).first().is_some_and(|row| row["state"] == "running"));
        shows(list, "typeof busy !== 'undefined' && !busy");
        let project = project(app);
        let id = &project["project"];
        invoke(list, "docker_remove", &json!({ "project": id, "volume": false }));
        shows(list, "answer?.failed?.reason === 'stop'");
        assert_eq!(rows(app).len(), 1);
        invoke(list, "docker_stop", &project);
        until(|| is_gone(trial) && row(app)["state"].is_null());

        // The volume stays, and the folder finds it again.
        invoke(list, "docker_remove", &json!({ "project": id, "volume": false }));
        shows(list, "answer?.ok?.length === 0");
        assert!(rows(app).is_empty() && trial.has("volume").len() == 1);
        trial.log();
        start(list, &folder(trial));
        let page = opened(app);
        paired(&page);
        assert_eq!((trial.changes(), &row(app)["project"]), (["build --tag", "network create", "run --detach"].map(String::from).into(), id));
        let list = &new_list(app, "docker-remove-all");
        invoke(list, "docker_stop", &project);
        until(|| addresses(app).is_empty() && row(app)["state"].is_null());

        // Its path leads to another folder, which must not get its volume.
        let (kite, away, other) = (trial.path("kite"), trial.path("kite-away"), trial.path("other"));
        fs::create_dir(&other).unwrap();
        fs::rename(&kite, &away).unwrap();
        std::os::unix::fs::symlink(&other, &kite).unwrap();
        trial.log();
        start(list, &project);
        failed(list, "folder", "other now");
        assert_eq!(trial.changes(), Vec::<String>::new());
        fs::remove_file(&kite).unwrap();
        fs::rename(&away, &kite).unwrap();

        // Another engine has no volume of it, and nothing there is touched.
        fs::rename(trial.path("state/volume"), trial.path("state/away")).unwrap();
        trial.log();
        start(list, &project);
        failed(list, "other_engine", "");
        invoke(list, "docker_remove", &json!({ "project": id, "volume": true }));
        shows(list, "answer?.failed?.reason === 'other_engine'");
        assert_eq!((trial.changes(), rows(app).len()), (Vec::<String>::new(), 1));
        invoke(list, "docker_remove", &json!({ "project": id, "volume": false }));
        shows(list, "answer?.ok?.length === 0");
        assert!(rows(app).is_empty() && trial.changes().is_empty());
        fs::remove_dir(trial.path("state/volume")).unwrap();
        fs::rename(trial.path("state/away"), trial.path("state/volume")).unwrap();
        assert_eq!(trial.has("volume").len(), 1);
        start(list, &folder(trial));
        paired(&opened(app));
        let list = &new_list(app, "docker-remove-restored");
        invoke(list, "docker_stop", &project);
        until(|| addresses(app).is_empty() && row(app)["state"].is_null());

        invoke(list, "docker_remove", &json!({ "project": id, "volume": true }));
        shows(list, "answer?.ok?.length === 0");
        assert!(rows(app).is_empty() && trial.has("volume").is_empty() && trial.path("kite").is_dir());
        app.exit(0);
    });
}
