//! The window owns one group. Only the runtime thread starts or waits for it.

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

use crate::projects::{Projects, resolve};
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
}

struct Pending {
    view: View,
    reply: Sender<&'static str>,
}

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Starting,
    Running,
    Stopping,
    Stopped,
}

enum Close {
    Allow,
    Wait(Option<Control>),
    Force(Option<Control>),
}

enum End {
    Exit,
    Stopped(bool),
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

    fn close(&self) -> Close {
        let mut state = self.lock();
        match state.phase {
            Phase::Idle | Phase::Stopped => Close::Allow,
            Phase::Stopping => Close::Force(state.control.clone()),
            Phase::Starting | Phase::Running => {
                state.phase = Phase::Stopping;
                state.pending = None;
                Close::Wait(state.control.clone())
            }
        }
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
                match lifecycle.close() {
                    Close::Allow => transport::retire(&closing_window),
                    Close::Wait(control) => {
                        api.prevent_close();
                        transport::file_event(&closing_window, FileEvent::Close);
                        if let Some(control) = control {
                            control.stop();
                        }
                    }
                    Close::Force(control) => {
                        api.prevent_close();
                        if let Some(control) = control {
                            control.force_stop();
                        }
                    }
                }
            }
        });

        match project {
            Ok(None) => self.choose_folder(window),
            result => self.open_project(window, result),
        }
    }

    fn open_choice(&self, window: &WebviewWindow, choice: io::Result<Option<PathBuf>>) {
        self.open_project(window, choice.and_then(|project| project.as_deref().map(resolve).transpose()));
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

    #[cfg(target_os = "linux")]
    fn choose_folder(&self, window: &WebviewWindow) {
        let result = window.gtk_window().map_err(io::Error::other).map(|parent| {
            let chooser =
                gtk::FileChooserNative::new(Some("Open a project"), Some(&parent), gtk::FileChooserAction::SelectFolder, Some("Open"), Some("Cancel"));
            chooser.set_local_only(true);
            if chooser.run() == gtk::ResponseType::Accept { chooser.filename() } else { None }
        });
        self.open_choice(window, result);
    }

    #[cfg(not(target_os = "linux"))]
    fn choose_folder(&self, window: &WebviewWindow) {
        use tauri_plugin_dialog::DialogExt;

        let lifecycle = self.clone();
        let app = window.app_handle().clone();
        let label = window.label().to_owned();
        window.dialog().file().set_title("Open a project").set_parent(window).pick_folder(move |choice| {
            let ui = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(window) = ui.get_webview_window(&label) {
                    let path = choice.map(|path| path.into_path()).transpose().map_err(io::Error::other);
                    lifecycle.open_choice(&window, path);
                }
            });
        });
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
            {
                let mut state = self.lock();
                if state.phase == Phase::Stopping {
                    return Ok(End::Exit);
                }
                state.control = Some(prepared.control());
            }
            match prepared.start(InstanceScreen::Plain(answers.decisions())) {
                Ok(instance) => {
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
                        return self.await_close(window, &control, instance.stop().map(|_| End::Exit));
                    }
                    if let Err(error) = navigate(window, "live.html") {
                        return self.await_close(window, &control, instance.stop().and(Err(error)));
                    }
                    return self.await_close(window, &control, instance.wait().map(|outcome| End::Stopped(outcome.restart)));
                }
                Err(error) => {
                    let need = error.downcast::<NeedsDecision>()?;
                    let question = Question::new(need, &paths.root);
                    let Some(code) = self.ask(question.view.clone()) else { return Ok(End::Exit) };
                    if code == "exit" {
                        return Ok(End::Exit);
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
            if let Err(e) = navigate(window, "shell.html") {
                eprintln!("Could not show the project close timeout: {e}");
            }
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
        release_project(window);
        let close = {
            let mut state = self.lock();
            state.control = None;
            state.pending = None;
            let timed_out = result.as_ref().is_err_and(|error| error.kind() == io::ErrorKind::TimedOut);
            let close = !timed_out && (state.phase == Phase::Stopping || matches!(result, Ok(End::Exit)));
            state.phase = Phase::Stopped;
            state.stopped = Some(View::stopped(match result {
                Ok(End::Stopped(true)) => RESTART.into(),
                Ok(_) => "The project is no longer running.".into(),
                Err(error) => error.to_string(),
            }));
            close
        };
        if close {
            close_window(window);
        } else if window.url().is_ok_and(|url| url.path() != "/shell.html")
            && let Err(error) = navigate(window, "shell.html")
        {
            eprintln!("Could not show the stopped Collab window: {error}");
        }
    }
}

fn release_project(window: &WebviewWindow) {
    if let Some(projects) = window.try_state::<Projects>() {
        projects.release(window.label());
    }
}

fn close_window(window: &WebviewWindow) {
    transport::retire(window);
    if let Err(error) = window.destroy() {
        eprintln!("Could not close the Collab project window: {error}");
    }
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
