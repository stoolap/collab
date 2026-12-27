//! One project can keep running while its tab is closed.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use collab::app::{ProjectStatus, StatusEvent};
use collab::platform::ipc::project::{Kind, Parts};
use collab::platform::paths::Paths;
use collab::platform::proc;
use collab::platform::search_path::Search;
#[cfg(target_os = "linux")]
use gtk::prelude::*;
use tauri::{Manager, Url, Webview};

use crate::notices::Notifications;
#[cfg(all(test, target_os = "linux"))]
use crate::projects::resolve;
use crate::projects::{HideWarning, Projects};
use crate::recent::{Active, Status};
use crate::{tabs, transport, unsaved};

mod child;

#[cfg(all(test, target_os = "linux"))]
struct TestCli(PathBuf);

#[derive(Clone, Default)]
pub struct Lifecycle(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    phase: Phase,
    generation: u64,
    worker: Option<Arc<child::Signal>>,
    stopped: Option<String>,
    force_dialog: bool,
}

impl State {
    fn recent(&self, window: &Webview) -> Option<Active> {
        let waiting = match self.phase {
            Phase::Starting | Phase::Running => Notifications::waiting(window, self.generation),
            _ => 0,
        };
        let state = match self.phase {
            Phase::Starting => Status::Starting,
            Phase::Running => Status::Running,
            Phase::Stopping => Status::Stopping,
            Phase::Idle | Phase::Stopped => return None,
        };
        Some(Active { label: window.label().to_owned(), generation: self.generation, state, waiting })
    }

    fn matches_stop(&self, label: &str, expected: &Active) -> bool {
        label == expected.label
            && self.generation == expected.generation
            && matches!((self.phase, expected.state), (Phase::Starting, Status::Starting) | (Phase::Running, Status::Running))
    }

