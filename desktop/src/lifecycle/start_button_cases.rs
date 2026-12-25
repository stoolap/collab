use super::*;

#[test]
fn every_start_button_answers_the_pointer_and_shows_its_focus() {
    address_cases::run("lifecycle::tests::start_button_cases::every_start_button_answers_the_pointer_and_shows_its_focus", 0, buttons_case);
}

#[test]
fn a_switcher_start_action_runs_once_after_the_start_page_is_ready() {
    address_cases::run("lifecycle::tests::start_button_cases::a_switcher_start_action_runs_once_after_the_start_page_is_ready", 0, switcher_start_case);
}

fn switcher_start_case(app: &tauri::AppHandle, start: &Webview) {
    const REFUSED: &str = "document.body.dataset.refused === 'Command requires the Collab tab row'";
    let reject = "window.__TAURI_INTERNALS__.invoke('tab_menu', { left: 0 }).catch(error => { document.body.dataset.refused = String(error); })";
    page_shows(start, "start-is-ready", "document.getElementById('project-empty')");
    start.eval(reject).unwrap();
    page_shows(start, "start-cannot-open-switcher", REFUSED);

    let (send, shell) = channel();
    let ui = app.clone();
    app.run_on_main_thread(move || send.send(transport::worker_page(&ui, "switcher-test-shell", Lifecycle::default()).unwrap()).unwrap()).unwrap();
    let shell = shell.recv_timeout(LIMIT).unwrap();
    page_shows(&shell, "shell-is-ready", "document.getElementById('connection-message')");
    shell.eval(reject).unwrap();
    page_shows(&shell, "shell-cannot-open-switcher", REFUSED);
    // Another tab stays, so no new list takes the place of the closed one.
    tabs::raise(&shell);
    tabs::close(start);
    until(|| app.state::<Projects>().chooser(app).is_none());

    let ui = app.clone();
    app.run_on_main_thread(move || transport::open_start_action(&ui, transport::StartAction::ConnectSsh)).unwrap();
    until(|| app.state::<Projects>().chooser(app).is_some());
    let fresh = app.state::<Projects>().chooser(app).unwrap();
    page_shows(&fresh, "switcher-ssh-ready", "document.getElementById('ssh-dialog').open && document.activeElement.id === 'ssh-host'");
    assert!(fresh.is_visible().unwrap());
    fresh.eval("location.reload()").unwrap();
    page_shows(&fresh, "switcher-no-replay", "!document.getElementById('project-empty').hidden && !document.getElementById('ssh-dialog').open");
    tabs::close(&fresh);
    until(|| app.state::<Projects>().chooser(app).is_none());

    let ui = app.clone();
    app.run_on_main_thread(move || transport::open_start_action(&ui, transport::StartAction::OpenAddress)).unwrap();
    until(|| app.state::<Projects>().chooser(app).is_some());
    let fresh = app.state::<Projects>().chooser(app).unwrap();
    page_shows(&fresh, "file-address-ready", "document.getElementById('address-dialog').open && document.activeElement.id === 'address-field'");
    fresh.eval("document.getElementById('address-cancel').click()").unwrap();
    page_shows(&fresh, "file-address-cancel", "!document.getElementById('address-dialog').open");
    tabs::close(&fresh);
    until(|| app.state::<Projects>().chooser(app).is_none());

    let ui = app.clone();
    app.run_on_main_thread(move || transport::open_start_action(&ui, transport::StartAction::OpenProject)).unwrap();
    until(|| app.state::<Projects>().chooser(app).is_some());
    let fresh = app.state::<Projects>().chooser(app).unwrap();
    until(|| folder_dialog(&fresh, true));
    assert!(fresh.is_visible().unwrap());
    fresh.eval("location.reload()").unwrap();
    page_shows(&fresh, "switcher-folder-no-replay", "!document.getElementById('project-empty').hidden");
    assert!(!folder_dialog(&fresh, false));
    app.exit(0);
}

fn folder_dialog(start: &Webview, cancel: bool) -> bool {
    let (send, receive) = channel();
    let parent = start.clone();
    // The native chooser runs a nested GTK loop while the Tauri event waits. Idle work there waits until the pages have nothing to draw.
    gtk::glib::MainContext::default().invoke_with_priority(gtk::glib::Priority::DEFAULT, move || {
        let parent = parent.window().gtk_window().unwrap().upcast::<gtk::Window>();
        let dialog = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|window| window.downcast::<gtk::FileChooserDialog>().ok())
            .find(|dialog| dialog.is_visible() && dialog.title().as_deref() == Some("Open a project") && dialog.transient_for().as_ref() == Some(&parent));
        if let Some(dialog) = dialog.as_ref().filter(|_| cancel) {
            dialog.response(gtk::ResponseType::Cancel);
        }
        send.send(dialog.is_some()).unwrap();
    });
    receive.recv_timeout(LIMIT).unwrap()
}

