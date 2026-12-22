//! Route each project to one window on the app thread.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use collab::platform::paths::Paths;
use tauri::{AppHandle, Manager, Url, WebviewWindow};

use crate::{address, lifecycle::Lifecycle, placement::Keeper, transport, unsaved};

/// The label of an address window starts with this, which no capability may match.
pub const ADDRESS: &str = "address";

#[derive(Default)]
pub struct Projects(Mutex<State>);

#[derive(Default)]
struct State {
    next: u64,
    chooser: Option<String>,
    // Keep a claim until the runtime cleans up, independently of window destruction.
    windows: Vec<(PathBuf, String)>,
    hidden: HashSet<String>,
    keepers: HashMap<String, Arc<Keeper>>,
    /// Each address that is on screen and its window's label.
    addresses: HashMap<Url, String>,
    /// The attempts to open an address that the person cancelled.
    cancelled: HashSet<u64>,
    /// The open questions about unsaved text: a window's label, or `quit`.
    questions: HashSet<String>,
    warning: Option<String>,
    warned: bool,
    exit_code: Option<i32>,
}

pub enum HideWarning {
    Needed,
    Open,
    Accepted,
}

impl Projects {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn existing(&self, paths: &Paths) -> Option<String> {
        let state = self.state();
        state
            .windows
            .iter()
            .find(|(root, _)| *root == paths.root)
            .or_else(|| {
                if paths.has_group() {
                    return None;
                }
                state.windows.iter().filter(|(root, _)| paths.root.starts_with(root)).max_by_key(|(root, _)| root.components().count())
            })
            .map(|(_, label)| label.clone())
    }

    pub fn open(&self, app: &AppHandle, project: io::Result<Option<PathBuf>>) -> tauri::Result<()> {
        if self.quitting() {
            return Err(io::Error::other("Collab is quitting").into());
        }
        #[cfg(any(test, not(target_os = "linux")))]
        if !matches!(project, Ok(None)) && app.try_state::<crate::update::Updates>().is_some_and(|updates| updates.blocks_projects()) {
            return Err(io::Error::other("Collab is updating. Try again when installation finishes.").into());
        }
        let paths = project.and_then(|project| project.as_deref().map(resolve).transpose());
        let existing = match &paths {
            Ok(None) => self.state().chooser.clone(),
            Ok(Some(paths)) => self.existing(paths),
            Err(_) => None,
        };
        if let Some(label) = existing
            && let Some(window) = app.get_webview_window(&label)
        {
            return self.focus(&window);
        }
        let label = self.label("project")?;
        if matches!(paths, Ok(None)) {
            let window = transport::start_window(app, &label)?;
            self.state().chooser = Some(label);
            return window.set_focus();
        }
        let lifecycle = Lifecycle::default();
        let keeper = paths.as_ref().ok().and_then(Option::as_ref).map(|paths| Keeper::new(paths.data.clone()));
        let window = transport::worker_window(app, &label, lifecycle.clone(), keeper.as_ref().and_then(|keeper| keeper.placement()))?;
        if let Some(keeper) = keeper {
            keeper.watch(&window);
            self.state().keepers.insert(label, keeper);
        }
        lifecycle.open_paths(&window, paths);
        Ok(())
    }

    fn label(&self, kind: &str) -> io::Result<String> {
        let mut state = self.state();
        state.next = state.next.checked_add(1).ok_or_else(|| io::Error::other("No Collab window labels remain"))?;
        Ok(format!("{kind}-{}", state.next))
    }

    /// An address window is no project: Quit does not wait for it and the tray does not list it.
    pub fn open_address(&self, app: &AppHandle, site: address::Site, load: Sender<Result<(), String>>) -> tauri::Result<WebviewWindow> {
        if self.quitting() {
            return Err(io::Error::other("Collab is quitting").into());
        }
        let label = self.label(ADDRESS)?;
        address::window(app, &label, site, load)
    }

    /// Until now a second attempt must not find the hidden window: a cancelled first one destroys it.
    pub fn address_loaded(&self, url: Url, window: &WebviewWindow) {
        self.state().addresses.insert(url, window.label().to_owned());
    }

    pub fn cancel_address(&self, attempt: u64) {
        self.state().cancelled.insert(attempt);
    }

    pub fn address_cancelled(&self, attempt: u64) -> bool {
        self.state().cancelled.contains(&attempt)
    }

    pub fn address_finished(&self, attempt: u64) {
        self.state().cancelled.remove(&attempt);
    }

    pub fn address_window(&self, app: &AppHandle, url: &Url) -> Option<WebviewWindow> {
        let label = self.state().addresses.get(url)?.clone();
        app.get_webview_window(&label)
    }