    fn begin_stop(&mut self) -> Result<Option<Arc<child::Signal>>, Phase> {
        match self.phase {
            Phase::Starting | Phase::Running => {
                self.phase = Phase::Stopping;
                Ok(self.worker.clone())
            }
            phase => Err(phase),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Starting,
    Running,
    Stopping,
    Stopped,
}

impl Lifecycle {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> Option<String> {
        self.lock().stopped.clone()
    }

    pub fn recent(&self, window: &Webview) -> Option<Active> {
        self.lock().recent(window)
    }

    #[cfg(all(test, target_os = "linux"))]
    fn is_running(&self) -> bool {
        self.lock().phase == Phase::Running
    }

    pub fn matches_stop(&self, label: &str, expected: &Active) -> bool {
        self.lock().matches_stop(label, expected)
    }

    pub fn stop_recent(&self, window: &Webview, expected: &Active) {
        let control = {
            let mut state = self.lock();
            if !state.matches_stop(window.label(), expected) {
                return;
            }
            state.begin_stop()
        };
        if let Ok(control) = control {
            signal_stop(window, control);
        }
    }

    pub fn accepts_notice(&self, generation: u64) -> bool {
        let state = self.lock();
        state.generation == generation && matches!(state.phase, Phase::Starting | Phase::Running)
    }

    /// Request a normal stop. A repeated request does not force the project to stop.
    pub fn stop(&self, window: &Webview) -> bool {
        let control = match self.lock().begin_stop() {
            Ok(control) => control,
            Err(phase) => return phase == Phase::Stopping,
        };
        signal_stop(window, control);
        true
    }

    /// The person closes the project's tab.
    pub fn request_close(&self, page: &Webview, projects: &Projects) {
        let phase = self.lock().phase;
        match phase {
            Phase::Idle | Phase::Stopped => close_page(page),
            Phase::Starting => {
                self.stop(page);
            }
            Phase::Running => self.ask_close(page, projects),
            Phase::Stopping => {
                self.request_force(page);
            }
        }
    }

    /// The page is gone, so its project ends without a question.
    pub fn abandon(&self) {
        let worker = {
            let mut state = self.lock();
            match state.begin_stop() {
                Ok(worker) => worker,
                Err(Phase::Stopping) => state.worker.clone(),
                Err(_) => None,
            }
        };
        if let Some(worker) = worker {
            worker.force();
        }
    }

    fn ask_close(&self, window: &Webview, projects: &Projects) {
        let generation = self.lock().generation;
        let lifecycle = self.clone();
        ask_close(window, projects, tabs::hide, move |window, choice| lifecycle.finish_close(window, generation, choice));
    }

    fn finish_close(&self, window: &Webview, generation: u64, choice: DialogChoice) {
        let projects = window.state::<Projects>();
        let state = self.lock();
        let active = state.generation == generation && matches!(state.phase, Phase::Starting | Phase::Running);
        if projects.finish_warning(window.label(), active && choice == DialogChoice::KeepRunning) {
            drop(state);
            tabs::hide(window);
        } else if active && choice == DialogChoice::Stop && !projects.quitting() {
            drop(state);
            let (lifecycle, target) = (self.clone(), window.clone());
            unsaved::guard(window.app_handle(), window.label(), vec![window.clone()], move || {
                let same = lifecycle.lock().generation == generation;
                if same {
                    lifecycle.stop(&target);
                }
            });
        }
    }

    pub(crate) fn request_force(&self, window: &Webview) -> bool {
        {
            let mut state = self.lock();
            if state.phase != Phase::Stopping || state.worker.is_none() {
                return false;
            }
            if state.force_dialog {
                return true;
            }
            state.force_dialog = true;
        }
        let lifecycle = self.clone();
        let project = window.try_state::<Projects>().and_then(|projects| projects.project_name(window.label()));
        ask_force(window, project, FORCE_MESSAGE, move |choice| {
            if let Some(worker) = lifecycle.finish_force_dialog(choice) {
                worker.force();
            }
        });
        true
    }

    fn finish_force_dialog(&self, choice: DialogChoice) -> Option<Arc<child::Signal>> {
        let mut state = self.lock();
        let open = std::mem::take(&mut state.force_dialog);
        if open && choice == DialogChoice::Force && state.phase == Phase::Stopping { state.worker.clone() } else { None }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub fn open(&self, window: &Webview, project: io::Result<Option<PathBuf>>) {
        self.open_paths(window, project.and_then(|project| project.as_deref().map(resolve).transpose()));
    }

    pub fn open_paths(&self, window: &Webview, project: io::Result<Option<Paths>>) {
        match project {
            Ok(Some(paths)) => {
                if window.try_state::<Projects>().is_none_or(|projects| projects.claim(window, &paths)) {
                    self.start(window, paths);
                } else {
                    close_page(window);
                }
            }
            Ok(None) => close_page(window),
            Err(error) => self.start_failed(window, error),
        }
    }

    fn start(&self, window: &Webview, paths: Paths) {
        self.lock().phase = Phase::Starting;
        transport::recent_changed(window.app_handle());
        let window = window.clone();
        let lifecycle = self.clone();
        let spawn = thread::Builder::new().name("collab-project".into()).spawn({
            let window = window.clone();
            move || {
                let result = lifecycle.run(&window, paths);
                lifecycle.finish(&window, result);
            }
        });
        if let Err(error) = spawn {
            self.start_failed(&window, error);
        }
    }

    fn start_failed(&self, window: &Webview, error: io::Error) {
        // The shell is already the initial page. Do not query the webview during setup.
        release_project(window);
        let mut state = self.lock();
        state.phase = Phase::Stopped;
        state.stopped = Some(error.to_string());
    }

    fn run(&self, window: &Webview, paths: Paths) -> io::Result<()> {
        let mut generation = 0;
        let mut page = "live.html".to_owned();
        loop {
            if !self.run_worker(window, &paths, &bundled_cli(window)?, &page, generation)? {
                return Ok(());
            }
            generation = {
                let mut state = self.lock();
                if state.phase == Phase::Stopping || window.try_state::<Projects>().is_some_and(|projects| projects.quitting()) {
                    return Ok(());
                }
                state.phase = Phase::Starting;
                state.worker = None;
                state.generation = state.generation.checked_add(1).ok_or_else(|| io::Error::other("No Collab page generations remain"))?;
                state.generation
            };
            retire_notices(window);
            transport::recent_changed(window.app_handle());
            transport::restart_page(window, generation)?;
            page = format!("live.html?generation={generation}");
        }
    }

    /// Run `start` again after each `wait` while the shell of a terminal starts.
    /// Nothing starts after a stop, also one that came during the wait.
    fn start_unless_stopped<T>(&self, mut start: impl FnMut() -> io::Result<T>, mut wait: impl FnMut()) -> io::Result<Option<T>> {
        while self.lock().phase != Phase::Stopping {
            match start() {
                Err(error) if proc::shell_starts(&error) => wait(),
                started => return started.map(Some),
            }
        }
        Ok(None)
    }

    fn run_worker(&self, window: &Webview, paths: &Paths, cli: &Path, page: &str, generation: u64) -> io::Result<bool> {
        let Some(path) = child::search_path(|| self.lock().phase == Phase::Stopping) else { return Ok(false) };
        if cfg!(target_os = "macos") {
            let access = crate::projects::check_folder_access(&paths.root);
            if self.lock().phase == Phase::Stopping {
                return Ok(false);
            }
            access?;
        }
        let start = || child::Worker::start(cli, &paths.root, path);
        let Some(mut worker) = self.start_unless_stopped(start, || thread::sleep(Duration::from_millis(5)))? else { return Ok(false) };
        transport::install_child(window, Some(worker.signal.out.clone()));
        {
            let mut state = self.lock();
            if state.phase == Phase::Stopping {
                worker.signal.stop();
            }
            state.worker = Some(worker.signal.clone());
        }
        if let Err(error) = navigate(window, page) {
            transport::install_child(window, None);
            return Err(error);
        }
        let mut parts = Parts::default();
        let result = worker.wait(|record| {
            match record.kind {
                Kind::StartupPending => {
                    let target = window.clone();
                    let lifecycle = self.clone();
                    window
                        .run_on_main_thread(move || {
                            if lifecycle.accepts_notice(generation) {
                                tabs::show(&target);
                            }
                        })
                        .map_err(io::Error::other)?;
                }
                Kind::Running => {
                    if let Err(error) = crate::recent::opened(paths) {
                        eprintln!("Could not save the recent Collab project: {error}");
                    }
                    let mut state = self.lock();
                    if state.phase != Phase::Stopping {
                        state.phase = Phase::Running;
                        transport::child_ready(window);
                    }
                    drop(state);
                    transport::recent_changed(window.app_handle());
                }
                Kind::Frame => {
                    let target = window.clone();
                    window.run_on_main_thread(move || transport::frame(&target, record)).map_err(io::Error::other)?;
                }
                Kind::PageEnded => transport::page_ended(window, record.page),
                Kind::Reply => crate::files::child_reply(window, &mut parts, record)?,
                Kind::FilesEnded => transport::file_event(window, record.body == [1]),
                Kind::Status => {
                    self.worker_notice(window, generation, StatusEvent::Changed, serde_json::from_slice(&record.body)?);
                }
                Kind::TaskFinished => {
                    let (id, title) = serde_json::from_slice(&record.body)?;
                    self.worker_notice(window, generation, StatusEvent::TaskFinished { id, title }, ProjectStatus::default());
                }
                Kind::Idle => {
                    let text = serde_json::from_slice(&record.body)?;
                    self.worker_notice(window, generation, StatusEvent::Idle { text }, ProjectStatus::default());
                }
                Kind::Outcome => {}
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "Unexpected project record")),
            }
            Ok(())
        });
        transport::install_child(window, None);
        result
    }

    fn worker_notice(&self, window: &Webview, generation: u64, event: StatusEvent, status: ProjectStatus) {
        let lifecycle = self.clone();
        let target = window.clone();
        let _ = window.run_on_main_thread(move || {
            let Some(projects) = target.try_state::<Projects>().filter(|_| lifecycle.accepts_notice(generation)) else { return };
            match event {
                StatusEvent::Changed => {
                    projects.rename(&target, status.name);
                    tabs::local_status(&target, !status.working.is_empty(), &status.waiting, &status.failures);
                }
                // These bring no status, so there is no name to read.
                StatusEvent::TaskFinished { .. } => tabs::task_finished(&target),
                StatusEvent::Idle { .. } => tabs::members_idle(&target),
            }
            if target.try_state::<Notifications>().is_some()
                && let Some(name) = projects.project_name(target.label())
            {
                let changed = event == StatusEvent::Changed;
                Notifications::change(&target, generation, &name, event, &status.waiting);
                if changed {
                    Notifications::message(&target, generation, &name, status.message.as_ref());
                }
            }
        });
    }

    fn finish(&self, window: &Webview, result: io::Result<()>) {
        transport::file_event(window, true);
        let (quitting, close) = {
            let mut state = self.lock();
            let quitting = window.try_state::<Projects>().is_some_and(|projects| projects.quitting());
            state.worker = None;
            state.force_dialog = false;
            let timed_out = result.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::TimedOut);
            let close = result.is_ok();
            if quitting
                && timed_out
                && let Err(error) = &result
            {
                eprintln!("{error}");
            }
            state.phase = Phase::Stopped;
            state.stopped = Some(match result {
                Ok(()) => "The project is no longer running.".into(),
                Err(error) => error.to_string(),
            });
            (quitting, close)
        };
        if quitting {
            transport::retire(window);
        }
        release_project(window);
        if !quitting {
            if close {
                close_page(window);
            } else {
                show_shell(window);
            }
        }
    }
}