#[test]
fn the_start_page_keeps_only_allowed_native_context_menus() {
    address_cases::run("lifecycle::tests::start_button_cases::the_start_page_keeps_only_allowed_native_context_menus", 0, context_menu_case);
}

fn context_menu_case(app: &tauri::AppHandle, start: &Webview) {
    page_shows(start, "context-menu-ready", "!document.getElementById('project-empty').hidden");
    context_menu_probe(start, true);
    // On Windows both kinds of native menus are off. The same script handles that setting.
    start.eval(concat!("(", include_str!("../../pages/context-menu.js"), ")(false);")).unwrap();
    context_menu_probe(start, false);
    app.exit(0);
}

/// Show every button of the start page. The page's own code shows some of them only in states that need a project, an update or a second CLI.
const SETUP: &str = r##"
document.querySelectorAll('.projects [hidden]').forEach(part => { part.hidden = false; });
document.getElementById('address-rows').innerHTML = '<li><button class="project-row">Row</button><button class="remove-project">Remove</button></li>'
    + '<li><button class="project-row">Row</button><button class="stop-project">Stop</button></li>';
document.getElementById('ssh-groups').innerHTML = '<li><button class="project-row" type="button">Row</button></li><li><button class="project-row" type="button">Row</button></li>';
document.getElementById('docker-rows').replaceChildren(dockerItem({ name: 'kite', path: '/trial/kite', project: 'kite', state: 'running' }),
    dockerItem({ name: 'moss', path: '/trial/moss', project: 'moss' }));
document.getElementById('docker-next').hidden = false;
document.getElementById('docker-next').textContent = 'Start';
document.getElementById('ssh-next').textContent = 'Connect';
document.getElementById('terminal-cli-action').textContent = 'Undo';
document.getElementById('update-close').textContent = 'Close';
document.getElementById('update-next').textContent = 'Try again';
document.documentElement.style.scrollBehavior = 'auto';
window.checks = {
    parts: ['.projects button', '#address-dialog button', '#stop-dialog button', '#ssh-dialog button', '#update-dialog button', '#docker-dialog button'],
    pick(part, index) {
        document.querySelector('dialog[open]')?.close();
        document.activeElement?.blur();
        const all = document.querySelectorAll(this.parts[part]);
        this.button = all[index];
        if (!this.button) { location.hash = `none/${part}/${index}`; return; }
        this.button.closest('dialog')?.showModal();
        document.activeElement?.blur();
        this.button.scrollIntoView({ block: 'center' });
        this.rest = this.fill();
        const box = this.button.getBoundingClientRect();
        location.hash = `at/${part}/${index}/${Math.round(box.left + 12)}/${Math.round(box.top + box.height / 2)}`;
    },
    fill() {
        const own = getComputedStyle(this.button), row = getComputedStyle(this.button.parentElement);
        return [own.color, own.backgroundColor, own.backgroundImage, own.textDecorationLine, this.button.matches('.project-row') && row.backgroundColor].join();
    },
    hovered() { return this.button.matches(':hover') && this.fill() !== this.rest && getComputedStyle(this.button).textDecorationLine === 'none'; },
    left() { return !this.button.matches(':hover') && this.fill() === this.rest; },
    contrast(a, b) {
        const light = color => color.match(/[\d.]+/g).slice(0, 3).map(part => part / 255)
            .map(part => part <= .04045 ? part / 12.92 : ((part + .055) / 1.055) ** 2.4).reduce((sum, part, index) => sum + part * [.2126, .7152, .0722][index], 0);
        const [dark, bright] = [light(a), light(b)].sort((x, y) => x - y);
        return (bright + .05) / (dark + .05);
    },
    ringed() {
        this.button.focus({ focusVisible: true });
        const ring = getComputedStyle(this.button), row = this.button.matches('.project-row');
        let under = this.button.parentElement;
        while (!getComputedStyle(under).backgroundColor.startsWith('rgb(')) under = under.parentElement;
        // A gap outside a filled button, or the inside of a row that has no fill, puts the ring on the surface.
        return ring.outlineStyle === 'solid' && ring.outlineWidth === '2px' && ring.outlineOffset === (row ? '-2px' : '2px')
            && this.contrast(ring.outlineColor, getComputedStyle(under).backgroundColor) >= 3;
    },
};
"##;

