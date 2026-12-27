//! A tab with the person's own shell on this computer. In the code it is a console: `terminal` is the link of a project page.
//!
//! Each command answers only the packaged page of a registered tab, and only for the session of that page.
//! What the shell reads and prints goes to that page and to no file, log or notification.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use collab::platform::paths;
use collab::text::plain;
use portable_pty::{CommandBuilder, PtySize};
use tauri::ipc::{Channel, InvokeBody, Request};
use tauri::menu::{Menu, MenuBuilder, MenuItem};
use tauri::webview::{NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::{AppHandle, Manager, Url, Webview, WebviewUrl, Wry};

use crate::lifecycle::{DialogChoice, Ending, close_dialog};
use crate::projects::{CONSOLE, Projects, shown_name};
use crate::transport::{self, CONSOLE_PAGE};
use crate::{files, lifecycle, switcher, tabs};

mod session;
mod settings;
use session::{CLOSED, End, Flow, Work};
use settings::Settings;
#[cfg(test)]
mod tests;

/// Whether the menus and the keys offer a terminal. Not yet on Windows, where no real window has shown one.
pub(crate) const HERE: bool = !cfg!(windows);
const TITLE_CHARS: usize = 80;

pub(crate) const CLOSE_TITLE: &str = "Close this terminal?";
const RUNNING: &str = "A process is still running in this terminal. Closing the tab ends it.";
const UNKNOWN: &str = "Collab cannot tell whether a process is running in this terminal. Closing the tab ends what runs in it.";
/// Windows counts such a program as one of the terminal, and does not end it with the console.
const WINDOWED: &str = if cfg!(windows) { " A program with its own window stays open." } else { "" };
pub(crate) const QUIT_TITLE: &str = "Quit Collab?";
#[cfg(any(test, not(target_os = "linux")))]
pub(crate) const UPDATE_TITLE: &str = "Restart to update?";

/// A row of the menu that a right click opens: this, what it does and the page's label.
const MENU: &str = "console-menu:";

/// What the app got from its own start, or from the terminal it was started in, and the shell does not.
/// A `*` stands for the rest of a name. The person's own settings, as `COLLAB_HOME`, pass.
const KEPT: [&str; 36] = [
    "COLLAB_ASKPASS_SOCKET",
    "COLLAB_CONTAINER",
    "COLLAB_JOB_LOCK_FD",
    "COLLAB_MEMBER",
    "COLLAB_REMOTE_START",
    "COLLAB_RUN_*",
    "DESKTOP_STARTUP_ID",
    "GIO_LAUNCHED_*",
    "INVOCATION_ID",
    "JOURNAL_STREAM",
    "XDG_ACTIVATION_TOKEN",
    "XPC_*",
    "__CFBundleIdentifier",
    "ALACRITTY_*",
    "COLORTERM",
    "COLUMNS",
    "GHOSTTY_*",
    "ITERM_*",
    "KITTY_*",
    "LINES",
    "OLDPWD",
    "PWD",
    "SHLVL",
    "STY",
    "TERM",
    "TERMINFO",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERM_SESSION_ID",
    "TERN_*",
    "TMUX*",
    "VTE_VERSION",
    "WEZTERM_*",
    "WINDOWID",
    "WINDOWPATH",
    "WT_*",
];
#[cfg(unix)]
const UTF8: &str = if cfg!(target_os = "macos") { "en_US.UTF-8" } else { "C.UTF-8" };

#[derive(Default)]
pub(crate) struct Consoles(Mutex<State>);

#[derive(Default)]
struct State {
    last: u64,
    pages: HashMap<String, Page>,
    /// The threads of closed sessions. Each one ends soon after its shell.
    ending: Vec<JoinHandle<()>>,
}

struct Page {
    dir: PathBuf,
    /// The folder's name.
    name: String,
    session: Option<Session>,
}

struct Session {
    id: u64,
    flow: Arc<Flow>,
    thread: JoinHandle<()>,
}

impl Consoles {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The session `id`, only when it is the one of the page `label`.
    fn flow(&self, label: &str, id: u64) -> Result<Arc<Flow>, &'static str> {
        let state = self.state();
        let session = state.pages.get(label).and_then(|page| page.session.as_ref());
        session.filter(|session| session.id == id).map(|session| session.flow.clone()).ok_or(CLOSED)
    }

    /// Start a session for the page `label` in the place of its last one.
    fn open(
        &self,
        label: &str,
        size: PtySize,
        (output, ended): (Channel, Channel<End>),
        leave: impl FnOnce(u64) + Send + 'static,
    ) -> Result<(u64, String), String> {
        self.hang_up(label);
        let flow = Flow::new(size, output, ended).map_err(|error| error.to_string())?;
        let mut state = self.state();
        state.last += 1;
        let id = state.last;
        let page = state.pages.get_mut(label).ok_or(CLOSED)?;
        // The folder can be gone since the last session.
        let dir = if page.dir.is_dir() { page.dir.clone() } else { home() };
        let make = move |closed: &dyn Fn() -> bool| {
            let path = lifecycle::search_path(closed)?;
            Some(shell(&dir, path, std::env::vars_os()))
        };
        let thread = session::start(flow.clone(), make, move || leave(id)).map_err(|error| error.to_string())?;
        page.session = Some(Session { id, flow, thread });
        Ok((id, page.name.clone()))
    }

    /// End the session of the page `label`: the page loads again, starts another one or is gone.
    fn hang_up(&self, label: &str) {
        let session = {
            let mut state = self.state();
            state.ending.retain(|thread| !thread.is_finished());
            let Some(session) = state.pages.get_mut(label).and_then(|page| page.session.take()) else { return };
            state.ending.push(session.thread);
            session.flow
        };
        session.close();
    }

    fn remove(&self, label: &str) {
        self.hang_up(label);
        self.state().pages.remove(label);
    }

    fn work(&self, label: &str) -> Work {
        let flow = self.state().pages.get(label).and_then(|page| page.session.as_ref()).map(|session| session.flow.clone());
        flow.map_or(Work::Idle, |flow| flow.work())
    }

    /// End every session, and wait for all of them together.
    fn stop(&self) {
        let labels: Vec<_> = self.state().pages.keys().cloned().collect();
        for label in labels {
            self.remove(&label);
        }
        let ending = std::mem::take(&mut self.state().ending);
        for thread in ending {
            let _ = thread.join();
        }
    }
}

