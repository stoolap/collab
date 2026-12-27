//! The terminal tab in the real window. `console/tests.rs` has the shell without a page.

use collab::platform::package::Package;
use gtk::gdk::ModifierType;
use gtk::gdk::keys::constants as keys;
use gtk::glib;
use gtk::prelude::ObjectExt;

use super::address_cases::{enter, opened, page, run, site};
use super::tab_cases::{CANCEL, KEEP, STOP, dark, mouse_at, on_main, popup, project, send_key, settled};
use super::*;
use crate::console::{self, CLOSE_TITLE, QUIT_TITLE, UPDATE_TITLE};
use crate::update::{Action, Updates};

#[path = "console_settings_cases.rs"]
mod settings_cases;

/// What the terminal shows when it draws with elements. WebGL has no text to read.
const TEXT: &str = "[...document.querySelectorAll('.xterm-rows > div')].map(row => row.textContent.trimEnd()).join('\\n').trimEnd()";
const ENDED: &str = "!document.getElementById('console-ended').hidden && document.getElementById('console-reason').textContent";

fn home() -> PathBuf {
    collab::platform::paths::user_home().unwrap()
}

/// Open a terminal whose shell has the prompt `trial$` and keeps no history.
fn open(app: &tauri::AppHandle, profile: &str) -> Webview {
    fs::write(home().join(".bash_profile"), format!("unset HISTFILE\nPS1='trial$ '\n{profile}\n")).unwrap();
    on_main(app, |app| console::open(app).unwrap())
}

/// Let the page draw with elements, as it does where there is no WebGL.
fn without_webgl(page: &Webview) {
    page.with_webview(|view| {
        let settings = glib::Object::with_type(glib::Type::from_name("WebKitSettings").unwrap());
        settings.set_property("enable-webgl", false);
        view.inner().set_property("settings", settings);
    })
    .unwrap();
    // A page that lost its WebGL shows the prompt too, until it goes.
    page.eval("document.body.dataset.oldPage = '1'; location.reload()").unwrap();
    page_shows(page, "drawn-with-elements", &format!("!document.body.dataset.oldPage && ({TEXT}).endsWith('trial$')"));
}

/// Paste `text` into the page as an event.
fn put(page: &Webview, text: &str) {
    page.eval(format!(
        "{{ const data = new DataTransfer(); data.setData('text/plain', {});
            document.activeElement.dispatchEvent(new ClipboardEvent('paste', {{ clipboardData: data, bubbles: true, cancelable: true }})); }}",
        serde_json::json!(text)
    ))
    .unwrap();
}

/// Both in one turn: a question that the key opens would take the release.
fn press(app: &tauri::AppHandle, code: (gtk::gdk::keys::Key, u16), held: ModifierType) {
    on_main(app, move |app| [true, false].into_iter().for_each(|down| send_key(app, &code, held, down)));
}

/// Type a line in the terminal in front.
fn line(app: &tauri::AppHandle, page: &Webview, text: &str) {
    until(|| page.is_front());
    until(|| page_has(page, "document.activeElement?.classList.contains('xterm-helper-textarea') && document.hasFocus()"));
    put(page, text);
    // The answer comes after the page took the text, and before the key.
    assert!(page_has(page, "true"));
    press(app, (keys::Return, 36), ModifierType::empty());
}

/// Unlike `page_shows`, this leaves the page's address as it is.
fn page_has(page: &Webview, condition: &str) -> bool {
    answer(page, &format!("Boolean({condition})")) == "true"
}

/// The value of `script` as JSON. A page that loads has none.
fn answer(page: &Webview, script: &str) -> String {
    let (send, answer) = channel();
    page.eval_with_callback(script, move |answer| _ = send.send(answer)).unwrap();
    answer.recv_timeout(LIMIT).unwrap_or_default()
}

/// What a line of the shell in `page` writes to the file `name`.
#[track_caller]
fn written(page: &Webview, name: &str) -> String {
    let file = home().join(name);
    let mut text = String::new();
    let ready = || {
        text = fs::read_to_string(&file).unwrap_or_default();
        text.ends_with('\n')
    };
    // Without its text a line did not come to the shell, and without a new row its key did not.
    until_or(ready, || {
        let state = format!(
            "({{ text: {TEXT}, webgl: Boolean(document.querySelector('.xterm-screen canvas')), focus: document.hasFocus(),
                active: document.activeElement?.id || document.activeElement?.className, ended: {ENDED} }})"
        );
        format!("the shell did not write `{name}`; front: {}, page: {}", page.is_front(), answer(page, &state))
    });
    fs::remove_file(file).unwrap();
    text.trim_end().to_owned()
}

/// The process of the shell in the terminal in front.
#[track_caller]
fn shell(app: &tauri::AppHandle, page: &Webview) -> u32 {
    line(app, page, "echo $$ > ~/pid");
    written(page, "pid").parse().unwrap()
}

/// Call a command from a page. The answer is `ran` or the error.
fn call(page: &Webview, command: &str, args: &str) -> String {
    // The app answers a channel also when it refuses the command.
    let args = args.replace("CHANNEL", "`__CHANNEL__:${window.__TAURI_INTERNALS__.transformCallback(() => {})}`");
    page.eval(format!(
        "window.answer = undefined; window.__TAURI_INTERNALS__.invoke('{command}', {args}).then(() => {{ window.answer = 'ran'; }}, error => {{ window.answer = String(error); }});"
    ))
    .unwrap();
    let mut text = String::new();
    until(|| {
        text = serde_json::from_str(&answer(page, "window.answer ?? ''")).unwrap_or_default();
        !text.is_empty()
    });
    text
}

const COMMANDS: [(&str, &str); 11] = [
    ("console_open", "{ rows: 24, cols: 80, output: CHANNEL, ended: CHANNEL }"),
    ("console_next", "{ id: ID }"),
    ("console_input", "new Uint8Array([120]), { headers: { 'collab-console': 'ID' } }"),
    ("console_resize", "{ id: ID, rows: 9, cols: 9 }"),
    ("console_title", "{ id: ID, title: 'taken' }"),
    ("console_link", "{ url: 'https://collab.example/' }"),
    ("console_close", "{}"),
    ("console_menu", "{ selection: false }"),
    ("console_settings", "{}"),
    ("console_save", "{ settings: { size: 20 } }"),
    ("console_fonts", "{}"),
];

