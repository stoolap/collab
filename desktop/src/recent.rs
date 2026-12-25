//! Desktop recency belongs beside each project's existing root record.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use collab::platform::paths::{Paths, session_name, write_secret};
use serde::{Deserialize, Serialize};

use crate::projects::shown_name;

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
    /// The person's `/rename` name, which the data folder keeps while the project is stopped too.
    name: Option<String>,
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

pub(crate) fn remote_status(waiting: usize, otherwise: &str) -> String {
    if waiting == 0 { otherwise.to_owned() } else { Status::Attention.text(waiting) }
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

    fn status(&self) -> Status {
        if self.waiting > 0 { Status::Attention } else { self.state }
    }

    pub(crate) fn status_text(&self) -> String {
        self.status().text(self.waiting)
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
                projects.push(Project { root: root.clone(), data: None, name: None, last_opened: None });
            }
        }
        let mut projects: Vec<_> = projects
            .into_iter()
            .map(|project| {
                let active = active.remove(&project.root);
                let status = active.as_ref().map_or_else(|| if project.missing() { Status::Missing } else { Status::Stopped }, Active::status);
                (project, status, active)
            })
            .collect();
        projects
            .sort_by(|(a, a_state, _), (b, b_state, _)| a_state.cmp(b_state).then_with(|| b.last_opened.cmp(&a.last_opened)).then_with(|| a.root.cmp(&b.root)));
        let mut rows = Vec::with_capacity(projects.len());
        self.projects.clear();
        for (index, (project, state, active)) in projects.into_iter().enumerate() {
            let path = display_path(&project.root, home);
            let name = shown_name(project.name.as_deref(), &project.root);
            let id = format!("{generation}:{index}");
            rows.push(Row {
                id: id.clone(),
                path,
                name,
                state,
                status: state.text(active.as_ref().map_or(0, |live| live.waiting)),
                can_stop: active.as_ref().is_some_and(Active::can_stop),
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

pub(super) fn opened(paths: &Paths) -> io::Result<()> {
    let last_opened = SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|elapsed| elapsed.as_secs());
    Recent::update(&paths.data, |recent| {
        recent.last_opened = last_opened;
        recent.removed = false;
    })
}

pub(super) fn list(home: &Path) -> io::Result<Vec<Project>> {
    let mut projects = Vec::new();
    for (root, data) in collab::platform::paths::groups(home)? {
        let Recent { last_opened, removed, .. } = Recent::read(&data);
        if !removed {
            projects.push(Project { root, name: session_name(&data), data: Some(data), last_opened });
        }
    }
    projects.sort_unstable_by(|a, b| b.last_opened.cmp(&a.last_opened).then_with(|| a.root.cmp(&b.root)));
    Ok(projects)
}

/// What a row of the `Open Recent` menu opens.
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Project(PathBuf),
    Address(String),
    Group(crate::remote::Place),
}

/// One item of the `Open Recent` menu.
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MenuRow {
    Heading(&'static str),
    Separator,
    Open(Target, String),
}

/// The items of the `Open Recent` menu, a group for each kind. Each list has its last opened row first, and each row shows where it is.
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
pub(super) fn menu_rows(projects: Vec<Project>, groups: Vec<crate::remote::Place>, addresses: Vec<String>, home: Option<&Path>) -> Vec<MenuRow> {
    let projects = projects.into_iter().take(5).map(|project| {
        let text = menu_text(&format!("{} — ", shown_name(project.name.as_deref(), &project.root)), &display_path(&project.root, home));
        MenuRow::Open(Target::Project(project.root), text)
    });
    let groups = groups.into_iter().take(8).map(|place| {
        let [name, host, folder] = place.parts();
        let text = menu_text(&format!("{name} — {host}:"), folder);
        MenuRow::Open(Target::Group(place), text)
    });
    let addresses = addresses.into_iter().take(5).map(|address| MenuRow::Open(Target::Address(address.clone()), address));
    let mut kinds: Vec<(_, Vec<_>)> = vec![("Projects", projects.collect()), ("Groups over SSH", groups.collect()), ("Saved addresses", addresses.collect())];
    kinds.retain(|(_, rows)| !rows.is_empty());
    if kinds.len() < 2 {
        return kinds.into_iter().flat_map(|(_, rows)| rows).collect();
    }
    let mut all = Vec::new();
    for (heading, rows) in kinds {
        if !all.is_empty() {
            all.push(MenuRow::Separator);
        }
        all.push(MenuRow::Heading(heading));
        all.extend(rows);
    }
    all
}

/// A long folder loses its start: its end tells it from others.
#[cfg(any(all(test, target_os = "linux"), target_os = "macos"))]
fn menu_text(head: &str, folder: &str) -> String {
    const CHARS: usize = 80;
    let (room, long) = (CHARS.saturating_sub(head.chars().count()), folder.chars().count());
    if long <= room {
        return format!("{head}{folder}");
    }
    let end: String = folder.chars().skip(long - room.saturating_sub(1)).collect();
    format!("{head}…{end}")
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
    fn a_record_with_the_old_window_field_still_counts_and_loses_it_at_the_next_write() {
        let dir = tempfile::tempdir().unwrap();
        let (home, root) = (dir.path().join("home"), dir.path().join("project"));
        let data = record(&home, &root, None);
        let old = br#"{"last_opened":7,"removed":false,"window":{"x":40.0,"y":60.0,"width":802.4,"height":520.0,"maximized":true}}"#;
        fs::write(data.join(FILE), old).unwrap();
        assert_eq!(list(&home).unwrap()[0].last_opened, Some(7));

        list(&home).unwrap().pop().unwrap().remove().unwrap();
        assert!(!fs::read_to_string(data.join(FILE)).unwrap().contains("window"));
        let recent = Recent::read(&data);
        assert!(recent.removed && recent.last_opened == Some(7));

        fs::write(data.join(FILE), br#"{"last_opened":7,"remo"#).unwrap();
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
    fn a_running_a_stopped_and_a_missing_project_show_their_given_names_over_their_paths() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let roots = ["running", "stopped", "missing", "plain"].map(|name| dir.path().join(name));
        for (root, name) in roots.iter().zip([Some("Paper Kite"), Some("Orders\u{202e}\n2"), Some("Old notes"), None]) {
            let data = record(&home, root, Some(7));
            // The members' title names no row.
            fs::write(data.join("title"), "Fix the lexer").unwrap();
            if let Some(name) = name {
                fs::write(data.join("name"), name).unwrap();
            }
            if !root.ends_with("missing") {
                fs::create_dir(root).unwrap();
            }
        }
        let running = Active { label: "project-1".into(), generation: 0, state: Status::Running, waiting: 0 };
        let rows = Snapshot::default().refresh(list(&home).unwrap(), [(roots[0].clone(), running)].into(), Some(dir.path())).unwrap();
        let shown: Vec<_> = rows.iter().map(|row| (&*row.name, row.path.rsplit(std::path::MAIN_SEPARATOR).next().unwrap())).collect();
        assert_eq!(shown, [("Paper Kite", "running"), ("plain", "plain"), ("Orders2", "stopped"), ("Old notes", "missing")]);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn open_recent_groups_its_rows_by_kind_and_limits_each_group() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        for age in 0..11 {
            record(&home, &dir.path().join(format!("p{age}")), Some(100 - age));
        }
        record(&home, &dir.path().join("old"), None);
        for root in ["p1", "p3"] {
            fs::write(home.join(root).join("12345678/name"), "Orders & more").unwrap();
        }
        let groups: Vec<crate::remote::Place> =
            (0..9).map(|age| serde_json::from_value(serde_json::json!({ "host": "robin@mac", "folder": format!("/work/s{age}") })).unwrap()).collect();
        let addresses: Vec<_> = (0..6).map(|age| format!("https://a{age}.example")).collect();
        let all = || menu_rows(list(&home).unwrap(), groups.clone(), addresses.clone(), Some(dir.path()));
        let text = |row: &MenuRow| match row {
            MenuRow::Heading(text) => format!("[{text}]"),
            MenuRow::Separator => "-".to_owned(),
            MenuRow::Open(_, text) => text.clone(),
        };
        let expected = [
            "[Projects]",
            "p0 — ~/p0",
            "Orders & more — ~/p1",
            "p2 — ~/p2",
            "Orders & more — ~/p3",
            "p4 — ~/p4",
            "-",
            "[Groups over SSH]",
            "s0 — robin@mac:/work/s0",
            "s1 — robin@mac:/work/s1",
            "s2 — robin@mac:/work/s2",
            "s3 — robin@mac:/work/s3",
            "s4 — robin@mac:/work/s4",
            "s5 — robin@mac:/work/s5",
            "s6 — robin@mac:/work/s6",
            "s7 — robin@mac:/work/s7",
            "-",
            "[Saved addresses]",
            "https://a0.example",
            "https://a1.example",
            "https://a2.example",
            "https://a3.example",
            "https://a4.example",
        ];
        assert_eq!(all().iter().map(text).collect::<Vec<_>>(), expected);
        assert!(matches!(&all()[8], MenuRow::Open(Target::Group(place), _) if *place == groups[0]));

        list(&home).unwrap().into_iter().find(|project| project.root.ends_with("p0")).unwrap().remove().unwrap();
        assert!(matches!(&all()[1], MenuRow::Open(Target::Project(root), _) if root.ends_with("p1")), "a removed project is in the menu");

        // An empty group leaves no heading and no separator. A project without a time comes last.
        let some = menu_rows(list(&home).unwrap().into_iter().skip(9).collect(), vec![], addresses[..1].to_vec(), Some(dir.path()));
        let expected = ["[Projects]", "p10 — ~/p10", "old — ~/old", "-", "[Saved addresses]", "https://a0.example"];
        assert_eq!(some.iter().map(text).collect::<Vec<_>>(), expected);
        let one = menu_rows(vec![], groups[..2].to_vec(), vec![], None);
        assert_eq!(one.iter().map(text).collect::<Vec<_>>(), ["s0 — robin@mac:/work/s0", "s1 — robin@mac:/work/s1"]);
        assert!(menu_rows(vec![], vec![], vec![], None).is_empty());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_long_menu_row_is_cut_only_in_its_folder() {
        let fits = "f".repeat(80 - "site — robin@mac:".chars().count());
        assert_eq!(menu_text("site — robin@mac:", &fits), format!("site — robin@mac:{fits}"));
        let cut = menu_text("site — robin@mac:", &format!("/work/{}/ğsite", "f".repeat(90)));
        assert_eq!(cut.chars().count(), 80);
        assert!(cut.starts_with("site — robin@mac:…f") && cut.ends_with("f/ğsite"), "{cut}");
        let name = format!("{} — ", "n".repeat(90));
        assert_eq!(menu_text(&name, "~/site"), format!("{name}…"));
    }

    #[test]
    fn the_menu_uses_the_same_status_text_as_the_start_list() {
        for (state, waiting) in [(Status::Running, 0), (Status::Running, 2), (Status::Starting, 0), (Status::Stopping, 0)] {
            let active = Active { label: "project-1".into(), generation: 0, state, waiting };
            let rows = Snapshot::default().refresh(vec![], [("project".into(), active.clone())].into(), None).unwrap();
            assert_eq!(rows[0].status, active.status_text());
        }
    }
}
