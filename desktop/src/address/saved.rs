//! The addresses this user opened. The record holds no pairing code, no key and no page title.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use collab::platform::paths::{collab_home, write_secret};
use serde::{Deserialize, Deserializer, Serialize};

const FILE: &str = "desktop-addresses.json";

/// Held from read to write, so that no writer drops another's address.
static RECORD: Mutex<()> = Mutex::new(());

#[derive(Deserialize, Serialize)]
struct Saved {
    address: String,
    last_opened: u64,
}

fn canonical(address: &str) -> bool {
    collab::web::address(address).is_ok_and(|origin| origin == address)
}

/// The rows of a record in `home`. One that is no `T` is left out alone.
pub(crate) fn rows<T: serde::de::DeserializeOwned>(home: &Path, file: &str) -> io::Result<Vec<T>> {
    let bytes = match fs::read(home.join(file)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        bytes => bytes?,
    };
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&bytes).unwrap_or_default();
    Ok(rows.into_iter().filter_map(|row| serde_json::from_value(row).ok()).collect())
}

/// Another value than a port leaves the row without one.
pub(crate) fn port<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u16>, D::Error> {
    let value = serde_json::Value::deserialize(value)?;
    Ok(value.as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port >= 1024))
}

pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs())
}

/// The last opened address comes first. A row that this app did not write so is left out alone.
fn read(home: &Path) -> io::Result<Vec<Saved>> {
    let mut all: Vec<Saved> = rows(home, FILE)?;
    all.retain(|row| canonical(&row.address));
    all.sort_by_key(|row| std::cmp::Reverse(row.last_opened));
    let mut seen = std::collections::HashSet::new();
    all.retain(|row| seen.insert(row.address.clone()));
    Ok(all)
}

pub(crate) fn list(home: &Path) -> io::Result<Vec<String>> {
    Ok(read(home)?.into_iter().map(|row| row.address).collect())
}

/// The rows of one record, or none with a line in the log: it must not hide the rows of the others.
pub(crate) fn readable<T>(what: &str, read: impl FnOnce(&Path) -> io::Result<Vec<T>>) -> Vec<T> {
    collab_home().and_then(|home| read(&home)).unwrap_or_else(|error| {
        eprintln!("Could not read the saved {what}: {error}");
        Vec::new()
    })
}

fn update(home: &Path, address: &str, opened: Option<u64>) -> io::Result<()> {
    let _record = RECORD.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = read(home)?;
    all.retain(|row| row.address != address);
    if let Some(last_opened) = opened {
        all.insert(0, Saved { address: address.to_owned(), last_opened });
    }
    write_secret(home, FILE, &all)
}

pub(super) fn opened(home: &Path, origin: &str) -> io::Result<()> {
    update(home, origin, Some(now()))
}

pub(super) fn remove(home: &Path, address: &str) -> io::Result<()> {
    if !canonical(address) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "This is not a saved address"));
    }
    update(home, address, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_opened_address_comes_first_and_only_two_fields_are_saved() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let (local, group) = ("http://127.0.0.1:48123", "https://collab.example:8443");
        assert!(list(home).unwrap().is_empty());
        update(home, group, Some(7)).unwrap();
        update(home, local, Some(8)).unwrap();
        assert_eq!(list(home).unwrap(), [local, group]);
        opened(home, group).unwrap();
        assert_eq!(list(home).unwrap(), [group, local], "an address opened again stayed below");

        let saved: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_slice(&fs::read(home.join(FILE)).unwrap()).unwrap();
        assert_eq!(saved.len(), 2);
        assert!(saved.iter().all(|row| row.keys().eq(["address", "last_opened"])));

        assert!(remove(home, "https://collab.example:8443/").is_err());
        remove(home, group).unwrap();
        remove(home, group).unwrap();
        assert_eq!(list(home).unwrap(), [local]);
    }

    #[test]
    fn a_bad_row_is_left_out_alone_and_a_damaged_file_is_an_empty_list() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let rows = serde_json::json!([
            { "address": "http://127.0.0.1:1", "last_opened": 1 },
            { "address": "http://127.0.0.1:2/", "last_opened": 9 },
            { "address": " http://127.0.0.1:2", "last_opened": 9 },
            { "address": "https://collab.example/chat", "last_opened": 9 },
            { "address": "https://user:pass@collab.example", "last_opened": 9 },
            { "address": "https://tauri.localhost", "last_opened": 9 },
            { "address": "https://collab.example", "last_opened": 3 },
            { "address": "http://127.0.0.1:1", "last_opened": 5 },
            { "address": "http://127.0.0.1:3" },
            { "address": 4, "last_opened": 9 },
            "http://127.0.0.1:5",
        ]);
        fs::write(home.join(FILE), rows.to_string()).unwrap();
        assert_eq!(list(home).unwrap(), ["http://127.0.0.1:1", "https://collab.example"]);

        for damaged in ["", "[{\"address\":", "{}"] {
            fs::write(home.join(FILE), damaged).unwrap();
            assert!(list(home).unwrap().is_empty(), "{damaged}");
        }
        opened(home, "http://127.0.0.1:1").unwrap();
        assert_eq!(list(home).unwrap(), ["http://127.0.0.1:1"]);
    }

    #[test]
    fn addresses_opened_at_the_same_time_are_all_saved() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for port in 1..=8 {
                let home = dir.path();
                scope.spawn(move || opened(home, &format!("http://127.0.0.1:{port}")).unwrap());
            }
        });
        assert_eq!(list(dir.path()).unwrap().len(), 8);
    }
}
