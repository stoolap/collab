//! Each project that runs in Docker: its container, its tab and what the app
//! does with it now. One thread works on a project at a time, and no engine is
//! asked on the app thread.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::paths::{collab_home, project_id};
use collab::text::plain;
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, Url, Webview};

use super::container::{self, Found};
use super::engine::{self, Engine};
use super::folder::{Folder, Part};
use super::{LeftWorktree, Reason, Trouble, image, profile, saved};
use crate::address::saved::readable;
use crate::lifecycle::{self, DialogChoice};
use crate::notices::Notifications;
use crate::projects::Projects;
use crate::remote::{self, State};
use crate::ssh::{self, Attempt, Failure, Hosts};
use crate::{address, tabs, transport, unsaved};

/// What the container ends with after its repository got its first commit: a
/// new one can protect the repository.
const REOPEN: i32 = collab::app::Outcome::REOPEN;
/// How long a new group has to answer.
const FIRST_ANSWER: Duration = Duration::from_secs(20);
const ASK_AGAIN: Duration = Duration::from_millis(300);
/// How long a container has to end after its connection did.
const LAST_STEP: Duration = Duration::from_secs(3);
const WATCH: Duration = Duration::from_secs(1);
const FORCE: &str = "Collab will end this project’s container at once.";

#[derive(Default)]
pub(crate) struct Docker {
    inner: Mutex<Inner>,
    #[cfg(test)]
    trial: std::sync::OnceLock<(std::ffi::OsString, image::Fetch)>,
}

#[derive(Default)]
struct Inner {
    dialog: Option<Dialog>,
    /// By the project's id. A project is here while its container runs, starts or stops.
    held: HashMap<String, Held>,
    /// By the page's label.
    tabs: HashMap<String, Tab>,
    /// The last title of each page. A page can name its project before it is in `tabs`.
    names: HashMap<String, String>,
    /// Why a project ended or could not reopen, until its next start.
    troubles: HashMap<String, Trouble>,
    /// A stop did not confirm that the container is gone. A tab can end without that confirmation.
    stop_failures: HashMap<String, Trouble>,
    watched: bool,
    looked_at: bool,
}

/// The start that the Projects page shows.
struct Dialog {
    number: u64,
    work: Arc<Attempt>,
    steps: Channel<Step>,
}

struct Held {
    folder: Folder,
    phase: Phase,
    /// What the app does with it now. A cancel ends that, and forces a stop.
    work: Arc<Attempt>,
    /// Whoever has it is the only one that changes the container.
    turn: Arc<Mutex<()>>,
    parts: Arc<[Part]>,
    /// The part of the repository that the container can write now.
    replaced: Option<String>,
    /// This container took the place of one that ended with `REOPEN`.
    again: bool,
    force_asked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Starting,
    Running,
    Stopping,
}

struct Tab {
    project: String,
    folder: Folder,
    state: State,
    shows: Shows,
}

/// What the app's own page says in the place of the group's.
#[derive(Clone, Default)]
enum Shows {
    /// The container still runs.
    #[default]
    Lost,
    Starting,
    Stopped(String),
    Failed(String),
}

/// What the Projects page shows next.
#[derive(Clone, Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub(crate) enum Step {
    /// A line of the build, empty before the first one.
    Building {
        line: String,
    },
    Starting,
    Opened,
    Failed(Trouble),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Target {
    Folder(String),
    Project(String),
}

#[derive(Serialize)]
pub(crate) struct Row {
    project: String,
    name: String,
    path: String,
    /// None when it does not run.
    state: Option<Phase>,
    waiting: usize,
    replaced: Option<String>,
    trouble: Option<Trouble>,
    stop_failed: bool,
}