#[test]
fn a_terminal_answers_only_its_own_page_and_keeps_nothing() {
    run("lifecycle::tests::console_cases::a_terminal_answers_only_its_own_page_and_keeps_nothing", 0, |app, start| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        // Pages that are not a terminal.
        let refused = |page: &Webview| {
            for (command, args) in COMMANDS {
                let answer = call(page, command, &args.replace("ID", "1"));
                assert!(answer.contains("requires a Collab terminal page") || answer.contains("not allowed"), "{command} on {}: {answer}", page.label());
            }
        };
        page_shows(start, "projects-page", "!document.getElementById('project-empty').hidden");
        refused(start);
        let (live, _) = project(app, "kite");
        refused(&live);
        refused(&app.get_webview("tabs").unwrap());
        // The Projects page closes for the address.
        enter(start, &site(page));
        let remote = opened(app);
        page_shows(&remote, "remote-page", "document.getElementById('remote')");
        refused(&remote);
        assert!(!settings_cases::file().exists(), "a page that is not a terminal saved settings");

        // The shell starts in the folder of the project in front.
        on_main(app, {
            let live = live.clone();
            move |_| tabs::raise(&live)
        });
        until(|| live.is_front());
        let first = open(app, "");
        line(app, &first, "pwd -P > ~/place");
        assert!(written(&first, "place").ends_with("/work/kite"));
        row_shows(
            app,
            "terminal-named",
            "NAMES.endsWith('|kite') && FRONT === 'kite' && document.querySelector('.tab[data-front] .tab-mark') && document.querySelectorAll('.tab-mark').length === 1",
        );
        let first_shell = shell(app, &first);

        // Another terminal has its own session, and no call reaches the first one.
        let second = open(app, "");
        line(app, &second, "pwd -P > ~/place");
        assert_eq!(written(&second, "place"), home().canonicalize().unwrap().to_str().unwrap(), "no project was in front");
        let second_shell = shell(app, &second);
        for (command, args) in &COMMANDS[1..5] {
            assert_eq!(call(&second, command, &args.replace("ID", "1")), "This terminal session is closed", "{command}");
        }
        assert_eq!(call(&second, "console_resize", "{ id: 2, rows: 24, cols: 80 }"), "ran");

        // A title of a program is one short line, and an empty one gives the folder's name back.
        line(app, &second, "printf '\\033]2;%s\\007' \"a title $(printf 'x%.0s' {1..200})\"");
        row_shows(app, "terminal-title", "FRONT.startsWith('a title xxx') && [...FRONT].length <= 80 && FRONT.length > 70");
        assert_eq!(call(&second, "console_title", "{ id: 2, title: 'one\\ntwo\\u001b[31m\\u202e' }"), "ran");
        row_shows(app, "terminal-title-clean", "/^one two[^\\u001b\\u202e]*$/.test(FRONT)");
        assert_eq!(call(&second, "console_title", "{ id: 2, title: '' }"), "ran");
        row_shows(app, "terminal-title-gone", "FRONT !== '' && !FRONT.startsWith('one')");

        // Only a complete web address opens.
        for url in ["file:///etc/hosts", "javascript:alert(1)", "https://", "collab.example", "mailto:a@collab.example"] {
            assert_ne!(call(&second, "console_link", &format!("{{ url: '{url}' }}")), "ran", "{url}");
        }

        // The page stays where it is, and opens no window.
        let pages = tabs::pages(app).len();
        for script in [
            "location.href = '/projects.html'",
            "location.href = '/live.html'",
            "location.href = 'https://collab.example/'",
            "window.other = window.open('/console.html')",
        ] {
            second.eval(script).unwrap();
        }
        thread::sleep(Duration::from_millis(300));
        assert_eq!(second.url().unwrap().path(), "/console.html");
        assert_eq!(tabs::pages(app).len(), pages);
        assert_eq!(shell(app, &second), second_shell, "a refused address restarted the shell");

        // Every file that the page loads is in the app.
        page_shows(
            &second,
            "bundled-only",
            "performance.getEntriesByType('resource').every(entry => entry.name.startsWith('tauri://localhost/') || entry.name.startsWith('ipc:'))",
        );

        // A page that loads again closes its shell and starts another one.
        second.eval("location.reload()").unwrap();
        until(|| !process_is_alive(second_shell));
        page_shows(&second, "loaded-again", "document.activeElement?.classList.contains('xterm-helper-textarea')");
        assert_ne!(shell(app, &second), second_shell);
        assert!(process_is_alive(first_shell));

        // What the shell printed is in no file.
        line(app, &second, "echo mar''ker-of-the-out''put; echo done > said");
        written(&second, "said");
        thread::sleep(Duration::from_millis(300));
        assert_eq!(files_with(&home(), b"marker-of-the-output"), Vec::<PathBuf>::new());
        page_shows(&second, "nothing-stored", "sessionStorage.length === 0 && Object.keys(localStorage).every(key => !localStorage[key].includes('marker'))");

        let last = shell(app, &second);
        close_tab(&second);
        close_tab(&first);
        until(|| !process_is_alive(last) && !process_is_alive(first_shell));
        app.state::<Projects>().release(&live);
        app.exit(0);
    });
}

fn files_with(dir: &Path, text: &[u8]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap().filter_map(Result::ok) {
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            found.extend(files_with(&entry.path(), text));
        } else if kind.is_file() && fs::read(entry.path()).is_ok_and(|bytes| bytes.windows(text.len()).any(|part| part == text)) {
            found.push(entry.path());
        }
    }
    found
}

#[test]
fn a_terminal_draws_without_webgl_and_shows_how_its_shell_ended() {
    run("lifecycle::tests::console_cases::a_terminal_draws_without_webgl_and_shows_how_its_shell_ended", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let page = open(app, "");
        // The context is lost while the terminal shows something.
        page_shows(&page, "webgl", "document.querySelector('.xterm-screen canvas')");
        // vim asks for modes as it starts. A minified xterm.js once lost this answer.
        line(app, &page, "printf '\\033[?2026$p'; IFS= read -rsd y mode; echo \"${mode:1}\" > ~/mode");
        assert_eq!(written(&page, "mode"), "[?2026;2$");
        line(app, &page, "echo be''fore");
        page.eval("for (const canvas of document.querySelectorAll('.xterm-screen canvas')) canvas.getContext('webgl2')?.getExtension('WEBGL_lose_context').loseContext()")
            .unwrap();
        page_shows(&page, "webgl-lost", &format!("({TEXT}).includes('\\nbefore\\n')"));
        line(app, &page, "echo af''ter");
        page_shows(&page, "after-webgl", &format!("({TEXT}).includes('\\nafter\\n')"));
        // It never comes.
        without_webgl(&page);
        assert!(!page_has(&page, "document.querySelector('.xterm-screen canvas')"));

        // Another code than 0 stays, with the output above the bar.
        line(app, &page, "echo la''st; exit 3");
        page_shows(&page, "shell-ended", &format!("({ENDED}) === 'The shell ended with exit code 3.' && ({TEXT}).includes('\\nlast')"));
        // The terminal ends at least its padding before the bar and before the scroll bar.
        page_shows(
            &page,
            "bar-below",
            "((screen, bar) => screen.bottom + 8 <= bar.top && screen.right + 10 <= innerWidth && Math.abs(bar.bottom - innerHeight) < 1)(
                document.querySelector('.xterm-screen').getBoundingClientRect(), document.getElementById('console-ended').getBoundingClientRect())",
        );
        // Enter starts another shell in the place of the bar.
        press(app, (keys::Return, 36), ModifierType::empty());
        page_shows(&page, "restarted", &format!("document.getElementById('console-ended').hidden && ({TEXT}) === 'trial$'"));
        let pid = shell(app, &page);
        line(app, &page, "kill -KILL $$");
        page_shows(&page, "shell-killed", &format!("({ENDED}) === 'The shell was ended by signal 9.'"));
        assert!(!process_is_alive(pid));
        page.eval("document.getElementById('console-restart').click()").unwrap();
        page_shows(&page, "restarted-again", &format!("document.getElementById('console-ended').hidden && ({TEXT}) === 'trial$'"));
        line(app, &page, "exit 1");
        page_shows(&page, "ended-again", ENDED);
        page.eval("document.getElementById('console-close').click()").unwrap();
        until(|| tabs::page(app, page.label()).is_none());

        // A clean end closes the tab.
        let page = open(app, "");
        shell(app, &page);
        thread::sleep(Duration::from_secs(2));
        line(app, &page, "exit");
        until(|| tabs::page(app, page.label()).is_none());
        app.exit(0);
    });
}

