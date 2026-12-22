//! One project can keep running while its window is hidden.

use std::any::Any;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use collab::agents::Options;
use collab::app::{Control, FileEvent, Instance, InstanceScreen, NeedsDecision, ProjectStatus, StatusEvent};
use collab::platform::ipc::project::{Kind, Parts};
use collab::platform::paths::{Paths, person};
use collab::platform::search_path::Search;
use collab::runtime::hub::valid_name;
#[cfg(target_os = "linux")]
use gtk::prelude::*;
use tauri::{Manager, Url, WebviewWindow, WindowEvent};
#[cfg(all(test, target_os = "linux"))]
use tern_sdk::term::Terminal;

use crate::notices::Notifications;
#[cfg(all(test, target_os = "linux"))]
use crate::projects::resolve;
use crate::projects::{HideWarning, Projects};
use crate::recent::{Active, Status};
use crate::startup::{Answers, Question, View};
#[cfg(all(test, target_os = "linux"))]
use crate::terminal::Wake;
use crate::transport;

mod child;

const STACK: usize = 8 << 20;

#[cfg(all(test, target_os = "linux"))]
struct TestCli(PathBuf);

#[derive(Clone, Default)]
pub struct Lifecycle(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    phase: Phase,
    generation: u64,
    control: Option<Control>,
    worker: Option<Arc<child::Signal>>,
    pending: Option<Pending>,
    stopped: Option<View>,
    last_id: u64,
    force_dialog: bool,
    #[cfg(test)]
    before_wait: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(test)]
    before_restart: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(test)]
    fail_shell_show: bool,
}

impl State {
    fn recent(&self, window: &WebviewWindow) -> Option<Active> {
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

    fn target(&self) -> Option<Target> {
        self.worker.clone().map(Target::Worker).or_else(|| self.control.clone().map(Target::Embedded))
    }

    fn begin_stop(&mut self) -> Result<Option<Target>, Phase> {
        match self.phase {
            Phase::Starting | Phase::Running => {
                self.phase = Phase::Stopping;
                self.pending = None;
                Ok(self.target())
            }
            phase => Err(phase),
        }
    }
}

enum Target {
    Embedded(Control),
    Worker(Arc<child::Signal>),
}

impl Target {
    fn stop(self) {
        match self {
            Self::Embedded(control) => control.stop(),
            Self::Worker(signal) => signal.stop(),
        }
    }

    fn force_stop(self) {
        match self {
            Self::Embedded(control) => control.force_stop(),
            Self::Worker(signal) => signal.force(),
        }
    }
}

struct Pending {
    view: View,
    reply: Sender<&'static str>,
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

enum End {
    Close,
    Restart,
}

impl Lifecycle {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn view(&self) -> Option<View> {
        let state = self.lock();
        state.pending.as_ref().map(|pending| pending.view.clone()).or_else(|| state.stopped.clone())
    }

    pub fn answer(&self, id: u64, code: &str) -> Result<(), &'static str> {
        let mut state = self.lock();
        let pending = state.pending.as_ref().filter(|pending| pending.view.id == id).ok_or("This startup decision is no longer active")?;
        let choice = pending.view.choices.iter().find(|choice| choice.code == code).ok_or("Unknown startup choice")?.code;
        let pending = state.pending.take().ok_or("This startup decision is no longer active")?;
        pending.reply.send(choice).map_err(|_| "Collab stopped asking for a startup choice")
    }

    #[cfg(all(test, target_os = "linux"))]
    pub fn attach(&self, terminal: Box<dyn Terminal + Send>, wake: Wake) -> bool {
        let state = self.lock();
        matches!(state.phase, Phase::Running | Phase::Stopping) && state.control.as_ref().is_some_and(|control| control.attach(terminal, wake))
    }

    pub fn recent(&self, window: &WebviewWindow) -> Option<Active> {
        self.lock().recent(window)
    }

    #[cfg(all(test, target_os = "linux"))]
    fn is_running(&self) -> bool {
        self.lock().phase == Phase::Running
    }

