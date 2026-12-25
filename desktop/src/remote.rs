//! `Connect over SSH…` of the start screen, and the tabs it opens.
//!
//! The start page shows one attempt at a time and gets its steps on one
//! channel. A page it opened has no command: a page of the app takes the
//! group's place when ssh ends, and its button is a navigation that this
//! module reads and refuses.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use collab::platform::paths::collab_home;
use collab::text::plain;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, Url, Webview};

use crate::address::saved::readable;
use crate::projects::Projects;
use crate::ssh::{Attempt, Code, Connection, Failure, Group, Host, Hosts, Prompt};
use crate::{address, tabs, transport, unsaved};

pub(crate) mod saved;

/// `Reconnect` goes here, in the app's own page and in the group's page (web/src/pages/live-page.ts).
const RECONNECT: &str = "collab-reconnect";
const LOST_PAGE: &str = "/lost.html";

/// A group's folder on a host.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub(crate) struct Place {
    host: String,
    folder: String,
}

impl Place {
    fn folder_name(&self) -> &str {
        self.folder.trim_end_matches('/').rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(&self.folder)
    }

    /// `name` is what the group's page calls its project. The host is always the saved one, whole and last.
    pub(crate) fn title(&self, name: Option<&str>) -> String {
        let folder = || plain(self.folder_name(), usize::MAX).replace('\n', " ");
        format!("{} — {}", name.map_or_else(folder, str::to_owned), self.host)
    }

    /// The folder's name, the host and the whole folder.
    #[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
    pub(crate) fn parts(&self) -> [&str; 3] {
        [self.folder_name(), &self.host, &self.folder]
    }
}

#[cfg(test)]
#[test]
fn the_ssh_title_keeps_a_folder_with_a_line_break_on_one_line() {
    let place = Place { host: "trial".to_owned(), folder: "/tmp/a\nb\u{202e}".to_owned() };
    assert_eq!(place.title(None), "a b — trial");
    assert_eq!(place.title(Some("Kite")), "Kite — trial");
    assert_eq!(place.folder_name(), "a\nb\u{202e}");
}

/// What the start page shows next. A question has the text of ssh, which is only data there.
#[derive(Clone, Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub(crate) enum Step {
    Secret {
        question: u64,
        text: String,
    },
    HostKey {
        question: u64,
        text: String,
    },
    Confirm {
        question: u64,
        text: String,
    },
    Groups {
        groups: Vec<Row>,
        more: u64,
    },
    Opened,
    /// `text` is the app's own and marks code with backticks. `detail` comes from ssh, the host or the system.
    Failed {
        text: String,
        detail: String,
    },
}

#[derive(Clone, Serialize)]
pub(crate) struct Row {
    id: String,
    folder: String,
    web: bool,
    connected: bool,
    why: Option<String>,
}

/// Has no `Debug`: it can be a password.
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Answer {
    YesNo(bool),
    Secret(String),
}

struct Dialog {
    number: u64,
    host: Host,
    attempt: Arc<Attempt>,
    steps: Channel<Step>,
    questions: HashMap<u64, Prompt>,
    asked: u64,
    connection: Option<(Connection, Vec<Group>)>,
}

struct Shown {
    place: Place,
    state: State,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Connected,
    /// ssh ended, and the page stays because it has unsaved text.
    Kept,
    /// The app's own page is there.
    Lost,
}

#[derive(Default)]
struct Inner {
    dialog: Option<Dialog>,
    windows: HashMap<String, Shown>,
    /// The last title of each window without its state. A page can name its project before its window is in `windows`.
    titles: HashMap<String, String>,
    /// The group that the start page connects to next.
    again: Option<Place>,
}

#[derive(Default)]
pub(crate) struct Remote(Mutex<Inner>);

/// The start page's part of this module. Without it the page offers no SSH.
#[derive(Serialize)]
pub(crate) struct List {
    places: Vec<RecentPlace>,
    again: Option<Place>,
}

#[derive(Serialize)]
struct RecentPlace {
    #[serde(flatten)]
    place: Place,
    waiting: usize,
}

pub(crate) fn list(app: &AppHandle) -> List {
    let remote = app.state::<Remote>();
    let places = readable("SSH hosts", saved::list)
        .into_iter()
        .map(|place| {
            let waiting = remote.window(app, &place).map_or(0, |page| crate::notices::Notifications::page_waiting(app, page.label()));
            RecentPlace { place, waiting }
        })
        .collect();
    List { places, again: remote.lock().again.take() }
}

pub(crate) fn open_windows(app: &AppHandle) -> Vec<(String, String, &'static str)> {
    let remote = app.state::<Remote>();
    let inner = remote.lock();
    let row = |(label, shown): (&String, &Shown)| {
        let status = if shown.state == State::Connected { "Connected" } else { "Disconnected" };
        (label.clone(), inner.title(label, &shown.place), status)
    };
    inner.windows.iter().map(row).collect()
}