fn never() -> bool {
    false
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

fn title(name: &str) -> String {
    format!("{name} — Docker")
}

impl Inner {
    /// A `/rename` in the container names the project only while its tab is there.
    fn name(&self, project: &str, folder: &Folder) -> String {
        let named = self.tabs.iter().filter(|(_, tab)| tab.project == project).find_map(|(label, _)| self.names.get(label));
        named.cloned().unwrap_or_else(|| shown(folder))
    }

    fn connected(&self, project: &str) -> Option<String> {
        self.tabs.iter().find(|(_, tab)| tab.project == project && tab.state == State::Connected).map(|(label, _)| label.clone())
    }

    fn labels(&self, project: &str, state: State) -> Vec<String> {
        self.tabs.iter().filter(|(_, tab)| tab.project == project && tab.state == state).map(|(label, _)| label.clone()).collect()
    }
}

fn shown(folder: &Folder) -> String {
    plain(folder.name(), usize::MAX).replace('\n', " ")
}

impl Docker {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn use_trial(&self, path: std::ffi::OsString, fetch: image::Fetch) {
        assert!(self.trial.set((path, fetch)).is_ok());
    }

    /// Each operation asks again where the engine is.
    pub(super) fn engine(&self, stopped: &dyn Fn() -> bool) -> Result<Engine, Trouble> {
        let var = |name: &str| std::env::var_os(name);
        #[cfg(test)]
        if let Some((path, _)) = self.trial.get() {
            return engine::find(path, var, stopped);
        }
        engine::find(lifecycle::search_path(stopped).ok_or(Reason::Cancelled)?, var, stopped)
    }

    /// The engine, when it has this project.
    fn engine_of(&self, project: &str, stopped: &dyn Fn() -> bool) -> Result<Engine, Trouble> {
        let engine = self.engine(stopped)?;
        if container::is_here(&engine, project, stopped)? { Ok(engine) } else { Err(Reason::OtherEngine.into()) }
    }

    fn image(&self, engine: &Engine) -> Result<image::Image, Trouble> {
        #[cfg(test)]
        if let Some((_, fetch)) = self.trial.get() {
            return Ok(image::Image::release(engine, *fetch));
        }
        #[cfg(feature = "trial-docker-cli")]
        return image::Image::bundled(engine);
        #[cfg(not(feature = "trial-docker-cli"))]
        Ok(image::Image::release(engine, image::release))
    }

    fn pages(&self, app: &AppHandle, project: &str, state: State) -> Vec<Webview> {
        self.lock().labels(project, state).iter().filter_map(|label| tabs::page(app, label)).collect()
    }

    /// Ends the start `number`, or any, that the Projects page shows.
    pub(crate) fn cancel(&self, number: Option<u64>) {
        let dialog = self.lock().dialog.take_if(|dialog| number.is_none_or(|number| number == dialog.number));
        if let Some(dialog) = dialog {
            dialog.work.cancel();
        }
    }

    /// Takes the dialog for its last step. None when the person cancelled it.
    fn finish(&self, number: u64) -> Option<Dialog> {
        self.lock().dialog.take_if(|dialog| dialog.number == number)
    }
}

pub(super) fn start(app: &AppHandle, target: Target, number: u64, steps: Channel<Step>) {
    let docker = app.state::<Docker>();
    docker.cancel(None);
    let work = app.state::<Hosts>().attempt();
    docker.lock().dialog = Some(Dialog { number, work: work.clone(), steps: steps.clone() });
    let app = app.clone();
    thread::spawn(move || {
        let say = |step| _ = steps.send(step);
        if let Err(trouble) = open(&app, &target, Some(number), false, &work, &say)
            && app.state::<Docker>().finish(number).is_some()
        {
            say(Step::Failed(trouble));
        }
    });
}

/// Where `open` got.
enum Begun {
    /// The app may change the container.
    Ours(Arc<Mutex<()>>),
    /// The project is already in the tab with this label, or on its way there.
    Open(Option<String>),
}

/// Opens a project: connects to its running container, or starts a new one.
/// `number` is the one of the dialog; without it the project's tab shows how it goes.
fn open(app: &AppHandle, target: &Target, number: Option<u64>, restart: bool, work: &Arc<Attempt>, say: &dyn Fn(Step)) -> Result<(), Trouble> {
    let docker = app.state::<Docker>();
    let stopped = || work.cancelled();
    let failed = |error: std::io::Error| Reason::Folder.with(error.to_string());
    let engine = docker.engine(&stopped)?;
    let rows = collab_home().and_then(|home| saved::list(&home)).map_err(failed)?;
    let picked = match target {
        Target::Folder(path) => Some(Folder::picked(Path::new(path))?),
        Target::Project(_) => None,
    };
    let row = rows.into_iter().find(|row| match (target, &picked) {
        (Target::Project(project), _) => row.project == *project,
        (_, Some(folder)) => row.folder == folder.path(),
        _ => false,
    });
    let folder = picked.or_else(|| Folder::saved(&row.as_ref()?.folder)).ok_or_else(|| Reason::Folder.with("This project is no longer in the list."))?;
    let (port, made) = row.as_ref().map_or((None, None), |row| (row.port, row.made.clone()));
    let (project, fresh) = match row {
        Some(row) if container::is_here(&engine, &row.project, &stopped)? => (row.project, false),
        Some(_) => return Err(Reason::OtherEngine.into()),
        None => match container::kept(&engine, &folder, &stopped)? {
            Some(project) => (project, false),
            None => (ssh::random_name().map_err(failed)?, true),
        },
    };
    let turn = match begin(app, &project, &folder, restart, work)? {
        Begun::Ours(turn) => turn,
        Begun::Open(label) => {
            let answered = {
                let mut inner = docker.lock();
                label.as_ref().is_some_and(|label| inner.tabs.get(label).is_some_and(|tab| tab.state == State::Connected))
                    && inner.stop_failures.remove(&project).is_some()
            };
            if answered {
                transport::recent_changed(app);
            }
            let dialog = number.and_then(|number| docker.finish(number));
            arrive(app, label.and_then(|label| tabs::page(app, &label)), &project, dialog);
            return Ok(());
        }
    };
    let _turn = lock(&turn);
    let mut run = Run { app, engine, project, folder, port, made, fresh, used: None };
    run.start(number, restart, work, say).map_err(|trouble| run.settle(work, trouble))
}

/// Takes the project for a start with `work`.
fn begin(app: &AppHandle, project: &str, folder: &Folder, restart: bool, work: &Arc<Attempt>) -> Result<Begun, Trouble> {
    let begun = {
        let docker = app.state::<Docker>();
        let mut inner = docker.lock();
        let open = inner.connected(project);
        match inner.held.get_mut(project) {
            Some(held) if Arc::ptr_eq(&held.work, work) => return Ok(Begun::Ours(held.turn.clone())),
            Some(held) if held.phase == Phase::Stopping => return Err(Reason::Stop.with("The project is still stopping.")),
            Some(held) if held.phase == Phase::Starting || (open.is_some() && !restart) => {
                return Ok(Begun::Open(open.or_else(|| inner.labels(project, State::Lost).pop())));
            }
            Some(held) => {
                (held.phase, held.work, held.again) = (Phase::Starting, work.clone(), false);
                Begun::Ours(held.turn.clone())
            }
            None => {
                if !app.state::<Projects>().hold_container(project) {
                    return Err(Reason::Cancelled.into());
                }
                let held = Held::new(folder.clone(), Phase::Starting, work.clone());
                let turn = held.turn.clone();
                inner.held.insert(project.to_owned(), held);
                Begun::Ours(turn)
            }
        }
    };
    transport::recent_changed(app);
    Ok(begun)
}

impl Held {
    fn new(folder: Folder, phase: Phase, work: Arc<Attempt>) -> Self {
        Self { folder, phase, work, turn: Arc::default(), parts: Arc::new([]), replaced: None, again: false, force_asked: false }
    }
}

/// One start of a project, up to its tab.
struct Run<'a> {
    app: &'a AppHandle,
    engine: Engine,
    project: String,
    folder: Folder,
    port: Option<u16>,
    /// The file that Collab made in the repository.
    made: Option<Part>,
    /// It has no volume yet.
    fresh: bool,
    /// Whether the container that it connects to is one that it made. None before there is one.
    used: Option<bool>,
}

