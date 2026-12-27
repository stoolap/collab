//! The terminal tab in the real window. `console/tests.rs` has the shell without a page.

use gtk::gdk::ModifierType;
use gtk::gdk::keys::constants as keys;
use gtk::glib;
use gtk::prelude::ObjectExt;

use super::address_cases::{enter, opened, page, run, site};
use super::tab_cases::{dark, key, on_main, project};
use super::*;
use crate::console;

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
    page.eval("location.reload()").unwrap();
    page_shows(page, "drawn-with-elements", &format!("({TEXT}).endsWith('trial$')"));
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

fn press(app: &tauri::AppHandle, code: (gtk::gdk::keys::Key, u16), held: ModifierType) {
    key(app, code, held, true);
    key(app, code, held, false);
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

/// What a line of the shell writes to the file `name`.
#[track_caller]
fn written(name: &str) -> String {
    let file = home().join(name);
    let mut text = String::new();
    until(|| {
        text = fs::read_to_string(&file).unwrap_or_default();
        text.ends_with('\n')
    });
    fs::remove_file(file).unwrap();
    text.trim_end().to_owned()
}

/// The process of the shell in the terminal in front.
#[track_caller]
fn shell(app: &tauri::AppHandle, page: &Webview) -> u32 {
    line(app, page, "echo $$ > ~/pid");
    written("pid").parse().unwrap()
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

const COMMANDS: [(&str, &str); 7] = [
    ("console_open", "{ rows: 24, cols: 80, output: CHANNEL, ended: CHANNEL }"),
    ("console_next", "{ id: ID }"),
    ("console_input", "new Uint8Array([120]), { headers: { 'collab-console': 'ID' } }"),
    ("console_resize", "{ id: ID, rows: 9, cols: 9 }"),
    ("console_title", "{ id: ID, title: 'taken' }"),
    ("console_link", "{ url: 'https://collab.example/' }"),
    ("console_close", "{}"),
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

        // The shell starts in the folder of the project in front.
        on_main(app, {
            let live = live.clone();
            move |_| tabs::raise(&live)
        });
        until(|| live.is_front());
        let first = open(app, "");
        line(app, &first, "pwd -P > ~/place");
        assert!(written("place").ends_with("/work/kite"));
        row_shows(
            app,
            "terminal-named",
            "NAMES.endsWith('|kite') && FRONT === 'kite' && document.querySelector('.tab[data-front] .tab-mark') && document.querySelectorAll('.tab-mark').length === 1",
        );
        let first_shell = shell(app, &first);

        // Another terminal has its own session, and no call reaches the first one.
        let second = open(app, "");
        line(app, &second, "pwd -P > ~/place");
        assert_eq!(written("place"), home().canonicalize().unwrap().to_str().unwrap(), "no project was in front");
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
        written("said");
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
        assert_eq!(written("mode"), "[?2026;2$");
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
            written("ready");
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
        press(app, (keys::C, 54), held);
        until(|| on_main(app, |_| clipboard().wait_for_text().is_some_and(|text| text == "selected")));

        // `Ctrl+C` belongs to the shell.
        line(app, &page, "sleep 600; echo no");
        press(app, (keys::c, 54), ModifierType::CONTROL_MASK);
        page_shows(&page, "interrupted", &format!("({TEXT}).endsWith('^C\\ntrial$')"));
        assert_eq!(on_main(app, |_| clipboard().wait_for_text()).unwrap(), "selected");

        // The end of a bracketed paste in the text does not end it.
        line(app, &page, "printf '\\033[?2004h'; cat -v > pasted");
        until(|| home().join("pasted").exists());
        on_main(app, |_| clipboard().set_text("a\u{1b}[201~b"));
        press(app, (keys::V, 55), held);
        page_shows(&page, "pasted-once", &format!("({TEXT}).includes('a[201~b')"));
        press(app, (keys::Return, 36), ModifierType::empty());
        press(app, (keys::d, 40), ModifierType::CONTROL_MASK);
        assert_eq!(written("pasted"), "^[[200~a[201~b^[[201~");
        close_tab(&page);
        until(|| tabs::page(app, page.label()).is_none());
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
        written("drawn");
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
        // Earlier output is above the screen.
        let page = open(
            app,
            "seq 60; printf '\\033[H\\033[J'\nshow() { cat ~/$1; echo shown > ~/shown; }\ngit() { show status; }\nls() { show files; }\ncargo() { show tests; }",
        );
        // The colours come from the app's theme, and each is one that the terminal can read.
        page_shows(&page, "webgl-draws", "document.querySelector('.xterm-screen canvas')");
        for text in ["git status -sb", "ls -la", "cargo test"] {
            line(app, &page, text);
            written("shown");
        }
        row_shows(app, "scene-row", "NAMES === 'kite|moss|kite' && FRONT === 'kite'");
        let background =
            "((color, of) => color(of('.xterm-scrollable-element')) === color(document.body) && color(of('.xterm-viewport')) === 'rgba(0, 0, 0, 0)')(
            element => getComputedStyle(element).backgroundColor, name => document.querySelector(name))";
        page_shows(&page, "scene-colours", background);
        page_shows(&page, "scene-scrolls", "getComputedStyle(document.querySelector('.xterm-scrollable-element > .scrollbar.vertical')).opacity === '1'");
        screenshot(&page, "terminal", "true");
        line(app, &page, "exit 1");
        page_shows(&page, "scene-ended", &format!("({ENDED}) === 'The shell ended with exit code 1.'"));
        screenshot(&page, "terminal-ended", "true");
        close_tab(&page);
        [&kite, &moss].into_iter().for_each(|page| app.state::<Projects>().release(page));
        app.exit(0);
    });
}