/// The new title of a window whose page calls its project `name`. None after ssh ended: the last title stays.
pub(crate) fn named(app: &AppHandle, label: &str, place: &Place, name: Option<&str>) -> Option<String> {
    let remote = app.state::<Remote>();
    let mut inner = remote.lock();
    if inner.windows.get(label).is_some_and(|shown| shown.state != State::Connected) {
        return None;
    }
    let title = place.title(name);
    inner.titles.insert(label.to_owned(), title.clone());
    Some(title)
}

/// The connection of a page ends with it, and an attempt with the list.
pub(crate) fn closed(app: &AppHandle, label: &str) {
    let remote = app.state::<Remote>();
    {
        let mut inner = remote.lock();
        inner.windows.remove(label);
        inner.titles.remove(label);
    }
    if app.state::<Projects>().chooser(app).is_none() {
        remote.cancel(None);
    }
    if let Some(hosts) = app.try_state::<Hosts>() {
        hosts.closed(label);
    }
}

impl Inner {
    fn title(&self, label: &str, place: &Place) -> String {
        self.titles.get(label).cloned().unwrap_or_else(|| place.title(None))
    }
}

impl Remote {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the attempt `number`, or any. Its end is waited for without the lock.
    fn cancel(&self, number: Option<u64>) {
        let dialog = {
            let mut inner = self.lock();
            if number.is_some() && inner.dialog.as_ref().map(|dialog| dialog.number) != number {
                return;
            }
            inner.dialog.take()
        };
        if let Some(dialog) = dialog {
            dialog.attempt.cancel();
        }
    }

    /// A start page that loads knows no attempt.
    pub(crate) fn page_started(&self) {
        self.cancel(None);
    }

    /// Runs `change` on the attempt while it is the one that the start page shows.
    fn with<T>(&self, number: u64, change: impl FnOnce(&mut Dialog) -> T) -> Option<T> {
        self.lock().dialog.as_mut().filter(|dialog| dialog.number == number).map(change)
    }

    /// Takes the attempt for its last step. None when the person cancelled it.
    fn finish(&self, number: u64) -> Option<Dialog> {
        let mut inner = self.lock();
        inner.dialog.take_if(|dialog| dialog.number == number)
    }

    /// The window of a group that is still connected.
    fn window(&self, app: &AppHandle, place: &Place) -> Option<Webview> {
        let label = self.lock().windows.iter().find(|(_, shown)| shown.place == *place && shown.state == State::Connected)?.0.clone();
        tabs::page(app, &label)
    }

    /// The windows whose page is the app's own one for this group.
    fn lost(&self, app: &AppHandle, place: &Place) -> Vec<Webview> {
        let inner = self.lock();
        let labels = inner.windows.iter().filter(|(_, shown)| shown.place == *place && shown.state == State::Lost);
        labels.filter_map(|(label, _)| tabs::page(app, label)).collect()
    }
}

/// Bring the tab of a connected group to the front. False when there is none.
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
pub(crate) fn raise(app: &AppHandle, place: &Place, start: Option<Webview>) -> bool {
    let page = app.state::<Remote>().window(app, place);
    page.map(|page| tabs::raise_from(&page, start)).is_some()
}

/// `folder` names the group of a saved row, whose window can still be open.
#[tauri::command]
pub(crate) fn ssh_connect(window: Webview, host: String, folder: Option<String>, attempt: u64, steps: Channel<Step>) -> Result<(), String> {
    transport::recent_page(&window)?;
    let host = Host::parse(&host)?;
    let app = window.app_handle().clone();
    let remote = app.state::<Remote>();
    remote.cancel(None);
    if let Some(folder) = folder
        && let Some(open) = remote.window(&app, &Place { host: host.as_str().to_owned(), folder })
    {
        let _ = steps.send(Step::Opened);
        // The list closes, so not inside its own command.
        tabs::later(&app, move |_| tabs::raise_from(&open, Some(window)));
        return Ok(());
    }
    let process = app.state::<Hosts>().attempt();
    let (number, attempt) = (attempt, process.clone());
    remote.lock().dialog = Some(Dialog { number, host: host.clone(), attempt, steps: steps.clone(), questions: HashMap::new(), asked: 0, connection: None });
    let ui = app.clone();
    thread::spawn(move || {
        if let Err(failure) = connect(&ui, number, &host, &process, &steps) {
            fail(&ui, number, failure.text(host.as_str()));
        }
    });
    Ok(())
}

fn fail(app: &AppHandle, number: u64, text: Option<(String, String)>) {
    if let (Some(dialog), Some((text, detail))) = (app.state::<Remote>().finish(number), text) {
        let _ = dialog.steps.send(Step::Failed { text, detail });
    }
}