impl Run<'_> {
    fn start(&mut self, number: Option<u64>, restart: bool, work: &Arc<Attempt>, say: &dyn Fn(Step)) -> Result<(), Trouble> {
        let stopped = || work.cancelled();
        let docker = self.app.state::<Docker>();
        let found = self.container(restart, &docker, say, &stopped)?;
        let port = container::port(&self.engine, &found.id, &stopped)?;
        self.save(Some(port))?;

        let mut command = self.engine.command();
        // The full path: an agent can put another `collab` before it on PATH.
        command.args(["exec", "-i", &found.id, "/usr/local/bin/collab", "web", "remote"]);
        let mut connection = ssh::attach(&mut command, port, container::PORT, work).map_err(connected)?;
        let id = format!("{:016x}", project_id(Path::new(&self.folder.target())));
        let end = Instant::now() + FIRST_ANSWER;
        while !connection.groups(Some(&id)).map_err(connected)?.rows.iter().any(|group| group.id == id && group.web) {
            if Instant::now() >= end {
                return Err(Reason::StillStarting.into());
            }
            thread::sleep(ASK_AGAIN);
        }
        let code = connection.open(&id).map_err(connected)?;

        let home = Url::parse(&connection.origin()).map_err(|error| Reason::Run.with(error.to_string()))?;
        let name = shown(&self.folder);
        let titled = {
            let folder = name.clone();
            Box::new(move |app: &AppHandle, label: &str, name: Option<&str>| named(app, label, name.unwrap_or(&folder)))
        };
        let site = address::Site { home: home.clone(), name: format!("Docker · {name}"), title: Some((title(&name), titled)), rule: goes };
        let window = address::load(self.app, site).map_err(|error| Reason::Run.with(plain(&error, engine::DETAIL)))?;
        let label = window.label().to_owned();
        let dialog = {
            let mut inner = docker.lock();
            let dialog = inner.dialog.take_if(|dialog| Some(dialog.number) == number);
            let wanted = number.is_none() || dialog.is_some();
            let held = inner.held.get_mut(&self.project).filter(|held| wanted && held.phase == Phase::Starting && !work.cancelled());
            let Some(held) = held else {
                drop(inner);
                tabs::close(&window);
                return Err(Reason::Cancelled.into());
            };
            (held.phase, held.parts, held.replaced) = (Phase::Running, found.parts.into(), None);
            let tab = Tab { project: self.project.clone(), folder: self.folder.clone(), state: State::Connected, shows: Shows::Lost };
            inner.tabs.insert(label.clone(), tab);
            inner.names.entry(label.clone()).or_insert(name);
            inner.troubles.remove(&self.project);
            inner.stop_failures.remove(&self.project);
            dialog
        };
        remote::pair(&window, &home, &code);
        let ui = self.app.clone();
        self.app.state::<Hosts>().hold(&label.clone(), connection, move || ended(&ui, &label));
        protected(self.app, &self.project);
        watch(self.app);
        transport::recent_changed(self.app);
        arrive(self.app, Some(window), &self.project, dialog);
        Ok(())
    }

    /// The project's container of this version, new when none runs or its protection is lost.
    fn container(&mut self, restart: bool, docker: &Docker, say: &dyn Fn(Step), stopped: &dyn Fn() -> bool) -> Result<Found, Trouble> {
        let image = docker.image(&self.engine)?;
        let found = container::find(&self.engine, &self.project, stopped)?;
        let fits = |found: &Found| found.running && found.image == image.tag && !restart && container::replaced(&self.folder, &found.parts).is_none();
        if let Some(found) = found.filter(fits) {
            self.used = Some(false);
            say(Step::Starting);
            return Ok(found);
        }
        // Before anything is built or stopped.
        self.folder.check()?;
        Folder::picked(Path::new(self.folder.path()))?;
        image.ready(&self.engine, &|line| say(Step::Building { line }), stopped)?;
        say(Step::Starting);
        if self.fresh {
            container::begin(&self.engine, &self.project, &self.folder, stopped)?;
        }
        self.save(self.port)?;
        if let Some(made) = self.folder.prepare()? {
            self.made = Some(made);
            self.save(self.port)?;
        }
        container::run(&self.engine, &self.project, &self.folder, self.port, &image.tag, stopped)?;
        self.used = Some(true);
        let made = container::find(&self.engine, &self.project, stopped)?.ok_or_else(|| Reason::Run.with("run · the container is gone"))?;
        profile::check(&self.engine, &made.id, stopped)?;
        Ok(made)
    }

    fn save(&self, port: Option<u16>) -> Result<(), Trouble> {
        let saved = collab_home().and_then(|home| saved::opened(&home, &self.project, &self.folder, port, self.made.clone()));
        saved.map_err(|error| Reason::Folder.with(error.to_string()))
    }

    /// Leaves the project as it is after a failed start, and says why it failed.
    fn settle(&self, work: &Arc<Attempt>, mut trouble: Trouble) -> Trouble {
        let cancelled = trouble.reason == Reason::Cancelled;
        let mut found = container::find(&self.engine, &self.project, &never).ok().flatten();
        let ends = match (&found, self.used) {
            (Some(found), Some(_)) if !found.running => {
                if !cancelled {
                    trouble = Reason::Run.with(engine::parts(&["run", &how_it_ended(&self.engine, found)]));
                }
                true
            }
            // Someone else's start would meet the same trouble. One that only needs time gets it.
            (Some(_), Some(true)) => trouble.reason != Reason::StillStarting,
            _ => false,
        };
        if ends {
            found = None;
            report(container::stop(&self.engine, &self.project, &never));
        }
        if cancelled && self.fresh {
            report(container::delete_volume(&self.engine, &self.project, &never));
            self.made.iter().for_each(|made| self.folder.forget(made));
            report(collab_home().and_then(|home| saved::remove(&home, &self.project)).map_err(|error| Reason::Folder.with(error.to_string())));
        }
        rest(self.app, &self.project, found.filter(|found| found.running), Some(work));
        trouble
    }
}

