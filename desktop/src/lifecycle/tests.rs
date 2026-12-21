use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::*;

mod file_cases;
#[cfg(target_os = "linux")]
#[path = "round_trip_tests.rs"]
mod round_trip_tests;

#[test]
fn packaged_cli_uses_platform_specific_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let private = dir.path().join("lib/collab-desktop");
    fs::create_dir(&bin).unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::write(bin.join("collab"), []).unwrap();
    fs::write(private.join("collab"), []).unwrap();

    assert_eq!(packaged_cli(&bin, true), None);
    assert_eq!(packaged_cli(&bin, false), Some(bin.join("../lib/collab-desktop/collab")));

    let cli = bin.join("collab.exe");
    fs::create_dir(&cli).unwrap();
    assert_eq!(packaged_cli(&bin, true), None);
    fs::remove_dir(&cli).unwrap();
    fs::write(&cli, []).unwrap();
    assert_eq!(packaged_cli(&bin, true), Some(cli));

    fs::remove_file(private.join("collab")).unwrap();
    assert_eq!(packaged_cli(&bin, false), Some(bin.join("collab")));
    fs::remove_file(bin.join("collab")).unwrap();
    assert_eq!(packaged_cli(&bin, false), None);
}

#[test]
fn startup_choice_ids_reject_stale_and_unknown_answers_and_close_wakes_the_question() {
    let lifecycle = Lifecycle::default();
    lifecycle.lock().phase = Phase::Starting;
    let wait = || {
        let lifecycle = lifecycle.clone();
        thread::spawn(move || lifecycle.ask(Question::new(NeedsDecision::Setup, Path::new("/project")).view, |_| {}))
    };
    let first = wait();
    until(|| lifecycle.view().is_some());
    assert!(lifecycle.answer(1, "bad").is_err());
    assert!(lifecycle.answer(1, "claude").is_ok());
    assert_eq!(first.join().unwrap(), Some("claude"));
    assert!(lifecycle.answer(1, "claude").is_err());
    let second = wait();
    until(|| lifecycle.view().is_some_and(|view| view.id == 2));
    assert!(lifecycle.answer(1, "claude").is_err());
    lifecycle.cancel_prompt(1);
    assert_eq!(lifecycle.view().unwrap().id, 2);
    assert!(matches!(lifecycle.lock().begin_stop(), Ok(None)));
    assert_eq!(second.join().unwrap(), None);
    assert!(lifecycle.answer(2, "claude").is_err());
    assert_eq!(wait().join().unwrap(), None, "a stop before a question must not wait for an answer");
}

#[test]
fn runtime_worker_errors_and_panics_keep_their_text() {
    let error = guarded(|| Err(io::Error::other("runtime error"))).err().unwrap();
    assert_eq!(error.to_string(), "runtime error");
    let panic = guarded(|| panic!("runtime panic")).err().unwrap();
    assert_eq!(panic.to_string(), "Collab runtime panicked: runtime panic");
}

#[test]
fn force_dialog_only_targets_the_project_that_is_still_stopping() {
    let lifecycle = Lifecycle::default();
    lifecycle.lock().control = Some(Control::default());
    for (phase, choice, force) in [
        (Phase::Stopped, DialogChoice::Force, false),
        (Phase::Running, DialogChoice::Force, false),
        (Phase::Stopping, DialogChoice::Cancel, false),
        (Phase::Stopping, DialogChoice::Force, true),
    ] {
        {
            let mut state = lifecycle.lock();
            state.phase = phase;
            state.force_dialog = true;
        }
        assert_eq!(lifecycle.finish_force_dialog(choice).is_some(), force);
        assert!(lifecycle.finish_force_dialog(DialogChoice::Force).is_none());
    }
}

#[track_caller]
fn until(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "desktop test did not reach the expected state");
        thread::sleep(Duration::from_millis(20));
    }
}

fn build_cli() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from);
    let target = std::env::current_dir().unwrap().join(target);
    let status = Command::new(env!("CARGO")).current_dir(root).args(["build", "--locked", "--bin", "collab", "--target-dir"]).arg(&target).status().unwrap();
    assert!(status.success(), "could not build the CLI for the desktop tests: {status}");
    target.join("debug").join(format!("collab{}", std::env::consts::EXE_SUFFIX)).canonicalize().expect("Cargo did not build the CLI")
}

