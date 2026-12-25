//! Rust notification policy. The app supplies the live window and its focus.

use std::collections::{HashMap, HashSet};
#[cfg(not(target_os = "linux"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use collab::app::{StatusEvent, UnreadMessage, WaitKind, Waiting};
use tauri::{AppHandle, Manager, Url, Webview};

use crate::projects::{ADDRESS, Projects};
use crate::{page_requests, tabs, transport};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(not(target_os = "linux"), test))]
mod logo;
#[cfg(target_os = "macos")]
mod macos;
mod page;
// Linux has no tray icon: GNOME shows none without an extension, and it needs one more system library.
#[cfg(not(target_os = "linux"))]
mod tray;
#[cfg(target_os = "windows")]
mod windows;

pub(crate) use page::SCHEME;
use page::{Page, Request};

#[derive(Default)]
pub(crate) struct Notifications {
    notices: Mutex<Notices>,
    #[cfg(not(target_os = "linux"))]
    projects_pending: AtomicBool,
    #[cfg(target_os = "linux")]
    linux: linux::Backend,
    #[cfg(target_os = "macos")]
    macos: macos::Backend,
    #[cfg(windows)]
    windows: windows::Backend,
}

impl Notifications {
    #[cfg(not(target_os = "linux"))]
    pub fn setup(app: &AppHandle) {
        #[cfg(windows)]
        app.state::<Self>().windows.setup(&app.config().identifier);
        if let Err(error) = tray::setup(app) {
            eprintln!("Could not open the Collab tray icon: {error}");
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn projects_changed(app: &AppHandle) {
        let Some(notices) = app.try_state::<Self>() else { return };
        if notices.projects_pending.swap(true, Ordering::Relaxed) {
            return;
        }
        let target = app.clone();
        if app
            .run_on_main_thread(move || {
                target.state::<Self>().projects_pending.store(false, Ordering::Relaxed);
                let rows = crate::switcher::rows(&target);
                #[cfg(target_os = "macos")]
                if let Err(error) = crate::menu::refresh(&target, &rows) {
                    eprintln!("Could not update the Collab Window menu: {error}");
                }
                #[cfg(target_os = "macos")]
                if let Err(error) = crate::file_menu::refresh(&target) {
                    eprintln!("Could not update Open Recent in the Collab File menu: {error}");
                }
                tray::refresh(&target, rows);
            })
            .is_err()
        {
            notices.projects_pending.store(false, Ordering::Relaxed);
        }
    }

    pub fn change(window: &Webview, generation: u64, name: &str, event: StatusEvent, waiting: &[Waiting]) {
        let app = window.app_handle();
        if app.state::<Projects>().quitting() {
            return;
        }
        let state = app.state::<Self>();
        let focused = state.at_page(window);
        let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).change(window.label(), generation, name, focused, event, waiting);
        // Only this project's wait count can change the badge in this update.
        if changes.badge.is_some() {
            transport::recent_changed(app);
        }
        state.apply(app, changes);
    }

    /// The last unread message to the person, or failed turn, of a project
    /// that `change` told of. It counts nothing on the badge.
    pub fn message(window: &Webview, generation: u64, name: &str, message: Option<&UnreadMessage>) {
        let app = window.app_handle();
        if app.state::<Projects>().quitting() {
            return;
        }
        let state = app.state::<Self>();
        let focused = state.at_page(window);
        let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).message(window.label(), generation, name, focused, message);
        // The tab names a failed turn's member itself.
        if !changes.show.is_empty() && message.is_some_and(|message| !message.failed) {
            tabs::notice(window);
        }
        state.apply(app, changes);
    }

    /// Whether the person needs no notice of this page.
    fn at_page(&self, window: &Webview) -> bool {
        #[cfg(windows)]
        if self.windows.session().is_none() {
            return true;
        }
        tabs::in_front(window)
    }

