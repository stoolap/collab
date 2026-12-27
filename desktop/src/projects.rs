//! Route each project to one tab on the app thread.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard, PoisonError};

use collab::platform::paths::{Paths, session_name};
use tauri::{AppHandle, Manager, Url, Webview};

use crate::lifecycle::{self, DialogChoice, Ending, Lifecycle};
use crate::{address, console, tabs, transport, unsaved};

/// The label of a remote page starts with this.
pub const ADDRESS: &str = "address";
/// The label of a terminal starts with this.
pub const CONSOLE: &str = "console";
/// The window's own key for its question, next to the labels of the pages.
const WINDOW: &str = "window";

#[derive(Default)]
pub struct Projects(Mutex<State>);

#[derive(Default)]
struct State {
    next: u64,
    /// The Projects tab. There is one at most.
    chooser: Option<String>,
    // Keep a claim until the runtime cleans up, independently of the page's end.
    pages: Vec<(PathBuf, String)>,
    /// The projects that run in Docker. They count as local ones, also without a page.
    containers: HashSet<String>,
    /// The person's `/rename` name of a project, by its page's label.
    names: HashMap<String, String>,
    /// Each address that is on screen and its page's label.
    addresses: HashMap<Url, String>,
    /// The attempts to open an address that the person cancelled.
    cancelled: HashSet<u64>,
    /// The open questions about unsaved changes: a page's label, or `quit`.
    questions: HashSet<String>,
    warning: Option<String>,
    warned: bool,
    exit_code: Option<i32>,
}

impl State {
    fn running(&self) -> usize {
        self.pages.len() + self.containers.len()
    }