    pub fn keeper(&self, label: &str) -> Option<Arc<Keeper>> {
        self.state().keepers.get(label).cloned()
    }

    fn save_place(&self, window: &WebviewWindow) {
        if let Some(keeper) = self.keeper(window.label()) {
            keeper.save(window);
        }
    }

    pub fn project_window(&self, app: &AppHandle, root: &Path) -> Option<WebviewWindow> {
        let label = self.state().windows.iter().find(|(path, _)| path == root)?.1.clone();
        app.get_webview_window(&label)
    }

    pub fn claimed(&self) -> Vec<(PathBuf, String)> {
        self.state().windows.clone()
    }

    #[cfg(any(test, not(target_os = "linux")))]
    pub fn has_projects(&self) -> bool {
        !self.state().windows.is_empty()
    }

    pub fn chooser(&self, app: &AppHandle) -> Option<WebviewWindow> {
        let label = self.state().chooser.clone()?;
        app.get_webview_window(&label)
    }

    pub fn project_name(&self, label: &str) -> Option<String> {
        let state = self.state();
        let (root, _) = state.windows.iter().find(|(_, current)| current == label)?;
        Some(root.file_name().unwrap_or(root.as_os_str()).to_string_lossy().into_owned())
    }

    /// Return false after raising the existing project instead of claiming it.
    pub fn claim(&self, window: &WebviewWindow, paths: &Paths) -> bool {
        if self.quitting() {
            return false;
        }
        let current = window.label();
        if let Some(label) = self.existing(paths)
            && label != current
            && let Some(existing) = window.app_handle().get_webview_window(&label)
        {
            if let Err(error) = self.focus(&existing) {
                eprintln!("Could not raise the Collab project window: {error}");
            }
            return false;
        }
        let mut state = self.state();
        if state.chooser.as_deref() == Some(current) {
            state.chooser = None;
        }
        state.windows.push((paths.root.clone(), current.to_owned()));
        drop(state);
        if let Some(name) = paths.root.file_name()
            && let Err(error) = window.set_title(&format!("{} · Collab", name.to_string_lossy()))
        {
            eprintln!("Could not name the Collab project window: {error}");
        }
        true
    }

    pub fn destroyed(&self, label: &str) {
        let mut state = self.state();
        if state.chooser.as_deref() == Some(label) {
            state.chooser = None;
        }
        state.hidden.remove(label);
        state.questions.remove(label);
        state.keepers.remove(label);
        state.addresses.retain(|_, address| address != label);
        if state.warning.as_deref() == Some(label) {
            state.warning = None;
        }
    }

    pub fn release(&self, window: &WebviewWindow) {
        let code = {
            let mut state = self.state();
            let had_projects = !state.windows.is_empty();
            state.windows.retain(|(_, label)| label != window.label());
            state.exit_code.filter(|_| had_projects && state.windows.is_empty())
        };
        transport::recent_changed(window.app_handle());
        if let Some(code) = code {
            window.app_handle().exit(code);
        }
    }

    pub fn begin_hide(&self, label: &str) -> HideWarning {
        let mut state = self.state();
        if state.warned {
            return HideWarning::Accepted;
        }
        if state.warning.is_some() {
            return HideWarning::Open;
        }
        state.warning = Some(label.to_owned());
        HideWarning::Needed
    }

    pub fn finish_warning(&self, label: &str, accepted: bool) -> bool {
        let mut state = self.state();
        if state.warning.as_deref() != Some(label) {
            return false;
        }
        state.warning = None;
        state.warned = accepted;
        accepted && state.exit_code.is_none()
    }

    pub fn hide(&self, window: &WebviewWindow) -> tauri::Result<()> {
        self.save_place(window);
        window.hide()?;
        self.state().hidden.insert(window.label().to_owned());
        transport::suspend(window, true);
        Ok(())
    }

    pub fn show_if_hidden(&self, window: &WebviewWindow) -> tauri::Result<()> {
        if self.state().hidden.remove(window.label()) {
            transport::suspend(window, false);
            window.show()?;
        }
        Ok(())
    }

    pub fn focus(&self, window: &WebviewWindow) -> tauri::Result<()> {
        transport::suspend(window, false);
        window.show()?;
        self.state().hidden.remove(window.label());
        window.unminimize()?;
        transport::recent_shown(window);
        window.set_focus()
    }