#[test]
fn the_shell_centers_status_without_clipping_long_decisions() {
    const CENTERED: &str = r#"(() => {
        const brand = document.querySelector('.connection-brand').getBoundingClientRect();
        const details = document.querySelector('.connection-details').getBoundingClientRect();
        const caption = document.getElementById('window-caption').getBoundingClientRect();
        return Math.abs(brand.left + brand.width / 2 - innerWidth / 2) < 1
            && Math.abs(brand.top + details.bottom - (innerHeight + caption.height)) < 2;
    })()"#;
    let lifecycle = Lifecycle::default();
    let shell = lifecycle.clone();
    let app = transport::builder(tauri::Builder::default().any_thread())
        .setup(move |app| transport::project_window(app, "main", shell, None).map(|_| ()).map_err(Into::into))
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    app.run_return(move |app, event| {
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let app = app.clone();
        let window = app.get_webview_window("main").unwrap();
        let (lifecycle, send) = (lifecycle.clone(), send.clone());
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let opening = "document.getElementById('connection-message')?.textContent === 'Opening project…'";
                page_shows(&window, "shell-opening", opening);
                screenshot(&window, "shell-opening", opening);
                window.eval(format!("window.shellChecks = [{CENTERED}]")).unwrap();

                lifecycle.lock().stopped = Some(View::stopped("The project is no longer running.".into()));
                let stopped = "document.getElementById('connection-title')?.textContent === 'Collab stopped'";
                page_shows(&window, "shell-stopped", stopped);
                screenshot(&window, "shell-stopped", stopped);
                window.eval(format!("window.shellChecks.push({CENTERED}); document.documentElement.dataset.windowControls = 'left';")).unwrap();
                page_shows(&window, "shell-centered", &format!("window.shellChecks?.every(Boolean) && {CENTERED}"));

                window.set_size(tauri::PhysicalSize::new(320, 250)).unwrap();
                window
                    .eval(
                        r#"{
                    document.getElementById('connection-message').textContent = 'UnbrokenError'.repeat(25);
                    const project = document.getElementById('project');
                    project.textContent = '/long-project-path'.repeat(20);
                    project.hidden = false;
                    const choices = document.getElementById('choices');
                    const button = document.createElement('button');
                    button.textContent = 'Start without project settings';
                    choices.append(button);
                    choices.hidden = false;
                }"#,
                    )
                    .unwrap();
                page_shows(
                    &window,
                    "shell-small",
                    r#"(() => {
                    const button = document.querySelector('#choices button');
                    const root = document.documentElement;
                    if (!button || innerWidth > 320 || innerHeight > 250 || root.scrollWidth > root.clientWidth) return false;
                    button.scrollIntoView({block: 'end'});
                    const box = button.getBoundingClientRect();
                    return scrollY > 0 && box.top >= 0 && box.bottom <= innerHeight + 1 && box.left >= 0 && box.right <= root.clientWidth;
                })()"#,
                );
            }));
            send.send(checked).unwrap();
            app.exit(0);
        });
    });
    if let Err(panic) = result.try_recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn opens_the_three_choices_and_starts_one_local_group() {
    if let Some(path) = std::env::var_os("COLLAB_DESKTOP_TEST_PROJECT") {
        project_process(path.into());
        return;
    }
    let cli = build_cli();
    for case in [
        "normal",
        "restart-conflict",
        "restart-decision",
        "restart-quit",
        "restart-stale-stop",
        "restart-stale-keep",
        "restart-reveal-failed",
        "decision-close",
        "error",
        "pair",
    ] {
        run_case(case, &cli);
    }
}

fn run_case(case: &str, cli: &Path) {
    let dir = tempfile::tempdir().unwrap();
    let case_dir = dir.path();
    let project = case_dir.join("project <not-html>");
    fs::create_dir_all(project.join(".claude")).unwrap();
    fs::write(
        project.join(".claude/settings.json"),
        r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"printf fixture"}]}]}}"#,
    )
    .unwrap();
    if case == "pair" {
        let other = case_dir.join("other project");
        fs::create_dir_all(other.join(".claude")).unwrap();
        fs::copy(project.join(".claude/settings.json"), other.join(".claude/settings.json")).unwrap();
        fs::write(project.join("notes.txt"), "first window").unwrap();
        fs::write(other.join("notes.txt"), "second window").unwrap();
    }
    let home = case_dir.join("home");
    fs::create_dir(&home).unwrap();
    let tools = case_dir.join("tools");
    fs::create_dir(&tools).unwrap();
    let claude = tools.join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
case "$*" in
  'auth status'|*' auth status') printf '%s\n' '{"loggedIn":true,"authMethod":"claude.ai","subscriptionType":"max"}'; exit 0;;
  '--version') printf '%s\n' '2.2.0 (Claude Code)'; exit 0;;
  '--mcp-config '*) ;;
  *) exit 2;;
esac
printf '%s\n' "$@" > "$COLLAB_DESKTOP_TEST_DIR/argv"
printf '%s\n' "$$" > "$COLLAB_DESKTOP_TEST_DIR/member"
if [ "$COLLAB_DESKTOP_TEST_CASE" = normal ]; then
  printf '%s\n' '{"type":"system","subtype":"init","session_id":"fixture-alice","permissionMode":"auto"}'
  printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Reviewing the project notes."}}}'