/// The project runs on without a start of the app, or it does not run. With
/// `work` only when that is still what the app does with it.
fn rest(app: &AppHandle, project: &str, running: Option<Found>, work: Option<&Arc<Attempt>>) {
    let gone = {
        let docker = app.state::<Docker>();
        let mut inner = docker.lock();
        let Some(held) = inner.held.get_mut(project) else { return };
        if work.is_some_and(|work| !Arc::ptr_eq(work, &held.work)) {
            return;
        }
        if let Some(found) = running {
            (held.phase, held.parts, held.force_asked) = (Phase::Running, found.parts.into(), false);
            false
        } else {
            inner.held.remove(project);
            true
        }
    };
    if gone {
        protected(app, project);
        app.state::<Projects>().release_container(app, project);
    } else {
        watch(app);
        transport::recent_changed(app);
    }
}

fn report(result: Result<(), Trouble>) {
    if let Err(trouble) = result {
        eprintln!("Could not clean up after a Docker project: {}", trouble.detail);
    }
}

fn connected(failure: Failure) -> Trouble {
    match failure.text("the container") {
        Some((text, detail)) => Reason::Run.with(engine::parts(&["connect", &plain(&format!("{text}{detail}"), engine::DETAIL)])),
        None => Reason::Cancelled.into(),
    }
}

/// `exit 1 · the group's last words`
fn how_it_ended(engine: &Engine, found: &Found) -> String {
    engine::parts(&[&format!("exit {}", found.exit), &engine.last_error(&found.id).unwrap_or_default()])
}

/// Shows the project's page in the place of its lost tab. From the dialog, the list closes too.
fn arrive(app: &AppHandle, page: Option<Webview>, project: &str, dialog: Option<Dialog>) {
    let listed = dialog.is_some();
    if let Some(dialog) = dialog {
        let _ = dialog.steps.send(Step::Opened);
    }
    let Some(page) = page else { return };
    let project = project.to_owned();
    let ui = app.clone();
    let _ = app.run_on_main_thread(move || {
        let mut closes = ui.state::<Docker>().pages(&ui, &project, State::Lost);
        closes.retain(|lost| lost.label() != page.label());
        if listed {
            closes.extend(ui.state::<Projects>().chooser(&ui));
            tabs::raise_from(&page, (!closes.is_empty()).then(|| closes.remove(0)));
        } else {
            // The person can be in another tab.
            tabs::replace(&page, closes.pop());
        }
        closes.iter().for_each(tabs::close);
    });
}

/// The new title of a page that calls its project `name`. None after the connection ended: the last title stays.
fn named(app: &AppHandle, label: &str, name: &str) -> Option<String> {
    let docker = app.state::<Docker>();
    let mut inner = docker.lock();
    if inner.tabs.get(label).is_some_and(|tab| tab.state != State::Connected) {
        return None;
    }
    inner.names.insert(label.to_owned(), name.to_owned());
    drop(inner);
    transport::recent_changed(app);
    Some(title(name))
}