    /// The app's exit code when `change` ended the last project that a quit waits for.
    fn end(&mut self, change: impl FnOnce(&mut Self)) -> Option<i32> {
        let had_projects = self.running() != 0;
        change(self);
        self.exit_code.filter(|_| had_projects && self.running() == 0)
    }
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
            .pages
            .iter()
            .find(|(root, _)| *root == paths.root)
            .or_else(|| {
                if paths.has_group() {
                    return None;
                }
                state.pages.iter().filter(|(root, _)| paths.root.starts_with(root)).max_by_key(|(root, _)| root.components().count())
            })
            .map(|(_, label)| label.clone())
    }

    /// Bring a project, or with none the Projects list, to the front. Return its page.
    /// It can make a page, so call it as `tabs::add` says.
    pub fn open(&self, app: &AppHandle, project: io::Result<Option<PathBuf>>) -> tauri::Result<Webview> {
        self.open_in(app, project, None)
    }

    /// Open a project, in the place of the list `start` if given. The list stays when the folder cannot be read.
    pub fn open_from(&self, app: &AppHandle, start: Option<Webview>, root: PathBuf) -> tauri::Result<()> {
        let paths = resolve(&root)?;
        if cfg!(target_os = "macos") {
            check_folder_access(&paths.root)?;
        }
        self.open_in(app, Ok(Some(root)), start).map(|_| ())
    }

    fn open_in(&self, app: &AppHandle, project: io::Result<Option<PathBuf>>, from: Option<Webview>) -> tauri::Result<Webview> {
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
            && let Some(page) = tabs::page(app, &label)
        {
            tabs::raise_from(&page, from);
            return Ok(page);
        }
        if matches!(paths, Ok(None)) {
            let page = self.list(app)?;
            tabs::raise(&page);
            return Ok(page);
        }
        let lifecycle = Lifecycle::default();
        let page = transport::worker_page(app, &self.label("project")?, lifecycle.clone())?;
        tabs::raise_from(&page, from);
        lifecycle.open_paths(&page, paths);
        Ok(page)
    }

    fn list(&self, app: &AppHandle) -> tauri::Result<Webview> {
        let label = self.label("project")?;
        let page = transport::start_page(app, &label)?;
        self.state().chooser = Some(label);
        Ok(page)
    }

    /// Give an empty row the Projects tab. A hidden window stays hidden.
    pub fn fill(&self, app: &AppHandle) -> tauri::Result<()> {
        if !self.quitting() && tabs::is_empty(app) {
            tabs::fill(&self.list(app)?);
        }
        Ok(())
    }

    pub(crate) fn label(&self, kind: &str) -> io::Result<String> {
        let mut state = self.state();
        state.next = state.next.checked_add(1).ok_or_else(|| io::Error::other("No Collab page labels remain"))?;
        Ok(format!("{kind}-{}", state.next))
    }

    /// A remote page is no local project: Quit does not wait for it.
    pub fn open_address(&self, app: &AppHandle, site: address::Site, load: Sender<Result<(), String>>) -> tauri::Result<Webview> {
        if self.quitting() {
            return Err(io::Error::other("Collab is quitting").into());
        }
        let label = self.label(ADDRESS)?;
        address::page(app, &label, site, load)
    }

    /// Until now a second attempt must not find the page: a cancelled first one closes it.
    pub fn address_loaded(&self, url: Url, window: &Webview) {
        self.state().addresses.insert(url, window.label().to_owned());
    }

    pub(crate) fn open_addresses(&self) -> Vec<String> {
        self.state().addresses.values().cloned().collect()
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

    pub fn address_window(&self, app: &AppHandle, url: &Url) -> Option<Webview> {
        let label = self.state().addresses.get(url)?.clone();
        tabs::page(app, &label)
    }

    pub fn project_window(&self, app: &AppHandle, root: &Path) -> Option<Webview> {
        let label = self.state().pages.iter().find(|(path, _)| path == root)?.1.clone();
        tabs::page(app, &label)
    }

    pub fn claimed(&self) -> Vec<(PathBuf, String)> {
        self.state().pages.clone()
    }

    pub fn has_projects(&self) -> bool {
        self.state().running() != 0
    }

    /// False when the app quits: then the container must not start.
    #[cfg(unix)]
    pub fn hold_container(&self, project: &str) -> bool {
        let mut state = self.state();
        state.exit_code.is_none() && {
            state.containers.insert(project.to_owned());
            true
        }
    }

    #[cfg(unix)]
    pub fn release_container(&self, app: &AppHandle, project: &str) {
        let code = self.state().end(|state| _ = state.containers.remove(project));
        transport::recent_changed(app);
        if let Some(code) = code {
            app.exit(code);
        }
    }

    pub fn chooser(&self, app: &AppHandle) -> Option<Webview> {
        let label = self.state().chooser.clone()?;
        tabs::page(app, &label)
    }

    /// What each title, menu row and notice calls the project in `label`.
    pub fn project_name(&self, label: &str) -> Option<String> {
        let state = self.state();
        let (root, _) = state.pages.iter().find(|(_, current)| current == label)?;
        Some(shown_name(state.names.get(label).map(String::as_str), root))
    }

    /// The person's `/rename` name of the project in `window` is now `name`. Call it on the main thread.
    pub fn rename(&self, window: &Webview, name: Option<String>) {
        if self.set_name(window.label(), name) {
            self.show_name(window);
            transport::recent_changed(window.app_handle());
        }
    }

    /// Return false when the project has that name already, or the page has no project.
    fn set_name(&self, label: &str, name: Option<String>) -> bool {
        let mut state = self.state();
        if state.names.get(label) == name.as_ref() || !state.pages.iter().any(|(_, current)| current == label) {
            return false;
        }
        match name {
            Some(name) => state.names.insert(label.to_owned(), name),
            None => state.names.remove(label),
        };
        true
    }

    fn show_name(&self, window: &Webview) {
        if let Some(name) = self.project_name(window.label()) {
            tabs::retitle(window, &name);
        }
    }

    /// Return false after raising the existing project instead of claiming it.
    pub fn claim(&self, window: &Webview, paths: &Paths) -> bool {
        if self.quitting() {
            return false;
        }
        let current = window.label();
        if let Some(label) = self.existing(paths)
            && label != current
            && let Some(existing) = tabs::page(window.app_handle(), &label)
        {
            tabs::raise(&existing);
            return false;
        }
        let mut state = self.state();
        if state.chooser.as_deref() == Some(current) {
            state.chooser = None;
        }
        state.pages.push((paths.root.clone(), current.to_owned()));
        drop(state);
        self.set_name(current, session_name(&paths.data));
        self.show_name(window);
        true
    }

    /// The page is gone. Its claim stays until its process ended.
    pub fn closed(&self, label: &str) {
        let mut state = self.state();
        if state.chooser.as_deref() == Some(label) {
            state.chooser = None;
        }
        state.questions.remove(label);
        state.addresses.retain(|_, address| address != label);
        if state.warning.as_deref() == Some(label) {
            state.warning = None;
        }
    }

    pub fn release(&self, window: &Webview) {
        let code = self.state().end(|state| {
            state.pages.retain(|(_, label)| label != window.label());
            state.names.remove(window.label());
        });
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

    /// The person closes the tab of `page`. It never closes the window, except for a Projects tab that is alone.
    pub fn close_tab(page: &Webview) {
        let app = page.app_handle();
        let projects = app.state::<Self>();
        if projects.quitting() {
            Self::quit(app);
        } else if projects.state().chooser.as_deref() == Some(page.label()) {
            if tabs::alone(page) {
                projects.close_window(app);
            } else {
                tabs::close(page);
            }
        } else if page.label().starts_with(CONSOLE) {
            console::close_tab(page);
        } else if page.label().starts_with(ADDRESS) {
            #[cfg(unix)]
            if crate::docker::close_tab(page) {
                return;
            }
            let target = page.clone();
            unsaved::guard(app, page.label(), vec![page.clone()], move || tabs::close(&target));
        } else if let Some(workspace) = transport::workspace(page) {
            workspace.lifecycle.request_close(page, &projects);
        }
    }

    /// The person closes the window. With no local project in it that is a quit.
    pub fn close_window(&self, app: &AppHandle) {
        let running = self.state().running();
        if running == 0 || self.quitting() {
            return Self::quit(app);
        }
        // Between the last tab and the Projects tab no page can ask, and a quit without a question would stop the projects.
        let Some(front) = tabs::front(app) else { return };
        match self.begin_hide(WINDOW) {
            HideWarning::Accepted => tabs::window::hide(app),
            HideWarning::Open => {}
            HideWarning::Needed => {
                let stop: &[DialogChoice] = &[DialogChoice::KeepRunning, DialogChoice::Stop];
                let actions = if running == 1 { stop } else { &[DialogChoice::KeepRunning, DialogChoice::StopAll] };
                let app = app.clone();
                lifecycle::close_dialog(&front, lifecycle::CLOSE_WINDOW_TITLE, &lifecycle::window_closed(running), actions, move |choice| {
                    let projects = app.state::<Self>();
                    let keep = projects.finish_warning(WINDOW, choice == DialogChoice::KeepRunning);
                    if keep && projects.has_projects() {
                        tabs::window::hide(&app);
                    } else if keep || matches!(choice, DialogChoice::Stop | DialogChoice::StopAll) {
                        Self::quit(&app);
                    }
                });
            }
        }
    }

    /// The person asks to quit. A repeated request goes on to the force stop.
    pub fn quit(app: &AppHandle) {
        if app.state::<Self>().quitting() {
            app.exit(0);
            return;
        }
        let target = app.clone();
        unsaved::guard(app, "quit", tabs::pages(app), move || {
            let app = target.clone();
            console::guard(&target, Ending::Quit, move || app.exit(0));
        });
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
            tabs::window::save(app);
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
            if state.running() == 0 && first == code {
                return;
            }
            api.prevent_exit();
            repeat
        };
        if repeat {
            request_force(app);
        } else {
            #[cfg(unix)]
            crate::docker::stop_all(app);
            for window in tabs::pages(app) {
                if let Some(workspace) = transport::workspace(&window) {
                    workspace.lifecycle.stop(&window);
                }
            }
            let app = app.clone();
            if let Err(error) = std::thread::Builder::new().name("quit-grace".into()).spawn(move || {
                std::thread::sleep(collab::platform::proc::PROJECT_FORCE_GRACE);
                let target = app.clone();
                let _ = app.run_on_main_thread(move || request_force(&target));
            }) {
                eprintln!("Could not schedule the Collab force stop prompt: {error}");
            }
        }
    }
}

