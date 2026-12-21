//! Route each project to one window on the app thread.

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
    windows: Vec<(PathBuf, String)>,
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
        let paths = project.and_then(|project| project.as_deref().map(resolve).transpose());
        let existing = match &paths {
            Ok(None) => self.state().chooser.clone(),
            Ok(Some(paths)) => self.existing(paths),
            Err(_) => None,
        };
        if let Some(label) = existing
            && let Some(window) = app.get_webview_window(&label)
        {
            return focus(&window);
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
        let current = window.label();
        if let Some(label) = self.existing(paths)
            && label != current
            && let Some(existing) = window.app_handle().get_webview_window(&label)
        {
            if let Err(error) = focus(&existing) {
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
    }

    pub fn release(&self, label: &str) {
        self.state().windows.retain(|(_, window)| window != label);
    }
}

pub fn resolve(path: &Path) -> io::Result<Paths> {
    let path = collab::platform::run::absolute(path)?;
    if !path.metadata()?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, format!("Choose a project folder: {}", path.display())));
    }
    Paths::near(&path)
}

pub fn focus(window: &WebviewWindow) -> tauri::Result<()> {
    window.show()?;
    window.unminimize()?;
    window.set_focus()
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
