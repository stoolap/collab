//! One project can keep running while its window is hidden.

use std::any::Any;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use collab::agents::Options;
use collab::platform::{
    paths::{Paths, person},
    run::Run,
};
use collab::runtime::hub::valid_name;
use collab::tui::{Control, FileEvent, Instance, InstanceScreen, NeedsDecision};
#[cfg(target_os = "linux")]
use gtk::prelude::*;
use tauri::{Manager, Url, WebviewWindow, WindowEvent};
use tern_sdk::term::Terminal;

#[cfg(test)]
use crate::projects::resolve;
use crate::projects::{HideWarning, Projects};
use crate::startup::{Answers, Question, View};
use crate::terminal::Wake;
use crate::transport;

const STACK: usize = 8 << 20;
const RESTART: &str = "Reopen Collab to restart this project.";

#[derive(Clone, Default)]
pub struct Lifecycle(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    phase: Phase,
    control: Option<Control>,
    pending: Option<Pending>,
    stopped: Option<View>,
    last_id: u64,
    force_dialog: bool,
    #[cfg(test)]
    before_wait: Option<Box<dyn FnOnce() + Send>>,
}

struct Pending {
    view: View,
    reply: Sender<&'static str>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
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

    pub fn attach(&self, terminal: Box<dyn Terminal + Send>, wake: Wake) -> bool {
        let state = self.lock();
        matches!(state.phase, Phase::Running | Phase::Stopping) && state.control.as_ref().is_some_and(|control| control.attach(terminal, wake))
    }

    pub fn is_running(&self) -> bool {
        self.lock().phase == Phase::Running
    }

    /// Request a normal stop. A repeated request does not force the project to stop.
    pub fn stop(&self, window: &WebviewWindow) -> bool {
        let control = match self.begin_stop() {
            Ok(control) => control,
            Err(phase) => return phase == Phase::Stopping,
        };
        transport::file_event(window, FileEvent::Close);
        if let Some(control) = control {
            control.stop();
        }
        true
    }

    fn begin_stop(&self) -> Result<Option<Control>, Phase> {
        let mut state = self.lock();
        match state.phase {
            Phase::Starting | Phase::Running => {
                state.phase = Phase::Stopping;
                state.pending = None;
                Ok(state.control.clone())
            }
            phase => Err(phase),
        }
    }

    fn request_close(&self, window: &WebviewWindow, projects: &Projects) {
        match projects.begin_hide(window.label()) {
            HideWarning::Accepted => hide(window, projects),
            HideWarning::Open => {}
            HideWarning::Needed => {
                let target = window.clone();
                let lifecycle = self.clone();
                close_dialog(window, CLOSE_TITLE, WINDOW_CLOSED, &[DialogChoice::KeepRunning, DialogChoice::Stop], move |choice| {
                    let projects = target.state::<Projects>();
                    let active = matches!(lifecycle.lock().phase, Phase::Starting | Phase::Running);
                    let hide_project = active && choice == DialogChoice::KeepRunning;
                    if projects.finish_warning(target.label(), hide_project) {
                        hide(&target, &projects);
                    } else if active && choice == DialogChoice::Stop && !projects.quitting() {
                        lifecycle.stop(&target);
                    }
                });
            }
        }
    }