/// Asks to end by force the first project that still stops.
fn request_force(app: &AppHandle) {
    let asked = tabs::pages(app).into_iter().any(|window| transport::workspace(&window).is_some_and(|workspace| workspace.lifecycle.request_force(&window)));
    #[cfg(unix)]
    if !asked {
        crate::docker::request_force(app, None);
    }
    #[cfg(windows)]
    let _ = asked;
}

/// What the app calls the project in `root`: its `/rename` name, else its folder.
/// A folder with no visible name, as `/`, shows its path, cleaned the same way.
pub(crate) fn shown_name(name: Option<&str>, root: &Path) -> String {
    collab::text::window_name(name, root).unwrap_or_else(|| collab::text::plain(&root.to_string_lossy(), usize::MAX).replace('\n', ""))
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
fn only_a_claimed_page_has_a_project_name_and_it_is_one_line() {
    let projects = Projects::default();
    assert!(projects.project_name("project-1").is_none(), "the chooser has no project name");
    projects.state().pages.push((PathBuf::from("first\nproject"), "project-1".into()));
    assert_eq!(projects.project_name("project-1").as_deref(), Some("firstproject"));
    assert!(projects.project_name("project-2").is_none());
}

#[cfg(test)]
#[test]
fn a_project_shows_its_given_name_until_it_is_cleared_and_no_other_page_gets_it() {
    let projects = Projects::default();
    projects.state().pages.extend([("/work/kite", "project-1"), ("/work/orders", "project-2")].map(|(root, label)| (root.into(), label.into())));
    let names = || ["project-1", "project-2"].map(|label| projects.project_name(label).unwrap());
    assert!(projects.set_name("project-1", Some("Paper \"</script>\u{202e}\nKite".into())));
    assert_eq!(names(), ["Paper \"</script>Kite", "orders"]);
    assert!(!projects.set_name("project-1", Some("Paper \"</script>\u{202e}\nKite".into())), "the same name is no change");
    assert!(projects.set_name("project-1", Some("n".repeat(300))));
    assert_eq!(names()[0].len(), 40);
    assert!(projects.set_name("project-1", None) && !projects.set_name("project-1", None));
    assert_eq!(names(), ["kite", "orders"]);
    assert!(!projects.set_name("project-3", Some("late".into())), "a page with no project gets no name");
}

#[cfg(test)]
#[test]
fn a_folder_with_no_visible_name_shows_its_path_without_hidden_characters() {
    for (root, shown) in [("/", "/"), ("/work/\u{202e}", "/work/"), ("/wo\nrk\u{202e}/\u{200b}\n", "/work/")] {
        for name in [None, Some("\u{202e}")] {
            assert_eq!(shown_name(name, Path::new(root)), shown, "{root:?}");
        }
    }
}

#[cfg(test)]
#[test]
fn a_pending_project_claims_its_children_except_an_existing_nested_group() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("parent");
    let child = parent.join("child");
    let projects = Projects::default();
    projects.state().pages.push((parent, "project-1".to_owned()));
    let paths = Paths::new(child, dir.path().join("sock"));
    assert_eq!(projects.existing(&paths).as_deref(), Some("project-1"));
    std::fs::create_dir_all(&paths.data).unwrap();
    std::fs::create_dir(paths.data.join("db")).unwrap();
    assert_eq!(projects.existing(&paths), None);
    projects.state().pages.push((paths.root.clone(), "project-2".to_owned()));
    assert_eq!(projects.existing(&paths).as_deref(), Some("project-2"));
    projects.closed("project-2");
    assert_eq!(projects.existing(&paths).as_deref(), Some("project-2"), "the page's end must not release a project before cleanup");
}