fi
if [ "$COLLAB_DESKTOP_TEST_CASE" = pair ]; then
  printf '%s\n' "$$" >> "$COLLAB_DESKTOP_TEST_DIR/starts"
  printf '%s\n' '{"type":"system","subtype":"init","session_id":"fixture-alice","permissionMode":"auto"}'
  while [ ! -e "$COLLAB_DESKTOP_TEST_DIR/emit" ]; do sleep .05; done
  printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"member wrote while hidden"}]}}'
  printf '%s\n' '{"type":"control_request","request_id":"desktop-permission","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"notes.txt","old_string":"before","new_string":"after"},"decision_reason":"collab asks the person: desktop fixture","decision_reason_type":"hook","tool_use_id":"desktop-edit"}}'
  printf '%s\n' "$$" >> "$COLLAB_DESKTOP_TEST_DIR/emitted"
fi
exec sleep 60
"#,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    if case == "normal" {
        file_cases::fake_browser(&tools, &home);
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "lifecycle::tests::opens_the_three_choices_and_starts_one_local_group", "--nocapture"])
        .env("COLLAB_DESKTOP_TEST_PROJECT", if case == "error" { project.join("missing") } else { project })
        .env("COLLAB_DESKTOP_TEST_CLI", cli)
        .env("COLLAB_DESKTOP_TEST_CASE", case)
        .env("COLLAB_DESKTOP_TEST_DIR", case_dir)
        .env("COLLAB_HOME", &home)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("USER", "robin")
        .env("PATH", std::env::join_paths([tools.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap())
        .env_remove("COLLAB_OPENAI_TOKEN")
        .env_remove("COLLAB_OPENAI_URL")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("OPENAI_API_KEY")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(45);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        thread::sleep(Duration::from_millis(50));
    };
    assert!(status.is_some_and(|status| status.success()), "{case}: {status:?}");
    if let Ok(pid) = fs::read_to_string(case_dir.join("member")) {
        let pid = pid.trim().parse::<u32>().unwrap();
        until(|| !process_is_alive(pid));
    } else {
        assert_ne!(case, "normal", "no fake member started: {case}");
    }
    if case == "pair" {
        let web_processes = fs::read_to_string(case_dir.join("web-processes")).unwrap();
        for pid in web_processes.lines() {
            let pid = pid.parse().unwrap();
            until(|| !process_is_alive(pid));
        }
    }
    assert!(case_dir.join("returned").is_file(), "{case} did not return from the app loop");
    for name in match case {
        "pair" => &["socket", "other-socket"][..],
        _ => &[],
    } {
        let socket = fs::read_to_string(case_dir.join(name)).unwrap();
        assert!(!Path::new(&socket).exists(), "{case} returned before the project socket was removed");
    }
}