fn release_project(window: &Webview) {
    retire_notices(window);
    if let Some(projects) = window.try_state::<Projects>() {
        projects.release(window);
    }
}

fn signal_stop(window: &Webview, worker: Option<Arc<child::Signal>>) {
    retire_notices(window);
    transport::recent_changed(window.app_handle());
    transport::file_event(window, true);
    if let Some(worker) = worker {
        worker.stop();
    }
}

/// The project's process ends or starts again: nothing works or waits in it.
fn retire_notices(window: &Webview) {
    tabs::reset_marks(window);
    if window.try_state::<Notifications>().is_some() {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || Notifications::retire(target.app_handle(), target.label()));
    }
}

fn close_page(window: &Webview) {
    transport::retire(window);
    tabs::close(window);
}

fn show_shell(window: &Webview) {
    let target = window.clone();
    if let Err(error) = window.run_on_main_thread(move || {
        if target.try_state::<Projects>().is_some_and(|projects| projects.quitting()) {
            return;
        }
        if target.url().is_ok_and(|url| url.path() != "/shell.html")
            && let Err(error) = navigate(&target, "shell.html")
        {
            eprintln!("Could not show why a Collab project stopped: {error}");
            close_page(&target);
            return;
        }
        tabs::show(&target);
    }) {
        eprintln!("Could not show the Collab project shell: {error}");
    }
}

