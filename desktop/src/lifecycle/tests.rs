use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use super::unit_tests::{LIMIT, build_cli, until, until_or};
use super::*;

#[path = "address_cases.rs"]
mod address_cases;
#[path = "console_cases.rs"]
mod console_cases;
#[path = "docker_cases.rs"]
mod docker_cases;
mod file_cases;
#[path = "file_menu_cases.rs"]
mod file_menu_cases;
#[path = "placement_cases.rs"]
mod placement_cases;
#[path = "process_cases.rs"]
mod process_cases;
#[path = "reconnect_cases.rs"]
mod reconnect_cases;
#[path = "round_trip_tests.rs"]
mod round_trip_tests;
#[path = "ssh_cases.rs"]
mod ssh_cases;
#[path = "start_button_cases.rs"]
mod start_button_cases;
#[path = "tab_cases.rs"]
mod tab_cases;
#[path = "terminal_cli_cases.rs"]
mod terminal_cli_cases;
#[path = "update_cases.rs"]
mod update_cases;

/// What the person sees of a page.
trait Shown {
    fn title(&self) -> tauri::Result<String>;
    /// Whether the page has a tab in the open window.
    fn is_visible(&self) -> tauri::Result<bool>;
    fn is_front(&self) -> bool;
}

impl Shown for Webview {
    fn title(&self) -> tauri::Result<String> {
        tabs::title(self)
    }

    fn is_visible(&self) -> tauri::Result<bool> {
        Ok(tabs::in_row(self) && self.window().is_visible()?)
    }

    fn is_front(&self) -> bool {
        tabs::front(self.app_handle()).is_some_and(|page| page.label() == self.label())
    }
}

/// The tab row draws `condition`. In it, `NAMES` is the text of the tabs and `FRONT` the one in front.
#[track_caller]
fn row_shows(app: &tauri::AppHandle, marker: &str, condition: &str) {
    let condition = condition
        .replace("NAMES", "[...document.querySelectorAll('.tab-name')].map(name => name.textContent).join('|')")
        .replace("FRONT", "document.querySelector('.tab[data-front] .tab-name')?.textContent");
    page_shows(&app.get_webview("tabs").unwrap(), marker, &condition);
}

/// The person presses the tab's close button.
fn close_tab(page: &Webview) {
    let target = page.clone();
    page.run_on_main_thread(move || Projects::close_tab(&target)).unwrap();
}

/// The person presses the window's close button.
fn close_window(app: &tauri::AppHandle) {
    app.get_window(tabs::window::LABEL).unwrap().close().unwrap();
}

/// The person presses `+`. Return the list once it shows its projects.
fn new_list(app: &tauri::AppHandle, marker: &str) -> Webview {
    crate::show_projects(app);
    until(|| app.state::<Projects>().chooser(app).is_some_and(|list| list.is_front()));
    let list = app.state::<Projects>().chooser(app).unwrap();
    page_shows(&list, marker, "typeof busy !== 'undefined' && !busy && document.getElementById('app-version').textContent !== ''");
    list
}

