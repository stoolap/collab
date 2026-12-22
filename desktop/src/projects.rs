//! Route each project to one window on the app thread.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use collab::platform::paths::{Paths, session_name};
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
    /// The person's `/rename` name of a project, by its window's label.
    names: HashMap<String, String>,
    hidden: HashSet<String>,
    #[cfg(any(test, target_os = "macos"))]
    leaving: Leaving,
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

/// The windows that hide when they are out of fullscreen. macOS keeps the empty
/// Space of a window that hides in fullscreen.
#[cfg(any(test, target_os = "macos"))]
#[derive(Default)]
struct Leaving {
    turn: u64,
    windows: HashMap<String, u64>,
}

#[cfg(any(test, target_os = "macos"))]
impl Leaving {
    /// Return no turn for a window that already waits.
    fn begin(&mut self, label: &str) -> Option<u64> {
        if self.windows.contains_key(label) {
            return None;
        }
        self.turn += 1;
        self.windows.insert(label.to_owned(), self.turn);
        Some(self.turn)
    }

    /// The window is out of fullscreen, or the person wants it back. Return whether it waited.
    fn end(&mut self, label: &str) -> bool {
        self.windows.remove(label).is_some()
    }

    /// The limit of one wait passed. Return whether that wait is still open.
    fn time_out(&mut self, label: &str, turn: u64) -> bool {
        self.windows.get(label) == Some(&turn) && self.end(label)
    }
}