fn connect(app: &AppHandle, number: u64, host: &Host, attempt: &Arc<Attempt>, steps: &Channel<Step>) -> Result<(), Failure> {
    let ports = saved::ports(&collab_home()?, host.as_str()).unwrap_or_default();
    let (ui, asks) = (app.clone(), steps.clone());
    let ask = move |prompt: Prompt| {
        // A question that no one shows is dropped, which is a no.
        let step = ui.state::<Remote>().with(number, |dialog| {
            dialog.asked += 1;
            let question = dialog.asked;
            let step = match &prompt {
                Prompt::Secret { text, .. } => Step::Secret { question, text: text.clone() },
                Prompt::YesNo { text, .. } if text.contains("(yes/no") => Step::HostKey { question, text: text.clone() },
                Prompt::YesNo { text, .. } => Step::Confirm { question, text: text.clone() },
            };
            dialog.questions.insert(question, prompt);
            step
        });
        if let Some(step) = step {
            let _ = asks.send(step);
        }
    };
    let mut connection = app.state::<Hosts>().connect(host, &ports, attempt, ask)?;
    let groups = connection.groups()?;
    let rows = groups.rows.iter().map(|group| Row {
        id: group.id.clone(),
        folder: group.folder.clone(),
        web: group.web,
        connected: group.connected,
        why: group.why.clone(),
    });
    let step = Step::Groups { groups: rows.collect(), more: groups.more };
    if app.state::<Remote>().with(number, |dialog| dialog.connection = Some((connection, groups.rows))).is_some() {
        let _ = steps.send(step);
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn ssh_answer(window: Webview, attempt: u64, question: u64, answer: Answer) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    let prompt = window.state::<Remote>().with(attempt, |dialog| dialog.questions.remove(&question)).flatten();
    match (prompt, answer) {
        (Some(Prompt::Secret { answer, .. }), Answer::Secret(secret)) => answer.send(secret),
        (Some(Prompt::YesNo { answer, .. }), Answer::YesNo(yes)) => answer.send(yes),
        _ => return Err("SSH does not wait for this answer any more"),
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn ssh_cancel(window: Webview, attempt: u64) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    window.state::<Remote>().cancel(Some(attempt));
    Ok(())
}

/// Remove the record only: an open window of this group stays.
#[tauri::command]
pub(crate) fn ssh_remove(window: Webview, place: Place) -> Result<(), String> {
    transport::recent_page(&window)?;
    collab_home().and_then(|home| saved::remove(&home, &place)).map_err(|error| error.to_string())?;
    transport::recent_changed(window.app_handle());
    Ok(())
}

#[tauri::command]
pub(crate) fn ssh_open(window: Webview, attempt: u64, id: String) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    let (number, app) = (attempt, window.app_handle().clone());
    let taken = app.state::<Remote>().with(number, |dialog| {
        let host = dialog.host.clone();
        dialog.connection.take().map(|(connection, groups)| (host, connection, groups))
    });
    let (host, connection, groups) = taken.flatten().ok_or("The connection ended")?;
    let group = groups.into_iter().find(|group| group.id == id).ok_or("This group is not in the list")?;
    thread::spawn(move || {
        let place = Place { host: host.as_str().to_owned(), folder: group.folder };
        if let Err(text) = open(&app, number, connection, &group.id, place) {
            fail(&app, number, text);
        }
    });
    Ok(())
}

fn open(app: &AppHandle, number: u64, mut connection: Connection, id: &str, place: Place) -> Result<(), Option<(String, String)>> {
    let (remote, projects) = (app.state::<Remote>(), app.state::<Projects>());
    let detail = |error: String| Some((String::new(), error));
    let shown = |page: &Webview, dialog: &Dialog| {
        let _ = dialog.steps.send(Step::Opened);
        tabs::raise_from(page, projects.chooser(app));
    };
    if let Some(page) = remote.window(app, &place) {
        if let Some(dialog) = remote.finish(number) {
            shown(&page, &dialog);
        }
        return Ok(());
    }
    let code = connection.open(id).map_err(|failure| failure.text(&place.host))?;
    let home = Url::parse(&connection.origin()).map_err(|error| detail(error.to_string()))?;
    let site = address::Site { home: home.clone(), name: format!("{} · {}", place.host, place.folder_name()), ssh: Some(place.clone()), rule: goes };
    let window = address::load(app, site).map_err(detail)?;
    // The code goes to no page that the person does not want any more.
    let Some(dialog) = remote.finish(number) else {
        tabs::close(&window);
        return Ok(());
    };
    pair(&window, &home, &code);
    let (label, port) = (window.label().to_owned(), connection.port());
    let older = remote.lost(app, &place);
    remote.lock().windows.insert(label.clone(), Shown { place: place.clone(), state: State::Connected });
    let ui = app.clone();
    app.state::<Hosts>().hold(&label.clone(), connection, move || ended(&ui, &label));
    // The page is there, so a record that cannot be written must not fail the opening.
    if let Err(error) = collab_home().and_then(|home| saved::opened(&home, &place, port)) {
        eprintln!("Could not save an SSH host: {error}");
    }
    transport::recent_changed(app);
    shown(&window, &dialog);
    older.iter().for_each(tabs::close);
    Ok(())
}

/// Gives the page its code, once. A page of another origin gets none.
/// WebKit names a page finished before its modules ran, so the script waits for the page's own `load`.
fn pair(window: &Webview, home: &Url, code: &Code) {
    let origin = home.origin().ascii_serialization();
    if window.url().is_ok_and(|url| url.origin() == home.origin()) {
        let _ = window.eval(format!(
            "if (location.origin === '{origin}') {{
                const give = () => dispatchEvent(new CustomEvent('collab-pair', {{ detail: '{}' }}));
                document.readyState === 'complete' ? give() : addEventListener('load', give, {{ once: true }});
            }}",
            code.digits()
        ));
    }
}