#[test]
fn the_shell_centers_status_and_wraps_long_errors() {
    const CENTERED: &str = r#"(() => {
        const card = document.querySelector('.connection-card').getBoundingClientRect();
        return Math.abs(card.left + card.width / 2 - innerWidth / 2) < 1
            && Math.abs(card.top + card.bottom - innerHeight) < 2;
    })()"#;
    let Some(dir) = std::env::var_os("COLLAB_DESKTOP_TEST_DIR") else {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        run_window_test("lifecycle::tests::the_shell_centers_status_and_wraps_long_errors", dir.path(), &home, dir.path(), None);
        return;
    };
    let lifecycle = Lifecycle::default();
    let shell = lifecycle.clone();
    let app = transport::builder(tauri::Builder::default().any_thread())
        .setup(move |app| {
            tabs::raise(&transport::worker_page(app.handle(), "main", shell)?);
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    app.run_return(move |app, event| {
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let app = app.clone();
        let window = app.get_webview("main").unwrap();
        let (lifecycle, send) = (lifecycle.clone(), send.clone());
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let opening = "document.getElementById('connection-title')?.textContent === 'Opening project…'";
                page_shows(&window, "shell-opening", opening);
                screenshot(&window, "shell-opening", opening);
                page_shows(&window, "shell-opening-fills", &fills("document.body"));
                window.eval(format!("window.shellChecks = [{CENTERED}]")).unwrap();

                let denied = io::Error::new(io::ErrorKind::PermissionDenied, "raw denial");
                let error = crate::projects::folder_error(Path::new("project <example>"), denied, true);
                lifecycle.finish(&window, Err(error));
                let stopped = "document.getElementById('connection-title')?.textContent === 'Collab stopped'";
                page_shows(&window, "shell-stopped", stopped);
                let folder_help = r#"(() => {
                    const message = document.getElementById('connection-message').textContent;
                    return message.includes('project <example>') && !message.includes('raw denial')
                        && message.includes('System Settings → Privacy & Security → Files & Folders');
                })()"#;
                page_shows(&window, "shell-mac-folder-denied", folder_help);
                screenshot(&window, "shell-mac-folder-denied", folder_help);
                page_shows(&window, "shell-stopped-fills", &fills("document.body"));
                page_shows(&window, "shell-centered", &format!("window.shellChecks?.every(Boolean) && {CENTERED}"));

                window.window().set_size(tauri::PhysicalSize::new(390, 250)).unwrap();
                window.eval("document.getElementById('connection-message').textContent = 'UnbrokenError'.repeat(25)").unwrap();
                page_shows(
                    &window,
                    "shell-small",
                    r#"(() => {
                    const message = document.getElementById('connection-message');
                    const root = document.documentElement;
                    if (innerWidth > 390 || innerHeight > 250 || root.scrollWidth > root.clientWidth) return false;
                    message.scrollIntoView({block: 'end'});
                    const box = message.getBoundingClientRect();
                    return box.bottom <= innerHeight + 1 && box.left >= 0 && box.right <= root.clientWidth;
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
    fs::write(Path::new(&dir).join("returned"), []).unwrap();
}

fn run_pair(cli: &Path, test: &str) {
    let dir = tempfile::tempdir().unwrap();
    let case_dir = dir.path();
    let project = case_dir.join("project <not-html>");
    fs::create_dir_all(project.join(".claude")).unwrap();
    fs::write(
        project.join(".claude/settings.json"),
        r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"printf fixture"}]}]}}"#,
    )
    .unwrap();
    let other = case_dir.join("other project");
    fs::create_dir_all(other.join(".claude")).unwrap();
    fs::copy(project.join(".claude/settings.json"), other.join(".claude/settings.json")).unwrap();
    fs::write(project.join("notes.txt"), "first window").unwrap();
    fs::write(other.join("notes.txt"), "second window").unwrap();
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
printf '%s\n' "$$" >> "$COLLAB_DESKTOP_TEST_DIR/starts"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"fixture-alice","permissionMode":"auto"}'
while [ ! -e "$COLLAB_DESKTOP_TEST_DIR/emit" ]; do sleep .05; done
# A message to the person, through collab's own server as Claude Code starts it.
cli=${2#*'"command":"'} cli=${cli%%'"'*}
args=${2#*'"args":['} args=${args%%']'*}
name=${args#*'"--as","'} name=${name%%'"'*} root=${args##*',"'} root=${root%'"'}
{
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}'
  printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  printf '%s\n' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"read","arguments":{}}}'
  printf '%s\n' '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"post","arguments":{"kind":"answer","body":"@robin The fixture report is ready."}}}'
  sleep 2
} | "$cli" mcp --as "$name" --managed "$root" > "$COLLAB_DESKTOP_TEST_DIR/posted-$$" 2>&1
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"member wrote while hidden"}]}}'
printf '%s\n' '{"type":"control_request","request_id":"desktop-permission","request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"file_path":"notes.txt","old_string":"before","new_string":"after"},"decision_reason":"collab asks the person: desktop fixture","decision_reason_type":"hook","tool_use_id":"desktop-edit"}}'
exec sleep 60
"#,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    file_cases::fake_browser(&tools, &home);
    run_window_test(test, case_dir, &home, &tools, Some((cli, &project)));
    for pid in fs::read_to_string(case_dir.join("starts")).unwrap().lines() {
        let pid = pid.parse::<u32>().unwrap();
        until(|| !process_is_alive(pid));
    }
}

