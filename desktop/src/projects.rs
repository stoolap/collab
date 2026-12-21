//! Route each project to one window on the app thread.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use collab::platform::paths::Paths;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::{
    lifecycle::{Lifecycle, close_window},
    transport,
};

#[derive(Default)]
pub struct Projects(Mutex<State>);

#[derive(Default)]
struct State {
    next: u64,
    chooser: Option<String>,
    windows: Vec<(PathBuf, String)>,
    hidden: HashSet<String>,
    warning: Option<String>,
    warned: bool,
    quitting: bool,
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
            return Ok(());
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
        let label = {
            let mut state = self.state();
            state.next = state.next.checked_add(1).ok_or_else(|| io::Error::other("No Collab project window labels remain"))?;
            format!("project-{}", state.next)
        };
        if matches!(paths, Ok(None)) {
            let window = transport::start_window(app, &label)?;
            self.state().chooser = Some(label);
            return window.set_focus();
        }
        let lifecycle = Lifecycle::default();
        let attach = lifecycle.clone();
        let window = transport::project_window(app, &label, lifecycle.clone(), Some(Box::new(move |terminal, wake| attach.attach(terminal, wake))))?;
        lifecycle.open_paths(&window, paths);
        Ok(())
    }

    pub fn running_window(&self, app: &AppHandle, root: &Path) -> Option<WebviewWindow> {
        let label = self.state().windows.iter().find(|(path, _)| path == root)?.1.clone();
        let window = app.get_webview_window(&label)?;
        transport::is_running(&window).then_some(window)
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
            && let Err(error) = window.set_title(&format!("{} — Collab", name.to_string_lossy()))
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
        state.windows.retain(|(_, window)| window != label);
        state.hidden.remove(label);
        if state.warning.as_deref() == Some(label) {
            state.warning = None;
        }
    }

    pub fn release(&self, label: &str) {
        self.state().windows.retain(|(_, window)| window != label);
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
        accepted && !state.quitting
    }

    pub fn hide(&self, window: &WebviewWindow) -> tauri::Result<()> {
        window.hide()?;
        self.state().hidden.insert(window.label().to_owned());
        Ok(())
    }

    pub fn show_if_hidden(&self, window: &WebviewWindow) -> tauri::Result<()> {
        if self.state().hidden.remove(window.label()) {
            window.show()?;
        }
        Ok(())
    }

    pub fn focus(&self, window: &WebviewWindow) -> tauri::Result<()> {
        window.show()?;
        self.state().hidden.remove(window.label());
        window.unminimize()?;
        window.set_focus()
    }

    pub fn quitting(&self) -> bool {
        self.state().quitting
    }

    pub fn exit_requested(&self, app: &AppHandle, api: &tauri::ExitRequestApi) {
        self.state().quitting = true;
        let mut wait = false;
        let mut idle = Vec::new();
        for window in app.webview_windows().into_values() {
            if transport::workspace(&window).is_some_and(|workspace| workspace.lifecycle.stop(&window)) {
                wait = true;
            } else {
                idle.push(window);
            }
        }
        if wait {
            api.prevent_exit();
            for window in idle {
                close_window(&window);
            }
        }
    }
}

pub fn resolve(path: &Path) -> io::Result<Paths> {
    let path = collab::platform::run::absolute(path)?;
    if !path.metadata()?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, format!("Choose a project folder: {}", path.display())));
    }
    Paths::near(&path)
}

#[cfg(target_os = "macos")]
pub const QUIT_MENU: &str = "quit-collab";

#[cfg(target_os = "macos")]
pub fn mac_menu(app: &AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{Menu, MenuItem, MenuItemKind};

    let menu = Menu::default(app)?;
    // Native terminate: bypasses Tauri's ExitRequested event. Keep the other default items.
    let items = menu.items()?;
    let Some(MenuItemKind::Submenu(app_menu)) = items.first() else {
        return Err(io::Error::other("Collab application menu is missing").into());
    };
    let position = app_menu.items()?.len().checked_sub(1).ok_or_else(|| io::Error::other("Collab application menu is empty"))?;
    app_menu.remove_at(position)?;
    app_menu.append(&MenuItem::with_id(app, QUIT_MENU, "Quit Collab", true, Some("Cmd+Q"))?)?;
    Ok(menu)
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
    assert_eq!(projects.existing(&paths), None);
}
