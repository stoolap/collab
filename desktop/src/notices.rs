//! Rust notification policy. The app supplies the live window and its focus.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};

use collab::app::{StatusEvent, WaitKind, Waiting};
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::{projects::Projects, transport};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod tray;

#[derive(Default)]
pub(crate) struct Notifications {
    notices: Mutex<Notices>,
    #[cfg(target_os = "linux")]
    linux: linux::Backend,
    #[cfg(target_os = "macos")]
    macos: macos::Backend,
}

impl Notifications {
    #[cfg(target_os = "windows")]
    pub fn setup(app: &AppHandle) {
        if let Err(error) = tray::setup(app) {
            eprintln!("Could not open the Collab tray icon: {error}");
        }
    }

    pub fn change(window: &WebviewWindow, generation: u64, name: &str, event: StatusEvent, waiting: &[Waiting]) {
        let app = window.app_handle();
        if app.state::<Projects>().quitting() {
            return;
        }
        let state = app.state::<Self>();
        // Windows gets the aggregate in its tray. Its native notification path lands separately.
        let focused = cfg!(target_os = "windows") || (window.is_focused().unwrap_or(true) && window.is_visible().unwrap_or(true));
        let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).change(window.label(), generation, name, focused, event, waiting);
        // Only this project's wait count can change the badge in this update.
        if changes.badge.is_some() {
            transport::recent_changed(app);
        }
        state.apply(app, changes);
    }

    pub fn waiting(window: &WebviewWindow, generation: u64) -> usize {
        window.try_state::<Self>().map_or(0, |state| state.notices.lock().unwrap_or_else(PoisonError::into_inner).waiting(window.label(), generation))
    }

    pub fn retire(app: &AppHandle, label: &str) {
        if let Some(state) = app.try_state::<Self>() {
            let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).retire(label);
            state.apply(app, changes);
        }
    }

    pub fn clear(app: &AppHandle) {
        let state = app.state::<Self>();
        let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).clear();
        state.apply(app, changes);
    }

    pub fn stop(app: &AppHandle) {
        Self::clear(app);
        #[cfg(target_os = "linux")]
        app.state::<Self>().linux.stop();
        #[cfg(target_os = "macos")]
        app.state::<Self>().macos.stop();
    }

    #[cfg(not(target_os = "windows"))]
    fn window(app: &AppHandle, id: u64) -> Option<WebviewWindow> {
        if app.state::<Projects>().quitting() {
            return None;
        }
        let state = app.state::<Self>();
        let target = state.notices.lock().unwrap_or_else(PoisonError::into_inner).target(id).map(|(label, generation)| (label.to_owned(), generation));
        let (label, generation) = target?;
        let window = app.get_webview_window(&label)?;
        transport::workspace(&window).is_some_and(|workspace| workspace.lifecycle.accepts_notice(generation)).then_some(window)
    }

    #[cfg(not(target_os = "windows"))]
    fn activate(app: &AppHandle, id: u64) {
        if let Some(window) = Self::window(app, id)
            && let Err(error) = app.state::<Projects>().focus(&window)
        {
            eprintln!("Could not raise the Collab project window: {error}");
        }
    }

    fn apply(&self, app: &AppHandle, changes: Changes) {
        #[cfg(target_os = "linux")]
        self.linux.apply(app, changes);
        #[cfg(target_os = "macos")]
        self.macos.apply(app, changes);
        #[cfg(target_os = "windows")]
        if let Some(count) = changes.badge
            && let Err(error) = tray::badge(app, count)
        {
            eprintln!("Could not update the Collab tray icon: {error}");
        }
    }
}

#[derive(Default)]
pub(super) struct Notices {
    next: u64,
    projects: HashMap<String, Project>,
}

struct Project {
    generation: u64,
    waiting: Vec<((WaitKind, i64), Option<u64>)>,
    tasks: HashSet<i64>,
    finished: Vec<u64>,
}