/// The page's connection ended by itself. The container says why.
fn ended(app: &AppHandle, label: &str) {
    let docker = app.state::<Docker>();
    let Some(window) = tabs::page(app, label) else { return };
    let (project, turn, name) = {
        let mut inner = docker.lock();
        let Some(tab) = inner.tabs.get(label) else { return };
        let project = tab.project.clone();
        let Some(held) = inner.held.get(&project).filter(|held| held.phase == Phase::Running) else {
            drop(inner);
            // A stop closes its tab itself.
            let _ = window.eval(remote::CUT);
            return;
        };
        let (turn, name) = (held.turn.clone(), inner.name(&project, &held.folder));
        if let Some(tab) = inner.tabs.get_mut(label) {
            tab.state = State::Kept;
        }
        (project, turn, name)
    };
    let leaves = remote::cut(&window, &title(&name));
    let runs = || docker.lock().held.get(&project).is_some_and(|held| held.phase == Phase::Running);
    let end = {
        let _turn = lock(&turn);
        if !runs() {
            return;
        }
        let end = last_step(&docker, &project);
        if !matches!(end, End::Runs | End::Again) {
            rest(app, &project, None, None);
        }
        end
    };
    let again = docker.lock().held.get(&project).is_some_and(|held| held.again);
    let shows = match end {
        End::Again if !again => {
            if leaves {
                lose(app, &window, Shows::Starting);
            }
            return reopen(app, &project, false, true);
        }
        End::Again => {
            // The second one in a row: a third would do the same.
            rest(app, &project, None, None);
            Shows::Stopped(format!("exit {REOPEN}"))
        }
        End::Runs => Shows::Lost,
        End::Closed => {
            if leaves {
                tabs::close(&window);
            }
            return;
        }
        End::Stopped(detail) => Shows::Stopped(detail),
    };
    if let Shows::Stopped(detail) = &shows {
        docker.lock().troubles.insert(project, Reason::Ended.with(detail.clone()));
        transport::recent_changed(app);
    }
    tabs::retitle(&window, &format!("{} (Disconnected)", title(&name)));
    if leaves {
        lose(app, &window, shows);
    } else if let Some(tab) = docker.lock().tabs.get_mut(label) {
        tab.shows = shows;
    }
}

enum End {
    /// Only the connection ended.
    Runs,
    Closed,
    Again,
    Stopped(String),
}

/// Reads how the container ended, and removes one that did.
fn last_step(docker: &Docker, project: &str) -> End {
    let limit = Instant::now() + LAST_STEP;
    let read = || {
        let engine = docker.engine_of(project, &never)?;
        loop {
            match container::find(&engine, project, &never)? {
                Some(found) if found.running && Instant::now() >= limit => return Ok(End::Runs),
                Some(found) if found.running => thread::sleep(ASK_AGAIN),
                Some(found) => {
                    let end = match found.exit {
                        0 => End::Closed,
                        REOPEN => End::Again,
                        _ => End::Stopped(how_it_ended(&engine, &found)),
                    };
                    report(container::remove(&engine, project, &never));
                    return Ok(end);
                }
                None => return Ok(End::Stopped("the container is gone".into())),
            }
        }
    };
    read().unwrap_or_else(|trouble: Trouble| End::Stopped(trouble.detail))
}

/// Puts the app's own page in the tab.
fn lose(app: &AppHandle, window: &Webview, shows: Shows) {
    let docker = app.state::<Docker>();
    let (name, folder) = {
        let mut inner = docker.lock();
        let Some(tab) = inner.tabs.get_mut(window.label()) else { return };
        (tab.state, tab.shows) = (State::Lost, shows.clone());
        let folder = tab.folder.path().to_owned();
        (inner.names.get(window.label()).cloned().unwrap_or_default(), folder)
    };
    let (state, detail) = match &shows {
        Shows::Lost => ("lost", ""),
        Shows::Starting => ("starting", ""),
        Shows::Stopped(detail) => ("stopped", detail.as_str()),
        Shows::Failed(detail) => ("failed", detail.as_str()),
    };
    remote::show_lost(window, &[("docker", state), ("name", &name), ("folder", &folder), ("detail", detail)]);
}

/// Opens the project in the place of its tab, without the dialog. `again` is for a container that asked for it.
fn reopen(app: &AppHandle, project: &str, restart: bool, again: bool) {
    let docker = app.state::<Docker>();
    let work = app.state::<Hosts>().attempt();
    {
        let folder = readable("Docker projects", saved::list).into_iter().find(|row| row.project == project).and_then(|row| Folder::saved(&row.folder));
        let mut inner = docker.lock();
        inner.troubles.remove(project);
        match (inner.held.get_mut(project), folder) {
            (Some(held), _) if held.phase == Phase::Running => (held.phase, held.work, held.again) = (Phase::Starting, work.clone(), again),
            (None, Some(folder)) if app.state::<Projects>().hold_container(project) => {
                inner.held.insert(project.to_owned(), Held { again, ..Held::new(folder, Phase::Starting, work.clone()) });
            }
            _ => return,
        }
    }
    transport::recent_changed(app);
    for window in docker.pages(app, project, State::Connected) {
        let label = window.label();
        // Its end is ours, so nobody asks why.
        app.state::<Hosts>().closed(label);
        let name = {
            let mut inner = docker.lock();
            if let Some(tab) = inner.tabs.get_mut(label) {
                tab.state = State::Kept;
            }
            inner.names.get(label).cloned().unwrap_or_default()
        };
        if remote::cut(&window, &title(&name)) {
            lose(app, &window, Shows::Starting);
        }
    }
    let show = |shows: &Shows| docker.pages(app, project, State::Lost).iter().for_each(|window| lose(app, window, shows.clone()));
    show(&Shows::Starting);
    if let Err(trouble) = open(app, &Target::Project(project.to_owned()), None, restart, &work, &|_| ()) {
        // `open` can fail before it takes the project.
        let runs = docker.engine(&never).and_then(|engine| container::find(&engine, project, &never)).ok().flatten().filter(|found| found.running);
        rest(app, project, runs, Some(&work));
        if trouble.reason != Reason::Cancelled {
            show(&Shows::Failed(trouble.detail.clone()));
            docker.lock().troubles.insert(project.to_owned(), trouble);
            transport::recent_changed(app);
        }
    }
}