/// `goes` stops only navigations. This policy stops what the page itself sends to its old port or runs from it.
const CUT: &str = "{
    const policy = document.createElement('meta');
    policy.httpEquiv = 'Content-Security-Policy';
    policy.content = \"default-src 'none'; style-src 'unsafe-inline'; img-src data: blob:; form-action 'none'\";
    document.head.append(policy);
}";
/// The page ends its own retries, and its editor offers `Reconnect` next to the text.
const KEEP: &str = "dispatchEvent(new Event('collab-lost'))";

/// The host's page has lost its forward. Another program can get the port, so nothing loads from it again.
fn ended(app: &AppHandle, label: &str) {
    let title = {
        let remote = app.state::<Remote>();
        let mut inner = remote.lock();
        let place = inner.windows.get_mut(label).map(|shown| {
            shown.state = State::Kept;
            shown.place.clone()
        });
        place.map(|place| inner.title(label, &place))
    };
    let (Some(title), Some(window)) = (title, tabs::page(app, label)) else { return };
    #[cfg(not(target_os = "linux"))]
    crate::notices::Notifications::projects_changed(app);
    let _ = window.eval(CUT);
    tabs::retitle(&window, &format!("{title} (Disconnected)"));
    tabs::remote_lost(&window);
    if unsaved::unsaved(vec![window.clone()]).is_empty() {
        lose(app, &window);
    } else {
        let _ = window.eval(KEEP);
    }
}

/// Puts the app's own page in the window.
fn lose(app: &AppHandle, window: &Webview) {
    let place = {
        let remote = app.state::<Remote>();
        let mut inner = remote.lock();
        let Some(shown) = inner.windows.get_mut(window.label()) else { return };
        shown.state = State::Lost;
        shown.place.clone()
    };
    // The person has answered already, so the page must not ask too.
    let _ = window.eval("window.__collabLeave()");
    let page = Url::parse_with_params(&format!("{}{LOST_PAGE}", transport::APP_ORIGIN), [("host", place.host), ("folder", place.folder)]);
    if let Err(error) = page.map_err(|error| error.to_string()).and_then(|page| window.navigate(page).map_err(|error| error.to_string())) {
        eprintln!("Could not show that an SSH connection ended: {error}");
    }
}

/// Where a window of this module may go after its ssh ended.
fn goes(app: &AppHandle, label: &str, url: &Url) -> Option<bool> {
    let (place, state) = {
        let remote = app.state::<Remote>();
        let inner = remote.lock();
        let shown = inner.windows.get(label).filter(|shown| shown.state != State::Connected)?;
        (shown.place.clone(), shown.state)
    };
    let own = transport::is_app(url, transport::APP_ORIGIN) && url.path() == LOST_PAGE;
    match state {
        // A kept page stays next to the new window, so its text can go there.
        _ if url.scheme() == RECONNECT => reconnect(app, place),
        State::Kept => ask(app, label),
        _ => {}
    }
    Some(own && state == State::Lost)
}

/// The page with unsaved text wants to load again.
fn ask(app: &AppHandle, label: &str) {
    if let Some(window) = tabs::page(app, label) {
        let ui = app.clone();
        unsaved::guard(app, label, vec![window.clone()], move || lose(&ui, &window));
    }
}

/// The start page does it: ssh can ask for the password again.
fn reconnect(app: &AppHandle, place: Place) {
    app.state::<Remote>().lock().again = Some(place);
    tabs::later(app, |app| {
        if let Err(error) = app.state::<Projects>().open(app, Ok(None)) {
            eprintln!("Could not open the Collab Projects tab: {error}");
        }
        transport::recent_changed(app);
    });
}