    /// A request of the page in the address window `label`, which shows the group at `site`.
    pub fn page(app: &AppHandle, label: &str, site: &str, url: &Url, from_site: impl FnOnce(&Webview) -> bool) {
        if app.state::<Projects>().quitting() {
            return;
        }
        let Some(window) = tabs::page(app, label) else { return };
        let mut shown = false;
        match Request::read(url) {
            Some(Request::Working(on)) => tabs::remote_working(&window, on),
            Some(Request::Waiting(count)) => {
                if from_site(&window) && !tabs::remote_is_lost(&window) {
                    Self::set_page_waiting(&window, count);
                }
            }
            Some(request) => {
                let state = app.state::<Self>();
                let focused = tabs::in_front(&window);
                let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).page(label, site, focused, Instant::now(), request);
                shown = !changes.show.is_empty();
                if shown {
                    tabs::notice(&window);
                }
                state.apply(app, changes);
            }
            None => {}
        }
        page_requests::answer(&window, shown);
    }

    pub fn set_page_waiting(window: &Webview, count: u8) {
        let app = window.app_handle();
        let Some(state) = app.try_state::<Self>() else { return };
        let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).page_waiting(window.label(), count);
        if changes.badge.is_some() {
            tabs::remote_waiting(window, count != 0);
            state.apply(app, changes);
            transport::recent_changed(app);
        }
    }

    pub fn page_waiting(app: &AppHandle, label: &str) -> usize {
        app.try_state::<Self>().map_or(0, |state| state.notices.lock().unwrap_or_else(PoisonError::into_inner).page_count(label).into())
    }

    #[cfg(all(test, target_os = "linux"))]
    pub fn total_waiting(app: &AppHandle) -> usize {
        app.state::<Self>().notices.lock().unwrap_or_else(PoisonError::into_inner).total()
    }

    pub fn waiting(window: &Webview, generation: u64) -> usize {
        window.try_state::<Self>().map_or(0, |state| state.notices.lock().unwrap_or_else(PoisonError::into_inner).waiting(window.label(), generation))
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn waiting_keys(window: &Webview) -> Vec<(WaitKind, i64)> {
        let state = window.state::<Self>();
        let notices = state.notices.lock().unwrap_or_else(PoisonError::into_inner);
        notices.projects.get(window.label()).map_or_else(Vec::new, |project| project.waiting.iter().map(|(key, _)| *key).collect())
    }

    #[cfg(any(test, not(target_os = "linux")))]
    pub fn update_ready(app: &AppHandle, version: &str) {
        #[cfg(target_os = "linux")]
        Self::show_update(app, version);
        #[cfg(target_os = "macos")]
        macos::update_ready(app, version);
        #[cfg(windows)]
        if app.state::<Self>().windows.session().is_some() {
            Self::show_update(app, version);
        }
    }

    /// The number of the open update notice. Notices are numbered from 1.
    #[cfg(all(test, target_os = "linux"))]
    pub fn update_notice(app: &AppHandle) -> Option<u64> {
        app.state::<Self>().notices.lock().unwrap_or_else(PoisonError::into_inner).update
    }

    #[cfg(any(test, not(target_os = "linux")))]
    fn show_update(app: &AppHandle, version: &str) {
        let projects = app.state::<Projects>();
        if projects.quitting() {
            return;
        }
        let state = app.state::<Self>();
        let visible = projects.chooser(app).is_some_and(|start| tabs::visible(&start));
        let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).update_ready(version, visible);
        if !changes.show.is_empty() {
            state.apply(app, changes);
        }
    }

    /// Whether the notice is the app's own one. Its click shows the Projects tab.
    fn is_own(app: &AppHandle, id: u64) -> bool {
        app.state::<Self>().notices.lock().unwrap_or_else(PoisonError::into_inner).is_own(id)
    }

    /// The container of a Docker project can write the repository's settings now. The project's own page does not
    /// say it, so the notice shows also over that page.
    #[cfg(unix)]
    pub fn unprotected(app: &AppHandle, project: &str, name: &str) {
        let projects = app.state::<Projects>();
        if projects.quitting() || projects.chooser(app).is_some_and(|start| tabs::visible(&start)) {
            return;
        }
        let state = app.state::<Self>();
        let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).unprotected(project, name);
        state.apply(app, changes);
    }

    #[cfg(unix)]
    pub fn protected(app: &AppHandle, project: &str) {
        let state = app.state::<Self>();
        let close = state.notices.lock().unwrap_or_else(PoisonError::into_inner).unprotected.remove(project);
        state.apply(app, Changes { close: close.into_iter().collect(), ..Changes::default() });
    }

    /// The open notice of a Docker project that lost its protection.
    #[cfg(all(test, target_os = "linux"))]
    pub fn unprotected_notice(app: &AppHandle, project: &str) -> Option<u64> {
        app.state::<Self>().notices.lock().unwrap_or_else(PoisonError::into_inner).unprotected.get(project).copied()
    }

    pub fn retire(app: &AppHandle, label: &str) {
        if let Some(state) = app.try_state::<Self>() {
            let changes = state.notices.lock().unwrap_or_else(PoisonError::into_inner).retire(label);
            if label.starts_with(ADDRESS) && changes.badge.is_some() {
                transport::recent_changed(app);
            }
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
        #[cfg(windows)]
        app.state::<Self>().windows.clear();
    }

    fn window(app: &AppHandle, id: u64) -> Option<Webview> {
        if app.state::<Projects>().quitting() {
            return None;
        }
        let state = app.state::<Self>();
        let notices = state.notices.lock().unwrap_or_else(PoisonError::into_inner);
        let page = notices.page_of(id).map(str::to_owned);
        let target = notices.target(id).map(|(label, generation)| (label.to_owned(), generation));
        drop(notices);
        if let Some(label) = page {
            return tabs::page(app, &label);
        }
        let (label, generation) = target?;
        let window = tabs::page(app, &label)?;
        transport::workspace(&window).is_some_and(|workspace| workspace.lifecycle.accepts_notice(generation)).then_some(window)
    }

    /// Does what a click on the notice `id` asks for.
    pub(crate) fn activate(app: &AppHandle, id: u64) {
        if Self::is_own(app, id) {
            crate::show_projects(app);
            return;
        }
        let Some(window) = Self::window(app, id) else { return };
        let message = app.state::<Self>().notices.lock().unwrap_or_else(PoisonError::into_inner).message_of(id);
        tabs::raise(&window);
        // Never put text of the page or of the notice in this script.
        if window.label().starts_with(ADDRESS) {
            let _ = window.eval("window.__collabNoticeClick?.()");
        } else if let Some(serial) = message {
            let _ = window.eval(format!("window.__collabNoticeClick?.({serial})"));
        }
    }

    /// An open notice of the project `label`.
    #[cfg(all(test, target_os = "linux"))]
    pub fn notice_of(app: &AppHandle, label: &str) -> Option<u64> {
        app.state::<Self>().notices.lock().unwrap_or_else(PoisonError::into_inner).projects.get(label).and_then(|project| project.notifications().next())
    }

    /// The open notice of the last message in the project `label`.
    #[cfg(all(test, target_os = "linux"))]
    pub fn message_notice(app: &AppHandle, label: &str) -> Option<u64> {
        app.state::<Self>().notices.lock().unwrap_or_else(PoisonError::into_inner).projects.get(label)?.message?.1
    }

    /// The open notice of the address window `label`.
    #[cfg(all(test, target_os = "linux"))]
    pub fn page_notice(app: &AppHandle, label: &str) -> Option<u64> {
        app.state::<Self>().notices.lock().unwrap_or_else(PoisonError::into_inner).pages.get(label).and_then(|page| page.open)
    }

    #[cfg(windows)]
    pub fn activate_click(app: &AppHandle, click: crate::launch::NoticeClick) {
        if let Some(id) = click.active_id(app.state::<Self>().windows.session()) {
            Self::activate(app, id);
        }
    }

    fn apply(&self, app: &AppHandle, changes: Changes) {
        #[cfg(target_os = "linux")]
        self.linux.apply(app, changes);
        #[cfg(not(target_os = "linux"))]
        if let Some(count) = changes.badge
            && let Err(error) = tray::badge(app, count)
        {
            eprintln!("Could not update the Collab tray icon: {error}");
        }
        #[cfg(target_os = "macos")]
        self.macos.apply(app, changes);
        #[cfg(target_os = "windows")]
        self.windows.apply(changes);
    }
}