/// An X display for one window test. On a shared one, the window of another test takes the focus and the pointer.
struct Display {
    server: Child,
    name: String,
}

impl Display {
    fn start() -> Self {
        no_core_dump();
        let mut server = Command::new("Xvfb")
            .args(["-displayfd", "1", "-screen", "0", "1280x1024x24", "-nolisten", "tcp"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the window tests need Xvfb");
        // The server writes its free number when it is ready.
        let mut number = String::new();
        BufReader::new(server.stdout.take().unwrap()).read_line(&mut number).unwrap();
        assert!(!number.is_empty(), "Xvfb did not start");
        Self { server, name: format!(":{}", number.trim()) }
    }

    fn show(&self, command: &mut Command) {
        command.env("DISPLAY", &self.name).env("GDK_BACKEND", "x11");
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        // SIGTERM, so that the server removes its lock file and its socket.
        let _ = Command::new("kill").arg(self.server.id().to_string()).status();
        let _ = self.server.wait();
    }
}

/// The processes that this test starts from now on write no core file. A WebKit page process can crash while it exits: its
/// compositor still compiles a shader with Mesa's software renderer when the exit handlers run. Its core is some GB, and a
/// hosted runner reads that through a pipe for longer than `AllEnded` waits.
fn no_core_dump() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    // The kernel ignores a limit of 0 when `core_pattern` is a pipe. A limit of 1 stops the dump to a pipe and to a file.
    // A process cannot go above its hard limit: with a hard limit of 0, only the dump to a file stops.
    let limit = getrlimit(Resource::Core);
    let current = limit.maximum.map_or(1, |maximum| maximum.min(1));
    setrlimit(Resource::Core, Rlimit { current: Some(current), ..limit }).unwrap();
}

#[test]
fn a_process_of_a_window_test_that_crashes_writes_no_core() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    use std::os::unix::process::ExitStatusExt;

    let limit = getrlimit(Resource::Core);
    setrlimit(Resource::Core, Rlimit { current: limit.maximum, ..limit }).unwrap();
    no_core_dump();
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new("sh").args(["-c", "kill -SEGV $$"]).current_dir(dir.path()).status().unwrap();
    assert_eq!(status.signal(), Some(rustix::process::Signal::SEGV.as_raw()));
    // See `no_core_dump`: this dump cannot be stopped.
    let piped = fs::read_to_string("/proc/sys/kernel/core_pattern").unwrap().starts_with('|');
    if !(piped && limit.maximum == Some(0)) {
        assert!(!status.core_dumped());
    }
}

fn run_window_test(test: &str, case_dir: &Path, home: &Path, tools: &Path, project: Option<(&Path, &Path)>) {
    let display = Display::start();
    let _all_ended = AllEnded(case_dir);
    let mut command = Command::new(std::env::current_exe().unwrap());
    display.show(&mut command);
    if let Some((cli, root)) = project {
        command.env("COLLAB_DESKTOP_TEST_PROJECT", root).env("COLLAB_DESKTOP_TEST_CLI", cli);
    }
    let mut child = command
        .args(["--exact", test, "--nocapture"])
        .env("COLLAB_DESKTOP_TEST_DIR", case_dir)
        .env("COLLAB_HOME", home)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("USER", "robin")
        // The shell of the person who runs the test can be any.
        .env("SHELL", "/bin/bash")
        // A test must not show a notification on the desktop of the person who runs it.
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", case_dir.join("unused-bus").display()))
        .env("PATH", std::env::join_paths([tools, Path::new("/usr/bin"), Path::new("/bin")]).unwrap())
        .env_remove("COLLAB_OPENAI_TOKEN")
        .env_remove("COLLAB_OPENAI_URL")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .env_remove("OPENAI_API_KEY")
        .env_remove("DOCKER_HOST")
        .spawn()
        .unwrap();
    // Each wait in the test has its own limit. This one is for the whole test: the longest takes 23 s here and twice that on a hosted runner.
    // With the wait and cleanup of `AllEnded` it stays below the 120 s at which nextest kills the test and its folder stays.
    let deadline = Instant::now() + Duration::from_secs(90);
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
    assert!(status.is_some_and(|status| status.success()), "{test}: {status:?}");
    assert!(case_dir.join("returned").is_file(), "the app loop did not return");
}