#[test]
fn a_restart_keeps_nothing_of_the_last_session() {
    run("lifecycle::tests::console_cases::a_restart_keeps_nothing_of_the_last_session", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let (live, _) = project(app, "kite");
        let folder = collab::platform::paths::collab_home().unwrap().join("work/kite");
        let page = open(app, "[ -e ~/named ] && printf '\\033]2;its own\\007'");
        let ready = |step: &str| {
            line(app, &page, "echo > ~/ready");
            written(&page, "ready");
            // The two channels of the session.
            page_shows(&page, step, "window.__TAURI_INTERNALS__.callbacks.size === 2");
        };
        let restart = || page.eval("document.getElementById('console-restart').click()").unwrap();
        ready("first-session");
        for round in 1..=3 {
            // The last block is a large one, which comes to the page on another way than the end of its channel.
            line(app, &page, "seq 20000; exit 1");
            page_shows(&page, &format!("ended-{round}"), &format!("({ENDED}) && window.__TAURI_INTERNALS__.callbacks.size === 0"));
            restart();
            ready(&format!("session-after-{round}"));
        }

        // A shell that did not start leaves nothing either.
        line(app, &page, "exit 1");
        page_shows(&page, "ended-before-refusal", ENDED);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o600)).unwrap();
        restart();
        page_shows(
            &page,
            "not-started",
            &format!("String({ENDED}).startsWith('Could not start the shell: ') && window.__TAURI_INTERNALS__.callbacks.size === 0"),
        );
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        restart();
        ready("started-again");

        // The restart comes before the page sent the last title.
        page.eval(
            "window.quick = 0;
             new MutationObserver(() => { if (!document.getElementById('console-ended').hidden) { window.quick++; document.getElementById('console-restart').click(); } })
               .observe(document.getElementById('console-ended'), { attributeFilter: ['hidden'] });",
        )
        .unwrap();
        line(app, &page, "printf '\\033]2;late\\007'; exit 1");
        page_shows(&page, "quick-restart", "window.quick === 1");
        ready("quick-session");
        thread::sleep(Duration::from_millis(300));
        row_shows(app, "no-late-title", "FRONT === 'kite'");
        line(app, &page, "echo > ~/named; printf '\\033]2;late\\007'; exit 1");
        page_shows(&page, "quick-restart-named", "window.quick === 2");
        ready("named-session");
        thread::sleep(Duration::from_millis(300));
        row_shows(app, "own-title", "FRONT === 'its own'");

        close_tab(&page);
        until(|| tabs::page(app, page.label()).is_none());
        app.state::<Projects>().release(&live);
        app.exit(0);
    });
}

const CTRL: ModifierType = ModifierType::CONTROL_MASK;

fn ctrl_shift() -> ModifierType {
    CTRL | ModifierType::SHIFT_MASK
}

/// Start a `sleep` in the terminal in front, or with `end` behind it. Return its process.
#[track_caller]
fn sleep(app: &tauri::AppHandle, page: &Webview, end: &str) -> u32 {
    line(app, page, &format!("sh -c 'echo $$ > ~/job; exec sleep 600'{end}"));
    let pid = written(page, "job").parse().unwrap();
    // The shell shows its prompt again after it put the job behind.
    until(|| fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|name| name == "sleep\n"));
    pid
}

fn is_open(app: &tauri::AppHandle, page: &Webview) -> bool {
    tabs::page(app, page.label()).is_some()
}

#[test]
fn a_terminal_asks_before_it_closes_only_while_something_can_run_in_it() {
    run("lifecycle::tests::console_cases::a_terminal_asks_before_it_closes_only_while_something_can_run_in_it", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let asked = |text: &str, answer| until(|| project_dialog_text(app, CLOSE_TITLE, Some(text.into()), answer));
        let nothing_asks = || {
            settled(app);
            assert!(!project_dialog(app, CLOSE_TITLE, None));
        };
        let idle = open(app, "");
        let pid = shell(app, &idle);
        close_tab(&idle);
        until(|| !is_open(app, &idle) && !process_is_alive(pid));
        nothing_asks();

        const RUNNING: &str = "A process is still running in this terminal. Closing the tab ends it.";
        for end in ["", " &"] {
            let page = open(app, "");
            let job = sleep(app, &page, end);
            // The row's button, the key and the page's own command ask the same question, and only once.
            close_tab(&page);
            close_tab(&page);
            asked(RUNNING, CANCEL);
            until(|| !project_dialog(app, CLOSE_TITLE, None));
            press(app, (keys::W, 25), ctrl_shift());
            asked(RUNNING, CANCEL);
            until(|| !project_dialog(app, CLOSE_TITLE, None));
            page.eval("window.__TAURI_INTERNALS__.invoke('console_close')").unwrap();
            asked(RUNNING, CANCEL);
            nothing_asks();
            assert!(is_open(app, &page) && process_is_alive(job), "`sleep 600{end}` ended before the person agreed");
            close_tab(&page);
            asked(RUNNING, STOP);
            until(|| !is_open(app, &page) && !process_is_alive(job));
        }

        // A program that gives its terminal away leaves no process group to read.
        let page = open(app, "");
        line(
            app,
            &page,
            "exec python3 -c 'import fcntl, os, signal, termios, time; signal.signal(signal.SIGHUP, signal.SIG_IGN); fcntl.ioctl(0, termios.TIOCNOTTY); print(os.getpid(), file=open(\"job\", \"w\"), flush=True); time.sleep(600)'",
        );
        let job = written(&page, "job").parse().unwrap();
        close_tab(&page);
        const UNKNOWN: &str = "Collab cannot tell whether a process is running in this terminal. Closing the tab ends what runs in it.";
        asked(UNKNOWN, CANCEL);
        nothing_asks();
        assert!(is_open(app, &page) && process_is_alive(job));
        close_tab(&page);
        asked(UNKNOWN, STOP);
        until(|| !is_open(app, &page) && !process_is_alive(job));
        app.exit(0);
    });
}