#[derive(Default)]
pub(super) struct Notices {
    next: u64,
    projects: HashMap<String, Project>,
    /// By the label of the address window.
    pages: HashMap<String, Page>,
    #[cfg(any(test, not(target_os = "linux")))]
    announced_updates: HashSet<String>,
    #[cfg(any(test, not(target_os = "linux")))]
    update: Option<u64>,
    /// By the id of the Docker project.
    #[cfg(unix)]
    unprotected: HashMap<String, u64>,
}

struct Project {
    generation: u64,
    waiting: Vec<((WaitKind, i64), Option<u64>)>,
    /// The serial of the last unread message, and its notice.
    message: Option<(u64, Option<u64>)>,
    tasks: HashSet<i64>,
    /// The notices of finished tasks, or the later one that all members are idle.
    finished: Vec<u64>,
}

impl Project {
    fn notifications(&self) -> impl Iterator<Item = u64> + '_ {
        self.waiting.iter().filter_map(|(_, id)| *id).chain(self.message.and_then(|(_, id)| id)).chain(self.finished.iter().copied())
    }
}

#[derive(Default)]
pub(super) struct Changes {
    pub show: Vec<Notice>,
    pub close: Vec<u64>,
    pub badge: Option<usize>,
}

pub(super) struct Notice {
    pub id: u64,
    pub project: String,
    pub text: String,
}

impl Notices {
    #[cfg(any(test, not(target_os = "linux")))]
    fn update_ready(&mut self, version: &str, chooser_visible: bool) -> Changes {
        if chooser_visible || !self.announced_updates.insert(version.to_owned()) {
            return Changes::default();
        }
        self.next += 1;
        let id = self.next;
        Changes {
            show: vec![Notice { id, project: "Updates".into(), text: format!("Collab {version} is ready. Open Collab to review the update.") }],
            close: self.update.replace(id).into_iter().collect(),
            badge: None,
        }
    }

    #[cfg(windows)]
    fn is_own(&self, id: u64) -> bool {
        self.update == Some(id)
    }