/// Drop waits until each process of the test in this folder ends, also when the test fails. A page's WebKit process ends
/// up to a second after the app: if the folder is deleted before that, Mesa makes it again for its shader cache, and it
/// stays in `/tmp`.
struct AllEnded<'a>(&'a Path);

impl AllEnded<'_> {
    fn left(&self) -> Vec<PathBuf> {
        let case_dir = self.0.as_os_str().as_bytes();
        fs::read_dir("/proc")
            .unwrap()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|process| fs::read(process.join("environ")).is_ok_and(|env| env.windows(case_dir.len()).any(|part| part == case_dir)))
            .collect()
    }

    fn end(&self, process: &Path) -> Option<()> {
        use rustix::process::{Pid, PidfdFlags, Signal, getpid, pidfd_open, pidfd_send_signal};

        let pid = Pid::from_raw(process.file_name()?.to_str()?.parse().ok()?)?;
        if pid == getpid() {
            return None;
        }
        // Open first, then check ownership. A reused PID cannot redirect the signal.
        let fd = pidfd_open(pid, PidfdFlags::empty()).ok()?;
        let env = fs::read(process.join("environ")).ok()?;
        let case_dir = self.0.as_os_str().as_bytes();
        let owned = env
            .split(|byte| *byte == 0)
            .filter_map(|item| item.strip_prefix(b"COLLAB_DESKTOP_TEST_DIR=").or_else(|| item.strip_prefix(b"COLLAB_ROUND_TRIP_DIR=")))
            .any(|value| value == case_dir);
        owned.then_some(())?;
        pidfd_send_signal(fd, Signal::KILL).ok()
    }

    fn wait(&self, limit: Duration) -> Vec<String> {
        let deadline = Instant::now() + limit;
        loop {
            let left = self.left();
            if left.is_empty() {
                return Vec::new();
            }
            if Instant::now() >= deadline {
                let report = left.iter().map(|process| process_record(process)).collect();
                let cleanup_deadline = Instant::now() + Duration::from_secs(2);
                let mut left = left;
                while !left.is_empty() && Instant::now() < cleanup_deadline {
                    for process in &left {
                        let _ = self.end(process);
                    }
                    thread::sleep(Duration::from_millis(20));
                    left = self.left();
                }
                if !left.is_empty() {
                    eprintln!("test processes still present after cleanup: {left:?}");
                }
                return report;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for AllEnded<'_> {
    fn drop(&mut self) {
        let left = self.wait(LIMIT);
        if !left.is_empty() {
            // Keep the original failure if this test is already unwinding.
            assert!(thread::panicking(), "the test left {left:?}");
            eprintln!("the failed test left {left:?}");
        }
    }
}

fn process_record(process: &Path) -> String {
    fn read(path: PathBuf) -> String {
        fs::read_to_string(path).map_or_else(|_| "unreadable".into(), |text| text.trim().into())
    }
    let stat = read(process.join("stat"));
    let mut fields = stat.rsplit_once(')').map_or("", |(_, fields)| fields).split_whitespace();
    let state = fields.next().unwrap_or("unreadable");
    let parent = fields.next().and_then(|pid| pid.parse::<u32>().ok());
    let parent = parent.map_or_else(|| "unreadable".into(), |pid| format!("{pid} {}", read(PathBuf::from(format!("/proc/{pid}/comm")))));
    let mut wait: Vec<_> = process
        .join("task")
        .read_dir()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|task| format!("{}:{}", task.file_name().to_string_lossy(), read(task.path().join("wchan"))))
        .collect();
    wait.sort_unstable();
    let wait = if wait.is_empty() { "unreadable".into() } else { wait.join(", ") };
    format!("{} {} state={state} parent={parent} wchan={wait}", process.display(), read(process.join("comm")))
}

#[test]
fn a_process_left_by_a_window_test_is_recorded_and_ended() {
    use std::os::unix::process::ExitStatusExt;

    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new("sleep").arg("5").env("COLLAB_DESKTOP_TEST_DIR", dir.path()).spawn().unwrap();
    let left = AllEnded(dir.path()).wait(Duration::ZERO);
    assert_eq!(child.wait().unwrap().signal(), Some(rustix::process::Signal::KILL.as_raw()));
    let [line] = left.as_slice() else { panic!("expected one process: {left:?}") };
    let state = line.strip_prefix(&format!("/proc/{} sleep state=", child.id())).and_then(|details| details.split_whitespace().next());
    assert!(matches!(state, Some("R" | "S" | "D")), "{line}");
    let parent_name = fs::read_to_string("/proc/self/comm").unwrap();
    assert!(line.contains(&format!(" parent={} {} ", std::process::id(), parent_name.trim())), "{line}");
    assert!(line.split_once(&format!(" wchan={}:", child.id())).is_some_and(|(_, channel)| !channel.is_empty()), "{line}");
    assert!(!line.contains(dir.path().to_str().unwrap()), "{line}");
}

#[test]
fn a_process_without_the_exact_test_marker_is_not_ended() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new("sleep").arg("5").env("COLLAB_DESKTOP_TEST_DIR", dir.path().join("other")).spawn().unwrap();
    let process = PathBuf::from(format!("/proc/{}", child.id()));
    // The old scan finds a substring. The cleanup must require the exact marker.
    let guard = AllEnded(dir.path());
    let ended = guard.end(&process);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(ended.is_none());
}

