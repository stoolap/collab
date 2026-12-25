//! `Connect over SSH…` of the start screen, and the tabs it opens.
//!
//! The start page shows one attempt at a time and gets its steps on one
//! channel. A page it opened has no command: a page of the app takes the
//! group's place when ssh ends, and its button is a navigation that this
//! module reads and refuses.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use collab::platform::paths::collab_home;
use collab::text::plain;
use serde::{Deserialize, Deserializer, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, Url, Webview};

use crate::address::saved::readable;
use crate::projects::Projects;
use crate::ssh::{Attempt, Code, Connection, Failure, Group, Groups, Host, Hosts, Missing, Prompt, Start, is_id};
use crate::{address, tabs, transport, unsaved};

pub(crate) mod saved;

/// `Reconnect` goes here, in the app's own page and in the group's page (web/src/pages/live-page.ts).
const RECONNECT: &str = "collab-reconnect";
const LOST_PAGE: &str = "/lost.html";

/// A group on a host.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub(crate) struct Place {
    host: String,
    /// The folder as text to show. Another group can have the same text.
    folder: String,
    /// The host's id of the group. None in a row that an older version saved.
    #[serde(default, deserialize_with = "id", skip_serializing_if = "Option::is_none")]
    id: Option<String>,
}

/// Another value than an id leaves the place without one.
fn id<'de, D: Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    let value = serde_json::Value::deserialize(value)?;
    Ok(value.as_str().filter(|id| is_id(id)).map(str::to_owned))
}

impl Place {
    fn of(host: &Host, group: &Group) -> Self {
        Self { host: host.as_str().to_owned(), folder: group.folder.clone(), id: Some(group.id.clone()) }
    }

    /// This group in the list of its host. A place without an id names one only while no other has its text.
    fn find<'a>(&self, groups: &'a [Group]) -> Option<&'a Group> {
        if let Some(id) = &self.id {
            return groups.iter().find(|group| group.id == *id);
        }
        let mut same = groups.iter().filter(|group| group.folder == self.folder);
        same.next().filter(|_| same.next().is_none())
    }

    fn folder_name(&self) -> &str {
        folder_name(&self.folder)
    }

    /// `name` is what the group's page calls its project. The host is always the saved one, whole and last.
    pub(crate) fn title(&self, name: Option<&str>) -> String {
        let folder = || plain(self.folder_name(), usize::MAX).replace('\n', " ");
        format!("{}{}", name.map_or_else(folder, str::to_owned), self.title_end())
    }

    fn title_end(&self) -> String {
        format!(" — {}", self.host)
    }

    /// Why this group cannot open, with the host's own words. None when it can, or when more than one has its text.
    fn missing(&self, groups: &Groups) -> Option<(Reason, Option<String>)> {
        if let Some(group) = self.find(&groups.rows) {
            return (!group.web).then(|| (Reason::NoWeb, group.why.clone()));
        }
        if self.id.is_none() && groups.rows.iter().any(|group| group.folder == self.folder) {
            return None;
        }
        let reason = match groups.missing {
            Some(Missing::NotRunning) => Reason::NotRunning,
            Some(Missing::NoAnswer) => Reason::NoAnswer,
            None if groups.more > 0 => Reason::NoRoom,
            None => Reason::Unknown,
        };
        Some((reason, None))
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
    let place = Place { host: "trial".to_owned(), folder: "/tmp/a\nb\u{202e}".to_owned(), id: None };
    assert_eq!(place.title(None), "a b — trial");
    assert_eq!(place.title(Some("Kite")), "Kite — trial");
    assert_eq!(place.folder_name(), "a\nb\u{202e}");
}

#[cfg(test)]
#[test]
fn a_place_finds_its_own_group_and_never_one_with_the_same_text() {
    let group = |id: char, folder: &str| Group { id: id.to_string().repeat(16), folder: folder.to_owned(), web: true, connected: false, why: None };
    let groups = [group('a', "/tmp/kite"), group('b', "/tmp/kite"), group('c', "/tmp/moss")];
    let host = Host::parse("trial").unwrap();
    assert_eq!(Place::of(&host, &groups[1]).find(&groups), Some(&groups[1]));
    assert_eq!(Place::of(&host, &groups[1]).find(&groups[..1]), None);
    let old = |folder: &str| Place { host: "trial".to_owned(), folder: folder.to_owned(), id: None };
    assert_eq!(old("/tmp/kite").find(&groups), None, "it cannot know which one");
    assert_eq!(old("/tmp/moss").find(&groups), Some(&groups[2]));
}