fn project_process(project: PathBuf) {
    let cli = PathBuf::from(std::env::var_os("COLLAB_DESKTOP_TEST_CLI").unwrap());
    let case_dir = PathBuf::from(std::env::var_os("COLLAB_DESKTOP_TEST_DIR").unwrap());
    let case = std::env::var("COLLAB_DESKTOP_TEST_CASE").unwrap();
    assert!(!Command::new("sh").args(["-c", "command -v collab"]).status().unwrap().success());
    assert!(Run::embedded(cli.clone()).state());
    assert!(!collab::platform::run::get().update);
    let lifecycle = Lifecycle::default();
    let attach = lifecycle.clone();
    let state = lifecycle.clone();
    let pair = (case == "pair").then(Lifecycle::default);
    let app = crate::transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .setup({
            let project = project.clone();
            let pair = pair.clone();
            move |app| {
                let attach = attach.clone();
                let window = crate::transport::project_window(app, "main", state.clone(), Some(Box::new(move |terminal, wake| attach.attach(terminal, wake))))?;
                if let Some(theme) = std::env::var_os("COLLAB_DESKTOP_SHOT_THEME") {
                    window.gtk_window()?.settings().unwrap().set_gtk_application_prefer_dark_theme(theme == "dark");
                }
                if let Ok(size) = std::env::var("COLLAB_DESKTOP_SHOT_SIZE") {
                    let (width, height) = size.split_once('x').unwrap();
                    window.set_size(tauri::PhysicalSize::new(width.parse::<u32>().unwrap(), height.parse::<u32>().unwrap()))?;
                }
                if let Some(other) = &pair {
                    let attach = other.clone();
                    let window =
                        crate::transport::project_window(app, "project-2", other.clone(), Some(Box::new(move |terminal, wake| attach.attach(terminal, wake))))?;
                    other.open(&window, Ok(Some(project.with_file_name("other project"))));
                }
                state.open(&window, Ok(Some(project)));
                Ok(())
            }
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    let pair_case = case == "pair";
    let exit_code = app.run_return(move |app, event| {
        match &event {
            tauri::RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } => app.state::<Projects>().destroyed(label),
            tauri::RunEvent::ExitRequested { code, api, .. } if matches!(case.as_str(), "pair" | "restart-quit") => {
                app.state::<Projects>().exit_requested(app, *code, api);
            }
            _ => {}
        }
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let window = app.get_webview_window("main").unwrap();
        let lifecycle = lifecycle.clone();
        let app = app.clone();
        let project = project.clone();
        let cli = cli.clone();
        let case = case.clone();
        let case_dir = case_dir.clone();
        let send = send.clone();
        let pair = pair.clone();
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if let Some(other) = &pair {
                    let second = app.get_webview_window("project-2").unwrap();
                    project_pair(&window, &lifecycle, &project, &second, other, &case_dir);
                    return;
                }
                if case == "error" {
                    let error = Paths::near(&project).err().unwrap().to_string();
                    let text = serde_json::to_string(&error).unwrap();
                    page_shows(&window, "error-shown", &format!("document.getElementById('connection-message')?.textContent === {text}"));
                    return;
                }
                if case == "decision-close" {
                    until(|| lifecycle.view().is_some_and(|view| view.id == 1));
                    assert!(!Paths::near(&project).unwrap().sock.exists());
                    return;
                }
                choose_startup(&window, &lifecycle, &project, "skip", case == "normal");
                let paths = Paths::near(&project).unwrap();
                until(|| paths.sock.exists() && lifecycle.lock().phase == Phase::Running && window.url().is_ok_and(|url| url.path() == "/live.html"));
                let status = Command::new(&cli).arg("status").current_dir(&project).stdin(Stdio::null()).output().unwrap();
                assert!(status.status.success(), "{:?}", status);
                assert!(String::from_utf8_lossy(&status.stdout).starts_with("collab runs for "), "{status:?}");
                assert!(tcp_listeners().is_empty());
                if case.starts_with("restart-") {
                    restart_gap(&app, &window, &lifecycle, &paths, &case);
                    return;
                }
                if case == "normal" {
                    screenshot(&window, "first-screen", r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="dock.line.ed"]')"#);
                }
                submit(&window, "@alice fixture message");
                until(|| case_dir.join("member").is_file());
                let args = fs::read_to_string(case_dir.join("argv")).unwrap();
                let argument = |name| args.lines().skip_while(|arg| *arg != name).nth(1).unwrap();
                let mcp: serde_json::Value = serde_json::from_str(argument("--mcp-config")).unwrap();
                let settings: serde_json::Value = serde_json::from_str(argument("--settings")).unwrap();
                assert_eq!(mcp["mcpServers"]["collab"]["command"], cli.to_str().unwrap());
                assert!(settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"].as_str().unwrap().starts_with(&format!("'{}' hook ", cli.display())));
                if case == "normal" {
                    screenshot(
                        &window,
                        "working-stream",
                        r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('.cb-work-ring[data-running=true]')"#,
                    );
                    file_cases::exercise(&window, &paths, &case_dir);
                }
            }));
            if checked.is_ok() {
                send.send(checked).unwrap();
                if case == "normal" {
                    window.close().unwrap();
                    until(|| warning_dialog(&app, Some(gtk::ResponseType::Reject)));
                } else if !matches!(case.as_str(), "pair" | "restart-quit" | "restart-reveal-failed") && !lifecycle.stop(&window) {
                    window.close().unwrap();
                }
            } else {
                send.send(checked).unwrap();
                app.exit(1);
            }
        });
    });
    if let Err(panic) = result.recv_timeout(Duration::from_secs(5)).unwrap() {
        std::panic::resume_unwind(panic);
    }
    if pair_case {
        assert_eq!(exit_code, 7, "the later Quit replaced the original exit code");
    }
    fs::write(PathBuf::from(std::env::var_os("COLLAB_DESKTOP_TEST_DIR").unwrap()).join("returned"), b"").unwrap();
}