fn buttons_case(app: &tauri::AppHandle, start: &Webview) {
    page_shows(start, "buttons-start", "!document.getElementById('project-empty').hidden");
    start.eval(SETUP).unwrap();
    for dark in [false, true] {
        start.eval(format!("for (let i = 0; i < 3 && collabTheme.snapshot().dark !== {dark}; i++) collabTheme.advance()")).unwrap();
        page_shows(start, &format!("dark-{dark}"), &format!("collabTheme.snapshot().dark === {dark}"));
        let mut seen = 0;
        for part in 0..6 {
            for index in 0.. {
                let Some((x, y)) = pick(start, part, index) else { break };
                seen += 1;
                let name = format!("{part}-{index}-{dark}");
                point(start, x, y);
                page_shows(start, &format!("hovered-{name}"), "checks.hovered()");
                point(start, 1, 1);
                page_shows(start, &format!("left-{name}"), "checks.left()");
                page_shows(start, &format!("ringed-{name}"), "checks.ringed()");
            }
        }
        assert_eq!(seen, 38, "the page has other buttons than this test knows");
    }
    // A disabled button stays as it is.
    start.eval("document.getElementById('address-open').disabled = true").unwrap();
    let (x, y) = pick(start, 1, 0).unwrap();
    point(start, x, y);
    page_shows(start, "disabled", "checks.button.id === 'address-open' && checks.button.matches(':hover') && checks.fill() === checks.rest");
    app.exit(0);
}

#[test]
fn start_help_opens_only_the_two_fixed_addresses_after_a_click() {
    if let Some(dir) = std::env::var_os("COLLAB_DESKTOP_TEST_DIR") {
        let dir = PathBuf::from(dir);
        file_cases::fake_browser(&dir, &dir.join("home"));
    }
    address_cases::run("lifecycle::tests::start_button_cases::start_help_opens_only_the_two_fixed_addresses_after_a_click", 0, help_case);
}

fn help_case(app: &tauri::AppHandle, start: &Webview) {
    let result = PathBuf::from(std::env::var_os("COLLAB_DESKTOP_TEST_DIR").unwrap()).join("opened-url");
    let visible = "!document.getElementById('open-help').hidden && !document.getElementById('open-releases').hidden";
    page_shows(start, "help-ready", visible);
    assert!(!result.exists(), "the start page opened a browser before a click");
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        start.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
        page_shows(start, "help-dark", "collabTheme.snapshot().dark");
    }
    start.eval("document.querySelector('.projects-foot').scrollIntoView({block: 'end'})").unwrap();
    screenshot(start, "start-footer-help", visible);
    start.eval("document.getElementById('open-help').focus({focusVisible: true})").unwrap();
    screenshot(start, "start-footer-help-focus", "document.getElementById('open-help').matches(':focus-visible')");
    for (id, url) in [("open-help", "https://github.com/stoolap/collab#readme"), ("open-releases", "https://github.com/stoolap/collab/releases")] {
        start.eval(format!("document.getElementById('{id}').click()")).unwrap();
        until(|| fs::read_to_string(&result).is_ok_and(|opened| opened.trim_end() == url));
        fs::remove_file(&result).unwrap();
        page_shows(start, id, "!busy && document.getElementById('projects-error').hidden");
    }
    // The registered browser can no longer start. Report that in the existing page.
    fs::remove_file(result.with_file_name("browser-fixture")).unwrap();
    let windows = tabs::pages(app).len();
    start.eval("document.getElementById('open-help').click()").unwrap();
    page_shows(start, "help-browser-error", "!busy && !error.hidden && error.textContent.length > 0");
    assert!(!result.exists());
    assert_eq!(tabs::pages(app).len(), windows);
    assert_eq!(start.url().unwrap().path(), "/projects.html");
    app.exit(0);
}

#[test]
fn every_start_dialog_dims_the_page_behind_it() {
    address_cases::run("lifecycle::tests::start_button_cases::every_start_dialog_dims_the_page_behind_it", 0, backdrop_case);
}