const QUITTING: &str = "2 terminals have running processes. Quitting ends them.";
const RESTARTING: &str = "2 terminals have running processes. Restarting ends them.";

/// A `sleep` in front in one terminal and behind in another.
#[track_caller]
fn jobs(app: &tauri::AppHandle) -> [u32; 2] {
    ["", " &"].map(|end| {
        let page = open(app, "");
        sleep(app, &page, end)
    })
}

/// Give the app the lock of a package in the returned folder, as an installed app has.
fn updates(app: &tauri::AppHandle) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let package = Package::for_test(home.path());
    let running = package.running().unwrap();
    app.manage(Updates::new(Some((package, running)), app.config()));
    home
}

#[test]
fn a_quit_and_an_update_ask_once_for_all_terminals_and_a_hidden_window_keeps_them() {
    run("lifecycle::tests::console_cases::a_quit_and_an_update_ask_once_for_all_terminals_and_a_hidden_window_keeps_them", 0, |app, start| {
        page_shows(start, "ask-start", "!document.getElementById('project-empty').hidden");
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let package = updates(app);
        // A package that does not install.
        let offer = || Updates::offer(app, || Err(tauri_plugin_updater::Error::UnsupportedOs));
        offer();
        let quit = || on_main(app, Projects::quit);
        let install = || on_main(app, |app| Updates::act(app, Action::Install));
        let asked = |title: &str, text: &str, answer| {
            until(|| project_dialog_text(app, title, Some(text.into()), answer));
            until(|| !project_dialog(app, title, None));
        };
        let first = open(app, "");
        let front = sleep(app, &first, "");
        install();
        asked(UPDATE_TITLE, "1 terminal has a running process. Restarting ends it.", CANCEL);
        quit();
        asked(QUIT_TITLE, "1 terminal has a running process. Quitting ends it.", CANCEL);
        let second = open(app, "");
        let behind = sleep(app, &second, " &");
        let idle = open(app, "");
        shell(app, &idle);
        let live = || {
            assert!(process_is_alive(front) && process_is_alive(behind));
            assert!([&first, &second, &idle].iter().all(|page| is_open(app, page)));
            assert!(![UPDATE_TITLE, QUIT_TITLE, CLOSE_TITLE].iter().any(|title| project_dialog(app, title, None)));
        };

        quit();
        quit();
        asked(QUIT_TITLE, QUITTING, CANCEL);
        close_window(app);
        asked(QUIT_TITLE, QUITTING, CANCEL);
        live();

        // Also the person's yes ends no terminal before the restart, which a failed install does not reach.
        let status = || serde_json::to_value(app.state::<Updates>().view()).unwrap()["status"].as_str().unwrap().to_owned();
        for (answer, ended) in [(CANCEL, "ready"), (STOP, "failed")] {
            install();
            asked(UPDATE_TITLE, RESTARTING, answer);
            until(|| status() == ended);
            settled(app);
            live();
        }
        offer();

        // A window that hides for its projects asks nothing about its terminals.
        let (kite, _) = project(app, "kite");
        install();
        settled(app);
        live();
        close_window(app);
        until(|| project_dialog(app, CLOSE_WINDOW_TITLE, KEEP));
        let hidden = |app: &tauri::AppHandle| !app.get_window(tabs::window::LABEL).unwrap().is_visible().unwrap();
        until(|| on_main(app, hidden));
        settled(app);
        live();
        on_main(app, crate::show_window);
        until(|| !on_main(app, hidden));
        app.state::<Projects>().release(&kite);

        quit();
        until(|| project_dialog_text(app, QUIT_TITLE, Some(QUITTING.into()), STOP));
        until(|| !process_is_alive(front) && !process_is_alive(behind));
        drop(package);
    });
}

#[test]
fn a_window_close_that_quits_ends_the_jobs_after_a_yes() {
    run("lifecycle::tests::console_cases::a_window_close_that_quits_ends_the_jobs_after_a_yes", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let [front, behind] = jobs(app);
        close_window(app);
        until(|| project_dialog_text(app, QUIT_TITLE, Some(QUITTING.into()), STOP));
        until(|| !process_is_alive(front) && !process_is_alive(behind));
    });
}

#[test]
fn an_update_ends_the_jobs_after_a_yes_and_only_when_it_is_installed() {
    run("lifecycle::tests::console_cases::an_update_ends_the_jobs_after_a_yes_and_only_when_it_is_installed", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let _package = updates(app);
        let [front, behind] = jobs(app);
        let (send, installed) = channel();
        Updates::offer(app, move || {
            send.send(process_is_alive(front) && process_is_alive(behind)).unwrap();
            Ok(())
        });
        on_main(app, |app| Updates::act(app, Action::Install));
        until(|| project_dialog(app, UPDATE_TITLE, None));
        assert!(installed.try_recv().is_err(), "the update was installed before the person agreed");
        until(|| project_dialog_text(app, UPDATE_TITLE, Some(RESTARTING.into()), STOP));
        assert!(installed.recv_timeout(LIMIT).unwrap(), "a job ended before the update was installed");
        until(|| !process_is_alive(front) && !process_is_alive(behind));
    });
}

#[test]
fn the_shell_gets_the_keys_that_the_app_has_in_other_tabs() {
    run("lifecycle::tests::console_cases::the_shell_gets_the_keys_that_the_app_has_in_other_tabs", 0, |app, start| {
        page_shows(start, "keys-start", "!document.getElementById('project-empty').hidden");
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let front = || tabs::front(app).unwrap().label().to_owned();
        let count = || tabs::order(app).len();
        let (kite, _) = project(app, "kite");
        // From a project's tab, and in its folder.
        press(app, (keys::T, 28), ctrl_shift());
        until(|| front().starts_with("console"));
        let page = tabs::front(app).unwrap();
        line(app, &page, "pwd -P > ~/place");
        assert!(written(&page, "place").ends_with("/work/kite"));

        line(app, &page, "echo > ~/reads; IFS= read -rsn2 typed; printf %s \"$typed\" | od -An -tx1 > ~/typed");
        written(&page, "reads");
        thread::sleep(Duration::from_millis(200));
        press(app, (keys::w, 25), CTRL);
        press(app, (keys::n, 57), CTRL);
        assert_eq!(written(&page, "typed").trim(), "17 0e");
        settled(app);
        assert!(page.is_front() && count() == 3, "a key of the shell changed the tabs");

        press(app, (keys::Tab, 23), CTRL);
        until(|| start.is_front());
        press(app, (keys::_3, 12), CTRL);
        until(|| page.is_front());
        press(app, (keys::N, 57), ctrl_shift());
        until(|| start.is_front());
        // The same keys in the Projects tab, and Ctrl+W as before.
        press(app, (keys::T, 28), ctrl_shift());
        until(|| count() == 4 && front().starts_with("console") && !page.is_front());
        let other = tabs::front(app).unwrap();
        shell(app, &other);
        press(app, (keys::W, 25), ctrl_shift());
        until(|| count() == 3 && !is_open(app, &other));
        tabs::raise(start);
        until(|| start.is_front());
        press(app, (keys::w, 25), CTRL);
        until(|| count() == 2);
        tabs::raise(&kite);
        until(|| kite.is_front());
        press(app, (keys::N, 57), ctrl_shift());
        until(|| count() == 3 && front().starts_with("project-") && !kite.is_front());
        press(app, (keys::W, 25), ctrl_shift());
        until(|| count() == 2);
        app.state::<Projects>().release(&kite);
        app.exit(0);
    });
}

