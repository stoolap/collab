//! Route each project to one window on the app thread.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use collab::platform::paths::Paths;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::{lifecycle::Lifecycle, transport};

#[derive(Default)]
pub struct Projects(Mutex<State>);

#[derive(Default)]
struct State {
    next: u64,
    chooser: Option<String>,
    // Keep a claim until the runtime cleans up, independently of window destruction.
    windows: Vec<(PathBuf, String)>,
    hidden: HashSet<String>,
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

    pub fn project_window(&self, app: &AppHandle, root: &Path) -> Option<WebviewWindow> {
        let label = self.state().windows.iter().find(|(path, _)| path == root)?.1.clone();
        app.get_webview_window(&label)
    }

    pub fn claimed(&self) -> Vec<(PathBuf, String)> {
        self.state().windows.clone()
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
            && let Err(error) = window.set_title(&format!("{} · collab", name.to_string_lossy()))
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
        transport::recent_shown(window);
        window.set_focus()
    }

    pub fn quitting(&self) -> bool {
        self.state().exit_code.is_some()
    }

    pub fn exit_requested(&self, app: &AppHandle, code: Option<i32>, api: &tauri::ExitRequestApi) {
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
    assert_eq!(projects.existing(&paths).as_deref(), Some("project-2"), "window destruction must not release a project before cleanup");
}