/// A start page with the card that a Mac shows for an app outside Applications.
const FULL: &str = r##"
rows.replaceChildren(...[['orders', 'running'], ['billing', 'stopped'], ['docs', 'stopped']].map(([name, state]) =>
    item({ id: name, name, path: `~/work/${name}`, state, status: state === 'running' ? 'Running' : 'Stopped', can_stop: state === 'running' })));
rows.hidden = false;
empty.hidden = true;
document.getElementById('open-ssh').hidden = false;
document.getElementById('docker-projects').hidden = false;
document.getElementById('docker-rows').replaceChildren(dockerItem({ name: 'kite', path: '/trial/kite', project: 'kite' }));
cliAsked = true;
cli = { title: 'Move Collab to Applications', lines: ['Collab runs from a folder that can go away. Move it to Applications, then open it again.'] };
renderCli();
"##;

fn backdrop_case(app: &tauri::AppHandle, start: &Webview) {
    page_shows(start, "backdrop-start", "!document.getElementById('project-empty').hidden");
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        start.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
    let press = |code: (gtk::gdk::keys::Key, u16)| {
        for down in [true, false] {
            tab_cases::key(app, code, gtk::gdk::ModifierType::empty(), down);
        }
    };
    let (enter, escape) = ((gtk::gdk::keys::constants::Return, 36), (gtk::gdk::keys::constants::Escape, 9));
    for (name, button, focus) in [
        ("address", "#open-address", "#address-field"),
        ("ssh", "#open-ssh", "#ssh-host"),
        ("stop", ".stop-project", "[value=cancel]"),
        ("docker", "#docker-rows .remove-project", "#docker-cancel"),
    ] {
        // The page's own refresh can take the rows away.
        start.eval(format!("{FULL} document.querySelector('{button}').click()")).unwrap();
        let open = format!("document.getElementById('{name}-dialog').open");
        screenshot(start, &format!("dialog-{name}"), &open);
        let dims = format!(
            "{open} && (() => {{
                const probe = document.body.appendChild(document.createElement('i'));
                probe.style.backgroundColor = 'color-mix(in srgb, var(--theme-page) 60%, transparent)';
                const wanted = getComputedStyle(probe).backgroundColor;
                probe.remove();
                const drawn = getComputedStyle(document.getElementById('{name}-dialog'), '::backdrop').backgroundColor;
                return wanted !== 'rgba(0, 0, 0, 0)' && drawn === wanted;
            }})()"
        );
        page_shows(start, &format!("dims-{name}"), &dims);
        page_shows(start, &format!("form-{name}"), &format!("document.activeElement.matches('{focus}') && {}", dialog_form(name)));
        // Enter goes to the main action from a field, and to the way out where that has the focus.
        press(enter);
        if name == "stop" {
            page_shows(start, "enter-stop", "!stopDialog.open && stopDialog.returnValue === 'cancel'");
            start.eval(format!("document.querySelector('{button}').click()")).unwrap();
        } else if name == "docker" {
            page_shows(start, "enter-docker", "!dockerDialog.open");
            start.eval(format!("document.querySelector('{button}').click()")).unwrap();
        } else {
            let error = format!("{open} && !document.getElementById('{name}-error').hidden && document.activeElement.matches('{focus}[aria-invalid=true]')");
            page_shows(start, &format!("enter-{name}"), &error);
            screenshot(start, &format!("dialog-{name}-field-error"), &error);
        }
        page_shows(start, &format!("again-{name}"), &open);
        press(escape);
        page_shows(start, &format!("escape-{name}"), "!document.querySelector('dialog[open]')");
    }
    app.exit(0);
}

/// The one form of a dialog: its width and text sizes, the main action at the left and the way out at the right.
pub(super) fn dialog_form(name: &str) -> String {
    format!(
        "(dialog => {{
            const font = part => (({{ fontSize, lineHeight }}) => `${{fontSize}}/${{lineHeight}}`)(getComputedStyle(part));
            const title = dialog.querySelector('h2'), main = dialog.querySelector('.main-action'), out = dialog.querySelector('.way-out');
            const box = dialog.getBoundingClientRect(), left = main.getBoundingClientRect(), right = out.getBoundingClientRect();
            return box.width === 480 && font(title) === '18px/24px' && getComputedStyle(title).fontWeight === '600'
                && font(dialog) === '15px/22px' && [...dialog.querySelectorAll('p[id$=detail]')].every(part => font(part) === '15px/22px')
                && (main.hidden || (Math.abs(left.left - box.left - 25) < 1 && left.right < right.left && left.top === right.top))
                && Math.abs(box.right - right.right - 19) < 1 && getComputedStyle(out, '::after').content.includes('Esc')
                && [...document.querySelectorAll('.start-dialog .danger')].map(part => part.value).join() === 'stop';
        }})(document.getElementById('{name}-dialog'))"
    )
}