/// The tinted text of each row. The part with the colours of the current hit is in brackets.
const TINTS: &str = "(() => { const probe = document.createElement('i');
    probe.style.cssText = 'color: var(--console-hit-now-text); background: var(--console-hit-now)';
    document.getElementById('console-screen').append(probe);
    const colors = part => { const { color, backgroundColor } = getComputedStyle(part); return color + backgroundColor; }, now = colors(probe);
    probe.remove();
    return [...document.querySelectorAll('.xterm-rows > div')]
      .map(row => [...row.querySelectorAll('span[style*=background]')].map(cell => colors(cell) === now ? '[' + cell.textContent + ']' : cell.textContent).join('').replaceAll('][', ''))
      .filter(Boolean).join(' '); })()";

#[test]
fn find_tints_every_hit_and_gives_the_keys_back_to_the_shell() {
    run("lifecycle::tests::console_cases::find_tints_every_hit_and_gives_the_keys_back_to_the_shell", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let page = open(app, "");
        page_shows(&page, "find-webgl", "document.querySelector('.xterm-screen canvas')");
        without_webgl(&page);
        line(app, &page, "clear; printf 'a %s\\n' wi''nd WI''ND wi''nd");
        page_shows(&page, "find-text", &format!("({TEXT}) === 'a wind\\na WIND\\na wind\\ntrial$'"));
        let shows = |step: &str, count: &str, tints: &str| {
            let find = "!document.getElementById('console-find').hidden && document.activeElement?.id === 'console-query'";
            page_shows(&page, step, &format!("{find} && document.getElementById('console-count').textContent === '{count}' && {TINTS} === '{tints}'"));
        };
        let query = |text: &str| {
            page.eval(format!(
                "{{ const field = document.getElementById('console-query'); field.value = '{text}'; field.dispatchEvent(new Event('input')); }}"
            ))
            .unwrap();
        };
        press(app, (keys::F, 41), ctrl_shift());
        shows("find-open", "", "");
        query("wi");
        shows("find-typed", "3 of 3", "wi WI [wi]");
        query("wind");
        shows("find-last", "3 of 3", "wind WIND [wind]");
        press(app, (keys::Return, 36), ModifierType::empty());
        shows("find-next", "1 of 3", "[wind] WIND wind");
        press(app, (keys::Return, 36), ModifierType::empty());
        shows("find-second", "2 of 3", "wind [WIND] wind");
        press(app, (keys::Return, 36), ModifierType::SHIFT_MASK);
        shows("find-previous", "1 of 3", "[wind] WIND wind");
        page.eval("document.getElementById('console-next').click()").unwrap();
        shows("find-button", "2 of 3", "wind [WIND] wind");
        query("no such text");
        shows("find-none", "No results", "");
        // What is typed and pasted here is not for the shell.
        press(app, (keys::a, 38), CTRL);
        on_main(app, |_| clipboard().set_text("wind"));
        press(app, (keys::v, 55), CTRL);
        shows("find-pasted", "3 of 3", "wind WIND [wind]");
        press(app, (keys::Escape, 9), ModifierType::empty());
        // The current hit stays as the selection.
        page_shows(
            &page,
            "find-closed",
            &format!(
                "document.getElementById('console-find').hidden && document.activeElement?.classList.contains('xterm-helper-textarea') && {TINTS} === 'wind'"
            ),
        );
        line(app, &page, "echo in the shell > ~/said");
        assert_eq!(written(&page, "said"), "in the shell");

        // A hit can go over the end of its row.
        line(app, &page, "clear; printf \"%$((COLUMNS - 2))s%s\\n\" '' wi''nd; read; echo; echo wi''nd; read");
        press(app, (keys::F, 41), ctrl_shift());
        shows("find-wrapped", "1 of 1", "[wi] [nd]");
        // The count follows new output, and the clear of the menu.
        page.eval("dispatchEvent(new Event('focus')); document.querySelector('.xterm-helper-textarea').focus()").unwrap();
        press(app, (keys::Return, 36), ModifierType::empty());
        page_shows(
            &page,
            "find-more",
            &format!("document.getElementById('console-count').textContent.endsWith('2') && {TINTS}.replaceAll(/[[\\]]/g, '') === 'wi nd wind'"),
        );
        press(app, (keys::F, 41), ctrl_shift());
        page.eval("dispatchEvent(new CustomEvent('collab-console', { detail: 'clear' }))").unwrap();
        shows("find-cleared", "No results", "");
        press(app, (keys::Escape, 9), ModifierType::empty());
        close_tab(&page);
        until(|| !is_open(app, &page));
        app.exit(0);
    });
}

/// The page reads the system from the browser, so its keys on macOS can be tried here. The menu bar has `⌘T`, `⌘N` and `⌘W`.
#[test]
fn on_macos_find_and_clear_have_the_command_key_and_the_shell_every_ctrl_key() {
    run("lifecycle::tests::console_cases::on_macos_find_and_clear_have_the_command_key_and_the_shell_every_ctrl_key", 0, |app, _| {
        use webkit2gtk::{UserContentInjectedFrames, UserContentManagerExt, UserScript, UserScriptInjectionTime, WebViewExt};
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let page = open(app, "");
        page_shows(&page, "mac-webgl", "document.querySelector('.xterm-screen canvas')");
        page.with_webview(|view| {
            let script = "Object.defineProperty(navigator, 'platform', { value: 'MacIntel' })";
            let script = UserScript::new(script, UserContentInjectedFrames::TopFrame, UserScriptInjectionTime::Start, &[], &[]);
            view.inner().user_content_manager().unwrap().add_script(&script);
        })
        .unwrap();
        without_webgl(&page);
        assert!(page_has(&page, "navigator.platform === 'MacIntel'"));
        let command = |key: &str| {
            page.eval(format!(
                "document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {{ key: '{key}', metaKey: true, bubbles: true, cancelable: true }}))"
            ))
            .unwrap();
        };
        line(app, &page, "echo wi''nd; echo > ~/reads; IFS= read -rsn3 typed; printf %s \"$typed\" | od -An -tx1 > ~/typed");
        written(&page, "reads");
        thread::sleep(Duration::from_millis(200));
        for code in [(keys::f, 41), (keys::k, 45), (keys::t, 28)] {
            press(app, code, CTRL);
        }
        assert_eq!(written(&page, "typed").trim(), "06 0b 14");
        assert!(page_has(&page, "document.getElementById('console-find').hidden"));
        command("f");
        page_shows(&page, "mac-find", "document.activeElement?.id === 'console-query'");
        press(app, (keys::Escape, 9), ModifierType::empty());
        page_shows(&page, "mac-found", "document.getElementById('console-find').hidden && document.activeElement?.classList.contains('xterm-helper-textarea')");
        command("k");
        page_shows(&page, "mac-cleared", &format!("({TEXT}) === 'trial$'"));
        command(",");
        page_shows(&page, "mac-settings", settings_cases::OPEN);
        press(app, (keys::Escape, 9), ModifierType::empty());
        page_shows(&page, "mac-settings-closed", settings_cases::CLOSED);
        copies_in_a_program_with_the_mouse(app, &page, "altKey");
        close_tab(&page);
        until(|| !is_open(app, &page));
        app.exit(0);
    });
}