fn reopen(app: &tauri::AppHandle, root: &Path) {
    let ui = app.clone();
    let root = root.to_owned();
    app.run_on_main_thread(move || drop(ui.state::<Projects>().open(&ui, Ok(Some(root))).unwrap())).unwrap();
}

fn warning_dialog(app: &tauri::AppHandle, response: Option<gtk::ResponseType>) -> bool {
    project_dialog(app, CLOSE_TITLE, response)
}

fn project_dialog(app: &tauri::AppHandle, title: &str, response: Option<gtk::ResponseType>) -> bool {
    project_dialog_text(app, title, None, response)
}

fn project_dialog_text(app: &tauri::AppHandle, title: &str, text: Option<String>, response: Option<gtk::ResponseType>) -> bool {
    let (send, receive) = channel();
    let title = title.to_owned();
    app.run_on_main_thread(move || {
        let dialog = gtk::Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<gtk::MessageDialog>().ok()).find(|window| {
            window.is_visible()
                && window.title().as_deref() == Some(title.as_str())
                && text.as_ref().is_none_or(|text| window.text().is_some_and(|body| body.starts_with(text)))
        });
        if let (Some(dialog), Some(response)) = (&dialog, response) {
            dialog.response(response);
        }
        send.send(dialog.is_some()).unwrap();
    })
    .unwrap();
    receive.recv_timeout(LIMIT).unwrap()
}