const CLOSE_TITLE: &str = "Close project tab?";
const TAB_CLOSED: &str =
    "If you choose Keep running, members can keep working and using your plan or API credits. Open the project from the Projects list to return.";
pub(crate) const CLOSE_WINDOW_TITLE: &str = "Close Collab?";

pub(crate) fn window_closed(running: usize) -> String {
    let projects = if running == 1 { "1 project is running".to_owned() } else { format!("{running} projects are running") };
    format!("{projects}. If you choose Keep running, members can keep working and using your plan or API credits. Open Collab again to return.")
}

#[cfg(any(test, target_os = "macos"))]
pub(crate) const STOP_DETAIL: &str = "Collab will stop this project’s members and close its tab. Other projects keep running.";
const FORCE_TITLE: &str = "Force stop this project?";
const FORCE_MESSAGE: &str = "Collab will give this project up to five seconds to stop. It will then end the project and its child processes.";

/// Asks whether the running project of this tab goes on without it. `keep` takes the tab away.
pub(crate) fn ask_close(page: &Webview, projects: &Projects, keep: fn(&Webview), finish: impl FnOnce(&Webview, DialogChoice) + Send + 'static) {
    match projects.begin_hide(page.label()) {
        HideWarning::Accepted => keep(page),
        HideWarning::Open => {}
        HideWarning::Needed => {
            tabs::raise(page);
            let target = page.clone();
            close_dialog(page, CLOSE_TITLE, TAB_CLOSED, &[DialogChoice::KeepRunning, DialogChoice::Stop], move |choice| finish(&target, choice));
        }
    }
}