/// The page `label` is gone.
pub(crate) fn closed(app: &AppHandle, label: &str) {
    app.state::<Consoles>().remove(label);
}

/// The app ends.
pub(crate) fn stop(app: &AppHandle) {
    app.state::<Consoles>().stop();
}

/// The person closes the tab of `page`. A terminal in which something runs, or can run, asks first.
pub(crate) fn close_tab(page: &Webview) {
    let app = page.app_handle();
    let message = match app.state::<Consoles>().work(page.label()) {
        Work::Idle => return tabs::close(page),
        Work::Running => RUNNING,
        Work::Unknown => UNKNOWN,
    };
    if !app.state::<Projects>().begin_question(page.label()) {
        return;
    }
    tabs::raise(page);
    let target = page.clone();
    close_dialog(page, CLOSE_TITLE, &format!("{message}{WINDOWED}"), &[DialogChoice::CloseTerminal], move |choice| {
        target.state::<Projects>().finish_question(target.label());
        if choice == DialogChoice::CloseTerminal {
            tabs::close(&target);
        }
    });
}

/// Run `end`, which ends every terminal, on the app thread. One question comes first when something runs, or can run, in some of them.
pub(crate) fn guard(app: &AppHandle, ending: Ending, end: impl FnOnce() + Send + 'static) {
    let consoles = app.state::<Consoles>();
    let busy: Vec<_> = tabs::order(app).into_iter().filter(|label| consoles.work(label) != Work::Idle).collect();
    let Some(page) = busy.first().and_then(|label| tabs::page(app, label)) else { return end() };
    let (key, title, action, doing): (_, _, &'static [DialogChoice], _) = match ending {
        Ending::Quit => ("quit", QUIT_TITLE, &[DialogChoice::Quit], "Quitting"),
        #[cfg(any(test, not(target_os = "linux")))]
        Ending::Update => ("update", UPDATE_TITLE, &[DialogChoice::Restart], "Restarting"),
    };
    if !app.state::<Projects>().begin_question(key) {
        return;
    }
    tabs::raise(&page);
    let app = app.clone();
    close_dialog(&page, title, &all_end(busy.len(), doing), action, move |choice| {
        app.state::<Projects>().finish_question(key);
        if action.contains(&choice) {
            end();
        }
    });
}

fn all_end(terminals: usize, doing: &str) -> String {
    match terminals {
        1 => format!("1 terminal has a running process. {doing} ends it.{WINDOWED}"),
        _ => format!("{terminals} terminals have running processes. {doing} ends them.{WINDOWED}"),
    }
}