impl Project {
    fn notifications(&self) -> impl Iterator<Item = u64> + '_ {
        self.waiting.iter().filter_map(|(_, id)| *id).chain(self.finished.iter().copied())
    }
}

#[derive(Default)]
pub(super) struct Changes {
    pub show: Vec<Notice>,
    pub close: Vec<u64>,
    pub badge: Option<usize>,
}

#[cfg_attr(all(target_os = "windows", not(test)), allow(dead_code, reason = "Windows ships the tray first; native notification delivery is separate"))]
pub(super) struct Notice {
    pub id: u64,
    pub project: String,
    pub text: String,
}

impl Notices {
    fn waiting(&self, label: &str, generation: u64) -> usize {
        self.projects.get(label).filter(|project| project.generation == generation).map_or(0, |project| project.waiting.len())
    }

    pub fn change(&mut self, label: &str, generation: u64, name: &str, focused: bool, event: StatusEvent, waiting: &[Waiting]) -> Changes {
        let mut changes = Changes::default();
        if self.projects.get(label).is_some_and(|p| p.generation > generation) {
            return changes;
        }
        let before = self.total();
        if self.projects.get(label).is_some_and(|p| p.generation != generation) {
            self.remove(label, &mut changes);
        }
        let project =
            self.projects.entry(label.to_owned()).or_insert_with(|| Project { generation, waiting: Vec::new(), tasks: HashSet::new(), finished: Vec::new() });
        let mut show = |text: String| {
            if focused {
                return None;
            }
            self.next += 1;
            changes.show.push(Notice { id: self.next, project: name.to_owned(), text });
            Some(self.next)
        };
        match event {
            StatusEvent::Changed => {
                let mut old = std::mem::take(&mut project.waiting);
                for item in waiting {
                    let key = (item.kind, item.key);
                    let id = if let Some(i) = old.iter().position(|(entry, _)| *entry == key) {
                        old.swap_remove(i).1
                    } else {
                        let kind = match item.kind {
                            WaitKind::Permission => "needs your permission",
                            WaitKind::Question => "asked a question",
                            WaitKind::Plan => "submitted a plan for approval",
                            WaitKind::Poll => "opened a poll",
                        };
                        show(format!("{} {kind}", item.member))
                    };
                    project.waiting.push((key, id));
                }
                changes.close.extend(old.into_iter().filter_map(|(_, id)| id));
            }
            StatusEvent::TaskFinished { id, .. } => {
                if project.tasks.insert(id)
                    && let Some(id) = show("A task finished".into())
                {
                    project.finished.push(id);
                }
            }
        }
        let after = self.total();
        changes.badge = (before != after).then_some(after);
        changes
    }

    #[cfg(any(test, not(target_os = "windows")))]
    pub fn target(&self, id: u64) -> Option<(&str, u64)> {
        self.projects.iter().find_map(|(label, project)| project.notifications().any(|notice| notice == id).then_some((label.as_str(), project.generation)))
    }

    pub fn retire(&mut self, label: &str) -> Changes {
        let before = self.total();
        let mut changes = Changes::default();
        self.remove(label, &mut changes);
        let after = self.total();
        changes.badge = (before != after).then_some(after);
        changes
    }

    fn clear(&mut self) -> Changes {
        let badge = (self.total() != 0).then_some(0);
        let close = self.projects.drain().flat_map(|(_, project)| project.waiting.into_iter().filter_map(|(_, id)| id).chain(project.finished)).collect();
        Changes { show: Vec::new(), close, badge }
    }

    fn remove(&mut self, label: &str, changes: &mut Changes) {
        if let Some(project) = self.projects.remove(label) {
            changes.close.extend(project.notifications());
        }
    }

    fn total(&self) -> usize {
        self.projects.values().map(|p| p.waiting.len()).sum()
    }
}

#[cfg(test)]
mod tests;