    pub fn stop_recent(&self, window: &WebviewWindow, expected: &Active) {
        let control = {
            let mut state = self.lock();
            if state.recent(window).as_ref() != Some(expected) {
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
    pub fn stop(&self, window: &WebviewWindow) -> bool {
        let control = match self.lock().begin_stop() {
            Ok(control) => control,
            Err(phase) => return phase == Phase::Stopping,
        };
        signal_stop(window, control);
        true
    }

    fn request_close(&self, window: &WebviewWindow, projects: &Projects) {
        let generation = self.lock().generation;
        match projects.begin_hide(window.label()) {
            HideWarning::Accepted => hide(window, projects),
            HideWarning::Open => {}
            HideWarning::Needed => {
                let target = window.clone();
                let lifecycle = self.clone();
                close_dialog(window, CLOSE_TITLE, WINDOW_CLOSED, &[DialogChoice::KeepRunning, DialogChoice::Stop], move |choice| {
                    lifecycle.finish_close(&target, generation, choice);
                });
            }
        }
    }

    fn finish_close(&self, window: &WebviewWindow, generation: u64, choice: DialogChoice) {
        let projects = window.state::<Projects>();
        let mut state = self.lock();
        let active = state.generation == generation && matches!(state.phase, Phase::Starting | Phase::Running);
        if projects.finish_warning(window.label(), active && choice == DialogChoice::KeepRunning) {
            drop(state);
            hide(window, &projects);
        } else if active && choice == DialogChoice::Stop && !projects.quitting() {
            let stop = state.begin_stop();
            drop(state);
            if let Ok(control) = stop {
                signal_stop(window, control);
            }
        }
    }

    pub(crate) fn request_force(&self, window: &WebviewWindow) -> bool {
        {
            let mut state = self.lock();
            if state.phase != Phase::Stopping || state.stopped.is_some() || state.target().is_none() {
                return false;
            }
            if state.force_dialog {
                return true;
            }
            state.force_dialog = true;
        }
        if let Some(projects) = window.try_state::<Projects>()
            && let Err(error) = projects.show_if_hidden(window)
        {
            eprintln!("Could not show the Collab project window: {error}");
        }
        let lifecycle = self.clone();
        let project = window.try_state::<Projects>().and_then(|projects| projects.project_name(window.label()));
        let (title, message) = project.map_or_else(
            || (FORCE_TITLE.to_owned(), FORCE_MESSAGE.to_owned()),
            |name| (format!("Force stop {name}?"), format!("Project: {name}\n\n{FORCE_MESSAGE}")),
        );
        close_dialog(window, &title, &message, &[DialogChoice::Force], move |choice| {
            if let Some(control) = lifecycle.finish_force_dialog(choice) {
                control.force_stop();
            }
        });
        true
    }

    fn finish_force_dialog(&self, choice: DialogChoice) -> Option<Target> {
        let mut state = self.lock();
        let open = std::mem::take(&mut state.force_dialog);
        if open && choice == DialogChoice::Force && state.phase == Phase::Stopping && state.stopped.is_none() { state.target() } else { None }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub fn open(&self, window: &WebviewWindow, project: io::Result<Option<PathBuf>>) {
        self.open_paths(window, project.and_then(|project| project.as_deref().map(resolve).transpose()));
    }

    pub fn open_paths(&self, window: &WebviewWindow, project: io::Result<Option<Paths>>) {
        let lifecycle = self.clone();
        let closing_window = window.clone();
        window.on_window_event(move |event| {
            let process = transport::workspace(&closing_window).is_some_and(|workspace| workspace.process);
            if let WindowEvent::CloseRequested { api, .. } = event {
                let phase = lifecycle.lock().phase;
                match phase {
                    Phase::Idle | Phase::Stopped => transport::retire(&closing_window),
                    Phase::Starting if process => {
                        api.prevent_close();
                        lifecycle.stop(&closing_window);
                    }
                    Phase::Starting | Phase::Running => {
                        api.prevent_close();
                        if let Some(projects) = closing_window.try_state::<Projects>() {
                            lifecycle.request_close(&closing_window, &projects);
                        }
                    }
                    Phase::Stopping => {
                        api.prevent_close();
                        lifecycle.request_force(&closing_window);
                    }
                }
            }
            if matches!(event, WindowEvent::Destroyed) {
                let target = {
                    let mut state = lifecycle.lock();
                    match state.begin_stop() {
                        Ok(target) => target,
                        Err(Phase::Stopping) => state.target(),
                        Err(_) => None,
                    }
                };
                if let Some(target) = target {
                    target.force_stop();
                }
            }
        });

        self.open_project(window, project);
    }

    fn open_project(&self, window: &WebviewWindow, choice: io::Result<Option<Paths>>) {
        match choice {
            Ok(Some(paths)) => {
                if window.try_state::<Projects>().is_none_or(|projects| projects.claim(window, &paths)) {
                    self.start(window, paths);
                } else {
                    close_window(window);
                }
            }
            Ok(None) => close_window(window),
            Err(error) => self.start_failed(window, error),
        }
    }

    fn start(&self, window: &WebviewWindow, paths: Paths) {
        self.lock().phase = Phase::Starting;
        transport::recent_changed(window.app_handle());
        let window = window.clone();
        let lifecycle = self.clone();
        let spawn = thread::Builder::new().name("collab-runtime".into()).stack_size(STACK).spawn({
            let window = window.clone();
            move || {
                let result = guarded(|| lifecycle.run(&window, paths));
                lifecycle.finish(&window, result);
            }
        });
        if let Err(error) = spawn {
            self.start_failed(&window, error);
        }
    }

    fn start_failed(&self, window: &WebviewWindow, error: io::Error) {
        // The shell is already the initial page. Do not query the webview during setup.
        release_project(window);
        let mut state = self.lock();
        state.phase = Phase::Stopped;
        state.stopped = Some(View::stopped(error.to_string()));
    }

    fn run(&self, window: &WebviewWindow, paths: Paths) -> io::Result<()> {
        let process = transport::workspace(window).is_some_and(|workspace| workspace.process);
        let mut generation = 0;
        let mut page = "live.html".to_owned();
        loop {
            let end = if process {
                self.run_worker(window, &paths, &bundled_cli(window)?, &page, generation)?
            } else if cfg!(test) {
                self.run_once(window, &paths, &page, generation)?
            } else {
                return Err(io::Error::other("The project has no desktop process connection"));
            };
            if matches!(end, End::Close) {
                return Ok(());
            }
            generation = {
                let mut state = self.lock();
                if state.phase == Phase::Stopping || window.try_state::<Projects>().is_some_and(|projects| projects.quitting()) {
                    return Ok(());
                }
                state.phase = Phase::Starting;
                state.control = None;
                state.worker = None;
                state.generation = state.generation.checked_add(1).ok_or_else(|| io::Error::other("No Collab page generations remain"))?;
                state.generation
            };
            retire_notices(window);
            transport::recent_changed(window.app_handle());
            transport::restart_page(window, generation)?;
            if !process {
                navigate(window, "shell.html")?;
            }
            #[cfg(test)]
            {
                let before_restart = self.lock().before_restart.take();
                if let Some(before_restart) = before_restart {
                    before_restart();
                }
            }
            page = format!("live.html?generation={generation}");
        }
    }

    fn run_worker(&self, window: &WebviewWindow, paths: &Paths, cli: &Path, page: &str, generation: u64) -> io::Result<End> {
        let Some(path) = child::search_path(|| self.lock().phase == Phase::Stopping) else { return Ok(End::Close) };
        let mut worker = child::Worker::start(cli, &paths.root, path)?;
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
        let name = paths.root.file_name().unwrap_or(paths.root.as_os_str()).to_string_lossy();
        let result = worker.wait(|record| {
            match record.kind {
                Kind::StartupPending => {
                    let target = window.clone();
                    let lifecycle = self.clone();
                    window
                        .run_on_main_thread(move || {
                            if lifecycle.accepts_notice(generation)
                                && let Some(projects) = target.try_state::<Projects>()
                                && let Err(error) = projects.show_if_hidden(&target)
                            {
                                eprintln!("Could not show the Collab startup page: {error}");
                                lifecycle.stop(&target);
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
                Kind::FilesEnded => transport::file_event(window, if record.body == [1] { FileEvent::Close } else { FileEvent::Cancel }),
                Kind::Status => {
                    let status: ProjectStatus = serde_json::from_slice(&record.body)?;
                    self.worker_notice(window, generation, &name, StatusEvent::Changed, status);
                }
                Kind::TaskFinished => {
                    let (id, title) = serde_json::from_slice(&record.body)?;
                    self.worker_notice(window, generation, &name, StatusEvent::TaskFinished { id, title }, ProjectStatus::default());
                }
                Kind::Outcome => {}
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "Unexpected project record")),
            }
            Ok(())
        });
        transport::install_child(window, None);
        result.map(|restart| if restart { End::Restart } else { End::Close })
    }

    fn worker_notice(&self, window: &WebviewWindow, generation: u64, name: &str, event: StatusEvent, status: ProjectStatus) {
        if window.try_state::<Notifications>().is_some() {
            let lifecycle = self.clone();
            let target = window.clone();
            let name = name.to_owned();
            let _ = window.run_on_main_thread(move || {
                if lifecycle.accepts_notice(generation) {
                    Notifications::change(&target, generation, &name, event, &status.waiting);
                }
            });
        }
    }

    fn run_once(&self, window: &WebviewWindow, paths: &Paths, page: &str, generation: u64) -> io::Result<End> {
        let names = paths.members();
        if let Some(name) = names.iter().find(|name| !valid_name(name)) {
            return Err(io::Error::other(format!("Invalid member name: {name}")));
        }
        let human = person();
        if names.contains(&human) {
            return Err(io::Error::other(format!("A member cannot be named {human}: that is you")));
        }
        let setup = !paths.has_group();
        let mut answers = Answers::default();
        loop {
            let opts = Options { model: None, permission_mode: None, human: human.clone(), resume: Vec::new(), name: None, hub: None };
            let notice = window.clone();
            let prepared = Instance::prepare(paths.clone(), names.clone(), opts, setup).with_local_files(move |event| transport::file_event(&notice, event));
            let prepared = if window.try_state::<Notifications>().is_some() {
                let runtime = Arc::downgrade(&self.0);
                let window = window.clone();
                let name = paths.root.file_name().map_or_else(|| "Project".into(), |name| name.to_string_lossy().into_owned());
                prepared.with_status(move |event| {
                    let Some(runtime) = runtime.upgrade().map(Lifecycle) else { return };
                    let status = if event == StatusEvent::Changed {
                        runtime.lock().control.clone().map(|control| control.status()).unwrap_or_default()
                    } else {
                        Default::default()
                    };
                    let target = window.clone();
                    let name = name.clone();
                    let _ = window.run_on_main_thread(move || {
                        if runtime.accepts_notice(generation) {
                            Notifications::change(&target, generation, &name, event, &status.waiting);
                        }
                    });
                })
            } else if cfg!(test) {
                prepared.with_status(|_| {})
            } else {
                prepared
            };
            {
                let mut state = self.lock();
                if state.phase == Phase::Stopping {
                    return Ok(End::Close);
                }
                state.control = Some(prepared.control());
            }
            match prepared.start(InstanceScreen::Plain(answers.decisions())) {
                Ok(instance) => {
                    if let Err(error) = crate::recent::opened(paths) {
                        eprintln!("Could not save the recent Collab project: {error}");
                    }
                    let control = instance.control();
                    transport::install_files(window, control.project_files());
                    let running = {
                        let mut state = self.lock();
                        let running = state.phase != Phase::Stopping;
                        if running {
                            state.phase = Phase::Running;
                        }
                        running
                    };
                    if !running {
                        transport::file_event(window, FileEvent::Close);
                        return self.await_close(window, &control, instance.stop().map(|_| End::Close));
                    }
                    transport::recent_changed(window.app_handle());
                    if let Err(error) = navigate(window, page) {
                        return self.await_close(window, &control, instance.stop().and(Err(error)));
                    }
                    #[cfg(test)]
                    {
                        let before_wait = self.lock().before_wait.take();
                        if let Some(before_wait) = before_wait {
                            before_wait();
                        }
                    }
                    return self.await_close(window, &control, instance.wait().map(|outcome| if outcome.restart { End::Restart } else { End::Close }));
                }
                Err(error) => {
                    if error.kind() == io::ErrorKind::Interrupted && self.lock().phase == Phase::Stopping {
                        return Ok(End::Close);
                    }
                    let need = error.downcast::<NeedsDecision>()?;
                    let question = Question::new(need, &paths.root);
                    let Some(code) = self.ask(question.view.clone(), |id| {
                        if page != "live.html" {
                            show_shell(window, Some((self.clone(), id)));
                        }
                    }) else {
                        return Ok(End::Close);
                    };
                    if code == "exit" {
                        return Ok(End::Close);
                    }
                    answers.choose(question, code);
                }
            }
        }
    }

    fn await_close(&self, window: &WebviewWindow, control: &Control, result: io::Result<End>) -> io::Result<End> {
        if let Err(error) = &result
            && error.kind() == io::ErrorKind::TimedOut
        {
            self.lock().stopped = Some(View::stopped(error.to_string()));
            show_shell(window, None);
            control.wait_for_cleanup();
        }
        result
    }

    fn ask(&self, mut view: View, on_pending: impl FnOnce(u64)) -> Option<&'static str> {
        let (reply, answer) = channel();
        let id = {
            let mut state = self.lock();
            state.control = None;
            if state.phase == Phase::Stopping {
                return None;
            }
            state.last_id += 1;
            view.id = state.last_id;
            state.pending = Some(Pending { view, reply });
            state.last_id
        };
        on_pending(id);
        answer.recv().ok()
    }

    fn cancel_prompt(&self, id: u64) {
        let mut state = self.lock();
        if state.pending.as_ref().is_some_and(|pending| pending.view.id == id) {
            let _ = state.begin_stop();
        }
    }

    fn finish(&self, window: &WebviewWindow, result: io::Result<()>) {
        transport::file_event(window, FileEvent::Close);
        let (quitting, close) = {
            let mut state = self.lock();
            let quitting = window.try_state::<Projects>().is_some_and(|projects| projects.quitting());
            state.control = None;
            state.worker = None;
            state.pending = None;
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
            state.stopped = Some(View::stopped(match result {
                Ok(()) => "The project is no longer running.".into(),
                Err(error) => error.to_string(),
            }));
            (quitting, close)
        };
        if quitting {
            transport::retire(window);
        }
        release_project(window);
        if !quitting {
            if close {
                close_window(window);
            } else {
                show_shell(window, None);
            }
        }
    }
}

fn release_project(window: &WebviewWindow) {
    retire_notices(window);
    if let Some(projects) = window.try_state::<Projects>() {
        projects.release(window);
    }
}

fn signal_stop(window: &WebviewWindow, control: Option<Target>) {
    retire_notices(window);
    transport::recent_changed(window.app_handle());
    transport::file_event(window, FileEvent::Close);
    if let Some(control) = control {
        control.stop();
    }
}

fn retire_notices(window: &WebviewWindow) {
    if window.try_state::<Notifications>().is_some() {
        let target = window.clone();
        let _ = window.run_on_main_thread(move || Notifications::retire(target.app_handle(), target.label()));
    }
}

pub(crate) fn close_window(window: &WebviewWindow) {
    transport::retire(window);
    if let Err(error) = window.destroy() {
        eprintln!("Could not close the Collab project window: {error}");
    }
}

fn show_shell(window: &WebviewWindow, pending: Option<(Lifecycle, u64)>) {
    let target = window.clone();
    let startup = pending.clone();
    if let Err(error) = window.run_on_main_thread(move || {
        let projects = target.try_state::<Projects>();
        if projects.as_ref().is_some_and(|projects| projects.quitting()) {
            return;
        }
        let shown = (|| {
            if target.url().is_ok_and(|url| url.path() != "/shell.html") {
                navigate(&target, "shell.html")?;
            }
            #[cfg(test)]
            if startup.as_ref().is_some_and(|(lifecycle, _)| lifecycle.lock().fail_shell_show) {
                return Err(io::Error::other("fixture shell reveal failure"));
            }
            projects.map_or(Ok(()), |projects| projects.show_if_hidden(&target).map_err(io::Error::other))
        })();
        if let Err(error) = shown {
            eprintln!("Could not show the Collab project window: {error}");
            if let Some((lifecycle, id)) = startup {
                lifecycle.cancel_prompt(id);
            } else {
                close_window(&target);
            }
        }
    }) {
        eprintln!("Could not show the Collab project shell: {error}");
        if let Some((lifecycle, id)) = pending {
            lifecycle.cancel_prompt(id);
        }
    }
}

fn hide(window: &WebviewWindow, projects: &Projects) {
    if let Err(error) = projects.hide(window) {
        eprintln!("Could not hide the Collab project window: {error}");
    }
}

const CLOSE_TITLE: &str = "Close project window?";
const WINDOW_CLOSED: &str = "If you choose Keep running, members can keep working and using your plan or API credits. Open Collab again to return.";
const FORCE_TITLE: &str = "Force stop this project?";
const FORCE_MESSAGE: &str = "Collab will give this project up to five seconds to stop. It will then end the project and its child processes.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum DialogChoice {
    Cancel,
    KeepRunning,
    Stop,
    Force,
}

impl DialogChoice {
    fn label(self) -> &'static str {
        match self {
            Self::Cancel => "Cancel",
            Self::KeepRunning => "Keep running",
            Self::Stop => "Stop project",
            Self::Force => "Force stop",
        }
    }

    #[cfg(target_os = "linux")]
    fn response(self) -> gtk::ResponseType {
        match self {
            Self::Cancel => gtk::ResponseType::Cancel,
            Self::KeepRunning => gtk::ResponseType::Accept,
            Self::Stop | Self::Force => gtk::ResponseType::Reject,
        }
    }
}

#[cfg(target_os = "linux")]
fn close_dialog(window: &WebviewWindow, title: &str, message: &str, actions: &'static [DialogChoice], complete: impl FnOnce(DialogChoice) + 'static) {
    let Ok(parent) = window.gtk_window() else {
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
fn close_dialog(window: &WebviewWindow, title: &str, message: &str, actions: &'static [DialogChoice], complete: impl FnOnce(DialogChoice) + Send + 'static) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogResult};

    let app = window.app_handle().clone();
    let cancel = DialogChoice::Cancel.label().into();
    let buttons = match actions {
        [first, second] => MessageDialogButtons::YesNoCancelCustom(first.label().into(), second.label().into(), cancel),
        [first] => MessageDialogButtons::OkCancelCustom(first.label().into(), cancel),
        _ => unreachable!(),
    };
    window.dialog().message(message).title(title).parent(window).buttons(buttons).show_with_result(move |result| {
        let choice = match result {
            MessageDialogResult::Custom(label) => actions.iter().copied().find(|choice| choice.label() == label).unwrap_or(DialogChoice::Cancel),
            _ => DialogChoice::Cancel,
        };
        let _ = app.run_on_main_thread(move || complete(choice));
    });
}

fn guarded(run: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|panic| Err(io::Error::other(panic_text(&*panic))))
}

fn panic_text(panic: &(dyn Any + Send)) -> String {
    let message = panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("unknown panic");
    format!("Collab runtime panicked: {message}")
}

fn navigate(window: &WebviewWindow, page: &str) -> io::Result<()> {
    let url = Url::parse(transport::APP_ORIGIN).and_then(|url| url.join(page)).map_err(io::Error::other)?;
    window.navigate(url).map_err(io::Error::other)
}

fn packaged_cli(bin: &Path, os: &str) -> io::Result<PathBuf> {
    let (dir, name) = match os {
        "linux" => (bin.join("../lib/collab-desktop"), "collab"),
        "windows" => (bin.to_owned(), "collab.exe"),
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

fn bundled_cli(_window: &WebviewWindow) -> io::Result<PathBuf> {
    #[cfg(all(test, target_os = "linux"))]
    if let Some(cli) = _window.try_state::<TestCli>() {
        return Ok(cli.0.clone());
    }
    installed_cli()
}

fn installed_cli() -> io::Result<PathBuf> {
    let exe = collab::platform::paths::exe()?.canonicalize()?;
    let bin = exe.parent().ok_or_else(|| io::Error::other("Could not locate the Collab desktop package"))?;
    packaged_cli(bin, std::env::consts::OS)
}

pub fn project_argument() -> io::Result<Option<PathBuf>> {
    let mut args = std::env::args_os().skip(1);
    let project = args.next();
    if args.next().is_some() {
        return Err(io::Error::other("Usage: collab-desktop [PROJECT]"));
    }
    project.map(std::path::absolute).transpose()
}

pub fn prepare_runtime() -> io::Result<()> {
    collab::platform::proc::own_ui_children()?;
    collab::platform::proc::raise_file_limit();
    Ok(())
}

pub fn find_search_path(app: &tauri::AppHandle) -> io::Result<Search> {
    let app = app.clone();
    child::find_search_path(move |path| {
        if let Ok(cli) = installed_cli() {
            crate::terminal_cli::publish(&app, path, &cli);
        }
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
#[cfg(test)]
mod unit_tests;