/// `New Terminal`, from a menu or its key.
pub(crate) fn new_tab(app: &AppHandle) {
    tabs::later(app, |app| {
        if let Err(error) = open(app) {
            eprintln!("Could not open a Collab terminal: {error}");
        }
    });
}

/// Open a terminal tab in front. Call it as `tabs::add` says.
pub(crate) fn open(app: &AppHandle) -> tauri::Result<Webview> {
    let projects = app.state::<Projects>();
    if projects.quitting() {
        return Err(io::Error::other("Collab is quitting").into());
    }
    // The restart after an installation would end it without a question.
    #[cfg(any(test, not(target_os = "linux")))]
    if app.try_state::<crate::update::Updates>().is_some_and(|updates| updates.blocks_projects()) {
        return Err(io::Error::other("Collab is updating. Try again when installation finishes.").into());
    }
    let front = tabs::front(app).and_then(|front| projects.claimed().into_iter().find(|(_, label)| label == front.label()));
    let dir = front.map(|(root, _)| root).filter(|root| root.is_dir()).unwrap_or_else(home);
    let name = shown_name(None, &dir);
    let label = projects.label(CONSOLE)?;

    let mut config = transport::window_config(app);
    config.label = label.clone();
    config.url = WebviewUrl::App(CONSOLE_PAGE.trim_start_matches('/').into());
    let blank = tabs::window::blank(&tabs::window::get(app)?);
    let builder = WebviewBuilder::from_config(&config).background_color(blank).initialization_script_for_all_frames(transport::context_menu_script());
    #[cfg(not(target_os = "linux"))]
    let builder = builder.initialization_script("window.collabWindowTheme = true;");
    // console.js needs it: older consoles of Windows wrap their lines another way.
    #[cfg(windows)]
    let builder = builder.initialization_script(format!("window.collabWindowsBuild = {};", windows_build()));
    let builder = builder.on_navigation(at_console).on_new_window(|_, _| NewWindowResponse::Deny).on_page_load(|page, payload| {
        if payload.event() == PageLoadEvent::Started {
            page.state::<Consoles>().hang_up(page.label());
        }
    });
    // The page can call a command before the builder returns.
    let consoles = app.state::<Consoles>();
    consoles.state().pages.insert(label.clone(), Page { dir, name: name.clone(), session: None });
    let page = tabs::add(app, &name, builder, &label).inspect_err(|_| consoles.remove(&label))?;
    tabs::raise(&page);
    Ok(page)
}

fn home() -> PathBuf {
    paths::user_home().filter(|home| home.is_dir()).unwrap_or_else(|| "/".into())
}

fn at_console(url: &Url) -> bool {
    transport::is_app(url, transport::APP_ORIGIN) && url.path() == CONSOLE_PAGE
}