fn restart_gap(app: &tauri::AppHandle, window: &WebviewWindow, lifecycle: &Lifecycle, paths: &Paths, case: &str) {
    let (reached, gap) = channel();
    let (release, blocked) = channel();
    lifecycle.lock().before_restart = Some(Box::new(move || {
        reached.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(10)).unwrap();
    }));
    page_shows(window, "restart-before", r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="dock.line.ed"]')"#);
    window.close().unwrap();
    let stale_response = match case {
        "restart-stale-stop" => Some(gtk::ResponseType::Reject),
        "restart-stale-keep" => Some(gtk::ResponseType::Accept),
        _ => None,
    };
    if stale_response.is_some() {
        until(|| warning_dialog(app, None));
    } else {
        until(|| warning_dialog(app, Some(gtk::ResponseType::Accept)));
        until(|| !window.is_visible().unwrap());
    }
    submit(window, "/restart");
    gap.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(UnixStream::connect(&paths.sock).is_err(), "the old instance still owns its socket");
    if case == "restart-quit" {
        app.exit(0);
        until(|| lifecycle.lock().phase == Phase::Stopping);
        release.send(()).unwrap();
        until(|| lifecycle.lock().phase == Phase::Stopped);
        assert!(!paths.sock.exists());
    } else if case == "restart-reveal-failed" {
        let ui = app.clone();
        app.run_on_main_thread(move || ui.state::<Projects>().open(&ui, Ok(None)).unwrap()).unwrap();
        until(|| app.get_webview_window("project-1").is_some());
        lifecycle.lock().fail_shell_show = true;
        release.send(()).unwrap();
        until(|| lifecycle.lock().phase == Phase::Stopped && app.get_webview_window(window.label()).is_none());
        assert!(lifecycle.lock().pending.is_none());
        assert!(!paths.sock.exists());
        reopen(app, &paths.root);
        until(|| app.get_webview_window("project-2").is_some());
        let retry = app.get_webview_window("project-2").unwrap();
        let workspace = transport::workspace(&retry).unwrap();
        until(|| workspace.lifecycle.stop(&retry));
        until(|| app.get_webview_window("project-2").is_none());
        app.exit(0);
    } else if case == "restart-decision" || stale_response.is_some() {
        release.send(()).unwrap();
        until(|| lifecycle.view().is_some_and(|view| view.id == 4) && window.is_visible().unwrap());
        if let Some(response) = stale_response {
            assert!(warning_dialog(app, Some(response)));
            assert!(window.is_visible().unwrap());
            assert_eq!(lifecycle.view().unwrap().id, 4);
            let projects = app.state::<Projects>();
            assert!(matches!(projects.begin_hide(window.label()), HideWarning::Needed), "the stale warning must clear without accepting it");
            projects.finish_warning(window.label(), false);
        } else {
            screenshot(window, "restart-decision", "document.getElementById('connection-title')?.textContent === 'Review repository trust'");
        }
        assert!(lifecycle.answer(3, "skip").is_err());
    } else {
        let (hub, server) = collab::runtime::server::start(paths).unwrap();
        release.send(()).unwrap();
        until(|| lifecycle.lock().phase == Phase::Stopped && window.is_visible().unwrap());
        page_shows(window, "restart-conflict", "document.getElementById('connection-message')?.textContent.includes('already running for')");
        screenshot(window, "restart-conflict", "document.getElementById('connection-title')?.textContent === 'Collab stopped'");
        drop(hub);
        server.close().unwrap();
        reopen(app, &paths.root);
        until(|| app.get_webview_window("project-1").is_some());
        let retry = app.get_webview_window("project-1").unwrap();
        let retry_state = transport::workspace(&retry).unwrap();
        until(|| retry_state.lifecycle.stop(&retry));
        until(|| app.get_webview_window("project-1").is_none());
    }
}

fn choose_startup(window: &WebviewWindow, lifecycle: &Lifecycle, project: &Path, trust: &str, shots: bool) {
    for (id, code, scene) in [(1, "claude", "setup"), (2, "shared", "first-commit"), (3, trust, "trust")] {
        until(|| lifecycle.view().is_some_and(|view| view.id == id));
        if shots {
            screenshot(window, scene, &format!("document.querySelector('[data-code={code}]')"));
        }
        let project_label = serde_json::json!(project);
        let click = format!(
            "{{ const click = () => {{ const button = document.querySelector('[data-code={code}]');
               if (button && document.getElementById('project').textContent === {project_label}) button.click();
               else setTimeout(click, 50); }}; click(); }}"
        );
        window.eval(click).unwrap();
    }
}

