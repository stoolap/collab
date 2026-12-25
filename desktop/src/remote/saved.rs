//! The groups this user opened over SSH. The record holds no code, no key and no password.

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use collab::platform::paths::write_secret;
use serde::{Deserialize, Deserializer, Serialize};

use super::Place;
use crate::address::saved::{now, rows};
use crate::ssh::{Host, Ports};

const FILE: &str = "desktop-hosts.json";

/// Held from read to write, so that no writer drops another's row.
static RECORD: Mutex<()> = Mutex::new(());

#[derive(Deserialize, Serialize)]
struct Saved {
    #[serde(flatten)]
    place: Place,
    last_opened: u64,
    /// The local port of the host's first connection: the pages keep their settings by it.
    #[serde(default, deserialize_with = "port", skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
}

/// Another value than a port leaves the row without one.
fn port<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u16>, D::Error> {
    let value = serde_json::Value::deserialize(value)?;
    Ok(value.as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port >= 1024))
}

/// The last opened group comes first.
fn read(home: &Path) -> io::Result<Vec<Saved>> {
    let mut all: Vec<Saved> = rows(home, FILE)?;
    all.retain(|row| !row.place.folder.is_empty() && Host::parse(&row.place.host).is_ok_and(|host| host.as_str() == row.place.host));
    all.sort_by_key(|row| std::cmp::Reverse(row.last_opened));
    let mut seen = HashSet::new();
    all.retain(|row| seen.insert(row.place.clone()));
    Ok(all)
}

pub(crate) fn list(home: &Path) -> io::Result<Vec<Place>> {
    Ok(read(home)?.into_iter().map(|row| row.place).collect())
}

fn ports_of(all: &[Saved], host: &str) -> Ports {
    let others: Vec<u16> = all.iter().filter(|row| row.place.host != host).filter_map(|row| row.port).collect();
    let own = all.iter().filter(|row| row.place.host == host).find_map(|row| row.port).filter(|port| !others.contains(port));
    Ports { own, others }
}

pub(super) fn ports(home: &Path, host: &str) -> io::Result<Ports> {
    Ok(ports_of(&read(home)?, host))
}

/// A host keeps its first port, also when this connection had to take another.
pub(super) fn opened(home: &Path, place: &Place, port: u16) -> io::Result<()> {
    update(home, place, Some((now(), port)))
}

pub(super) fn remove(home: &Path, place: &Place) -> io::Result<()> {
    update(home, place, None)
}

fn update(home: &Path, place: &Place, opened: Option<(u64, u16)>) -> io::Result<()> {
    let _record = RECORD.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = read(home)?;
    let Ports { own, others } = ports_of(&all, &place.host);
    // A row without an id is this group's own from an older version.
    all.retain(|row| row.place != *place && row.place != Place { id: None, ..place.clone() });
    if let Some((last_opened, port)) = opened {
        let port = own.or(Some(port).filter(|port| !others.contains(port)));
        all.insert(0, Saved { place: place.clone(), last_opened, port });
    }
    write_secret(home, FILE, &all)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn place(host: &str, folder: &str) -> Place {
        Place { host: host.into(), folder: folder.into(), id: None }
    }

    #[test]
    fn a_group_keeps_its_id_and_takes_the_place_of_its_older_row() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let with = |id: &str| Place { id: Some(id.repeat(16)), ..place("ultra", "/work/a") };
        let (first, same_text) = (with("a"), with("b"));
        update(home, &place("ultra", "/work/a"), Some((1, 40001))).unwrap();
        update(home, &first, Some((2, 40002))).unwrap();
        assert_eq!(list(home).unwrap(), std::slice::from_ref(&first));
        assert_eq!(ports(home, "ultra").unwrap().own, Some(40001));
        update(home, &same_text, Some((3, 40001))).unwrap();
        assert_eq!(list(home).unwrap(), [same_text.clone(), first.clone()]);
        remove(home, &same_text).unwrap();
        assert_eq!(list(home).unwrap(), [first]);

        let row = |id: serde_json::Value| serde_json::json!({ "host": "ultra", "folder": "/work/a", "last_opened": 1, "id": id });
        for id in ["a".into(), "../../../../etc/x".into(), 7.into(), serde_json::Value::Null] {
            fs::write(home.join(FILE), serde_json::to_vec(&[row(id)]).unwrap()).unwrap();
            assert_eq!(list(home).unwrap(), [place("ultra", "/work/a")]);
        }
    }

    #[test]
    fn a_host_keeps_its_first_port_and_a_row_has_only_its_known_fields() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let (first, second, other) = (place("ultra", "/work/a"), place("ultra", "/work/b"), place("robin@mac", "/work/a"));
        assert!(list(home).unwrap().is_empty() && ports(home, "ultra").unwrap().own.is_none());
        update(home, &first, Some((1, 40001))).unwrap();
        // A second window of the host got another port, and a new host asked for a saved one.
        update(home, &second, Some((2, 40002))).unwrap();
        update(home, &other, Some((3, 40001))).unwrap();
        assert_eq!(list(home).unwrap(), [other.clone(), second.clone(), first.clone()]);
        assert_eq!(ports(home, "ultra").unwrap().own, Some(40001));
        assert_eq!(ports(home, "robin@mac").unwrap().own, None, "two hosts share a port");
        update(home, &other, Some((4, 40003))).unwrap();
        let ports = ports(home, "robin@mac").unwrap();
        assert_eq!((ports.own, ports.others), (Some(40003), vec![40001, 40001]));

        opened(home, &first, 40009).unwrap();
        assert_eq!(list(home).unwrap()[0], first, "a group opened again stayed below");
        let saved: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_slice(&fs::read(home.join(FILE)).unwrap()).unwrap();
        assert!(saved.iter().all(|row| row.keys().collect::<HashSet<_>>() == ["host", "folder", "last_opened", "port"].map(String::from).iter().collect()));

        remove(home, &first).unwrap();
        remove(home, &first).unwrap();
        assert_eq!(list(home).unwrap(), [other, second]);
    }

    #[test]
    fn a_bad_row_is_left_out_and_a_bad_port_alone() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let row = |host: &str, port: serde_json::Value| serde_json::json!({ "host": host, "folder": "/work", "last_opened": 1, "port": port });
        let mut rows = vec![row("-oProxyCommand=x", 40001.into()), row(" ultra", 40001.into()), serde_json::json!({ "host": "ultra" }), 7.into()];
        rows.push(serde_json::json!({ "host": "ultra", "folder": "", "last_opened": 1 }));
        fs::write(home.join(FILE), serde_json::to_vec(&rows).unwrap()).unwrap();
        assert!(list(home).unwrap().is_empty());
        for port in [80.into(), 65536.into(), "40001".into(), serde_json::Value::Null, (-1).into(), 1024.5.into()] {
            fs::write(home.join(FILE), serde_json::to_vec(&[row("ultra", port)]).unwrap()).unwrap();
            assert_eq!((list(home).unwrap().len(), ports(home, "ultra").unwrap().own), (1, None));
        }
        // A port that two hosts have is no one's.
        fs::write(home.join(FILE), serde_json::to_vec(&[row("ultra", 40001.into()), row("mac", 40001.into())]).unwrap()).unwrap();
        assert_eq!((ports(home, "ultra").unwrap().own, ports(home, "mac").unwrap().own), (None, None));
    }
}