/// The exit animation takes less than a second.
#[cfg(target_os = "macos")]
const FULLSCREEN_EXIT: std::time::Duration = std::time::Duration::from_secs(3);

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
        #[cfg(target_os = "macos")]
        {
            let target = window.clone();
            let watched = crate::placement::watch_fullscreen_exit(&window, move || target.state::<Self>().left_fullscreen(&target));
            if let Err(error) = watched {
                eprintln!("Could not watch the Collab project window's fullscreen: {error}");
            }
        }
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

    /// An address window is no local project: Quit does not wait for it.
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

    /// What each title, menu row and notice calls the project in `label`.
    pub fn project_name(&self, label: &str) -> Option<String> {
        let state = self.state();
        let (root, _) = state.windows.iter().find(|(_, current)| current == label)?;
        Some(shown_name(state.names.get(label).map(String::as_str), root))
    }

    /// The person's `/rename` name of the project in `window` is now `name`. Call it on the main thread.
    pub fn rename(&self, window: &WebviewWindow, name: Option<String>) {
        if self.set_name(window.label(), name) {
            self.show_name(window);
            transport::recent_changed(window.app_handle());
        }
    }

    /// Return false when the project has that name already, or the window has no project.
    fn set_name(&self, label: &str, name: Option<String>) -> bool {
        let mut state = self.state();
        if state.names.get(label) == name.as_ref() || !state.windows.iter().any(|(_, current)| current == label) {
            return false;
        }
        match name {
            Some(name) => state.names.insert(label.to_owned(), name),
            None => state.names.remove(label),
        };
        true
    }

    fn show_name(&self, window: &WebviewWindow) {
        if let Some(name) = self.project_name(window.label())
            && let Err(error) = window.set_title(&name)
        {
            eprintln!("Could not name the Collab project window: {error}");
        }
        self.publish_title(window);
    }

    pub(crate) fn caption_title_script(&self, label: &str) -> Option<String> {
        self.project_name(label).as_deref().map(|name| caption_title_script(name, usize::MAX))
    }

    pub(crate) fn publish_title(&self, window: &WebviewWindow) {
        if let Some(script) = self.caption_title_script(window.label()) {
            let _ = window.eval(script);
        }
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
        self.set_name(current, session_name(&paths.data));
        self.show_name(window);
        true
    }

    pub fn destroyed(&self, label: &str) {
        let mut state = self.state();
        if state.chooser.as_deref() == Some(label) {
            state.chooser = None;
        }
        state.hidden.remove(label);
        #[cfg(any(test, target_os = "macos"))]
        state.leaving.end(label);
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
            state.names.remove(window.label());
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
        #[cfg(target_os = "macos")]
        if self.leave_fullscreen(window)? {
            return Ok(());
        }
        self.save_place(window);
        self.conceal(window)
    }

    fn conceal(&self, window: &WebviewWindow) -> tauri::Result<()> {
        window.hide()?;
        self.state().hidden.insert(window.label().to_owned());
        transport::suspend(window, true);
        Ok(())
    }

    /// Return whether the window hides later, when it is out of fullscreen.
    #[cfg(target_os = "macos")]
    fn leave_fullscreen(&self, window: &WebviewWindow) -> tauri::Result<bool> {
        let label = window.label();
        if self.state().leaving.windows.contains_key(label) {
            return Ok(true);
        }
        if !window.is_fullscreen()? {
            return Ok(false);
        }
        let Some(turn) = self.state().leaving.begin(label) else { return Ok(true) };
        let target = window.clone();
        let started = std::thread::Builder::new().name("fullscreen-exit".into()).spawn(move || {
            std::thread::sleep(FULLSCREEN_EXIT);
            let window = target.clone();
            let _ = target.run_on_main_thread(move || {
                let projects = window.state::<Self>();
                let open = projects.state().leaving.time_out(window.label(), turn);
                // The window can still have the bounds of the screen, so its place is not saved.
                if open && let Err(error) = projects.conceal(&window) {
                    eprintln!("Could not hide the Collab project window: {error}");
                }
            });
        });
        if let Err(error) = started.map_err(tauri::Error::from).and_then(|_| window.set_fullscreen(false)) {
            eprintln!("Could not take the Collab project window out of fullscreen: {error}");
            self.state().leaving.end(label);
            return Ok(false);
        }
        Ok(true)
    }

    #[cfg(target_os = "macos")]
    fn left_fullscreen(&self, window: &WebviewWindow) {
        let waited = self.state().leaving.end(window.label());
        if waited {
            self.save_place(window);
            if let Err(error) = self.conceal(window) {
                eprintln!("Could not hide the Collab project window: {error}");
            }
        }
    }

    /// The person wants the window, so it does not hide after fullscreen.
    fn keep_shown(&self, window: &WebviewWindow) {
        #[cfg(any(test, target_os = "macos"))]
        self.state().leaving.end(window.label());
        #[cfg(not(any(test, target_os = "macos")))]
        let _ = window;
    }

    pub fn show_if_hidden(&self, window: &WebviewWindow) -> tauri::Result<()> {
        self.keep_shown(window);
        if self.state().hidden.remove(window.label()) {
            transport::suspend(window, false);
            window.show()?;
        }
        Ok(())
    }

    pub fn focus(&self, window: &WebviewWindow) -> tauri::Result<()> {
        self.keep_shown(window);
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

/// What the app calls the project in `root`: its `/rename` name, else its folder.
/// A folder with no visible name, as `/`, shows its path, cleaned the same way.
pub(crate) fn shown_name(name: Option<&str>, root: &Path) -> String {
    collab::text::window_name(name, root).unwrap_or_else(|| collab::text::plain(&root.to_string_lossy(), usize::MAX).replace('\n', ""))
}

pub(crate) fn caption_title_script(name: &str, limit: usize) -> String {
    let name = collab::text::plain(name, limit).replace('\n', "");
    let name = serde_json::json!(name);
    format!("document.documentElement.setAttribute('data-window-title',{name});window.dispatchEvent(new Event('window-controls-change'))")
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

#[test]
fn a_window_hides_once_after_fullscreen_or_after_the_limit() {
    let mut leaving = Leaving::default();
    let first = leaving.begin("project-1").unwrap();
    assert_eq!(leaving.begin("project-1"), None, "a second close starts no second wait");
    assert!(leaving.end("project-1"), "the exit ended");
    assert!(!leaving.end("project-1") && !leaving.time_out("project-1", first), "it hides once");

    let shown = leaving.begin("project-1").unwrap();
    assert!(leaving.end("project-1"), "the person opened it again");
    let late = leaving.begin("project-1").unwrap();
    assert!(!leaving.time_out("project-1", shown), "the limit of an old wait does not end a new one");
    assert!(!leaving.time_out("project-2", late));
    assert!(leaving.time_out("project-1", late), "no exit came");
    assert!(!leaving.end("project-1"), "a late exit does not hide it again");
}

#[cfg(test)]
#[test]
fn a_caption_gets_only_its_assigned_project_at_load_and_after_the_chooser() {
    let projects = Projects::default();
    let label = "project-1";
    assert!(projects.caption_title_script(label).is_none(), "the chooser has no project title");
    let name = "first\nproject";
    projects.state().windows.push((PathBuf::from(name), label.into()));
    assert_eq!(projects.caption_title_script(label), Some(caption_title_script(name, usize::MAX)));
    assert!(projects.caption_title_script("project-2").is_none());
    assert_eq!(projects.project_name(label).as_deref(), Some("firstproject"));
}

#[cfg(test)]
#[test]
fn a_project_shows_its_given_name_until_it_is_cleared_and_no_other_window_gets_it() {
    let projects = Projects::default();
    projects.state().windows.extend([("/work/kite", "project-1"), ("/work/orders", "project-2")].map(|(root, label)| (root.into(), label.into())));
    let names = || ["project-1", "project-2"].map(|label| projects.project_name(label).unwrap());
    assert!(projects.set_name("project-1", Some("Paper \"</script>\u{202e}\nKite".into())));
    assert_eq!(names(), ["Paper \"</script>Kite", "orders"]);
    assert_eq!(projects.caption_title_script("project-1"), Some(caption_title_script("Paper \"</script>Kite", usize::MAX)));
    assert!(!projects.set_name("project-1", Some("Paper \"</script>\u{202e}\nKite".into())), "the same name is no change");
    assert!(projects.set_name("project-1", Some("n".repeat(300))));
    assert_eq!(names()[0].len(), 40);
    assert!(projects.set_name("project-1", None) && !projects.set_name("project-1", None));
    assert_eq!(names(), ["kite", "orders"]);
    assert!(!projects.set_name("project-3", Some("late".into())), "a window with no project gets no name");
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
fn a_caption_writes_json_encoded_plain_text_on_one_line() {
    let script = caption_title_script("quote\" </script>\nname\u{202e}", usize::MAX);
    let value = script
        .strip_prefix("document.documentElement.setAttribute('data-window-title',")
        .unwrap()
        .strip_suffix(");window.dispatchEvent(new Event('window-controls-change'))")
        .unwrap();
    assert_eq!(serde_json::from_str::<String>(value).unwrap(), "quote\" </script>name");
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