    /// The person asks to quit. A repeated request goes on to the force stop.
    pub fn quit(app: &AppHandle) {
        if app.state::<Self>().quitting() {
            app.exit(0);
            return;
        }
        let target = app.clone();
        unsaved::guard(app, "quit", app.webview_windows().into_values().collect(), move || target.exit(0));
    }

    pub fn begin_question(&self, key: &str) -> bool {
        self.state().questions.insert(key.to_owned())
    }

    pub fn finish_question(&self, key: &str) {
        self.state().questions.remove(key);
    }

    pub fn quitting(&self) -> bool {
        self.state().exit_code.is_some()
    }

    pub fn exit_requested(&self, app: &AppHandle, code: Option<i32>, api: &tauri::ExitRequestApi) {
        if code.is_some() && !self.quitting() {
            app.webview_windows().values().for_each(|window| self.save_place(window));
        }
        let repeat = {
            let mut state = self.state();
            let Some(code) = code else {
                if state.exit_code.is_some() {
                    api.prevent_exit();
                }
                return;
            };
            let repeat = state.exit_code.is_some();
            let first = *state.exit_code.get_or_insert(code);
            if state.windows.is_empty() && first == code {
                return;
            }
            api.prevent_exit();
            repeat
        };
        let windows = app.webview_windows().into_values();
        if repeat {
            windows.into_iter().any(|window| transport::workspace(&window).is_some_and(|workspace| workspace.lifecycle.request_force(&window)));
        } else {
            for window in windows {
                if let Some(workspace) = transport::workspace(&window) {
                    workspace.lifecycle.stop(&window);
                }
            }
            let app = app.clone();
            if let Err(error) = std::thread::Builder::new().name("quit-grace".into()).spawn(move || {
                std::thread::sleep(collab::platform::proc::PROJECT_FORCE_GRACE);
                let target = app.clone();
                let _ = app.run_on_main_thread(move || {
                    target
                        .webview_windows()
                        .into_values()
                        .any(|window| transport::workspace(&window).is_some_and(|workspace| workspace.lifecycle.request_force(&window)));
                });
            }) {
                eprintln!("Could not schedule the Collab force stop prompt: {error}");
            }
        }
    }
}

pub fn resolve(path: &Path) -> io::Result<Paths> {
    let path = std::path::absolute(path)?;
    if !path.metadata().map_err(|error| folder_error(&path, error, cfg!(target_os = "macos")))?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, format!("Choose a project folder: {}", path.display())));
    }
    Paths::near(&path)
}

pub fn check_folder_access(path: &Path) -> io::Result<()> {
    // Metadata and chdir can succeed even when macOS blocks reading the folder.
    // Read as the desktop app before asking the project process to start.
    std::fs::read_dir(path).and_then(|mut entries| entries.next().transpose()).map(|_| ()).map_err(|error| folder_error(path, error, true))
}

pub(super) fn folder_error(path: &Path, error: io::Error, macos: bool) -> io::Error {
    if macos && error.kind() == io::ErrorKind::PermissionDenied {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Collab cannot read the project folder: {}. \
                 If macOS blocked access, go to System Settings → Privacy & Security → Files & Folders. \
                 Allow Collab to access this folder, then open the project again.",
                path.display(),
            ),
        )
    } else {
        error
    }
}

#[test]
fn only_a_mac_folder_refusal_gets_files_and_folders_help() {
    let path = Path::new("example");
    let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "raw denial");
    let error = folder_error(path, denied(), true);
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("System Settings → Privacy & Security → Files & Folders"));
    assert!(!error.to_string().contains("raw denial"));
    assert_eq!(folder_error(path, denied(), false).to_string(), "raw denial");
    let missing = io::Error::new(io::ErrorKind::NotFound, "missing folder");
    assert_eq!(folder_error(path, missing, true).to_string(), "missing folder");
}

#[cfg(test)]
#[test]
fn a_pending_project_claims_its_children_except_an_existing_nested_group() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("parent");
    let child = parent.join("child");
    let projects = Projects::default();
    projects.state().windows.push((parent, "project-1".to_owned()));
    let paths = Paths::new(child, dir.path().join("sock"));
    assert_eq!(projects.existing(&paths).as_deref(), Some("project-1"));
    std::fs::create_dir_all(&paths.data).unwrap();
    std::fs::create_dir(paths.data.join("db")).unwrap();
    assert_eq!(projects.existing(&paths), None);
    projects.state().windows.push((paths.root.clone(), "project-2".to_owned()));
    assert_eq!(projects.existing(&paths).as_deref(), Some("project-2"));
    projects.destroyed("project-2");
    assert_eq!(projects.existing(&paths).as_deref(), Some("project-2"), "window destruction must not release a project before cleanup");
}