/// Stops the project and starts it in a new container, in its tab.
pub(super) fn restart(app: &AppHandle, project: String) {
    let pages = app.state::<Docker>().pages(app, &project, State::Connected);
    let ui = app.clone();
    unsaved::guard(app, &project.clone(), pages, move || _ = thread::spawn(move || reopen(&ui, &project, true, false)));
}

/// Stops the project after the person agrees to lose unsaved text.
pub(super) fn ask_stop(app: &AppHandle, project: String) {
    let pages = app.state::<Docker>().pages(app, &project, State::Connected);
    let ui = app.clone();
    unsaved::guard(app, &project.clone(), pages, move || {
        let retry = {
            let docker = ui.state::<Docker>();
            let inner = docker.lock();
            inner.stop_failures.contains_key(&project) && !inner.held.contains_key(&project)
        };
        let folder = retry
            .then(|| readable("Docker projects", saved::list).into_iter().find(|row| row.project == project).and_then(|row| Folder::saved(&row.folder)))
            .flatten();
        stop(&ui, &project, folder);
    });
}

pub(crate) fn stop_all(app: &AppHandle) {
    let projects: Vec<_> = app.state::<Docker>().lock().held.keys().cloned().collect();
    projects.iter().for_each(|project| stop(app, project, None));
}

/// Stops the project. A repeated request does not force it.
fn stop(app: &AppHandle, project: &str, retry: Option<Folder>) {
    let docker = app.state::<Docker>();
    let force = app.state::<Hosts>().attempt();
    let (turn, start) = {
        let mut inner = docker.lock();
        if let Some(folder) = retry
            && inner.stop_failures.contains_key(project)
            && !inner.held.contains_key(project)
            && app.state::<Projects>().hold_container(project)
        {
            // The last engine query failed. Reserve the project again without opening its tab.
            inner.held.insert(project.to_owned(), Held::new(folder, Phase::Running, force.clone()));
        }
        let Some(held) = inner.held.get_mut(project).filter(|held| held.phase != Phase::Stopping) else { return };
        let start = (held.phase == Phase::Starting).then(|| held.work.clone());
        (held.phase, held.work, held.force_asked) = (Phase::Stopping, force.clone(), false);
        (held.turn.clone(), start)
    };
    if let Some(start) = start {
        start.cancel();
    }
    transport::recent_changed(app);
    let (app, project) = (app.clone(), project.to_owned());
    thread::spawn(move || {
        let _turn = lock(&turn);
        let docker = app.state::<Docker>();
        let gentle = docker.engine_of(&project, &|| force.cancelled()).and_then(|engine| container::stop(&engine, &project, &|| force.cancelled()));
        let result = match gentle {
            Err(trouble) if trouble.reason == Reason::Cancelled => {
                docker.engine_of(&project, &never).and_then(|engine| container::remove(&engine, &project, &never))
            }
            result => result,
        };
        stop_ended(&app, &project, result);
    });
}

fn stop_ended(app: &AppHandle, project: &str, result: Result<(), Trouble>) {
    let docker = app.state::<Docker>();
    let quitting = app.state::<Projects>().quitting();
    if let Err(trouble) = result {
        eprintln!("Could not stop a Docker project: {}", trouble.detail);
        let left = docker.engine_of(project, &never).and_then(|engine| container::find(&engine, project, &never));
        let running = left.ok().flatten().filter(|found| found.running);
        docker.lock().stop_failures.insert(project.to_owned(), trouble);
        if running.is_some() && !quitting {
            return rest(app, project, running, None);
        }
    } else {
        let mut inner = docker.lock();
        inner.stop_failures.remove(project);
        inner.troubles.remove(project);
    }
    let pages = [State::Connected, State::Lost].map(|state| docker.pages(app, project, state)).concat();
    rest(app, project, None, None);
    if !quitting {
        pages.iter().for_each(tabs::close);
    }
}

/// The person closes a tab. False when it is no tab of a running project.
pub(crate) fn close_tab(page: &Webview) -> bool {
    let app = page.app_handle();
    let found = {
        let docker = app.state::<Docker>();
        let inner = docker.lock();
        let tab = inner.tabs.get(page.label()).filter(|tab| tab.state != State::Kept);
        tab.and_then(|tab| Some((tab.project.clone(), inner.held.get(&tab.project)?.phase)))
    };
    let Some((project, phase)) = found else { return false };
    match phase {
        Phase::Starting => stop(app, &project, None),
        Phase::Stopping => request_force(app, Some(&project)),
        Phase::Running => {
            let projects = app.state::<Projects>();
            lifecycle::ask_close(page, &projects, keep, move |page, choice| finish_close(page, project, choice));
        }
    }
    true
}