fn project_pair(first: &WebviewWindow, one: &Lifecycle, project: &Path, second: &WebviewWindow, two: &Lifecycle, case_dir: &Path) {
    until(|| two.view().is_some_and(|view| view.id == 1));
    choose_startup(first, one, project, "trust", false);
    assert_eq!(two.view().unwrap().id, 1, "the first window answered the second window's question");
    choose_startup(second, two, &project.with_file_name("other project"), "skip", false);

    file_cases::check_own_file(first, "first window", 1);
    file_cases::check_own_file(second, "second window", 1);
    first.reload().unwrap();
    file_cases::check_own_file(first, "first window", 2);
    file_cases::check_own_file(second, "second window", 1);

    let visible = |message| format!("document.querySelector('.tsp-surface')?.shadowRoot?.textContent.includes('{message}')");
    submit(first, "message from first window");
    page_shows(first, "first-message", &visible("message from first window"));
    submit(second, "message from second window");
    page_shows(second, "second-message", &format!("{} && !{}", visible("message from second window"), visible("message from first window")));
    page_shows(first, "first-only", &format!("!{}", visible("message from second window")));

    let starts = case_dir.join("starts");
    let projects = [Paths::near(project).unwrap(), Paths::near(&project.with_file_name("other project")).unwrap()];
    let members: usize = projects.iter().map(|paths| paths.members().len()).sum();
    until(|| fs::read_to_string(&starts).is_ok_and(|log| log.lines().count() == members));
    let running = fs::read_to_string(&starts).unwrap();
    let size = tauri::PhysicalSize::new(870, 630);
    first.set_size(size).unwrap();
    until(|| first.inner_size().unwrap() == size);
    let position = first.outer_position().unwrap();
    first.close().unwrap();
    let app = first.app_handle();
    until(|| warning_dialog(app, None));
    screenshot(first, "keep-running-warning", "true");
    assert!(warning_dialog(app, Some(gtk::ResponseType::Cancel)));
    assert!(first.is_visible().unwrap());
    first.close().unwrap();
    until(|| warning_dialog(app, Some(gtk::ResponseType::Accept)));
    until(|| !first.is_visible().unwrap());
    second.close().unwrap();
    until(|| !second.is_visible().unwrap());
    assert!(one.lock().phase == Phase::Running);
    assert!(two.lock().phase == Phase::Running);
    fs::write(case_dir.join("emit"), []).unwrap();
    until(|| fs::read_to_string(case_dir.join("emitted")).is_ok_and(|log| log.lines().count() == members));

    reopen(app, project);
    until(|| first.is_visible().unwrap());
    page_shows(first, "fresh-after-hide", &visible("member wrote while hidden"));
    let id = transport::workspace(first).unwrap().transport.lock().id;
    file_cases::check_own_file(first, "first window", id);
    assert_eq!(first.inner_size().unwrap(), size);
    assert_eq!(first.outer_position().unwrap(), position);
    assert_eq!(fs::read_to_string(starts).unwrap(), running, "hiding or reopening started another member");
    assert!(running.lines().all(|pid| process_is_alive(pid.parse().unwrap())), "the original members did not stay alive");
    assert_eq!(app.webview_windows().len(), 2);

    let peer = two.lock().control.clone().unwrap();
    until(|| !peer.status().waiting.is_empty());
    let pending = peer.status().waiting;
    reopen(app, &projects[1].root);
    until(|| second.is_visible().unwrap());
    submit(second, "$ printf '%s\n' \"$$\" > call-running; while [ ! -e release-call ]; do sleep .05; done; touch call-ended");
    let call = |name| projects[1].root.join(name).exists();
    let call_pid = || fs::read_to_string(projects[1].root.join("call-running")).ok()?.trim().parse::<u32>().ok();
    until(|| call_pid().is_some());
    let pid = call_pid().unwrap();
    second.close().unwrap();
    until(|| !second.is_visible().unwrap());
    let isolated = || {
        assert!(two.lock().phase == Phase::Running);
        assert!(projects[1].sock.exists());
        assert!(process_is_alive(pid));
        assert_eq!(peer.status().waiting, pending);
        assert!(!call("call-ended"));
    };

    submit(first, "/clear");
    page_shows(first, "after-clear", &visible("Cleared: every member starts a new conversation"));
    isolated();
    let first_control = one.lock().control.clone().unwrap();
    let paused_save = file_cases::hold_restart_save(first, id);
    first.close().unwrap();
    until(|| !first.is_visible().unwrap());
    submit(first, "/restart");
    let started_restart = Instant::now();
    until(|| {
        let live = transport::workspace(first).is_some_and(|workspace| {
            let state = workspace.transport.lock();
            state.id > id && state.live(state.id)
        });
        if !live && started_restart.elapsed() >= Duration::from_secs(7) {
            let phase = one.lock().phase;
            panic!(
                "hidden restart did not attach: phase {phase:?}, status {:?}, view {}, URL {:?}, connection {}",
                first_control.status(),
                serde_json::json!(one.view()),
                first.url(),
                transport::workspace(first).unwrap().transport.lock().id,
            );
        }
        live
    });
    assert!(!first.is_visible().unwrap(), "a clean restart showed a hidden window");
    assert!(one.is_running());
    isolated();
    paused_save.send(()).unwrap();
    file_cases::check_restarted_files(first, &projects[0].root, id);
    reopen(app, project);
    until(|| first.is_visible().unwrap());
    let dock = r#"document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id="dock.line.ed"]')"#;
    page_shows(first, "restart-in-place", dock);
    screenshot(first, "restart-in-place", dock);
    assert_eq!(first.inner_size().unwrap(), size);
    assert_eq!(first.outer_position().unwrap(), position);
    assert_eq!(app.webview_windows().len(), 2);

    submit(first, "/quit");
    until(|| app.get_webview_window(first.label()).is_none());
    isolated();

    let (release, blocked) = channel();
    let (forced, lifecycle) = reopen_with_wait_hook(app, &projects[0].root, "forced", move || {
        blocked.recv_timeout(Duration::from_secs(8)).unwrap();
    });
    until(|| lifecycle.is_running());
    assert!(lifecycle.stop(&forced));
    forced.close().unwrap();
    until(|| project_dialog(app, FORCE_TITLE, None));
    screenshot(&forced, "force-stop-warning", "true");
    assert!(project_dialog(app, FORCE_TITLE, Some(gtk::ResponseType::Cancel)));
    {
        let state = lifecycle.lock();
        assert!(state.phase == Phase::Stopping && !state.force_dialog);
    }
    forced.close().unwrap();
    until(|| project_dialog(app, FORCE_TITLE, Some(gtk::ResponseType::Reject)));
    release.send(()).unwrap();
    until(|| app.get_webview_window(forced.label()).is_none());
    isolated();

    let (panicked, _) = reopen_with_wait_hook(app, &projects[0].root, "panicked", || panic!("fixture runtime panic"));
    page_shows(&panicked, "project-panicked", "document.getElementById('connection-message')?.textContent.includes('fixture runtime panic')");
    panicked.close().unwrap();
    until(|| app.get_webview_window(panicked.label()).is_none());
    isolated();

    fs::write(projects[1].root.join("release-call"), []).unwrap();
    until(|| call("call-ended"));
    reopen(app, &projects[1].root);
    until(|| second.is_visible().unwrap());
    assert!(two.lock().phase == Phase::Running);
    let id = transport::workspace(second).unwrap().transport.lock().id;
    file_cases::check_own_file(second, "second window", id);
    page_shows(second, "second-after-first-stop", &visible("message from second window"));
    let sockets = projects.map(|paths| paths.sock);
    assert!(!sockets[0].exists());
    assert!(sockets[1].exists());
    second.close().unwrap();
    until(|| !second.is_visible().unwrap());
    fs::write(case_dir.join("socket"), sockets[0].as_os_str().as_encoded_bytes()).unwrap();
    fs::write(case_dir.join("other-socket"), sockets[1].as_os_str().as_encoded_bytes()).unwrap();

    let (release, blocked) = channel();
    let (held_window, held) = reopen_with_wait_hook(app, project, "held-on-quit", move || {
        blocked.recv_timeout(Duration::from_secs(15)).unwrap();
    });
    until(|| held.is_running());
    let startup_root = case_dir.join("project-waiting-for-choice");
    fs::create_dir(&startup_root).unwrap();
    let (_pending_window, pending) = open_with_wait_hook(app, &startup_root, "waiting-on-quit", || panic!("Quit did not cancel startup"));
    until(|| pending.view().is_some_and(|view| view.id == 1));
    let ui = app.clone();
    app.run_on_main_thread(move || ui.state::<Projects>().open(&ui, Ok(None)).unwrap()).unwrap();
    until(|| app.webview_windows().values().any(|window| window.url().is_ok_and(|url| url.path() == "/projects.html")));
    let chooser = app.webview_windows().into_values().find(|window| window.url().is_ok_and(|url| url.path() == "/projects.html")).unwrap();

    let endpoint_dir = tempfile::tempdir().unwrap();
    fs::set_permissions(endpoint_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let endpoint = endpoint_dir.path().join("launch.sock");
    let crate::launch::Launch::Owner(owner) = crate::launch::start(&endpoint, None).unwrap() else { panic!("No launch owner") };
    let app_for_launch = app.clone();
    let listener = crate::launch::Server::start(owner, move |path| crate::queue_project(&app_for_launch, path)).unwrap();

    app.exit(7);
    until(|| app.state::<Projects>().quitting() && held.lock().phase == Phase::Stopping);
    until(|| pending.lock().phase == Phase::Stopped && !sockets[1].exists());
    assert!(pending.answer(1, "claude").is_err());
    assert!(matches!(crate::launch::start(&endpoint, Some(project)).unwrap(), crate::launch::Launch::Rejected));
    let ui = app.clone();
    let project = project.to_owned();
    let (checked, result) = channel();
    app.run_on_main_thread(move || checked.send(ui.state::<Projects>().open(&ui, Ok(Some(project))).is_err()).unwrap()).unwrap();
    assert!(result.recv_timeout(Duration::from_secs(5)).unwrap(), "the app accepted a queued open while quitting");
    chooser.eval("window.__TAURI_INTERNALS__.invoke('quit_app')").unwrap();
    until(|| project_dialog(app, FORCE_TITLE, None));
    screenshot(&held_window, "app-quit-force-project", "true");
    assert!(project_dialog(app, FORCE_TITLE, Some(gtk::ResponseType::Reject)));
    assert!(sockets[0].exists(), "the held project released its ownership before cleanup");
    // WebKit's children close their inherited test pipes after the app returns.
    fs::write(case_dir.join("web-processes"), web_processes().iter().map(u32::to_string).collect::<Vec<_>>().join("\n")).unwrap();
    drop(listener);
    release.send(()).unwrap();
}

fn reopen_with_wait_hook(app: &tauri::AppHandle, root: &Path, label: &'static str, hook: impl FnOnce() + Send + 'static) -> (WebviewWindow, Lifecycle) {
    let (window, lifecycle) = open_with_wait_hook(app, root, label, hook);
    until(|| {
        if let Some(view) = lifecycle.view().filter(|view| view.id != 0) {
            let choice = view.choices.iter().find(|choice| matches!(choice.code, "claude" | "shared" | "skip")).unwrap();
            lifecycle.answer(view.id, choice.code).unwrap();
        }
        matches!(lifecycle.lock().phase, Phase::Running | Phase::Stopped)
    });
    (window, lifecycle)
}

fn open_with_wait_hook(app: &tauri::AppHandle, root: &Path, label: &'static str, hook: impl FnOnce() + Send + 'static) -> (WebviewWindow, Lifecycle) {
    let (send, receive) = channel();
    let ui = app.clone();
    let root = root.to_owned();
    app.run_on_main_thread(move || {
        let lifecycle = Lifecycle::default();
        lifecycle.lock().before_wait = Some(Box::new(hook));
        let attach = lifecycle.clone();
        let window = transport::project_window(&ui, label, lifecycle.clone(), Some(Box::new(move |terminal, wake| attach.attach(terminal, wake)))).unwrap();
        lifecycle.open(&window, Ok(Some(root)));
        send.send((window, lifecycle)).unwrap();
    })
    .unwrap();
    receive.recv_timeout(Duration::from_secs(5)).unwrap()
}

fn reopen(app: &tauri::AppHandle, root: &Path) {
    let ui = app.clone();
    let root = root.to_owned();
    app.run_on_main_thread(move || ui.state::<Projects>().open(&ui, Ok(Some(root))).unwrap()).unwrap();
}

fn warning_dialog(app: &tauri::AppHandle, response: Option<gtk::ResponseType>) -> bool {
    project_dialog(app, CLOSE_TITLE, response)
}

fn project_dialog(app: &tauri::AppHandle, title: &'static str, response: Option<gtk::ResponseType>) -> bool {
    let (send, receive) = channel();
    app.run_on_main_thread(move || {
        let dialog = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|window| window.downcast::<gtk::MessageDialog>().ok())
            .find(|window| window.is_visible() && window.title().as_deref() == Some(title));
        if let (Some(dialog), Some(response)) = (&dialog, response) {
            dialog.response(response);
        }
        send.send(dialog.is_some()).unwrap();
    })
    .unwrap();
    receive.recv_timeout(Duration::from_secs(3)).unwrap()
}