/// `window`'s page asks before it goes away, as the file editor does with unsaved text.
fn edit(window: &Webview) {
    window.eval("addEventListener('beforeunload', event => event.preventDefault())").unwrap();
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

fn context_menu_probe(window: &Webview, allow_native: bool) {
    let case = include_str!("../../tests/context-menu-probe.js");
    let marker = format!("context-menu-{allow_native}");
    window.eval(format!("try {{ location.hash = '{marker}-' + ({case})({allow_native}); }} catch (e) {{ location.hash = '{marker}-' + e.message; }}")).unwrap();
    let prefix = format!("{marker}-");
    let mut answer = String::new();
    until(|| {
        answer = window.url().unwrap().fragment().unwrap_or_default().strip_prefix(&prefix).unwrap_or_default().to_owned();
        !answer.is_empty()
    });
    assert_eq!(answer, "ok");
}

#[track_caller]
fn page_shows(window: &Webview, marker: &str, condition: &str) {
    let script = format!("if ({condition}) location.hash = '{marker}';");
    let shown = || {
        if window.url().is_ok_and(|url| url.fragment() == Some(marker)) {
            return true;
        }
        window.eval(&script).unwrap();
        false
    };
    until_or(shown, || {
        let url = window.url().map(String::from);
        let Some(workspace) = transport::workspace(window) else { return format!("no {marker} at {url:?}: the page has no project") };
        let (phase, generation, stopped) = {
            let state = workspace.lifecycle.lock();
            (state.phase, state.generation, state.stopped.clone())
        };
        let page = workspace.transport.lock();
        let (id, live, reload) = (page.id, page.live(page.id), page.page_ends.needs_reload());
        format!("no {marker} at {url:?}: project {phase:?}, generation {generation}, stopped {stopped:?}; connection {id}, live {live}, needs reload {reload}")
    });
}

/// The page closes itself, and the call is not the browser's own.
const STAYS: &str = "(window.close(), !String(window.close).includes('[native code]'))";

fn screenshot(window: &Webview, scene: &str, condition: &str) {
    let Some(directory) = std::env::var_os("COLLAB_DESKTOP_SHOTS") else { return };
    page_shows(window, scene, condition);
    screenshot_pixels(directory, scene);
}

fn screenshot_pixels(directory: std::ffi::OsString, scene: &str) {
    let theme = std::env::var("COLLAB_DESKTOP_SHOT_THEME").unwrap_or_else(|_| "light".into());
    let path = PathBuf::from(directory).join(format!("{scene}-{theme}.png"));
    let size = std::env::var("COLLAB_DESKTOP_SHOT_SIZE").unwrap_or_else(|_| "1000x700".into());
    // WebKit shows the old site's last frame for a while after a page of another site has loaded.
    thread::sleep(Duration::from_millis(1500));
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "x11grab", "-draw_mouse", "0", "-video_size", &size, "-i"])
        .arg(std::env::var_os("DISPLAY").unwrap())
        .args(["-frames:v", "1"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

/// The element covers the page to its edges, with a color and no frame of its own.
fn fills(element: &str) -> String {
    format!(
        "(area => {{ if (!area) return false; const style = getComputedStyle(area), box = area.getBoundingClientRect();
            return style.backgroundColor !== 'rgba(0, 0, 0, 0)' && style.borderRadius === '0px' && style.boxShadow === 'none'
                && box.left === 0 && box.top === 0 && box.right === document.documentElement.clientWidth && box.bottom >= innerHeight; }})({element})"
    )
}

/// Sends `text` once a person could. A page that reconnects keeps its old
/// screen, inert, until the new one is drawn; the child drops a message that
/// comes before it. A slow page can reconnect here at any time, and the app
/// refuses a message with another connection's ID. The script cannot read the
/// new ID, so after a refusal it tries the next ones in turn.
fn submit(window: &Webview, text: &str) {
    let body = serde_json::json!({"ev":"send","sf":"s1","id":"dock.line.ed","text":text});
    let packet = serde_json::to_string(&format!("\x1b_tsp;e;{body}\x1b\\")).unwrap();
    window
        .eval(format!(
            "{{ let tries = 0; const send = () => {{ const dock = document.querySelector('.tsp-surface')?.shadowRoot?.querySelector('[data-id=\"dock.line.ed\"]');
                if (dock && !document.getElementById('surface').inert) window.__TAURI_INTERNALS__.invoke('terminal_input', new TextEncoder().encode({packet}), {{ headers: {{ 'collab-terminal': String({id} + tries++ % 8) }} }})
                    .catch(() => setTimeout(send, 50));
                else setTimeout(send, 50); }}; send(); }}",
            id = crate::transport::workspace(window).unwrap().transport.lock().id.max(1),
        ))
        .unwrap();
}

fn process_is_alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| !stat.rsplit_once(") ").is_some_and(|(_, status)| status.starts_with('Z')))
}

fn tcp_listeners(pid: u32) -> Vec<String> {
    let sockets: HashSet<_> = fs::read_dir(format!("/proc/{pid}/fd"))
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