/// The project goes on without its tab.
fn keep(page: &Webview) {
    let docker = page.state::<Docker>();
    let connected = docker.lock().tabs.get(page.label()).is_some_and(|tab| tab.state == State::Connected);
    if connected { tabs::hide(page) } else { tabs::close(page) }
}

fn finish_close(page: &Webview, project: String, choice: DialogChoice) {
    let app = page.app_handle();
    let projects = app.state::<Projects>();
    let runs = app.state::<Docker>().lock().held.get(&project).is_some_and(|held| held.phase == Phase::Running);
    if projects.finish_warning(page.label(), runs && choice == DialogChoice::KeepRunning) {
        keep(page);
    } else if runs && choice == DialogChoice::Stop && !projects.quitting() {
        ask_stop(app, project);
    }
}

/// Asks to end a container that still stops: the one of `project`, or any.
pub(crate) fn request_force(app: &AppHandle, project: Option<&str>) {
    let docker = app.state::<Docker>();
    let (project, name, label) = {
        let mut inner = docker.lock();
        if inner.held.values().any(|held| held.force_asked) {
            return;
        }
        let stops = |(id, held): &(&String, &Held)| held.phase == Phase::Stopping && project.is_none_or(|project| project == *id);
        let Some((id, name)) = inner.held.iter().find(stops).map(|(id, held)| (id.clone(), inner.name(id, &held.folder))) else { return };
        let label = inner.connected(&id);
        if let Some(held) = inner.held.get_mut(&id) {
            held.force_asked = true;
        }
        (id, name, label)
    };
    // One that goes on after a crash of the app has no tab.
    let page = label.and_then(|label| tabs::page(app, &label)).or_else(|| tabs::front(app)).or_else(|| tabs::pages(app).pop());
    let Some(page) = page else { return };
    let ui = app.clone();
    lifecycle::ask_force(&page, Some(name), FORCE, move |choice| {
        let work = {
            let docker = ui.state::<Docker>();
            let mut inner = docker.lock();
            let Some(held) = inner.held.get_mut(&project).filter(|held| held.phase == Phase::Stopping) else { return };
            held.force_asked = false;
            held.work.clone()
        };
        if choice == DialogChoice::Force {
            work.cancel();
        }
    });
}

/// A page is gone. Its container goes on, and an attempt ends with the list.
pub(crate) fn closed(app: &AppHandle, label: &str) {
    let docker = app.state::<Docker>();
    {
        let mut inner = docker.lock();
        inner.tabs.remove(label);
        inner.names.remove(label);
    }
    if app.state::<Projects>().chooser(app).is_none() {
        docker.cancel(None);
    }
}

/// Where a tab may go after its connection ended.
fn goes(app: &AppHandle, label: &str, url: &Url) -> Option<bool> {
    let (project, state) = {
        let docker = app.state::<Docker>();
        let inner = docker.lock();
        let tab = inner.tabs.get(label).filter(|tab| tab.state != State::Connected)?;
        (tab.project.clone(), tab.state)
    };
    let reconnect = || {
        let app = app.clone();
        thread::spawn(move || reopen(&app, &project, false, false));
    };
    Some(remote::leaves(app, label, url, state, reconnect, |app, window| {
        let shows = app.state::<Docker>().lock().tabs.get(window.label()).map(|tab| tab.shows.clone());
        lose(app, window, shows.unwrap_or_default());
    }))
}

/// Removes a stopped project from the list with its container, never its folder. `volume` deletes its sign-ins,
/// its history and the members' worktrees too. Returns the worktrees that git still names, when no git is here.
pub(super) fn remove(app: &AppHandle, project: &str, volume: bool) -> Result<Vec<LeftWorktree>, Trouble> {
    let docker = app.state::<Docker>();
    let failed = |error: std::io::Error| Reason::Folder.with(error.to_string());
    let home = collab_home().map_err(failed)?;
    let row = saved::list(&home).map_err(failed)?.into_iter().find(|row| row.project == project);
    let Some((folder, made)) = row.and_then(|row| Some((Folder::saved(&row.folder)?, row.made))) else { return Ok(Vec::new()) };
    {
        let inner = docker.lock();
        if let Some(trouble) = inner.stop_failures.get(project) {
            return Err(trouble.clone());
        }
        if inner.held.contains_key(project) {
            return Err(Reason::Stop.with("The project still runs."));
        }
    }
    let mut left = Vec::new();
    match docker.engine_of(project, &never) {
        Ok(engine) => {
            if container::find(&engine, project, &never)?.is_some_and(|found| found.running) {
                look(app);
                return Err(Reason::Stop.with("The project still runs."));
            }
            container::remove(&engine, project, &never)?;
            if volume {
                left = folder.drop_worktrees(engine.path()).map_err(failed)?;
                container::delete_volume(&engine, project, &never)?;
            }
            made.iter().for_each(|made| folder.forget(made));
        }
        // Another engine has it, and nothing here is touched.
        Err(trouble) if trouble.reason == Reason::OtherEngine && !volume => {}
        Err(trouble) => return Err(trouble),
    }
    saved::remove(&home, project).map_err(failed)?;
    docker.lock().troubles.remove(project);
    transport::recent_changed(app);
    Ok(left)
}

