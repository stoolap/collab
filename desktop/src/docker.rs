//! `Start in Docker…`: a folder's group in a container of the person's own
//! Docker or Podman, on this computer only. The container has the folder and a
//! volume of its own, and the desktop reaches it through `exec` and one port
//! on 127.0.0.1. Only the start page has these commands. A group's own page
//! gets none, and no state of the container.

use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, Webview};

use crate::transport;

mod container;
mod engine;
mod folder;
mod image;
mod profile;
mod projects;
mod saved;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use projects::{Docker, Step, Target, close_tab, closed, look, open_windows, request_force, stop_all};

/// Why an operation did not happen. The Projects page has the words for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Reason {
    /// The person ended it: nothing is shown.
    Cancelled,
    /// The folder's repository is in another folder.
    OtherFolder,
    /// The detail is the repository's top folder.
    InsideRepository,
    /// The path has a character that no mount can have.
    Characters,
    /// The detail is the part of the repository that is a link.
    Link,
    /// A group of this computer runs in the folder.
    RunsHere,
    /// The folder cannot be read.
    Folder,
    NoEngine,
    NotRunning,
    /// The detail is the name of the setting or the context, never its address.
    Remote,
    Build,
    Run,
    /// The container cannot keep the group from the repository's settings.
    Unprotected,
    StillStarting,
    /// The project's volume is not on this engine.
    OtherEngine,
    /// The container ended by itself. The detail has its exit code.
    Ended,
    /// A stop or a removal left something.
    Stop,
}

/// `detail` comes from the tool, the group or the system, as one line of text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Trouble {
    pub(crate) reason: Reason,
    pub(crate) detail: String,
}

impl Reason {
    fn with(self, detail: impl Into<String>) -> Trouble {
        Trouble { reason: self, detail: detail.into() }
    }
}

impl From<Reason> for Trouble {
    fn from(reason: Reason) -> Self {
        reason.with("")
    }
}

/// The start page's part of this module. Without it the page offers no Docker.
#[derive(Serialize)]
pub(crate) struct List {
    projects: Vec<projects::Row>,
}

pub(crate) fn list(app: &AppHandle) -> List {
    List { projects: projects::list(app) }
}

/// A folder that the person picked, and why no container can have it.
#[derive(Serialize)]
pub(crate) struct Picked {
    folder: PathBuf,
    name: String,
    trouble: Option<Trouble>,
}

/// One worktree that the person must remove with Git on this computer.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct LeftWorktree {
    path: String,
    command: String,
}

/// Not on the app thread: the engine can take seconds to answer.
async fn aside<T: Send + 'static>(window: &Webview, work: impl FnOnce(&AppHandle) -> Result<T, Trouble> + Send + 'static) -> Result<T, Trouble> {
    let failed = |error: String| Reason::NotRunning.with(error);
    transport::recent_page(window).map_err(|error| failed(error.to_owned()))?;
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || work(&app)).await.map_err(|error| failed(error.to_string()))?
}

/// Whether there is an engine on this computer that a project can use.
#[tauri::command]
pub(crate) async fn docker_check(window: Webview) -> Result<(), Trouble> {
    aside(&window, |app| app.state::<Docker>().engine(&|| false).map(|_| ())).await
}

#[tauri::command]
pub(crate) async fn docker_pick(window: Webview) -> Result<Option<Picked>, Trouble> {
    let page = window.clone();
    aside(&window, move |_| {
        let failed = |error: String| Reason::Folder.with(error);
        let (send, choice) = channel();
        let target = page.clone();
        page.run_on_main_thread(move || transport::pick_folder(&target, move |_, choice| _ = send.send(choice))).map_err(|error| failed(error.to_string()))?;
        // The page can be gone before the person picks.
        let Ok(choice) = choice.recv() else { return Ok(None) };
        let Some(folder) = choice.map_err(|error| failed(error.to_string()))? else { return Ok(None) };
        let name = folder.file_name().map_or_else(|| folder.to_string_lossy(), |name| name.to_string_lossy()).into_owned();
        let trouble = folder::Folder::picked(Path::new(&folder)).err();
        Ok(Some(Picked { folder, name, trouble }))
    })
    .await
}

/// Starts or opens a project. The page gets each step on `steps`.
#[tauri::command]
pub(crate) fn docker_start(window: Webview, target: Target, attempt: u64, steps: Channel<Step>) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    projects::start(window.app_handle(), target, attempt, steps);
    Ok(())
}

#[tauri::command]
pub(crate) fn docker_cancel(window: Webview, attempt: u64) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    window.state::<Docker>().cancel(Some(attempt));
    Ok(())
}

/// The row shows how it goes, as for the stop of a local project.
#[tauri::command]
pub(crate) fn docker_stop(window: Webview, project: String) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    projects::ask_stop(window.app_handle(), project);
    Ok(())
}

/// Stops the project and starts it in a new container, which protects the repository again.
#[tauri::command]
pub(crate) fn docker_restart(window: Webview, project: String) -> Result<(), &'static str> {
    transport::recent_page(&window)?;
    projects::restart(window.app_handle(), project);
    Ok(())
}

/// Returns the folders that git still lists as worktrees, when no git is here to remove them.
#[tauri::command]
pub(crate) async fn docker_remove(window: Webview, project: String, volume: bool) -> Result<Vec<LeftWorktree>, Trouble> {
    aside(&window, move |app| projects::remove(app, &project, volume)).await
}