fn web_processes() -> Vec<u32> {
    let children = fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|task| fs::read_to_string(task.path().join("children")).ok())
        .collect::<Vec<_>>()
        .join(" ");
    children
        .split_whitespace()
        .filter(|pid| fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|name| name.starts_with("WebKit")))
        .map(|pid| pid.parse().unwrap())
        .collect()
}

#[track_caller]
fn page_shows(window: &WebviewWindow, marker: &str, condition: &str) {
    let script = format!("if ({condition}) location.hash = '{marker}';");
    until(|| {
        if window.url().is_ok_and(|url| url.fragment() == Some(marker)) {
            return true;
        }
        window.eval(&script).unwrap();
        false
    });
}

fn screenshot(window: &WebviewWindow, scene: &str, condition: &str) {
    let Some(directory) = std::env::var_os("COLLAB_DESKTOP_SHOTS") else { return };
    page_shows(window, scene, condition);
    let theme = std::env::var("COLLAB_DESKTOP_SHOT_THEME").unwrap_or_else(|_| "light".into());
    let path = PathBuf::from(directory).join(format!("{scene}-{theme}.png"));
    let size = std::env::var("COLLAB_DESKTOP_SHOT_SIZE").unwrap_or_else(|_| "1000x700".into());
    thread::sleep(Duration::from_millis(350));
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "x11grab", "-draw_mouse", "0", "-video_size", &size, "-i"])
        .arg(std::env::var_os("DISPLAY").unwrap())
        .args(["-frames:v", "1"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

fn submit(window: &WebviewWindow, text: &str) {
    let body = serde_json::json!({"ev":"send","sf":"s1","id":"dock.line.ed","text":text});
    let packet = serde_json::to_string(&format!("\x1b_tsp;e;{body}\x1b\\")).unwrap();
    window
        .eval(format!(
            "{{ const send = () => {{ const dock = document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id=\"dock.line.ed\"]');
                if (dock) window.__TAURI_INTERNALS__.invoke('terminal_input', new TextEncoder().encode({packet}), {{ headers: {{ 'collab-terminal': '{id}' }} }});
                else setTimeout(send, 50); }}; send(); }}",
            id = crate::transport::workspace(window).unwrap().transport.lock().id.max(1),
        ))
        .unwrap();
}

fn process_is_alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.rsplit_once(") ").is_some_and(|(_, status)| status.starts_with('Z')))
}

fn tcp_listeners() -> Vec<String> {
    let sockets: HashSet<_> = fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|entry| fs::read_link(entry.path()).ok())
        .filter_map(|target| target.to_str()?.strip_prefix("socket:[")?.strip_suffix(']').map(str::to_owned))
        .collect();
    ["/proc/net/tcp", "/proc/net/tcp6"]
        .into_iter()
        .filter_map(|file| fs::read_to_string(file).ok())
        .flat_map(|table| {
            table
                .lines()
                .skip(1)
                .filter_map(|row| {
                    let fields: Vec<_> = row.split_whitespace().collect();
                    (fields.get(3) == Some(&"0A") && fields.get(9).is_some_and(|inode| sockets.contains(*inode))).then(|| fields[1].to_owned())
                })
                .collect::<Vec<_>>()
        })
        .collect()
}
