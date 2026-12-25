//! Start a group independently of the SSH relay. The child holds the launch
//! lock even before the group's own lock and socket exist.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Refused, id, running, web_state};
use crate::platform::{
    files, ipc,
    paths::{self, Paths},
    proc, run,
    search_path::SearchPath,
};

const TICK: Duration = Duration::from_millis(100);

enum Launch {
    Child(Child),
    Other(File),
    Running,
}

pub(super) fn group(folder: &str, wait: Duration) -> Result<Value, Refused> {
    let end = Instant::now() + wait;
    let root = root(folder)?;
    let failed = |_| ("could_not_start", "Collab could not start in this folder.".into());
    let paths = Paths::for_dir(&root).map_err(failed)?;
    start(&paths, end).map_err(failed)
}

fn root(folder: &str) -> Result<PathBuf, Refused> {
    let missing = || ("no_such_folder", "This folder does not exist.".into());
    let unreadable = || ("cannot_read_folder", "Collab cannot read this folder.".into());
    let path = if let Some(rest) = folder.strip_prefix("~/") {
        // Pushing a path with a leading slash would discard the home directory.
        paths::user_home().ok_or_else(missing)?.join(rest.trim_start_matches('/'))
    } else if Path::new(folder).is_absolute() {
        PathBuf::from(folder)
    } else {
        return Err(missing());
    };
    let root = paths::canonical(&path).map_err(|error| if error.kind() == io::ErrorKind::NotFound { missing() } else { unreadable() })?;
    if !root.metadata().map_err(|_| unreadable())?.is_dir() {
        return Err(("not_a_folder", "This path is not a folder.".into()));
    }
    root.read_dir().map_err(|_| unreadable())?;
    Ok(root)
}

fn start(paths: &Paths, end: Instant) -> io::Result<Value> {
    let running = || running(&paths.root, &paths.data);
    let launch = if running().is_some() {
        Launch::Running
    } else {
        paths.create_data()?;
        let lock = open(&paths.data.join("remote-start.lock"))?;
        match lock.try_lock() {
            // A previous start can become ready between the probe and the lock.
            Ok(()) if running().is_some() => Launch::Running,
            Ok(()) => Launch::Child(spawn(paths, lock, end)?),
            Err(TryLockError::WouldBlock) => Launch::Other(lock),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    };
    wait(paths, launch, end)
}

fn wait(paths: &Paths, mut launch: Launch, end: Instant) -> io::Result<Value> {
    let result = loop {
        let group = running(&paths.root, &paths.data);
        if group.as_ref().is_some_and(|group| answers(group, end)) {
            break Ok(json!({ "id": id(paths) }));
        }
        let exited = match &mut launch {
            Launch::Child(child) => child.try_wait()?.is_some(),
            Launch::Other(lock) => match lock.try_lock() {
                Ok(()) => true,
                Err(TryLockError::WouldBlock) => false,
                Err(TryLockError::Error(error)) => return Err(error),
            },
            Launch::Running => group.is_none(),
        };
        if exited {
            break Err(io::Error::other("The start ended before the group answered."));
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break Ok(json!({ "id": id(paths), "starting": true }));
        }
        thread::sleep(TICK.min(left));
    };
    if result.is_ok()
        && let Launch::Child(mut child) = launch
    {
        // The group stays alive after the relay ends. Reap it if it ends first.
        let _ = thread::Builder::new().name("remote group exit".into()).spawn(move || child.wait());
    }
    result
}

fn answers(paths: &Paths, end: Instant) -> bool {
    let left = end.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return false;
    }
    let Ok(socket) = ipc::connect_now(&paths.sock) else { return false };
    socket.set_read_timeout(Some(left.min(TICK))).is_ok() && web_state(socket).is_some()
}

fn open(path: &Path) -> io::Result<File> {
    let file = files::nonblocking_no_follow(files::private_mode(OpenOptions::new().read(true).write(true).create(true).truncate(false))).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("The start file is not a regular file."));
    }
    Ok(file)
}

fn spawn(paths: &Paths, lock: File, end: Instant) -> io::Result<Child> {
    let (send, found) = mpsc::sync_channel(1);
    let search = SearchPath::from_env().find(move |found, _| {
        let _ = send.send(found.path);
    })?;
    let path = found.recv_timeout(end.saturating_duration_since(Instant::now())).map_err(io::Error::other)?;
    drop(search);
    let log = open(&paths.data.join("remote-start.log"))?;
    log.set_len(0)?;
    let mut command = Command::new(paths::exe()?);
    command.args(["web", "serve"]).arg(&paths.root).env("PATH", path);
    run::StartLock::with_lock(lock).for_exec(&mut command);
    command.stdout(Stdio::from(log.try_clone()?)).stderr(Stdio::from(log));
    proc::own_session(&mut command);
    command.spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locked(paths: &Paths) -> File {
        paths.make_data().unwrap();
        let lock = open(&paths.data.join("remote-start.lock")).unwrap();
        lock.try_lock().unwrap();
        lock
    }

    #[test]
    fn at_the_deadline_a_second_request_returns_the_id_and_leaves_the_child_alive() {
        let folder = tempfile::tempdir().unwrap();
        let paths = Paths::new(folder.path().into(), folder.path().join("sock"));
        let mut child = Command::new("sleep").arg("10").stdin(locked(&paths)).spawn().unwrap();
        let answer = start(&paths, Instant::now() + Duration::from_millis(150));
        let alive = child.try_wait().unwrap().is_none();
        let _ = child.kill();
        child.wait().unwrap();
        assert!(alive);
        assert_eq!(answer.unwrap(), json!({"id": id(&paths), "starting": true}));
        assert!(!paths.data.join("remote-start.log").exists());
    }

    #[test]
    fn when_another_start_exits_before_its_socket_the_waiter_does_not_start_a_new_process() {
        let folder = tempfile::tempdir().unwrap();
        let paths = Paths::new(folder.path().into(), folder.path().join("sock"));
        let lock = locked(&paths);
        let waiter = open(&paths.data.join("remote-start.lock")).unwrap();
        assert!(matches!(waiter.try_lock(), Err(TryLockError::WouldBlock)));
        // The caller has already observed a separate start. It now dies.
        drop(lock);
        let at = Instant::now();
        let answer = wait(&paths, Launch::Other(waiter), at + Duration::from_secs(15));
        assert!(answer.unwrap_err().to_string().contains("before the group answered"));
        assert!(at.elapsed() < Duration::from_secs(5));
        assert!(!paths.data.join("remote-start.log").exists());
    }
}