#[test]
fn an_error_of_ssh_draws_only_the_apps_own_marks_as_code() {
    address_cases::run("lifecycle::tests::start_button_cases::an_error_of_ssh_draws_only_the_apps_own_marks_as_code", 0, error_case);
}

fn error_case(app: &tauri::AppHandle, start: &Webview) {
    use crate::ssh::Failure;
    page_shows(start, "error-start", "!document.getElementById('project-empty').hidden");
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        start.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
    start.eval(format!("{FULL} document.getElementById('open-ssh').click()")).unwrap();
    let foreign = "<b>no</b> &lt; `one` `two";
    for (name, failure, code) in [
        ("too-old", Failure::TooOld, &["collab update"][..]),
        ("forward", Failure::ForwardRefused, &["AllowTcpForwarding", "AllowStreamLocalForwarding", "DisableForwarding", "PermitOpen", "authorized_keys"]),
        ("no-group", Failure::NoGroup, &["collab web serve DIR"]),
        ("foreign", Failure::Ssh(foreign.into()), &["ssh"]),
    ] {
        let (text, detail) = failure.text("build.invalid").unwrap();
        let plain = text.replace('`', "");
        let shown = match plain.split_once(". ") {
            Some((happened, next)) => serde_json::json!([happened, next]),
            None => serde_json::json!([plain.trim_end_matches(": "), detail]),
        };
        let (text, detail, code) = (serde_json::json!(text), serde_json::json!(detail), serde_json::json!(code));
        start.eval(format!("ssh = {{ attempt: 1, host: 'build.invalid', questions: [] }}; failSsh(1, {text}, {detail})")).unwrap();
        let drawn = format!(
            "(error => {{ const texts = parts => JSON.stringify(Array.from(parts, part => part.textContent)), marks = [...error.querySelectorAll(':scope > * > *')];
                return !error.hidden && error.scrollWidth <= error.clientWidth && texts(error.children) === JSON.stringify({shown})
                    && marks.every(part => part.localName === 'code' && getComputedStyle(part).fontFamily !== getComputedStyle(error).fontFamily)
                    && texts(marks) === JSON.stringify({code}); }})(document.getElementById('ssh-notice'))"
        );
        page_shows(start, &format!("error-{name}"), &drawn);
        screenshot(start, &format!("error-{name}"), &drawn);
    }
    app.exit(0);
}

/// Choose a button and return a point in it, or none after the last one.
fn pick(start: &Webview, part: usize, index: usize) -> Option<(i32, i32)> {
    start.eval(format!("checks.pick({part}, {index})")).unwrap();
    let (prefix, none) = (format!("at/{part}/{index}/"), format!("none/{part}/{index}"));
    point_from_page(start, &prefix, &none)
}

fn point_from_page(start: &Webview, prefix: &str, none: &str) -> Option<(i32, i32)> {
    let mut point = None;
    until(|| {
        let url = start.url().unwrap();
        let hash = url.fragment().unwrap_or_default();
        point = hash.strip_prefix(prefix).and_then(|at| at.split_once('/')).map(|(x, y)| (x.parse().unwrap(), y.parse().unwrap()));
        point.is_some() || hash == none
    });
    point
}

pub(super) fn point_at(start: &Webview, selector: &str) {
    start.eval(format!(
        "const target = document.querySelector({}).getBoundingClientRect(); location.hash = `target/${{Math.round(target.x + target.width / 2)}}/${{Math.round(target.y + target.height / 2)}}`",
        serde_json::json!(selector)
    )).unwrap();
    let (x, y) = point_from_page(start, "target/", "").unwrap();
    point(start, x, y);
}

/// Move the real pointer to a point of the page.
pub(super) fn point(start: &Webview, x: i32, y: i32) {
    let window = start.clone();
    start
        .run_on_main_thread(move || {
            let native = window.window().gtk_window().unwrap();
            let (_, left, top) = native.window().unwrap().origin();
            let pointer = native.display().default_seat().unwrap().pointer().unwrap();
            pointer.warp(&native.display().default_screen(), left + x, top + tabs::HEIGHT as i32 + y);
        })
        .unwrap();
}