#[test]
fn a_right_click_has_the_terminals_own_menu() {
    run("lifecycle::tests::console_cases::a_right_click_has_the_terminals_own_menu", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let page = open(app, "");
        page_shows(&page, "menu-webgl", "document.querySelector('.xterm-screen canvas')");
        without_webgl(&page);
        let click = || {
            page.eval("document.querySelector('.xterm-screen').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: 60, clientY: 60 }))")
                .unwrap();
        };
        let choose = |copy: &str, row: &str| {
            click();
            let mut rows = Vec::new();
            until(|| {
                rows = popup(None);
                !rows.is_empty()
            });
            assert_eq!(rows, [copy, "Paste", "Select All", "", "Clear", "Find…", "", "Settings…"]);
            popup(Some(row));
            until(|| popup(None).is_empty());
        };
        line(app, &page, "seq 100; echo ki''te");
        page_shows(&page, "menu-text", &format!("({TEXT}).endsWith('\\nkite\\ntrial$')"));
        choose("!Copy", "Select All");
        page_shows(&page, "menu-selected", "document.querySelector('.xterm-selection')?.childElementCount");
        choose("Copy", "Copy");
        until(|| on_main(app, |_| clipboard().wait_for_text().is_some_and(|text| text.contains("\n1\n2\n") && text.contains("\nkite\ntrial$"))));
        choose("Copy", "Clear");
        page_shows(&page, "menu-cleared", &format!("({TEXT}) === 'trial$' && !document.querySelector('[data-scrolls]')"));
        on_main(app, |_| clipboard().set_text("echo pasted > ~/said"));
        choose("!Copy", "Paste");
        page_shows(&page, "menu-pasted", &format!("({TEXT}) === 'trial$ echo pasted > ~/said'"));
        line(app, &page, "");
        assert_eq!(written(&page, "said"), "pasted");
        choose("!Copy", "Find…");
        page_shows(&page, "menu-find", "document.activeElement?.id === 'console-query'");
        press(app, (keys::Escape, 9), ModifierType::empty());

        // A program that takes the mouse gets the click itself.
        line(app, &page, "printf '\\033[?1000h'");
        page_shows(&page, "menu-mouse", "document.querySelector('.xterm.enable-mouse-events')");
        click();
        settled(app);
        thread::sleep(Duration::from_millis(200));
        assert!(popup(None).is_empty());
        close_tab(&page);
        until(|| !is_open(app, &page));
        app.exit(0);
    });
}

fn clipboard() -> gtk::Clipboard {
    gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD)
}

#[test]
fn a_terminal_copies_its_selection_and_pastes_without_running_an_escape() {
    run("lifecycle::tests::console_cases::a_terminal_copies_its_selection_and_pastes_without_running_an_escape", 0, |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let held = ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK;
        let page = open(app, "");
        page_shows(&page, "webgl-first", "document.querySelector('.xterm-screen canvas')");
        without_webgl(&page);
        line(app, &page, "clear; echo se''lected");
        page_shows(&page, "to-select", &format!("({TEXT}).startsWith('selected\\n')"));
        // A double click takes the word.
        page.eval(
            "{ const screen = document.querySelector('.xterm-screen'), box = screen.getBoundingClientRect();
               const at = { bubbles: true, cancelable: true, view: window, button: 0, clientX: box.left + 20, clientY: box.top + 8 };
               for (const detail of [1, 2]) for (const kind of ['mousedown', 'mouseup']) screen.dispatchEvent(new MouseEvent(kind, { ...at, detail, buttons: kind === 'mousedown' ? 1 : 0 })); }",
        )
        .unwrap();
        page_shows(&page, "selected", "document.querySelector('.xterm-selection')?.childElementCount");
        let copied = || until(|| on_main(app, |_| clipboard().wait_for_text().is_some_and(|text| text == "selected")));
        // The end of the selection copied it. The key does it again.
        copied();
        on_main(app, |_| clipboard().set_text("other"));
        press(app, (keys::C, 54), held);
        copied();

        // `Ctrl+C` belongs to the shell. A key that comes before the job has the terminal ends nothing.
        line(app, &page, "(echo > ~/runs; exec sleep 600); echo no");
        written(&page, "runs");
        press(app, (keys::c, 54), ModifierType::CONTROL_MASK);
        page_shows(&page, "interrupted", &format!("({TEXT}).endsWith('^C\\ntrial$')"));
        assert_eq!(on_main(app, |_| clipboard().wait_for_text()).unwrap(), "selected");

        // The end of a bracketed paste in the text does not end it.
        line(app, &page, "printf '\\033[?2004hbrack''eted\\n'; cat -v > pasted");
        page_shows(&page, "bracketed", &format!("({TEXT}).endsWith('\\nbracketed')"));
        until(|| home().join("pasted").exists());
        on_main(app, |_| clipboard().set_text("a\u{1b}[201~b"));
        press(app, (keys::V, 55), held);
        page_shows(&page, "pasted-once", &format!("({TEXT}).includes('a[201~b')"));
        press(app, (keys::Return, 36), ModifierType::empty());
        press(app, (keys::d, 40), ModifierType::CONTROL_MASK);
        assert_eq!(written(&page, "pasted"), "^[[200~a[201~b^[[201~");
        // Until `cat` ended, the close asks.
        page_shows(&page, "pasted-end", &format!("({TEXT}).endsWith('\\ntrial$')"));
        close_tab(&page);
        until(|| tabs::page(app, page.label()).is_none());
        app.exit(0);
    });
}

