//! Desktop recency belongs beside each project's existing root record.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use collab::platform::paths::{Paths, write_secret};
use serde::{Deserialize, Serialize};

use crate::placement::Placement;

const FILE: &str = "desktop-recent.json";

/// Held from read to write, so that no writer drops another's field.
static RECORD: Mutex<()> = Mutex::new(());

pub(super) fn display_path(path: &Path, home: Option<&Path>) -> String {
    home.and_then(|home| path.strip_prefix(home).ok())
        .map_or_else(|| path.to_string_lossy().into_owned(), |relative| Path::new("~").join(relative).to_string_lossy().into_owned())
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Recent {
    last_opened: Option<u64>,
    removed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window: Option<Placement>,
}

impl Recent {
    fn read(data: &Path) -> Self {
        fs::read(data.join(FILE)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    fn update(data: &Path, change: impl FnOnce(&mut Self)) -> io::Result<()> {
        let _record = RECORD.lock().unwrap_or_else(PoisonError::into_inner);
        let mut recent = Self::read(data);
        change(&mut recent);
        write_secret(data, FILE, &recent)
    }
}

pub(super) struct Project {
    pub root: PathBuf,
    data: Option<PathBuf>,
    last_opened: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Status {
    Attention,
    Running,
    Starting,
    Stopping,
    Stopped,
    Missing,
}

impl Status {
    fn text(self, waiting: usize) -> String {
        match self {
            Self::Attention => return format!("{waiting} waiting"),
            Self::Running => "Running",
            Self::Starting => "Starting",
            Self::Stopping => "Stopping",
            Self::Stopped => "Stopped",
            Self::Missing => "Folder missing",
        }
        .into()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Active {
    pub label: String,
    pub generation: u64,
    pub state: Status,
    pub waiting: usize,
}

impl Active {
    pub fn can_stop(&self) -> bool {
        matches!(self.state, Status::Running | Status::Starting)
    }
}

#[derive(Serialize)]
pub(super) struct Row {
    id: String,
    name: String,
    path: String,
    state: Status,
    status: String,
    can_stop: bool,
    #[cfg(any(test, not(target_os = "linux")))]
    #[serde(skip)]
    window: Option<String>,
}

/// The tray menu's projects: each live row's window label and text, in the rows' order.
#[cfg(any(test, not(target_os = "linux")))]
pub(super) fn menu(rows: Vec<Row>) -> Vec<(String, String)> {
    rows.into_iter()
        // A menu takes a single & as the mark of a shortcut letter.
        .filter_map(|row| Some((row.window?, format!("{} — {}", row.name, row.status).replace('&', "&&"))))
        .collect()
}

#[derive(Default)]
pub(super) struct Snapshot {
    generation: u64,
    projects: Vec<(String, Project, Option<Active>)>,
}

impl Snapshot {
    pub fn refresh(&mut self, mut projects: Vec<Project>, mut active: std::collections::HashMap<PathBuf, Active>, home: Option<&Path>) -> io::Result<Vec<Row>> {
        let generation = self.generation.checked_add(1).ok_or_else(|| io::Error::other("No Collab project list IDs remain"))?;
        for root in active.keys() {
            if !projects.iter().any(|project| project.root == *root) {
                projects.push(Project { root: root.clone(), data: None, last_opened: None });
            }
        }
        let mut projects: Vec<_> = projects
            .into_iter()
            .map(|project| {
                let active = active.remove(&project.root);
                let status = active.as_ref().map_or_else(
                    || if project.missing() { Status::Missing } else { Status::Stopped },
                    |live| {
                        if live.waiting > 0 { Status::Attention } else { live.state }
                    },
                );
                (project, status, active)
            })
            .collect();
        projects
            .sort_by(|(a, a_state, _), (b, b_state, _)| a_state.cmp(b_state).then_with(|| b.last_opened.cmp(&a.last_opened)).then_with(|| a.root.cmp(&b.root)));
        let mut rows = Vec::with_capacity(projects.len());
        self.projects.clear();
        for (index, (project, state, active)) in projects.into_iter().enumerate() {
            let path = display_path(&project.root, home);
            let name = project.root.file_name().unwrap_or(project.root.as_os_str()).to_string_lossy().into_owned();
            let id = format!("{generation}:{index}");
            rows.push(Row {
                id: id.clone(),
                path,
                name,
                state,
                status: state.text(active.as_ref().map_or(0, |live| live.waiting)),
                can_stop: active.as_ref().is_some_and(Active::can_stop),
                #[cfg(any(test, not(target_os = "linux")))]
                window: active.as_ref().map(|live| live.label.clone()),
            });
            self.projects.push((id, project, active));
        }
        self.generation = generation;
        Ok(rows)
    }

    pub fn get(&self, id: &str) -> io::Result<&Project> {
        self.entry(id).map(|(_, project, _)| project)
    }

    pub fn active(&self, id: &str) -> Option<&Active> {
        self.entry(id).ok()?.2.as_ref()
    }

    fn entry(&self, id: &str) -> io::Result<&(String, Project, Option<Active>)> {
        self.projects.iter().find(|(current, _, _)| current == id).ok_or_else(|| io::Error::other("This project row is no longer in the list"))
    }
}

impl Project {
    pub fn missing(&self) -> bool {
        match self.root.metadata() {
            Ok(metadata) => !metadata.is_dir(),
            Err(error) => matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory),
        }
    }

    pub fn remove(&self) -> io::Result<()> {
        if !self.missing() {
            return Err(io::Error::other("Only missing folders can be removed from the list"));
        }
        let data = self.data.as_ref().ok_or_else(|| io::Error::other("This project has no recent record"))?;
        Recent::update(data, |recent| recent.removed = true)
    }
}

pub(super) fn window(data: &Path) -> Option<Placement> {
    Recent::read(data).window
}

/// Return false for a project that has not run yet. Its data directory must not appear before it does.
pub(super) fn keep_window(data: &Path, window: Placement) -> io::Result<bool> {
    if !data.join(FILE).is_file() {
        return Ok(false);
    }
    Recent::update(data, |recent| recent.window = Some(window)).map(|()| true)
}

pub(super) fn opened(paths: &Paths) -> io::Result<()> {
    let last_opened = SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|elapsed| elapsed.as_secs());
    Recent::update(&paths.data, |recent| {
        recent.last_opened = last_opened;
        recent.removed = false;
    })
}

pub(super) fn list(home: &Path) -> io::Result<Vec<Project>> {
    let names = match home.read_dir() {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut projects = Vec::new();
    for name in names.filter_map(directory) {
        let Ok(entries) = name.read_dir() else { continue };
        for data in entries.filter_map(directory) {
            let Ok(root) = fs::read_to_string(data.join("root")) else { continue };
            let Some(root) = root.strip_suffix('\n').map(PathBuf::from).filter(|root| root.is_absolute()) else { continue };
            let Recent { last_opened, removed, .. } = Recent::read(&data);
            if !removed {
                projects.push(Project { root, data: Some(data), last_opened });
            }
        }
    }
    projects.sort_unstable_by(|a, b| b.last_opened.cmp(&a.last_opened).then_with(|| a.root.cmp(&b.root)));
    Ok(projects)
}

fn directory(entry: io::Result<fs::DirEntry>) -> Option<PathBuf> {
    let entry = entry.ok()?;
    entry.file_type().ok()?.is_dir().then(|| entry.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(home: &Path, root: &Path, last_opened: Option<u64>) -> PathBuf {
        let data = home.join(root.file_name().unwrap()).join("12345678");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("root"), format!("{}\n", root.display())).unwrap();
        if let Some(last_opened) = last_opened {
            write_secret(&data, FILE, &Recent { last_opened: Some(last_opened), ..Recent::default() }).unwrap();
        }
        data
    }

    #[test]
    fn each_writer_keeps_the_other_writers_fields() {
        let dir = tempfile::tempdir().unwrap();
        let (home, root) = (dir.path().join("home"), dir.path().join("project"));
        let place = Placement { x: 40.0, y: 60.0, width: 802.4, height: 520.0, maximized: true };
        let data = record(&home, &root, None);
        assert!(!keep_window(&data, place).unwrap());
        assert!(!data.join(FILE).exists(), "a window alone must not make a record");
        assert!(!keep_window(&home.join("absent"), place).unwrap());
        assert!(!home.join("absent").exists());

        fs::write(data.join(FILE), br#"{"last_opened":7,"removed":false}"#).unwrap();
        assert_eq!(window(&data), None, "an old record has no window");
        assert!(keep_window(&data, place).unwrap());
        assert_eq!(window(&data), Some(place));
        assert_eq!(Recent::read(&data).last_opened, Some(7));

        list(&home).unwrap().pop().unwrap().remove().unwrap();
        assert_eq!(window(&data), Some(place), "removal dropped the window");
        assert!(keep_window(&data, Placement { maximized: false, ..place }).unwrap());
        assert!(Recent::read(&data).removed, "a window write put a removed project back in the list");

        fs::create_dir(&root).unwrap();
        opened(&Paths { data: data.clone(), ..Paths::new(root, dir.path().join("sock")) }).unwrap();
        let recent = Recent::read(&data);
        assert!(!recent.removed && recent.last_opened > Some(7));
        assert_eq!(recent.window, Some(Placement { maximized: false, ..place }), "an open dropped the window");

        fs::write(data.join(FILE), br#"{"last_opened":7,"remo"#).unwrap();
        assert_eq!(window(&data), None);
        assert_eq!(list(&home).unwrap().len(), 1, "a cut record hid the project");
    }

    #[test]
    fn only_root_records_count_and_bad_recency_sorts_as_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let home = dir.join("home");
        assert!(list(&home).unwrap().is_empty());
        let roots = [dir.join("a"), dir.join("b"), dir.join("c")];
        record(&home, &roots[0], None);
        let bad = record(&home, &roots[1], None);
        fs::write(bad.join(FILE), b"invalid json").unwrap();
        record(&home, &roots[2], Some(7));
        fs::create_dir_all(home.join("ignored/abcdef01")).unwrap();
        fs::write(home.join("ignored/abcdef01/root"), "not absolute\n").unwrap();
        let projects: Vec<_> = list(&home).unwrap().into_iter().map(|p| p.root).collect();
        assert_eq!(projects, [2, 0, 1].map(|index| roots[index].clone()));
    }

    #[test]
    fn removal_keeps_project_data_and_a_new_open_clears_the_mark() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let root = dir.path().join("project");
        let data = record(&home, &root, Some(7));
        fs::write(data.join("db"), b"saved messages").unwrap();
        let project = list(&home).unwrap().pop().unwrap();
        fs::create_dir(&root).unwrap();
        assert!(project.remove().is_err());
        assert!(!Recent::read(&data).removed);
        fs::remove_dir(&root).unwrap();
        project.remove().unwrap();
        assert!(list(&home).unwrap().is_empty());
        assert_eq!(Recent::read(&data).last_opened, Some(7));
        assert_eq!(fs::read(data.join("root")).unwrap(), format!("{}\n", root.display()).as_bytes());
        assert_eq!(fs::read(data.join("db")).unwrap(), b"saved messages");
        fs::create_dir(&root).unwrap();
        let paths = Paths { data: data.clone(), ..Paths::new(root, dir.path().join("sock")) };
        opened(&paths).unwrap();
        assert!(Recent::read(&data).last_opened.unwrap() > 7);
        assert_eq!(list(&home).unwrap().len(), 1);
    }

    #[test]
    fn current_rows_put_running_projects_first_and_reject_stale_ids() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let [running, idle, missing, attention, starting, stopping] =
            ["running", "idle", "missing", "attention", "starting", "stopping"].map(|name| dir.path().join(name));
        fs::create_dir(&running).unwrap();
        fs::create_dir(&idle).unwrap();
        record(&home, &running, None);
        record(&home, &idle, Some(2));
        record(&home, &missing, Some(1));
        let mut snapshot = Snapshot::default();
        let active = [(&running, Status::Running, 0), (&attention, Status::Running, 2), (&starting, Status::Starting, 0), (&stopping, Status::Stopping, 0)]
            .into_iter()
            .map(|(root, state, waiting)| (root.clone(), Active { label: root.display().to_string(), generation: 1, state, waiting }))
            .collect();
        let rows = snapshot.refresh(list(&home).unwrap(), active, Some(dir.path())).unwrap();
        assert_eq!(rows.iter().map(|row| &*row.name).collect::<Vec<_>>(), ["attention", "running", "starting", "stopping", "idle", "missing"]);
        assert!(rows[0].state == Status::Attention && rows[0].status == "2 waiting" && rows[0].can_stop);
        assert!(!rows[3].can_stop && rows[4].state == Status::Stopped && rows[5].state == Status::Missing);
        assert_eq!(rows[1].path, Path::new("~").join("running").to_string_lossy());
        let id = &rows[1].id;
        assert_eq!(snapshot.get(id).unwrap().root, running);
        assert!(snapshot.get(&running.to_string_lossy()).is_err());
        snapshot.refresh(list(&home).unwrap(), Default::default(), None).unwrap();
        assert!(snapshot.get(id).is_err());
        assert!(snapshot.active(id).is_none());
    }

    #[test]
    fn the_tray_menu_lists_only_live_projects_in_the_start_lists_order() {
        let rows = |active: &[(&str, Status, usize)]| {
            let known = ["idle", "missing"].map(|name| Project { root: name.into(), data: None, last_opened: Some(9) });
            let active =
                active.iter().map(|&(name, state, waiting)| (name.into(), Active { label: format!("window-{name}"), generation: 0, state, waiting })).collect();
            Snapshot::default().refresh(known.into(), active, None).unwrap()
        };
        assert!(menu(rows(&[])).is_empty());
        let rows = rows(&[
            ("stopping", Status::Stopping, 0),
            ("b", Status::Running, 0),
            ("a&b", Status::Running, 0),
            ("starting", Status::Starting, 0),
            ("asks", Status::Running, 2),
        ]);
        let listed = serde_json::to_value(&rows).unwrap();
        let live = menu(rows);
        for (row, (_, text)) in listed.as_array().unwrap().iter().zip(&live) {
            assert_eq!(text.split_once(" — ").unwrap().1, row["status"], "the start list and the menu name a state differently");
        }
        assert_eq!(
            live,
            [
                ("window-asks", "asks — 2 waiting"),
                ("window-a&b", "a&&b — Running"),
                ("window-b", "b — Running"),
                ("window-starting", "starting — Starting"),
                ("window-stopping", "stopping — Stopping"),
            ]
            .map(|(label, text)| (label.to_owned(), text.to_owned()))
        );
    }
}