#[cfg(test)]
#[test]
fn a_place_that_cannot_open_has_its_reason() {
    let group = |id: char, web: bool| Group {
        id: id.to_string().repeat(16),
        folder: "/tmp/kite".to_owned(),
        web,
        connected: false,
        why: (!web).then(|| "No Web.".to_owned()),
    };
    let list = |rows: &[char], more, missing| Groups { rows: rows.iter().map(|id| group(*id, *id != 'n')).collect(), more, missing };
    let place = |id: Option<char>| Place { host: "trial".to_owned(), folder: "/tmp/kite".to_owned(), id: id.map(|id| id.to_string().repeat(16)) };
    let own = place(Some('a'));
    assert_eq!(own.missing(&list(&['a', 'b'], 0, None)), None);
    assert_eq!(own.missing(&list(&['b'], 0, Some(Missing::NotRunning))), Some((Reason::NotRunning, None)));
    assert_eq!(own.missing(&list(&['b'], 1, Some(Missing::NoAnswer))), Some((Reason::NoAnswer, None)));
    assert_eq!(own.missing(&list(&['b'], 1, None)), Some((Reason::NoRoom, None)));
    assert_eq!(own.missing(&list(&[], 0, None)), Some((Reason::Unknown, None)));
    assert_eq!(place(Some('n')).missing(&list(&['n'], 0, None)), Some((Reason::NoWeb, Some("No Web.".to_owned()))));
    // Without an id: the person picks from two that look the same.
    assert_eq!(place(None).missing(&list(&['a', 'b'], 0, None)), None);
    assert_eq!(place(None).missing(&list(&[], 0, None)), Some((Reason::Unknown, None)));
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
    /// The person picks one: none was wanted, or the wanted one is not there or has another window.
    Groups {
        groups: Vec<Row>,
        more: u64,
        missing: Option<NotThere>,
    },
    Folder {
        folder: String,
        empty: bool,
        error: Option<FolderError>,
        notice: Option<StartNotice>,
    },
    Starting {
        folder: String,
    },
    StartWaiting {
        groups: Vec<Row>,
        more: u64,
        name: String,
    },
    /// The wanted group is there.
    Opening,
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

impl From<&Group> for Row {
    fn from(group: &Group) -> Self {
        Self { id: group.id.clone(), folder: group.folder.clone(), web: group.web, connected: group.connected, why: group.why.clone() }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FolderError {
    Relative,
    NoSuchFolder,
    NotAFolder,
    CannotReadFolder,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum StartNotice {
    Failed { name: String, detail: String },
    OldHost,
}

/// The wanted group, which cannot open. The page has the words for each reason.
#[derive(Clone, Serialize)]
pub(crate) struct NotThere {
    /// As in the title of its tab.
    name: String,
    reason: Reason,
    /// The host's own words.
    why: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    NotRunning,
    NoAnswer,
    /// The host's list is full.
    NoRoom,
    /// An older host does not say it.
    Unknown,
    NoWeb,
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
    /// The group that it is for, if the person named one.
    wanted: Option<Place>,
    attempt: Arc<Attempt>,
    steps: Channel<Step>,
    questions: HashMap<u64, Prompt>,
    asked: u64,
    /// It is there while the person picks a group.
    connection: Option<(Connection, Groups)>,
    starting: Option<Starting>,
}

struct Starting {
    id: String,
    folder: String,
}

fn folder_name(folder: &str) -> &str {
    folder.trim_end_matches('/').rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(folder)
}

struct Shown {
    place: Place,
    state: State,
}

/// What a tab with a group's page shows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    Connected,
    /// The connection ended, and the page stays because it has unsaved text.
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
    /// The groups that wait for a `Reconnect`, in the order of the presses. The start page connects to one at
    /// a time, because ssh can ask for the password. They are only there while the start page is.
    again: VecDeque<Place>,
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
    // It waits there until its attempt starts, so a second list cannot lose it or start the next one.
    let inner = remote.lock();
    let again = if inner.dialog.is_none() { inner.again.front().cloned() } else { None };
    List { places, again }
}

/// The label, the title and the state of each tab over SSH or in Docker.
pub(crate) fn open_windows(app: &AppHandle) -> Vec<(String, String, &'static str)> {
    let remote = app.state::<Remote>();
    let inner = remote.lock();
    let row = |(label, shown): (&String, &Shown)| {
        let status = if shown.state == State::Connected { "Connected" } else { "Disconnected" };
        (label.clone(), inner.title(label, &shown.place), status)
    };
    #[cfg_attr(windows, expect(unused_mut, reason = "only Unix has the tabs of Docker projects"))]
    let mut rows: Vec<_> = inner.windows.iter().map(row).collect();
    #[cfg(unix)]
    rows.extend(crate::docker::open_windows(app));
    rows
}

/// The new title of a window whose page calls its project `name`. None after ssh ended: the last title stays.
fn named(app: &AppHandle, label: &str, place: &Place, name: Option<&str>) -> Option<String> {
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
        remote.lock().again.clear();
        remote.cancel(None);
    }
    #[cfg(unix)]
    crate::docker::closed(app, label);
    if let Some(hosts) = app.try_state::<Hosts>() {
        hosts.closed(label);
    }
}

impl Inner {
    fn title(&self, label: &str, place: &Place) -> String {
        self.titles.get(label).cloned().unwrap_or_else(|| place.title(None))
    }

    /// The project's name in the title of its tab, or the folder's name when it has no tab.
    fn name(&self, place: &Place) -> String {
        let tab = self.windows.iter().find(|(_, shown)| shown.place == *place);
        let mut name = tab.map_or_else(|| place.title(None), |(label, _)| self.title(label, place));
        if let Some(name_only) = name.strip_suffix(&place.title_end()) {
            name.truncate(name_only.len());
        }
        name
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

/// Shows the page of a group that has its connection, in the place of its lost tab, and closes the list.
/// While another group waits, the list stays in front and goes on with that one.
fn arrived(app: &AppHandle, page: &Webview, place: &Place, steps: &Channel<Step>) {
    let _ = steps.send(Step::Opened);
    let (page, place) = (page.clone(), place.clone());
    // `reconnect` runs on the main thread too, so no press comes between the look and the close.
    let _ = app.run_on_main_thread({
        let app = app.clone();
        move || {
            let remote = app.state::<Remote>();
            let more = {
                let inner = remote.lock();
                inner.dialog.is_some() || !inner.again.is_empty()
            };
            let mut closes = remote.lost(&app, &place);
            if more {
                tabs::replace(&page, closes.pop());
                transport::recent_changed(&app);
            } else {
                closes.extend(app.state::<Projects>().chooser(&app));
                tabs::raise_from(&page, (!closes.is_empty()).then(|| closes.remove(0)));
            }
            closes.iter().for_each(tabs::close);
        }
    });
}

/// Bring the tab of a connected group to the front. False when there is none.
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
pub(crate) fn raise(app: &AppHandle, place: &Place, start: Option<Webview>) -> bool {
    let page = app.state::<Remote>().window(app, place);
    page.map(|page| tabs::raise_from(&page, start)).is_some()
}

/// `wanted` is the group of a saved row, whose window can still be open, or with `again` the one of a lost tab.
#[tauri::command]
pub(crate) fn ssh_connect(window: Webview, host: String, wanted: Option<Place>, again: bool, attempt: u64, steps: Channel<Step>) -> Result<(), String> {
    transport::recent_page(&window)?;
    let host = Host::parse(&host)?;
    let wanted = wanted.map(|place| Place { host: host.as_str().to_owned(), ..place });
    let app = window.app_handle().clone();
    let remote = app.state::<Remote>();
    remote.cancel(None);
    remote.lock().again.retain(|waiting| Some(waiting) != wanted.as_ref());
    if let Some(place) = &wanted
        && let Some(open) = remote.window(&app, place)
    {
        let place = place.clone();
        // The list closes, so not inside its own command.
        tabs::later(&app, move |app| arrived(app, &open, &place, &steps));
        return Ok(());
    }
    let process = app.state::<Hosts>().attempt();
    remote.lock().dialog = Some(Dialog {
        number: attempt,
        host: host.clone(),
        wanted: wanted.clone(),
        attempt: process.clone(),
        steps: steps.clone(),
        questions: HashMap::new(),
        asked: 0,
        connection: None,
        starting: None,
    });
    let ui = app.clone();
    thread::spawn(move || {
        if let Err(text) = connect(&ui, attempt, &host, wanted.as_ref(), again, &process, &steps) {
            fail(&ui, attempt, text);
        }
    });
    Ok(())
}

/// The groups that wait would fail in the same way, one after the other, and hide this text.
fn fail(app: &AppHandle, number: u64, text: Option<(String, String)>) {
    let remote = app.state::<Remote>();
    if let (Some(dialog), Some((text, detail))) = (remote.finish(number), text) {
        remote.lock().again.clear();
        let _ = dialog.steps.send(Step::Failed { text, detail });
    }
}

/// Signs in, and opens the wanted group. Without one, or when another window has it, the person picks from the list.
fn connect(
    app: &AppHandle,
    number: u64,
    host: &Host,
    wanted: Option<&Place>,
    again: bool,
    attempt: &Arc<Attempt>,
    steps: &Channel<Step>,
) -> Result<(), Option<(String, String)>> {
    let id = wanted.and_then(|place| place.id.as_deref());
    let (connection, groups) = sign_in(app, number, host, id, attempt, steps).map_err(|failure| failure.text(host.as_str()))?;
    // After a lost connection the host can still count this app's own window.
    let group = wanted.and_then(|place| place.find(&groups.rows)).filter(|group| group.web && (again || !group.connected));
    if let Some(group) = group {
        let _ = steps.send(Step::Opening);
        return open(app, number, connection, &group.id, Place::of(host, group));
    }
    let missing = wanted.and_then(|place| {
        let (reason, why) = place.missing(&groups)?;
        Some(NotThere { name: app.state::<Remote>().lock().name(place), reason, why })
    });
    let step = if groups.rows.is_empty() && wanted.is_none() {
        Step::Folder { folder: String::new(), empty: true, error: None, notice: None }
    } else {
        groups_step(&groups, missing)
    };
    show_connected(app, number, connection, groups, step);
    Ok(())
}

fn sign_in(
    app: &AppHandle,
    number: u64,
    host: &Host,
    id: Option<&str>,
    attempt: &Arc<Attempt>,
    steps: &Channel<Step>,
) -> Result<(Connection, Groups), Failure> {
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
    let groups = connection.groups(id)?;
    Ok((connection, groups))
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
    let remote = window.state::<Remote>();
    remote.lock().again.clear();
    remote.cancel(Some(attempt));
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
    let group = groups.rows.into_iter().find(|group| group.id == id).ok_or("This group is not in the list")?;
    thread::spawn(move || {
        let place = Place::of(&host, &group);
        if let Err(text) = open(&app, number, connection, &group.id, place) {
            fail(&app, number, text);
        }
    });
    Ok(())
}

fn show_connected(app: &AppHandle, number: u64, connection: Connection, groups: Groups, step: Step) {
    if let Some(steps) = app.state::<Remote>().with(number, |dialog| {
        dialog.connection = Some((connection, groups));
        dialog.steps.clone()
    }) {
        let _ = steps.send(step);
    }
}

fn groups_step(groups: &Groups, missing: Option<NotThere>) -> Step {
    Step::Groups { groups: groups.rows.iter().map(Row::from).collect(), more: groups.more, missing }
}

fn folder_step(folder: String, error: Option<FolderError>, notice: Option<StartNotice>) -> Step {
    Step::Folder { folder, empty: false, error, notice }
}

fn start_failed(folder: String, detail: String) -> Step {
    let name = folder_name(&folder).to_owned();
    folder_step(folder, None, Some(StartNotice::Failed { name, detail }))
}

#[tauri::command]
pub(crate) fn ssh_start(window: Webview, attempt: u64, folder: String) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    let folder = folder.trim().to_owned();
    let valid = folder.starts_with('/') || folder.starts_with("~/");
    let app = window.app_handle().clone();
    let Some((mut connection, groups, host, steps)) = app
        .state::<Remote>()
        .with(attempt, |dialog| {
            let (connection, groups) = dialog.connection.take()?;
            dialog.starting = None;
            if valid {
                dialog.wanted = None;
            }
            Some((connection, groups, dialog.host.clone(), dialog.steps.clone()))
        })
        .flatten()
    else {
        return Err("The connection ended");
    };
    if !valid {
        let step = folder_step(folder, Some(FolderError::Relative), None);
        show_connected(&app, attempt, connection, groups, step);
        return Ok(());
    }
    let _ = steps.send(Step::Starting { folder: folder.clone() });
    thread::spawn(move || {
        let error = match connection.start(&folder) {
            Ok(Start::Ready(id)) => return open_started(&app, attempt, &host, connection, Starting { id, folder }),
            Ok(Start::Waiting(id)) => {
                let name = folder_name(&folder).to_owned();
                if app.state::<Remote>().with(attempt, |dialog| dialog.starting = Some(Starting { id, folder })).is_some() {
                    let step = Step::StartWaiting { groups: groups.rows.iter().map(Row::from).collect(), more: groups.more, name };
                    show_connected(&app, attempt, connection, groups, step);
                }
                return;
            }
            Ok(Start::NoSuchFolder) => FolderError::NoSuchFolder,
            Ok(Start::NotAFolder) => FolderError::NotAFolder,
            Ok(Start::CannotReadFolder) => FolderError::CannotReadFolder,
            Ok(Start::OldHost) => {
                let step = folder_step(folder, None, Some(StartNotice::OldHost));
                return show_connected(&app, attempt, connection, groups, step);
            }
            Ok(Start::Failed(detail)) => return show_connected(&app, attempt, connection, groups, start_failed(folder, detail)),
            Err(failure) => return fail(&app, attempt, failure.text(host.as_str())),
        };
        show_connected(&app, attempt, connection, groups, folder_step(folder, Some(error), None));
    });
    Ok(())
}

#[tauri::command]
pub(crate) fn ssh_start_retry(window: Webview, attempt: u64) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    let app = window.app_handle().clone();
    let Some((connection, host, starting, steps)) = app
        .state::<Remote>()
        .with(attempt, |dialog| {
            let starting = dialog.starting.take()?;
            let (connection, _) = dialog.connection.take()?;
            Some((connection, dialog.host.clone(), starting, dialog.steps.clone()))
        })
        .flatten()
    else {
        return Err("No group is starting on this connection");
    };
    let _ = steps.send(Step::Starting { folder: starting.folder.clone() });
    thread::spawn(move || open_started(&app, attempt, &host, connection, starting));
    Ok(())
}

fn open_started(app: &AppHandle, number: u64, host: &Host, mut connection: Connection, starting: Starting) {
    let groups = match connection.groups(Some(&starting.id)) {
        Ok(groups) => groups,
        Err(failure) => return fail(app, number, failure.text(host.as_str())),
    };
    let group = groups.rows.iter().find(|group| group.id == starting.id);
    if let Some(group) = group.filter(|group| group.web) {
        let place = Place::of(host, group);
        if group.connected {
            if !raise_open(app, number, &place) {
                // Opening would disconnect the other window. Let the person pick the warned row.
                let step = groups_step(&groups, None);
                show_connected(app, number, connection, groups, step);
            }
            return;
        }
        if let Some(steps) = app.state::<Remote>().with(number, |dialog| dialog.steps.clone()) {
            let _ = steps.send(Step::Opening);
            if let Err(text) = open(app, number, connection, &group.id, place) {
                fail(app, number, text);
            }
        }
    } else {
        let detail = group.and_then(|group| group.why.clone()).unwrap_or_default();
        show_connected(app, number, connection, groups, start_failed(starting.folder, detail));
    }
}

fn raise_open(app: &AppHandle, number: u64, place: &Place) -> bool {
    let remote = app.state::<Remote>();
    let Some(page) = remote.window(app, place) else { return false };
    if let Some(dialog) = remote.finish(number) {
        arrived(app, &page, place, &dialog.steps);
    }
    true
}

fn open(app: &AppHandle, number: u64, mut connection: Connection, id: &str, place: Place) -> Result<(), Option<(String, String)>> {
    let remote = app.state::<Remote>();
    let detail = |error: String| Some((String::new(), error));
    if raise_open(app, number, &place) {
        return Ok(());
    }
    let code = connection.open(id).map_err(|failure| failure.text(&place.host))?;
    let home = Url::parse(&connection.origin()).map_err(|error| detail(error.to_string()))?;
    let titled = {
        let place = place.clone();
        Box::new(move |app: &AppHandle, label: &str, name: Option<&str>| named(app, label, &place, name))
    };
    let name = format!("{} · {}", place.host, place.folder_name());
    let site = address::Site { home: home.clone(), name, title: Some((place.title(None), titled)), forwarded: true, rule: goes };
    let window = address::load(app, site).map_err(detail)?;
    // The code goes to no page that the person does not want any more.
    let Some(dialog) = remote.finish(number) else {
        tabs::close(&window);
        return Ok(());
    };
    pair(&window, &home, &code);
    let (label, port) = (window.label().to_owned(), connection.port());
    remote.lock().windows.insert(label.clone(), Shown { place: place.clone(), state: State::Connected });
    let ui = app.clone();
    app.state::<Hosts>().hold(&label.clone(), connection, move || ended(&ui, &label));
    // The page is there, so a record that cannot be written must not fail the opening.
    if let Err(error) = collab_home().and_then(|home| saved::opened(&home, &place, port)) {
        eprintln!("Could not save an SSH host: {error}");
    }
    transport::recent_changed(app);
    arrived(app, &window, &place, &dialog.steps);
    Ok(())
}

/// Gives the page its code, once. A page of another origin gets none.
/// WebKit names a page finished before its modules ran, so the script waits for the page's own `load`.
pub(crate) fn pair(window: &Webview, home: &Url, code: &Code) {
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
pub(crate) const CUT: &str = "{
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
    if cut(&window, &format!("{title} (Disconnected)")) {
        lose(app, &window);
    }
}

/// Cuts a page off from its ended connection. False when it stays there, because it has unsaved text.
/// It waits for the page, so not on the app thread.
pub(crate) fn cut(window: &Webview, title: &str) -> bool {
    #[cfg(not(target_os = "linux"))]
    crate::notices::Notifications::projects_changed(window.app_handle());
    let _ = window.eval(CUT);
    tabs::retitle(window, title);
    tabs::remote_lost(window);
    let leaves = unsaved::unsaved(vec![window.clone()]).is_empty();
    if !leaves {
        let _ = window.eval(KEEP);
    }
    leaves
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
    show_lost(window, &[("host", &place.host), ("folder", &place.folder)]);
}

/// The page reads what it says from `about`.
pub(crate) fn show_lost(window: &Webview, about: &[(&str, &str)]) {
    // The person has answered already, so the page must not ask too.
    let _ = window.eval("window.__collabLeave()");
    let page = Url::parse_with_params(&format!("{}{LOST_PAGE}", transport::APP_ORIGIN), about);
    if let Err(error) = page.map_err(|error| error.to_string()).and_then(|page| window.navigate(page).map_err(|error| error.to_string())) {
        eprintln!("Could not show that a connection ended: {error}");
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
    Some(leaves(app, label, url, state, || reconnect(app, place), lose))
}

/// Where a page may go after its connection ended. `lose` puts the app's own page there.
pub(crate) fn leaves(app: &AppHandle, label: &str, url: &Url, state: State, reconnect: impl FnOnce(), lose: fn(&AppHandle, &Webview)) -> bool {
    if url.scheme() == RECONNECT {
        // A kept page stays next to the new tab, so its text can go there.
        reconnect();
    } else if state == State::Kept
        && let Some(window) = tabs::page(app, label)
    {
        // The page with unsaved text wants to load again.
        let ui = app.clone();
        unsaved::guard(app, label, vec![window.clone()], move || lose(&ui, &window));
    }
    state == State::Lost && transport::is_app(url, transport::APP_ORIGIN) && url.path() == LOST_PAGE
}

/// The start page does it: ssh can ask for the password again. An attempt that runs goes on, and this group
/// comes after it. Only a list that waits for a choice gives way.
fn reconnect(app: &AppHandle, place: Place) {
    tabs::later(app, move |app| {
        let remote = app.state::<Remote>();
        let picks = remote.lock().dialog.as_ref().filter(|dialog| dialog.connection.is_some()).map(|dialog| dialog.number);
        if picks.is_some() {
            remote.cancel(picks);
        }
        {
            let mut inner = remote.lock();
            if !inner.again.contains(&place) && !inner.dialog.as_ref().is_some_and(|dialog| dialog.wanted.as_ref() == Some(&place)) {
                inner.again.push_back(place);
            }
        }
        if let Err(error) = app.state::<Projects>().open(app, Ok(None)) {
            eprintln!("Could not open the Collab Projects tab: {error}");
        }
        transport::recent_changed(app);
    });
}
