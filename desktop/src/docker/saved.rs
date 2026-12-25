//! The folders this user started in Docker. The record holds no code and no sign-in.

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use collab::platform::paths::write_secret;
use serde::{Deserialize, Deserializer, Serialize};

use super::folder::{Folder, Part};
use crate::address::saved::{now, port, rows};

const FILE: &str = "desktop-docker.json";

/// Held from read to write, so that no writer drops another's row.
static RECORD: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Row {
    /// The `collab.project` label of what Docker has for it.
    pub(super) project: String,
    pub(super) folder: String,
    last_opened: u64,
    /// The computer's port of its page, which keeps its settings by it.
    #[serde(default, deserialize_with = "port", skip_serializing_if = "Option::is_none")]
    pub(super) port: Option<u16>,
    /// The file that Collab made in the repository. Only that one goes with the project.
    #[serde(default, deserialize_with = "part", skip_serializing_if = "Option::is_none")]
    pub(super) made: Option<Part>,
}

/// Another value than a part leaves the row without one, and the file stays.
fn part<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Part>, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(value)?).ok())
}

/// Whether `text` has the form of a project's id. It goes into arguments of Docker.
pub(super) fn is_project(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The last opened project comes first.
pub(super) fn list(home: &Path) -> io::Result<Vec<Row>> {
    let mut all: Vec<Row> = rows(home, FILE)?;
    all.retain(|row| is_project(&row.project) && Folder::saved(&row.folder).is_some());
    all.sort_by_key(|row| std::cmp::Reverse(row.last_opened));
    let (mut projects, mut folders) = (HashSet::new(), HashSet::new());
    all.retain(|row| projects.insert(row.project.clone()) && folders.insert(row.folder.clone()));
    Ok(all)
}

pub(super) fn opened(home: &Path, project: &str, folder: &Folder, port: Option<u16>, made: Option<Part>) -> io::Result<()> {
    update(home, project, Some(Row { project: project.to_owned(), folder: folder.path().to_owned(), last_opened: now(), port, made }))
}

pub(super) fn remove(home: &Path, project: &str) -> io::Result<()> {
    update(home, project, None)
}

fn update(home: &Path, project: &str, row: Option<Row>) -> io::Result<()> {
    let _record = RECORD.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = list(home)?;
    all.retain(|other| other.project != project && row.as_ref().is_none_or(|row| row.folder != other.folder));
    if let Some(row) = row {
        all.insert(0, row);
    }
    write_secret(home, FILE, &all)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    #[test]
    fn a_folder_has_one_row_with_only_its_known_fields() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let (first, second) = ("a".repeat(32), "b".repeat(32));
        let folder = |path: &str| Folder::saved(path).unwrap();
        assert_eq!(list(home).unwrap(), []);
        fs::write(home.join("commondir"), ".\n").unwrap();
        let made = Part::of(&folder(home.to_str().unwrap()), "commondir");
        assert!(made.is_some());
        opened(home, &first, &folder("/work/Masaüstü"), None, None).unwrap();
        opened(home, &second, &folder("/work/moss"), Some(40001), made.clone()).unwrap();
        opened(home, &first, &folder("/work/Masaüstü"), Some(40002), made.clone()).unwrap();
        assert!(list(home).unwrap().iter().all(|row| row.made == made));
        let rows = list(home).unwrap();
        assert_eq!(rows.iter().map(|row| (row.project.as_str(), row.port)).collect::<Vec<_>>(), [(first.as_str(), Some(40002)), (&second, Some(40001))]);
        let saved: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_slice(&fs::read(home.join(FILE)).unwrap()).unwrap();
        assert!(
            saved
                .iter()
                .all(|row| row.keys().collect::<HashSet<_>>() == ["project", "folder", "last_opened", "port", "made"].map(String::from).iter().collect())
        );

        // The folder's volume was made again under another id.
        let third = "c".repeat(32);
        opened(home, &third, &folder("/work/moss"), None, None).unwrap();
        assert_eq!(list(home).unwrap().iter().map(|row| row.project.clone()).collect::<Vec<_>>(), [third.clone(), first.clone()]);
        remove(home, &first).unwrap();
        remove(home, &first).unwrap();
        assert_eq!(list(home).unwrap().len(), 1);
    }

    #[test]
    fn a_bad_row_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let good = "a".repeat(32);
        let row = |project: &str, folder: &str, port: serde_json::Value| json!({ "project": project, "folder": folder, "last_opened": 1, "port": port });
        let mut rows = vec![row("--all", "/work/a", json!(null)), row(&"A".repeat(32), "/work/a", json!(null)), json!({ "project": good }), json!(7)];
        rows.extend(["work", "/a,b", "/", "/a\nb"].map(|folder| row(&good, folder, json!(40001))));
        fs::write(home.join(FILE), serde_json::to_vec(&rows).unwrap()).unwrap();
        assert_eq!(list(home).unwrap(), []);
        let mut other = row(&good, "/work/a", json!(80));
        other["made"] = json!({ "path": 7 });
        fs::write(home.join(FILE), serde_json::to_vec(&[other]).unwrap()).unwrap();
        assert_eq!((list(home).unwrap()[0].port, &list(home).unwrap()[0].made), (None, &None));
    }
}