/// 0 when Windows does not tell. xterm.js then takes it for an old one.
#[cfg(windows)]
fn windows_build() -> u32 {
    let version = windows_registry::LOCAL_MACHINE.open(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    version.and_then(|version| version.get_string("CurrentBuildNumber")).ok().and_then(|build| build.parse().ok()).unwrap_or_default()
}

/// Windows does not tell large letters from small ones in the name of a variable.
fn kept(name: &OsStr) -> bool {
    let same = |name: &str, kept: &str| if cfg!(windows) { name.eq_ignore_ascii_case(kept) } else { name == kept };
    let Some(name) = name.to_str() else { return false };
    KEPT.iter().any(|kept| match kept.strip_suffix('*') {
        Some(start) => name.get(..start.len()).is_some_and(|name| same(name, start)),
        None => same(name, kept),
    })
}

/// PowerShell in `dir`, with this app's environment `vars` but not what belongs to the app alone.
#[cfg(windows)]
fn shell(dir: &Path, path: &OsStr, vars: impl Iterator<Item = (OsString, OsString)>) -> CommandBuilder {
    let find = |name| std::env::split_paths(path).filter(|dir| dir.is_absolute()).map(|dir| dir.join(name)).find(|file| file.is_file());
    let program = find("pwsh.exe").or_else(|| find("powershell.exe")).unwrap_or_else(|| "powershell.exe".into());
    let mut shell = CommandBuilder::new(program);
    shell.env_clear();
    for (name, value) in vars.filter(|(name, _)| !kept(name)) {
        shell.env(name, value);
    }
    shell.env("PATH", path);
    name_terminal(&mut shell);
    shell.cwd(dir);
    shell
}

fn name_terminal(shell: &mut CommandBuilder) {
    for (name, value) in [("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("TERM_PROGRAM", "Collab")] {
        shell.env(name, value);
    }
}

/// The login shell of the account in `dir`, with this app's environment `vars` but not what belongs to the app alone.
#[cfg(unix)]
fn shell(dir: &Path, path: &OsStr, vars: impl Iterator<Item = (OsString, OsString)>) -> CommandBuilder {
    let mut shell = CommandBuilder::new_default_prog();
    shell.env_clear();
    let mut utf8 = false;
    for (name, value) in vars {
        // `CommandBuilder` takes the account's own shell when there is no SHELL that it can run.
        let shell_file = || Path::new(&value).is_absolute() && Path::new(&value).is_file();
        if kept(&name) || (name == "SHELL" && !shell_file()) {
            continue;
        }
        utf8 |= !value.is_empty() && ["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|locale| name == *locale);
        shell.env(name, value);
    }
    if !utf8 {
        shell.env("LANG", UTF8);
    }
    shell.env("PATH", path);
    shell.env("PWD", dir);
    name_terminal(&mut shell);
    shell.cwd(dir);
    shell
}

fn size(rows: u16, cols: u16) -> PtySize {
    PtySize { rows: rows.max(1), cols: cols.max(1), pixel_width: 0, pixel_height: 0 }
}

/// Refuse every page but the packaged page of a terminal tab.
fn authorize(page: &Webview) -> Result<(), &'static str> {
    let known = page.url().is_ok_and(|url| at_console(&url)) && page.state::<Consoles>().state().pages.contains_key(page.label());
    known.then_some(()).ok_or("Command requires a Collab terminal page")
}

fn session(page: &Webview, id: u64) -> Result<Arc<Flow>, &'static str> {
    authorize(page)?;
    page.state::<Consoles>().flow(page.label(), id)
}

/// Start the shell of this page. `output` gets its bytes after `console_next`, one block for each call, and `ended` how it ended.
/// A page that already has a session closes that one: `Restart` is only another start.
#[tauri::command]
pub(crate) fn console_open(window: Webview, rows: u16, cols: u16, output: Channel, ended: Channel<End>) -> Result<u64, String> {
    authorize(&window)?;
    let page = window.clone();
    let leave = move |id| {
        tabs::later(&page.app_handle().clone(), move |app| {
            if app.state::<Consoles>().flow(page.label(), id).is_ok() {
                tabs::close(&page);
            }
        });
    };
    let (id, name) = window.state::<Consoles>().open(window.label(), size(rows, cols), (output, ended), leave)?;
    // The last session can have left its own title.
    tabs::retitle(&window, &name);
    Ok(id)
}

/// The page drew the last block and wants the next one. Without this call the shell waits.
#[tauri::command]
pub(crate) fn console_next(window: Webview, id: u64) -> Result<(), &'static str> {
    session(&window, id)?.next();
    Ok(())
}

/// The raw body is what the person typed. False when the shell must first take what it has: the page then sends it again.
#[tauri::command]
pub(crate) fn console_input(window: Webview, request: Request<'_>) -> Result<bool, &'static str> {
    let id = request.headers().get("collab-console").and_then(|id| id.to_str().ok()?.parse().ok());
    let flow = session(&window, id.ok_or(CLOSED)?)?;
    let InvokeBody::Raw(bytes) = request.body() else { return Err("Terminal input must be binary") };
    flow.input(bytes)
}

#[tauri::command]
pub(crate) fn console_resize(window: Webview, id: u64, rows: u16, cols: u16) -> Result<(), String> {
    session(&window, id)?.resize(size(rows, cols))
}

/// The title that a program in the terminal gave. Without one the tab has the name of its folder.
#[tauri::command]
pub(crate) fn console_title(window: Webview, id: u64, title: &str) -> Result<(), &'static str> {
    session(&window, id)?;
    let mut title = plain(&title.replace('\n', " "), TITLE_CHARS);
    if title.is_empty() {
        title = window.state::<Consoles>().state().pages.get(window.label()).map(|page| page.name.clone()).ok_or(CLOSED)?;
    }
    tabs::retitle(&window, &title);
    Ok(())
}

/// The person clicks with the right button. The menu opens at the pointer.
#[tauri::command]
pub(crate) fn console_menu(window: Webview, selection: bool) -> Result<(), &'static str> {
    authorize(&window)?;
    // The menu holds its turn until it closes, so it is not inside the page's own command.
    tabs::later(&window.app_handle().clone(), move |_| {
        if let Err(error) = switcher::show(&window, None, |app| menu(app, window.label(), selection)) {
            eprintln!("Could not show the menu of a Collab terminal: {error}");
        }
    });
    Ok(())
}