/// A program that takes the mouse gets a drag itself. With `key` held the drag selects and copies.
fn copies_in_a_program_with_the_mouse(app: &tauri::AppHandle, page: &Webview, key: &str) {
    line(app, page, "clear; echo mou''sed; printf '\\033[?1000h'");
    page_shows(page, "mouse-taken", &format!("({TEXT}).startsWith('moused\\n') && document.querySelector('.xterm.enable-mouse-events')"));
    let drag = |held: bool| {
        page.eval(format!(
            "{{ const screen = document.querySelector('.xterm-screen'), box = screen.getBoundingClientRect();
               for (const [kind, x] of [['mousedown', 1], ['mousemove', 200], ['mouseup', 200]]) screen.dispatchEvent(new MouseEvent(kind, {{
                 bubbles: true, cancelable: true, view: window, detail: 1, buttons: kind === 'mouseup' ? 0 : 1, clientX: box.left + x, clientY: box.top + 8, {key}: {held} }})); }}"
        ))
        .unwrap();
        assert!(page_has(page, "true"));
    };
    let text = || on_main(app, |_| clipboard().wait_for_text().map(|text| text.to_string()));
    on_main(app, |_| clipboard().set_text("kept"));
    drag(false);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(text().as_deref(), Some("kept"));
    drag(true);
    until(|| text().as_deref() == Some("moused"));
}

/// The mouse events are the window's own: the browser lets a page copy only for those.
#[test]
fn the_end_of_a_mouse_selection_copies_it() {
    run("lifecycle::tests::console_cases::the_end_of_a_mouse_selection_copies_it", 0, |app, _| {
        use gtk::gdk::EventType::{ButtonPress, ButtonRelease, MotionNotify};
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let page = open(app, "");
        page_shows(&page, "drag-webgl", "document.querySelector('.xterm-screen canvas')");
        without_webgl(&page);
        line(app, &page, "clear; echo dra''gged words; echo; echo; echo");
        page_shows(&page, "drag-text", &format!("({TEXT}) === 'dragged words\\n\\n\\n\\ntrial$'"));
        // The left edge of a cell, in the middle of its height.
        let cell = |column: usize, row: usize| -> (f64, f64) {
            let place = answer(
                &page,
                &format!(
                    "(() => {{ const box = document.querySelector('.xterm-screen').getBoundingClientRect(), rows = document.querySelectorAll('.xterm-rows > div');
                       const height = box.height / rows.length, probe = document.createRange();
                       probe.selectNodeContents(rows[0]);
                       return [box.left + probe.getBoundingClientRect().width / 'dragged words'.length * {column} + 1, box.top + height * ({row} + .5)]; }})()"
                ),
            );
            serde_json::from_str(&place).unwrap()
        };
        let set = |text: &'static str| on_main(app, move |_| clipboard().set_text(text));
        let has = |text: &'static str| on_main(app, move |_| clipboard().wait_for_text().is_some_and(|now| now == text));
        let drag = |from, to| {
            for (kind, at) in [(ButtonPress, from), (MotionNotify, to), (ButtonRelease, to)] {
                mouse_at(&page, kind, at);
            }
        };
        // What must not copy has no sign of its own: the page gets time to do it.
        let stays = |text: &'static str| {
            assert!(page_has(&page, "true"));
            thread::sleep(Duration::from_millis(200));
            assert!(has(text));
        };
        let selected = "document.querySelector('.xterm-selection')?.childElementCount";

        set("before");
        let (start, end) = (cell(0, 0), cell(7, 0));
        // From the space beside the text, where a drag often begins.
        mouse_at(&page, ButtonPress, (start.0 - 6., start.1));
        mouse_at(&page, MotionNotify, end);
        page_shows(&page, "drag-held", selected);
        stays("before");
        mouse_at(&page, ButtonRelease, end);
        until(|| has("dragged"));
        assert!(page_has(&page, selected));

        // A click takes the selection away, and empty rows have nothing to copy.
        set("kept");
        drag(start, start);
        page_shows(&page, "drag-clicked", &format!("!({selected})"));
        stays("kept");
        drag(cell(0, 1), cell(0, 3));
        page_shows(&page, "drag-empty", selected);
        stays("kept");

        // The hit of a search is a selection too, but not one of the mouse.
        press(app, (keys::F, 41), ModifierType::CONTROL_MASK | ModifierType::SHIFT_MASK);
        page_shows(&page, "drag-find", "document.activeElement?.id === 'console-query'");
        page.eval("{ const field = document.getElementById('console-query'); field.value = 'words'; field.dispatchEvent(new Event('input')); }").unwrap();
        page_shows(&page, "drag-found", "document.getElementById('console-count').textContent === '1 of 1'");
        let button: (f64, f64) = serde_json::from_str(&answer(
            &page,
            "(() => { const box = document.getElementById('console-next').getBoundingClientRect(); return [box.left + box.width / 2, box.top + box.height / 2]; })()",
        ))
        .unwrap();
        drag(button, button);
        stays("kept");
        press(app, (keys::Escape, 9), ModifierType::empty());
        // The person turns the copy off, and on again. A second drag from the same place would be a double click.
        for (on, from, to, text) in [(false, 0, 7, "kept"), (true, 8, 13, "words")] {
            assert_eq!(call(&page, "console_save", &format!("{{ settings: {{ copy_on_select: {on} }} }}")), "ran");
            until(|| page_has(&page, &format!("document.querySelector('[name=copy_on_select]').checked === {on}")));
            set("kept");
            drag(cell(from, 0), cell(to, 0));
            page_shows(&page, &format!("drag-copies-{on}"), selected);
            if on { until(|| has(text)) } else { stays(text) }
        }
        copies_in_a_program_with_the_mouse(app, &page, "shiftKey");
        close_tab(&page);
        until(|| !is_open(app, &page));
        app.exit(0);
    });
}

#[test]
fn a_link_of_a_terminal_opens_only_with_the_key_held() {
    if let Some(dir) = std::env::var_os("COLLAB_DESKTOP_TEST_DIR").map(PathBuf::from) {
        file_cases::fake_browser(&dir, &dir.join("home"));
    }
    run("lifecycle::tests::console_cases::a_link_of_a_terminal_opens_only_with_the_key_held", 0, move |app, _| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        let opened = std::env::var_os("COLLAB_DESKTOP_TEST_DIR").map(PathBuf::from).unwrap().join("opened-url");
        let page = open(app, "");
        // One address in the text, and one that a program put behind a word.
        line(
            app,
            &page,
            "clear; echo https://collab.example/te''xt; printf '\\033]8;;https://collab.example/word\\033\\\\word\\033]8;;\\033\\\\\\n'; echo > ~/drawn",
        );
        written(&page, "drawn");
        let click = |row: u32, held: bool| page.eval(format!("for (const kind of ['mousedown', 'mouseup']) window.linkAt({row}, kind, {held})")).unwrap();
        page.eval(
            "window.linkAt = (row, kind, ctrlKey) => { const screen = document.querySelector('.xterm-screen'), box = screen.getBoundingClientRect();
               screen.dispatchEvent(new MouseEvent(kind, { bubbles: true, cancelable: true, view: window, ctrlKey, clientX: box.left + 12, clientY: box.top + 15 * row + 7 })); }",
        )
        .unwrap();
        for (row, address) in [(0, "https://collab.example/text"), (1, "https://collab.example/word")] {
            until(|| {
                page.eval(format!("window.linkAt(5, 'mousemove', false); window.linkAt({row}, 'mousemove', false)")).unwrap();
                page_has(&page, "document.querySelector('.xterm-cursor-pointer')")
            });
            click(row, false);
            thread::sleep(Duration::from_millis(200));
            assert!(!opened.exists(), "{address} opened without the key");
            click(row, true);
            until(|| fs::read_to_string(&opened).is_ok_and(|text| text.trim_end() == address));
            fs::remove_file(&opened).unwrap();
        }
        close_tab(&page);
        until(|| tabs::page(app, page.label()).is_none());
        app.exit(0);
    });
}