pub(crate) fn ask_force(page: &Webview, project: Option<String>, message: &str, finish: impl FnOnce(DialogChoice) + Send + 'static) {
    tabs::raise(page);
    let (title, message) =
        project.map_or_else(|| (FORCE_TITLE.to_owned(), message.to_owned()), |name| (format!("Force stop {name}?"), format!("Project: {name}\n\n{message}")));
    close_dialog(page, &title, &message, &[DialogChoice::Force], finish);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DialogChoice {
    Cancel,
    KeepRunning,
    Stop,
    StopAll,
    Force,
    Discard,
    CloseTerminal,
    Quit,
    #[cfg(any(test, not(target_os = "linux")))]
    Restart,
}

/// What ends every terminal at once, after `console::guard` asked.
pub(crate) enum Ending {
    Quit,
    #[cfg(any(test, not(target_os = "linux")))]
    Update,
}

impl DialogChoice {
    fn label(self) -> &'static str {
        match self {
            Self::Cancel => "Cancel",
            Self::KeepRunning => "Keep running",
            Self::Stop => "Stop project",
            Self::StopAll => "Stop projects",
            Self::Force => "Force stop",
            Self::Discard => "Discard changes",
            Self::CloseTerminal => "Close terminal",
            Self::Quit => "Quit",
            #[cfg(any(test, not(target_os = "linux")))]
            Self::Restart => "Restart",
        }
    }

    #[cfg(target_os = "linux")]
    fn response(self) -> gtk::ResponseType {
        match self {
            Self::Cancel => gtk::ResponseType::Cancel,
            Self::KeepRunning => gtk::ResponseType::Accept,
            _ => gtk::ResponseType::Reject,
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn close_dialog(window: &Webview, title: &str, message: &str, actions: &'static [DialogChoice], complete: impl FnOnce(DialogChoice) + 'static) {
    let Ok(parent) = window.window().gtk_window() else {
        complete(DialogChoice::Cancel);
        return;
    };
    let flags = gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT;
    let dialog = gtk::MessageDialog::new(Some(&parent), flags, gtk::MessageType::Question, gtk::ButtonsType::None, message);
    dialog.set_title(title);
    dialog.add_button(DialogChoice::Cancel.label(), gtk::ResponseType::Cancel);
    for action in actions {
        dialog.add_button(action.label(), action.response());
    }
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let complete = std::cell::RefCell::new(Some(complete));
    dialog.connect_response(move |dialog, response| {
        let complete = complete.borrow_mut().take();
        if let Some(complete) = complete {
            dialog.close();
            complete(actions.iter().copied().find(|choice| choice.response() == response).unwrap_or(DialogChoice::Cancel));
        }
    });
    dialog.show();
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn close_dialog(
    window: &Webview,
    title: &str,
    message: &str,
    actions: &'static [DialogChoice],
    complete: impl FnOnce(DialogChoice) + Send + 'static,
) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogResult};

    let app = window.app_handle().clone();
    let answer = move |result: MessageDialogResult| {
        let choice = pressed(actions, &result);
        let _ = app.run_on_main_thread(move || complete(choice));
    };
    let cancel = DialogChoice::Cancel.label().into();
    let buttons = match actions {
        [choice] if *choice != DialogChoice::Force => {
            // With Cancel first, Enter presses it on Windows and nothing on macOS. The plugin reports Esc and
            // the close box as the second button, so its library `rfd` is asked: it tells them from a press.
            let buttons = rfd::MessageButtons::OkCancelCustom(cancel, choice.label().into());
            let dialog = rfd::AsyncMessageDialog::new().set_level(rfd::MessageLevel::Warning).set_title(title).set_description(message);
            let shown = dialog.set_buttons(buttons).set_parent(&window.window()).show();
            std::thread::spawn(move || answer(tauri::async_runtime::block_on(shown).into()));
            return;
        }
        [first, second] => MessageDialogButtons::YesNoCancelCustom(first.label().into(), second.label().into(), cancel),
        [first] => MessageDialogButtons::OkCancelCustom(first.label().into(), cancel),
        _ => unreachable!(),
    };
    window.dialog().message(message).title(title).parent(&window.window()).buttons(buttons).show_with_result(answer);
}

#[test]
fn the_native_and_start_page_stop_questions_use_the_same_copy() {
    let html = include_str!("../pages/projects.html");
    assert!(html.contains(&format!("id=\"stop-detail\">{STOP_DETAIL}</p>")));
    for (value, choice) in [("cancel", DialogChoice::Cancel), ("stop", DialogChoice::Stop)] {
        let button = html.split_once(&format!("value=\"{value}\"")).unwrap().1;
        assert!(button.split_once('>').unwrap().1.starts_with(&format!("{}</button>", choice.label())));
    }
    assert!(include_str!("../pages/projects.js").contains("textContent = `Stop ${name}?`"));
}

#[test]
fn a_stop_confirmation_applies_only_to_its_original_running_project() {
    let mut state = State { phase: Phase::Running, generation: 7, ..State::default() };
    let expected = Active { label: "project-2".into(), generation: 7, state: Status::Running, waiting: 2 };
    assert!(state.matches_stop("project-2", &expected));
    assert!(!state.matches_stop("project-3", &expected));
    state.phase = Phase::Stopped;
    assert!(!state.matches_stop("project-2", &expected));
    state.phase = Phase::Running;
    state.generation += 1;
    assert!(!state.matches_stop("project-2", &expected));
}

#[cfg(not(target_os = "linux"))]
fn pressed(actions: &[DialogChoice], result: &tauri_plugin_dialog::MessageDialogResult) -> DialogChoice {
    let tauri_plugin_dialog::MessageDialogResult::Custom(label) = result else { return DialogChoice::Cancel };
    actions.iter().copied().find(|choice| choice.label() == label).unwrap_or(DialogChoice::Cancel)
}

fn navigate(window: &Webview, page: &str) -> io::Result<()> {
    let url = Url::parse(transport::APP_ORIGIN).and_then(|url| url.join(page)).map_err(io::Error::other)?;
    window.navigate(url).map_err(io::Error::other)
}

fn packaged_cli(bin: &Path, os: &str) -> io::Result<PathBuf> {
    let (dir, name) = match os {
        "linux" => (bin.join("../lib/collab-desktop"), "collab"),
        // the folder that the installer puts on PATH
        "windows" => (bin.join("bin"), "collab.exe"),
        _ => (bin.to_owned(), "collab"),
    };
    let missing = || {
        io::Error::new(
            io::ErrorKind::NotFound,
            "The Collab CLI is missing from this desktop package. Restart Collab; reinstall the app if the problem persists.",
        )
    };
    let package = dir.canonicalize().map_err(|_| missing())?;
    if os == "linux" && package != bin.parent().ok_or_else(missing)?.join("lib/collab-desktop") {
        return Err(missing());
    }
    let cli = package.join(name);
    if !cli.is_file() || cli.canonicalize().map_err(|_| missing())? != cli {
        return Err(missing());
    }
    Ok(cli)
}

fn bundled_cli(_window: &Webview) -> io::Result<PathBuf> {
    #[cfg(all(test, target_os = "linux"))]
    if let Some(cli) = _window.try_state::<TestCli>() {
        return Ok(cli.0.clone());
    }
    installed_cli()
}

pub(super) fn installed_cli() -> io::Result<PathBuf> {
    let exe = collab::platform::paths::exe()?.canonicalize()?;
    let bin = exe.parent().ok_or_else(|| io::Error::other("Could not locate the Collab desktop package"))?;
    packaged_cli(bin, std::env::consts::OS)
}

pub fn project_argument() -> io::Result<Option<PathBuf>> {
    project_in(std::env::args_os().skip(1))
}

fn project_in(mut args: impl Iterator<Item = std::ffi::OsString>) -> io::Result<Option<PathBuf>> {
    let project = match (args.next(), args.next()) {
        (_, Some(_)) => return Err(io::Error::other("Usage: collab-desktop [PROJECT]")),
        (project, None) => project.map(std::path::absolute).transpose()?,
    };
    // Windows looks for a library in the current folder too, and `portable-pty` asks for one by its name.
    // The app can start in any folder, also in a repository, so it goes to its own once it has the path.
    #[cfg(windows)]
    std::env::set_current_dir(std::env::current_exe()?.parent().ok_or_else(|| io::Error::other("Could not locate the Collab desktop package"))?)?;
    Ok(project)
}

pub fn prepare_runtime() -> io::Result<()> {
    collab::platform::proc::own_ui_children()
}

/// The PATH of every program that a project uses. None once `stopped`.
pub(crate) fn search_path(stopped: impl Fn() -> bool) -> Option<&'static std::ffi::OsStr> {
    child::search_path(stopped)
}

pub fn find_search_path(app: &tauri::AppHandle) -> io::Result<Search> {
    let app = app.clone();
    child::find_search_path(move |found, stopped| {
        if let Ok(cli) = installed_cli() {
            crate::terminal_cli::publish(&app, found, &cli, stopped);
        }
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(test)]
pub(crate) mod unit_tests;