fn menu(app: &AppHandle, label: &str, selection: bool) -> tauri::Result<Menu<Wry>> {
    let item = |action: &str, text, enabled| MenuItem::with_id(app, format!("{MENU}{action}:{label}"), text, enabled, None::<&str>);
    let menu = MenuBuilder::new(app);
    // These two press the page's own keys. Without a selection that key interrupts the command.
    #[cfg(windows)]
    let menu = if selection { menu.copy_with_text("Copy") } else { menu.item(&item("copy", "Copy", false)?) }.paste_with_text("Paste");
    #[cfg(unix)]
    let menu = menu.items(&[&item("copy", "Copy", selection)?, &item("paste", "Paste", true)?]);
    menu.item(&item("select-all", "Select All", true)?)
        .separator()
        .items(&[&item("clear", "Clear", true)?, &item("find", "Find…", true)?])
        .separator()
        .item(&item("settings", "Settings…", true)?)
        .build()
}

/// Return false for a row that is not one of a terminal's menu.
pub(crate) fn selected(app: &AppHandle, id: &str) -> bool {
    let Some((action, label)) = id.strip_prefix(MENU).and_then(|rest| rest.split_once(':')) else { return false };
    if let Some(page) = tabs::page(app, label) {
        match action {
            #[cfg(unix)]
            "copy" | "paste" => edit(&page, action == "copy"),
            _ => tell(&page, action),
        }
    }
    true
}

/// `Select All` of the menu bar. Return false for a page that is not a terminal.
#[cfg(target_os = "macos")]
pub(crate) fn select_all(page: &Webview) -> bool {
    let terminal = page.label().starts_with(CONSOLE);
    if terminal {
        tell(page, "select-all");
    }
    terminal
}

/// console.js does it.
fn tell(page: &Webview, action: &str) {
    let _ = page.eval(format!("dispatchEvent(new CustomEvent('collab-console', {{ detail: {action:?} }}))"));
}

/// Copy or paste as the system's own keys do. A script of the page may not read the clipboard.
#[cfg(target_os = "linux")]
fn edit(page: &Webview, copy: bool) {
    use webkit2gtk::WebViewExt;
    let _ = page.with_webview(move |view| view.inner().execute_editing_command(if copy { "Copy" } else { "Paste" }));
}

#[cfg(target_os = "macos")]
fn edit(_: &Webview, copy: bool) {
    crate::menu::use_clipboard(copy);
}

#[tauri::command]
pub(crate) fn console_settings(window: Webview) -> Result<Settings, &'static str> {
    authorize(&window)?;
    Ok(paths::collab_home().map(|home| Settings::read(&home)).unwrap_or_default())
}

/// Save the settings and give them to every terminal page, this one too. When they cannot be saved, no terminal changes.
#[tauri::command]
pub(crate) fn console_save(window: Webview, settings: Settings) -> Result<(), String> {
    authorize(&window)?;
    let saved = paths::collab_home().and_then(|home| settings.save(&home)).map_err(|error| error.to_string())?;
    let saved = serde_json::to_string(&saved).map_err(|error| error.to_string())?;
    let app = window.app_handle();
    let labels: Vec<_> = app.state::<Consoles>().state().pages.keys().cloned().collect();
    for page in labels.iter().filter_map(|label| tabs::page(app, label)) {
        let _ = page.eval(format!("dispatchEvent(new CustomEvent('collab-console-settings', {{ detail: {saved} }}))"));
    }
    Ok(())
}

/// Reading the fonts takes a while, so it is not on the app thread.
#[tauri::command(async)]
pub(crate) fn console_fonts(window: Webview) -> Result<Vec<String>, &'static str> {
    authorize(&window)?;
    Ok(settings::fonts())
}

/// Open a link of the terminal in the person's browser. `browse` takes only a complete `http` or `https` address.
#[tauri::command]
pub(crate) fn console_link(window: Webview, url: &str) -> Result<(), String> {
    authorize(&window)?;
    files::browse(url)
}

/// The person closes the tab from its page.
#[tauri::command]
pub(crate) fn console_close(window: Webview) -> Result<(), &'static str> {
    authorize(&window)?;
    tabs::later(&window.app_handle().clone(), move |_| Projects::close_tab(&window));
    Ok(())
}