/// The scenes of the approved drawing. `COLLAB_DESKTOP_SHOTS` is the folder for their pictures.
#[test]
fn a_terminal_has_the_colours_of_the_app() {
    run("lifecycle::tests::console_cases::a_terminal_has_the_colours_of_the_app", 0, |app, start| {
        let _search = child::find_search_path(|_, _| {}).unwrap();
        page_shows(start, "scene-start", "!document.getElementById('project-empty').hidden");
        dark(start);
        app.get_window(tabs::window::LABEL).unwrap().set_size(tauri::PhysicalSize::new(760, 454)).unwrap();
        let (kite, _) = project(app, "kite");
        tabs::local_status(&kite, true, &[], &[]);
        let (moss, _) = project(app, "moss");
        close_tab(start);
        on_main(app, {
            let kite = kite.clone();
            move |_| tabs::raise(&kite)
        });
        until(|| kite.is_front());
        fs::write(
            home().join("status"),
            "## \x1b[32mmain\x1b[m...\x1b[31morigin/main\x1b[m [ahead \x1b[32m1\x1b[m]\n \x1b[31mM\x1b[m src/kite.rs\n\x1b[31m??\x1b[m notes/\n",
        )
        .unwrap();
        let folder = |time: &str, name: &str| format!("drwxr-xr-x  2 dev dev 4096 Dec 27 {time} \x1b[1;34m{name}\x1b[m\n");
        let rows = [("10:02", "."), ("09:40", ".."), ("10:02", ".git"), ("09:58", "notes"), ("09:41", "src")].map(|(time, name)| folder(time, name)).concat();
        fs::write(home().join("files"), format!("total 24\n{rows}")).unwrap();
        let passed = |name: &str| format!("test {name} ... \x1b[32mok\x1b[m\n");
        fs::write(
            home().join("tests"),
            format!(
                "\x1b[1;32m   Compiling\x1b[m kite v0.1.0 (/home/dev/projects/kite)\n\x1b[1;32m    Finished\x1b[m `test` profile in 1.42s\n\x1b[1;32m     Running\x1b[m unittests src/kite.rs\nrunning 3 tests\n{}{}test wind_turns ... \x1b[31mFAILED\x1b[m\n",
                passed("string_holds"),
                passed("tail_follows")
            ),
        )
        .unwrap();
        // Earlier output is above the screen, and a process runs behind.
        let page = open(
            app,
            "sleep 600 & seq 60; printf '\\033[H\\033[J'\nshow() { cat ~/$1; echo shown > ~/shown; }\ngit() { show status; }\nls() { show files; }\ncargo() { show tests; }",
        );
        // The colours come from the app's theme, and each is one that the terminal can read.
        page_shows(&page, "webgl-draws", "document.querySelector('.xterm-screen canvas')");
        for text in ["git status -sb", "ls -la", "cargo test"] {
            line(app, &page, text);
            written(&page, "shown");
        }
        row_shows(app, "scene-row", "NAMES === 'kite|moss|kite' && FRONT === 'kite'");
        let background =
            "((color, of) => color(of('.xterm-scrollable-element')) === color(of('#console-screen')) && color(of('.xterm-viewport')) === 'rgba(0, 0, 0, 0)')(
            element => getComputedStyle(element).backgroundColor, name => document.querySelector(name))";
        page_shows(&page, "scene-colours", background);
        // On Windows an element that may scroll shows a bar, also with nothing to scroll.
        page_shows(&page, "scene-one-bar", "getComputedStyle(document.querySelector('.xterm-viewport')).overflowY === 'hidden'");
        page_shows(&page, "scene-scrolls", "getComputedStyle(document.querySelector('.xterm-scrollable-element > .scrollbar.vertical')).opacity === '1'");
        screenshot(&page, "terminal", "true");

        press(app, (keys::F, 41), ctrl_shift());
        page_shows(&page, "scene-find", "document.activeElement?.id === 'console-query'");
        page.eval("{ const field = document.getElementById('console-query'); field.value = 'test'; field.dispatchEvent(new Event('input')); }").unwrap();
        press(app, (keys::Return, 36), ModifierType::empty());
        press(app, (keys::Return, 36), ModifierType::empty());
        screenshot(&page, "terminal-find", "document.getElementById('console-count').textContent === '2 of 7'");
        press(app, (keys::Escape, 9), ModifierType::empty());

        // The system draws these. The display of a test has no window manager to put them over the window.
        if let Some(folder) = std::env::var_os("COLLAB_DESKTOP_SHOTS") {
            settings_cases::scenes(app, &page, &folder);
            close_tab(&page);
            until(|| project_dialog(app, CLOSE_TITLE, None));
            on_main(app, |_| {
                let dialog = gtk::Window::list_toplevels().into_iter().find_map(|window| window.downcast::<gtk::MessageDialog>().ok()).unwrap();
                dialog.move_(150, 150);
                dialog.window().unwrap().raise();
                let pointer = dialog.display().default_seat().unwrap().pointer().unwrap();
                pointer.warp(&dialog.display().default_screen(), 420, 250);
            });
            screenshot_pixels(folder.clone(), "terminal-close");
            until(|| project_dialog(app, CLOSE_TITLE, CANCEL));
            until(|| !project_dialog(app, CLOSE_TITLE, None));
            page.eval("window.__TAURI_INTERNALS__.invoke('console_menu', { selection: true })").unwrap();
            until(|| !popup(None).is_empty());
            screenshot_pixels(folder, "terminal-menu");
            popup(Some("Select All"));
            until(|| popup(None).is_empty());
        }

        line(app, &page, "exit 1");
        page_shows(&page, "scene-ended", &format!("({ENDED}) === 'The shell ended with exit code 1.'"));
        screenshot(&page, "terminal-ended", "true");
        close_tab(&page);
        [&kite, &moss].into_iter().for_each(|page| app.state::<Projects>().release(page));
        app.exit(0);
    });
}