    #[cfg(unix)]
    fn is_own(&self, id: u64) -> bool {
        #[cfg(any(test, not(target_os = "linux")))]
        if self.update == Some(id) {
            return true;
        }
        self.unprotected.values().any(|open| *open == id)
    }

    #[cfg(unix)]
    fn unprotected(&mut self, project: &str, name: &str) -> Changes {
        self.next += 1;
        let notice = Notice {
            id: self.next,
            project: format!("{name}’s Git settings are not protected"),
            text: format!("Restart {name} in Collab to protect them again."),
        };
        Changes { close: self.unprotected.insert(project.to_owned(), notice.id).into_iter().collect(), show: vec![notice], badge: None }
    }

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
        let project = self.projects.entry(label.to_owned()).or_insert_with(|| Project {
            generation,
            waiting: Vec::new(),
            message: None,
            tasks: HashSet::new(),
            finished: Vec::new(),
        });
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
            // It says the same of the tasks, so it takes the place of their notices.
            StatusEvent::Idle { text } => {
                if let Some(id) = show(text) {
                    changes.close.append(&mut project.finished);
                    project.finished.push(id);
                }
            }
        }
        let after = self.total();
        changes.badge = (before != after).then_some(after);
        changes
    }

    /// One notice for each message; a new one takes the place of the last.
    fn message(&mut self, label: &str, generation: u64, name: &str, focused: bool, message: Option<&UnreadMessage>) -> Changes {
        let mut changes = Changes::default();
        let Some(project) = self.projects.get_mut(label).filter(|project| project.generation == generation) else { return changes };
        if project.message.map(|(serial, _)| serial) == message.map(|message| message.serial) {
            return changes;
        }
        changes.close.extend(project.message.take().and_then(|(_, id)| id));
        if let Some(message) = message {
            let id = (!focused).then(|| {
                self.next += 1;
                changes.show.push(Notice { id: self.next, project: name.to_owned(), text: message.text.clone() });
                self.next
            });
            project.message = Some((message.serial, id));
        }
        changes
    }

    /// A page's notice never counts toward the badge.
    fn page(&mut self, label: &str, site: &str, focused: bool, now: Instant, request: Request) -> Changes {
        let text = match request {
            Request::Show(text) if !focused => Some(text),
            Request::Working(_) | Request::Waiting(_) => return Changes::default(),
            _ => None,
        };
        let page = self.pages.entry(label.to_owned()).or_default();
        if text.is_some() && !page.admit(now) {
            // Over the limit the last notice stays: its click still raises the window.
            return Changes::default();
        }
        let mut changes = Changes { close: page.open.take().into_iter().collect(), ..Changes::default() };
        if let Some(text) = text {
            self.next += 1;
            page.open = Some(self.next);
            changes.show.push(Notice { id: self.next, project: site.to_owned(), text });
        }
        changes
    }

    fn page_of(&self, id: u64) -> Option<&str> {
        self.pages.iter().find_map(|(label, page)| (page.open == Some(id)).then_some(label.as_str()))
    }

    fn page_count(&self, label: &str) -> u8 {
        self.pages.get(label).map_or(0, |page| page.waiting)
    }

    fn page_waiting(&mut self, label: &str, count: u8) -> Changes {
        if self.page_count(label) == count {
            return Changes::default();
        }
        self.pages.entry(label.to_owned()).or_default().waiting = count;
        Changes { badge: Some(self.total()), ..Changes::default() }
    }

    pub fn target(&self, id: u64) -> Option<(&str, u64)> {
        self.projects.iter().find_map(|(label, project)| project.notifications().any(|notice| notice == id).then_some((label.as_str(), project.generation)))
    }

    /// The serial of the message or failed turn that the notice `id` names.
    fn message_of(&self, id: u64) -> Option<u64> {
        self.projects.values().filter_map(|project| project.message).find_map(|(serial, notice)| (notice == Some(id)).then_some(serial))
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
        let close = self.projects.drain().flat_map(|(_, project)| project.notifications().collect::<Vec<_>>());
        let close = close.chain(self.pages.drain().filter_map(|(_, page)| page.open));
        #[cfg(any(test, not(target_os = "linux")))]
        let close = close.chain(self.update.take());
        #[cfg(unix)]
        let close = close.chain(self.unprotected.drain().map(|(_, id)| id));
        Changes { show: Vec::new(), close: close.collect(), badge }
    }

    fn remove(&mut self, label: &str, changes: &mut Changes) {
        if let Some(project) = self.projects.remove(label) {
            changes.close.extend(project.notifications());
        }
        changes.close.extend(self.pages.remove(label).and_then(|page| page.open));
    }

    fn total(&self) -> usize {
        self.projects.values().map(|p| p.waiting.len()).sum::<usize>() + self.pages.values().map(|p| usize::from(p.waiting)).sum::<usize>()
    }
}

#[cfg(test)]
mod tests;