    pub(crate) fn request_force(&self, window: &WebviewWindow) -> bool {
        {
            let mut state = self.lock();
            if state.phase != Phase::Stopping || state.stopped.is_some() || state.control.is_none() {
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
        close_dialog(window, FORCE_TITLE, FORCE_MESSAGE, &[DialogChoice::Force], move |choice| {
            if let Some(control) = lifecycle.finish_force_dialog(choice) {
                control.force_stop();
            }
        });
        true
    }

    fn finish_force_dialog(&self, choice: DialogChoice) -> Option<Control> {
        let mut state = self.lock();
        let open = std::mem::take(&mut state.force_dialog);
        if open && choice == DialogChoice::Force && state.phase == Phase::Stopping && state.stopped.is_none() { state.control.clone() } else { None }
    }

    #[cfg(test)]
    pub fn open(&self, window: &WebviewWindow, project: io::Result<Option<PathBuf>>) {
        self.open_paths(window, project.and_then(|project| project.as_deref().map(resolve).transpose()));
    }

    pub fn open_paths(&self, window: &WebviewWindow, project: io::Result<Option<Paths>>) {
        let lifecycle = self.clone();
        let closing_window = window.clone();
        window.on_window_event(move |event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let phase = lifecycle.lock().phase;
                match phase {
                    Phase::Idle | Phase::Stopped => transport::retire(&closing_window),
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

    fn run(&self, window: &WebviewWindow, paths: Paths) -> io::Result<End> {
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
            #[cfg(test)]
            let prepared = prepared.with_status(|_| {});
            {
                let mut state = self.lock();
                if state.phase == Phase::Stopping {
                    return Ok(End::Close);
                }
                state.control = Some(prepared.control());
            }
            match prepared.start(InstanceScreen::Plain(answers.decisions())) {
                Ok(instance) => {
                    if let Err(error) = crate::recent::opened(&paths) {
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
                    if let Err(error) = navigate(window, "live.html") {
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
                    let Some(code) = self.ask(question.view.clone()) else { return Ok(End::Close) };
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
            show_stopped(window);
            control.wait_for_cleanup();
        }
        result
    }

    fn ask(&self, mut view: View) -> Option<&'static str> {
        let (reply, answer) = channel();
        {
            let mut state = self.lock();
            state.control = None;
            if state.phase == Phase::Stopping {
                return None;
            }
            state.last_id += 1;
            view.id = state.last_id;
            state.pending = Some(Pending { view, reply });
        }
        answer.recv().ok()
    }

    fn finish(&self, window: &WebviewWindow, result: io::Result<End>) {
        transport::file_event(window, FileEvent::Close);
        let (quitting, close) = {
            let mut state = self.lock();
            let quitting = window.try_state::<Projects>().is_some_and(|projects| projects.quitting());
            state.control = None;
            state.pending = None;
            state.force_dialog = false;
            let timed_out = result.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::TimedOut);
            let close = matches!(result, Ok(End::Close));
            if quitting
                && timed_out
                && let Err(error) = &result
            {
                eprintln!("{error}");
            }
            state.phase = Phase::Stopped;
            state.stopped = Some(View::stopped(match result {
                Ok(End::Restart) => RESTART.into(),
                Ok(End::Close) => "The project is no longer running.".into(),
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
                show_stopped(window);
            }
        }
    }
}

fn release_project(window: &WebviewWindow) {
    if let Some(projects) = window.try_state::<Projects>() {
        projects.release(window);
    }
}

pub(crate) fn close_window(window: &WebviewWindow) {
    transport::retire(window);
    if let Err(error) = window.destroy() {
        eprintln!("Could not close the Collab project window: {error}");
    }
}

fn show_stopped(window: &WebviewWindow) {
    let target = window.clone();
    if let Err(error) = window.run_on_main_thread(move || {
        let projects = target.try_state::<Projects>();
        if projects.as_ref().is_some_and(|projects| projects.quitting()) {
            return;
        }
        if target.url().is_ok_and(|url| url.path() != "/shell.html")
            && let Err(error) = navigate(&target, "shell.html")
        {
            eprintln!("Could not show the stopped Collab window: {error}");
        }
        if let Some(projects) = projects
            && let Err(error) = projects.show_if_hidden(&target)
        {
            eprintln!("Could not show the stopped Collab window: {error}");
            close_window(&target);
        }
    }) {
        eprintln!("Could not show the stopped Collab window: {error}");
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
const FORCE_MESSAGE: &str = "Collab will wait up to five seconds. If cleanup takes longer, it continues in the background.";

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

fn guarded(run: impl FnOnce() -> io::Result<End>) -> io::Result<End> {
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

fn packaged_cli(bin: &Path, windows: bool) -> Option<PathBuf> {
    if windows {
        let cli = bin.join("collab.exe");
        return cli.is_file().then_some(cli);
    }
    [bin.join("../lib/collab-desktop/collab"), bin.join("collab")].into_iter().find(|path| path.is_file())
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
    let exe = collab::platform::paths::exe()?;
    let bin = exe.parent().ok_or_else(|| io::Error::other("Could not locate the Collab desktop package"))?;
    let cli = packaged_cli(bin, cfg!(windows));
    let cli = cli.ok_or_else(|| io::Error::other("Collab CLI is missing from the desktop package or build directory"))?.canonicalize()?;
    if !Run::embedded(cli).state() {
        return Err(io::Error::other("Collab runtime mode was already set"));
    }
    collab::platform::proc::own_ui_children()?;
    collab::platform::proc::raise_file_limit();
    Ok(())
}

#[cfg(test)]
mod tests;