/// Asks the engine which projects run, also the ones that a crash of the app left.
pub(crate) fn look(app: &AppHandle) {
    if std::mem::replace(&mut app.state::<Docker>().lock().looked_at, true) {
        return;
    }
    let app = app.clone();
    thread::spawn(move || {
        look_at(&app, readable("Docker projects", saved::list));
        app.state::<Docker>().lock().looked_at = false;
    });
}

fn look_at(app: &AppHandle, rows: Vec<saved::Row>) {
    if rows.is_empty() || app.state::<Projects>().quitting() {
        return;
    }
    let docker = app.state::<Docker>();
    let Ok(engine) = docker.engine(&never) else { return };
    let Ok(states) = container::states(&engine, &never) else { return };
    for row in rows {
        let runs = states.get(&row.project).copied().unwrap_or(false);
        let (held, alone) = {
            let inner = docker.lock();
            let held = inner.held.get(&row.project);
            (held.is_some(), held.is_some_and(|held| held.phase == Phase::Running) && !inner.tabs.values().any(|tab| tab.project == row.project))
        };
        if runs && !held {
            let Ok(Some(found)) = container::find(&engine, &row.project, &never) else { continue };
            let Some(folder) = Folder::saved(&row.folder).filter(|_| found.running) else { continue };
            let mut inner = docker.lock();
            if !inner.held.contains_key(&row.project) && app.state::<Projects>().hold_container(&row.project) {
                let held = Held { parts: found.parts.into(), ..Held::new(folder, Phase::Running, app.state::<Hosts>().attempt()) };
                inner.held.insert(row.project, held);
                drop(inner);
                watch(app);
                transport::recent_changed(app);
            }
        } else if !runs && alone {
            rest(app, &row.project, None, None);
        }
    }
}

/// Looks once a second whether each running container still protects the repository.
fn watch(app: &AppHandle) {
    if std::mem::replace(&mut app.state::<Docker>().lock().watched, true) {
        return;
    }
    let app = app.clone();
    thread::spawn(move || {
        let docker = app.state::<Docker>();
        loop {
            thread::sleep(WATCH);
            let running: Vec<_> = {
                let mut inner = docker.lock();
                let running = inner.held.iter().filter(|(_, held)| held.phase == Phase::Running);
                let running: Vec<_> =
                    running.map(|(project, held)| (project.clone(), held.folder.clone(), held.parts.clone(), held.replaced.is_some())).collect();
                if running.is_empty() {
                    inner.watched = false;
                    return;
                }
                running
            };
            for (project, folder, parts, known) in running {
                // Never under the lock: a folder on a lost network disk does not answer.
                let Some(path) = (!known).then(|| container::replaced(&folder, &parts)).flatten() else { continue };
                let name = {
                    let mut inner = docker.lock();
                    let name = inner.name(&project, &folder);
                    let Some(held) = inner.held.get_mut(&project).filter(|held| held.phase == Phase::Running && Arc::ptr_eq(&held.parts, &parts)) else {
                        continue;
                    };
                    held.replaced = Some(path);
                    name
                };
                transport::recent_changed(&app);
                let ui = app.clone();
                let _ = app.run_on_main_thread(move || Notifications::unprotected(&ui, &project, &name));
            }
        }
    });
}

/// The project's notice about its protection goes away.
fn protected(app: &AppHandle, project: &str) {
    let (ui, project) = (app.clone(), project.to_owned());
    let _ = app.run_on_main_thread(move || Notifications::protected(&ui, &project));
}

pub(super) fn list(app: &AppHandle) -> Vec<Row> {
    let docker = app.state::<Docker>();
    let user = collab::platform::paths::user_home();
    let rows = readable("Docker projects", saved::list).into_iter().filter_map(|row| {
        let folder = Folder::saved(&row.folder)?;
        let (mut shown, label) = {
            let inner = docker.lock();
            let held = inner.held.get(&row.project);
            let stop_failure = inner.stop_failures.get(&row.project);
            let shown = Row {
                name: inner.name(&row.project, &folder),
                path: crate::recent::display_path(Path::new(folder.path()), user.as_deref()),
                state: held.map(|held| held.phase),
                waiting: 0,
                replaced: held.and_then(|held| held.replaced.clone()),
                trouble: stop_failure.or_else(|| inner.troubles.get(&row.project)).cloned(),
                stop_failed: stop_failure.is_some(),
                project: row.project,
            };
            let label = inner.connected(&shown.project);
            (shown, label)
        };
        shown.waiting = label.map_or(0, |label| Notifications::page_waiting(app, &label));
        Some(shown)
    });
    rows.collect()
}

pub(crate) fn open_windows(app: &AppHandle) -> Vec<(String, String, &'static str)> {
    let docker = app.state::<Docker>();
    let inner = docker.lock();
    let row = |(label, tab): (&String, &Tab)| {
        let status = match (tab.state, &tab.shows) {
            (State::Connected, _) => "Connected",
            (_, Shows::Starting) => "Starting",
            _ => "Disconnected",
        };
        (label.clone(), title(inner.names.get(label).map_or("", String::as_str)), status)
    };
    inner.tabs.iter().map(row).collect()
}
