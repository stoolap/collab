// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Where a project's collab lives: its data in collab's home,
//! `~/.collab/<project>/<id>/` (`COLLAB_HOME` for `~/.collab`), the id
//! the hash of the project's path, only the user's to open; its socket in
//! the user's runtime directory, or in the data with `COLLAB_HOME` set, as
//! tests and shots do, or with no runtime directory (macOS): never in a
//! temp directory other users share, where one could take its name first.

use std::io;
use std::path::{Path, PathBuf};

/// Holds the project's `MainFlow` by name; no file is `Local`.
pub(crate) const MAIN_FLOW_FILE: &str = "main-flow";

/// How a project's main advances.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainFlow {
    /// Collab merges approved work into the local main.
    Local,
    /// Only GitHub merges, each task as a pull request.
    Pr,
    /// As `Local`, and the local main goes to GitHub in pull requests.
    Stack,
}

impl MainFlow {
    pub fn named(name: &str) -> Option<MainFlow> {
        [MainFlow::Local, MainFlow::Pr, MainFlow::Stack].into_iter().find(|flow| flow.name() == name)
    }

    pub fn name(self) -> &'static str {
        match self {
            MainFlow::Local => "local",
            MainFlow::Pr => "pr",
            MainFlow::Stack => "stack",
        }
    }
}

/// The person chose to work in the shared project directory.
pub(crate) const SHARED: &str = "shared";

/// The person's name in the group: the login name.
pub fn person() -> String {
    std::env::var("USER").map(|u| u.to_lowercase()).ok().filter(|u| crate::names::valid_name(u)).unwrap_or_else(|| "you".into())
}

#[derive(Clone)]
pub struct Paths {
    pub root: PathBuf,
    pub data: PathBuf,
    pub dsn: String,
    pub sock: PathBuf,
}

/// What the person picked for a member, as the picks file keeps it.
#[derive(Clone, Copy)]
pub struct Pick<'a> {
    pub name: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    /// Its speed mode (`harness::Speed`), by name.
    pub speed: Option<&'a str>,
    /// `/effort @name auto`: its effort is its task's, so `effort` is none.
    pub auto: bool,
}

/// A model and an effort alone: the standard speed.
impl<'a> From<(&'a str, Option<&'a str>, Option<&'a str>)> for Pick<'a> {
    fn from((name, model, effort): (&'a str, Option<&'a str>, Option<&'a str>)) -> Self {
        Self { name, model, effort, speed: None, auto: false }
    }
}

/// A member's `Pick`, read back.
#[derive(Debug, Default, PartialEq)]
pub struct Picked {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub auto: bool,
}

/// The word of `Pick::auto`: it stands after the speed, never in the effort's
/// place, where an older collab would send it to the member's program.
const AUTO: &str = "auto";

impl Paths {
    pub(crate) fn shared(&self) -> bool {
        self.data.join(SHARED).exists()
    }

    pub(crate) fn main_flow(&self) -> io::Result<MainFlow> {
        match std::fs::read_to_string(self.data.join(MAIN_FLOW_FILE)) {
            Ok(value) => value
                .strip_suffix('\n')
                .and_then(MainFlow::named)
                .filter(|flow| *flow != MainFlow::Local)
                .ok_or_else(|| io::Error::other("Invalid main-flow setting. Run `collab main-flow local` to clear it.")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(MainFlow::Local),
            Err(e) => Err(e),
        }
    }

    pub fn for_dir(dir: &Path) -> io::Result<Paths> {
        let root = canonical(dir)?;
        let data = home_data(&root)?;
        let sock = match (std::env::var_os("COLLAB_HOME"), std::env::var_os("XDG_RUNTIME_DIR")) {
            (None, Some(run)) => runtime_socket(Path::new(&run), &root),
            _ => data.join(DATA_SOCKET),
        };
        let dsn = format!("file://{}", data.join("db").display());
        Ok(Paths { root, data, dsn, sock })
    }

    /// The same with the socket that the group listens on, None when it does
    /// not run. An SSH session or an app can have another environment than the
    /// terminal that started the group, so its socket can be in either place
    /// that `for_dir` uses.
    pub fn running(mut self) -> Option<Paths> {
        #[cfg_attr(windows, expect(unused_mut, reason = "Windows has one place for it."))]
        let mut sockets = vec![self.sock.clone()];
        #[cfg(unix)]
        if std::env::var_os("COLLAB_HOME").is_none() {
            // SAFETY: getuid only returns a number.
            let user = unsafe { libc::getuid() };
            sockets.extend([self.data.join(DATA_SOCKET), runtime_socket(Path::new(&format!("/run/user/{user}")), &self.root)]);
        }
        self.sock = sockets.into_iter().find(|socket| super::ipc::has_listener(socket).unwrap_or(false))?;
        Some(self)
    }

    /// The group for a command from the shell in `dir`: the group that owns
    /// its managed worktree, else the nearest ancestor with a group database,
    /// else `dir`'s.
    pub fn near(dir: &Path) -> io::Result<Paths> {
        let dir = canonical(dir)?;
        if let Some(paths) = Self::for_managed_worktree(&dir) {
            return Ok(paths);
        }
        for d in dir.ancestors() {
            let p = Paths::for_dir(d)?;
            if p.data.join("db").exists() {
                return Ok(p);
            }
        }
        Paths::for_dir(&dir)
    }

    fn for_managed_worktree(dir: &Path) -> Option<Paths> {
        let home = canonical(&collab_home().ok()?).ok()?;
        let mut parts = dir.strip_prefix(&home).ok()?.components();
        let data = home.join(parts.next()?).join(parts.next()?);
        if parts.next()?.as_os_str() != "worktrees" {
            return None;
        }
        let member = parts.next()?.as_os_str().to_str()?;
        if !crate::names::valid_name(member) || !data.join("worktrees").join(member).join(".git").is_file() {
            return None;
        }
        // Only use the root the server recorded for this exact data directory.
        let root = std::fs::read_to_string(data.join("root")).ok()?;
        let root = Path::new(root.strip_suffix('\n')?);
        if !root.is_absolute() {
            return None;
        }
        let paths = Paths::for_dir(root).ok()?;
        (canonical(&paths.data).ok()? == data && data.join("db").exists()).then_some(paths)
    }

    /// Explicit socket path, the data in the project's `.collab/`: for tests.
    pub fn new(root: PathBuf, sock: PathBuf) -> Paths {
        let data = root.join(".collab");
        let dsn = format!("file://{}", data.join("db").display());
        Paths { root, data, dsn, sock }
    }

    /// Makes the data directory, and collab's home above it, only the
    /// user's: the group's messages, its check and its rules are there. A
    /// data directory an older collab made open to others is closed too.
    #[cfg(unix)]
    pub fn make_data(&self) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        self.create_data()?;
        std::fs::set_permissions(&self.data, std::fs::Permissions::from_mode(0o700))
    }

    #[cfg(unix)]
    pub(crate) fn create_data(&self) -> io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.data)
    }

    /// On Windows a directory under the user's profile is the user's alone.
    #[cfg(windows)]
    pub fn make_data(&self) -> io::Result<()> {
        self.create_data()
    }

    #[cfg(windows)]
    pub(crate) fn create_data(&self) -> io::Result<()> {
        std::fs::create_dir_all(&self.data)
    }

    /// The members the group last ran with here, "alice,bob,claude", as the
    /// screen keeps them: `collab` alone goes on with them.
    pub fn last_members(&self) -> Option<String> {
        let names = std::fs::read_to_string(self.data.join(MEMBERS)).ok()?;
        let names = names.trim();
        (!names.is_empty()).then(|| names.to_owned())
    }

    /// The members `collab` alone starts here: the ones it last ran with,
    /// else alice, bob and carol.
    pub fn members(&self) -> Vec<String> {
        names(self.last_members().as_deref().unwrap_or("alice,bob,carol"))
    }

    /// Setup only applies to a new group, even if an older group has no roster.
    pub fn has_group(&self) -> bool {
        ["db", MEMBERS, PICKS, OLD_PICKS, ROLES].iter().any(|file| self.data.join(file).exists())
    }

    /// Keeps the members the group runs with, for the next start.
    pub fn keep_members(&self, names: &[String]) -> io::Result<()> {
        whole(&self.data.join(MEMBERS), &names.join(","))
    }

    /// The model and effort the person picked for `name` (none: collab's
    /// own), kept across restarts. With none kept yet, the old picks file's,
    /// its models as they are now.
    pub fn picks(&self, name: &str) -> (Option<String>, Option<String>) {
        let Picked { model, effort, .. } = self.pick(name);
        (model, effort)
    }

    /// `picks`, with the words after them: the speed mode's, then `auto`. A
    /// file from before them has none, and an older collab reads past them.
    pub fn pick(&self, name: &str) -> Picked {
        let (text, old) = match std::fs::read_to_string(self.data.join(PICKS)) {
            Ok(text) => (text, false),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (std::fs::read_to_string(self.data.join(OLD_PICKS)).unwrap_or_default(), true),
            Err(_) => (String::new(), false),
        };
        let own = |w: Option<&str>| w.filter(|&w| w != "-").map(str::to_owned);
        let mut pick = text
            .lines()
            .map(|l| l.split_whitespace())
            .find_map(|mut w| {
                (w.next() == Some(name)).then(|| {
                    let mut pick = Picked { model: own(w.next()), effort: own(w.next()), ..Picked::default() };
                    for word in w {
                        if word == AUTO {
                            pick.auto = true;
                        } else {
                            pick.speed = pick.speed.or_else(|| own(Some(word)));
                        }
                    }
                    pick
                })
            })
            .unwrap_or_default();
        if old {
            pick.model = pick.model.map(|m| crate::model_names::of_old_picks(&m));
        }
        pick
    }

    /// Keeps each member's pick, a line each; then the old picks file
    /// goes, once all of it is kept here.
    pub fn keep_picks<'a, P: Into<Pick<'a>>>(&self, picks: impl Iterator<Item = P>) -> io::Result<()> {
        let mut text = String::new();
        for Pick { name, model, effort, speed, auto } in picks.map(Into::into) {
            if model.is_none() && effort.is_none() && speed.is_none() && !auto {
                continue;
            }
            text.push_str(&format!("{name} {} {}", model.unwrap_or("-"), effort.unwrap_or("-")));
            for word in speed.into_iter().chain(auto.then_some(AUTO)) {
                text.push_str(&format!(" {word}"));
            }
            text.push('\n');
        }
        whole(&self.data.join(PICKS), &text)?;
        std::fs::remove_file(self.data.join(OLD_PICKS)).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    }

    /// The members moved off the codex wrapper whose model the plan's list
    /// is yet to check, a name a line; kept across restarts.
    pub fn openai_fit(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.data.join(OPENAI_FIT)).unwrap_or_default();
        text.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()
    }

    /// Keeps `openai_fit`'s names; with none, removes the file.
    pub fn keep_openai_fit(&self, names: &[String]) -> io::Result<()> {
        if names.is_empty() {
            return std::fs::remove_file(self.data.join(OPENAI_FIT)).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) });
        }
        whole(&self.data.join(OPENAI_FIT), &(names.join("\n") + "\n"))
    }

    /// The members' roles the person set, kept across restarts: (name,
    /// role) for each line "name role". None kept is none.
    pub fn roles(&self) -> Vec<(String, String)> {
        let text = std::fs::read_to_string(self.data.join(ROLES)).unwrap_or_default();
        text.lines().filter_map(|l| l.split_once(' ')).map(|(n, r)| (n.to_owned(), r.trim().to_owned())).collect()
    }

    /// Keeps the members' roles, a line each.
    pub fn keep_roles<'a>(&self, roles: impl Iterator<Item = (&'a str, &'a str)>) -> io::Result<()> {
        let text: String = roles.map(|(name, role)| format!("{name} {role}\n")).collect();
        whole(&self.data.join(ROLES), &text)
    }

    /// Notes that member `old` is being renamed `new`, before anything
    /// moves: a start that finds it finishes the rename.
    pub fn begin_rename(&self, old: &str, new: &str) -> io::Result<()> {
        whole(&self.data.join(RENAME), &format!("{old} {new}"))
    }

    /// The rename a stopped collab left half done: (old, new). A record
    /// that cannot be read, or is not two names, is an error, not none.
    pub fn pending_rename(&self) -> io::Result<Option<(String, String)>> {
        let path = self.data.join(RENAME);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io::Error::other(format!("{}: {e}", path.display()))),
        };
        match text.split_whitespace().collect::<Vec<_>>()[..] {
            [old, new] => Ok(Some((old.to_owned(), new.to_owned()))),
            _ => Err(io::Error::other(format!("{}: {text:?} is not \"old new\"", path.display()))),
        }
    }

    /// The rename is done, or undone.
    pub fn end_rename(&self) {
        let _ = std::fs::remove_file(self.data.join(RENAME));
    }

    /// Calls `old` `new` in the kept members, picks and roles.
    pub fn rename_kept(&self, old: &str, new: &str) -> io::Result<()> {
        // none kept is nothing to rename; one unread is an error
        let read = |file: &str| match std::fs::read_to_string(self.data.join(file)) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        };
        if let Some(names) = read(MEMBERS)? {
            let names: Vec<String> = names.trim().split(',').map(|n| if n == old { new.to_owned() } else { n.to_owned() }).collect();
            self.keep_members(&names)?;
        }
        for file in [PICKS, OLD_PICKS, ROLES] {
            let Some(text) = read(file)? else { continue };
            let lines: Vec<String> = text
                .lines()
                .map(|l| match l.split_once(' ') {
                    Some((n, rest)) if n == old => format!("{new} {rest}\n"),
                    _ => format!("{l}\n"),
                })
                .collect();
            whole(&self.data.join(file), &lines.concat())?;
        }
        self.move_planning(old, new)
    }

    /// Moves member `old`'s plan mode marker to `new`, when it has one.
    pub fn move_planning(&self, old: &str, new: &str) -> io::Result<()> {
        match std::fs::rename(planning_file(&self.data, old), planning_file(&self.data, new)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// The marker that holds member `name` in plan mode from its plan_mode
/// call until its plan is approved: a restart before its plan post keeps
/// the mode.
pub fn planning_file(data: &Path, name: &str) -> PathBuf {
    data.join("planning").join(name)
}

/// The file under `.collab/` that keeps the session's name.
pub(crate) const NAME_FILE: &str = "name";
/// The file under the data where a member's `title` names the session by
/// its work, when the person gave it no name.
pub(crate) const TITLE_FILE: &str = "title";

/// The name that the person gave the session of the project data `data` with
/// `/rename`, never the members' title.
pub fn session_name(data: &Path) -> Option<String> {
    let name = std::fs::read_to_string(data.join(NAME_FILE)).ok()?;
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

/// Writes `text` to `path` whole or not at all: a stop mid-write leaves
/// the old file, not a cut one.
pub(crate) fn whole(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension("new");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// Makes the names in `dir` durable: a rename into it survives a power
/// loss once this returns. Windows has no such call for a directory.
pub(crate) fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

pub(crate) fn parent_dir(path: &Path) -> io::Result<&Path> {
    path.parent().filter(|p| !p.as_os_str().is_empty()).ok_or_else(|| io::Error::other("Missing parent directory."))
}

pub(crate) fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    sync_dir(parent_dir(path)?)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
#[test]
fn directory_sync_only_opens_a_directory_on_unix() {
    let dir = tempfile::tempdir().unwrap();
    sync_dir(dir.path()).unwrap();
    let missing = dir.path().join("missing");
    #[cfg(unix)]
    assert_eq!(sync_dir(&missing).unwrap_err().kind(), io::ErrorKind::NotFound);
    #[cfg(not(unix))]
    sync_dir(&missing).unwrap();
}

/// The file in a project's data that holds a rename under way: "old new".
const RENAME: &str = "rename";

/// The file in a project's data that holds its members.
const MEMBERS: &str = "members";

/// The names in a member list, "alice, bob,claude".
pub fn names(list: &str) -> Vec<String> {
    list.split(',').map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect()
}

/// The file in a project's data that holds the members' models and efforts.
pub(crate) const PICKS: &str = "models";
/// The file that held them before, its models with the old
/// prefixes: read while `PICKS` is not there.
pub(crate) const OLD_PICKS: &str = "picks";
/// The file in a project's data that holds `Paths::openai_fit`'s names.
pub(crate) const OPENAI_FIT: &str = "openai-fit";

/// The file in a project's data that holds the members' roles.
const ROLES: &str = "roles";

/// The project's place in collab's home: `~/.collab/<name>/<id>`.
fn home_data(root: &Path) -> io::Result<PathBuf> {
    let home = collab_home()?;
    // a ? would end the database's path in its DSN
    let name = root.file_name().map_or("root".into(), |n| n.to_string_lossy().replace('?', "_"));
    Ok(home.join(name).join(format!("{:08x}", project_id(root) >> 32)))
}

/// The full identity of a group from its canonical root.
pub fn project_id(root: &Path) -> u64 {
    fnv1a(root.as_os_str().as_encoded_bytes())
}

/// The group's socket in its data directory.
pub(crate) const DATA_SOCKET: &str = "sock";

/// The group's socket in the user's runtime directory.
pub(crate) fn runtime_socket(run: &Path, root: &Path) -> PathBuf {
    run.join(format!("collab-{:016x}.sock", project_id(root)))
}

/// Every group that ran under collab's home: its folder, as the group
/// recorded it, and its data directory. The folder may be gone.
pub fn groups(home: &Path) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    fn directory(entry: io::Result<std::fs::DirEntry>) -> Option<PathBuf> {
        let entry = entry.ok()?;
        entry.file_type().ok()?.is_dir().then(|| entry.path())
    }
    let names = match home.read_dir() {
        Ok(names) => names,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut groups = Vec::new();
    for name in names.filter_map(directory) {
        let Ok(entries) = name.read_dir() else { continue };
        for data in entries.filter_map(directory) {
            let Ok(root) = std::fs::read_to_string(data.join("root")) else { continue };
            if let Some(root) = root.strip_suffix('\n').map(PathBuf::from).filter(|root| root.is_absolute()) {
                groups.push((root, data));
            }
        }
    }
    Ok(groups)
}

/// collab's home: COLLAB_HOME, else `~/.collab`.
pub fn collab_home() -> io::Result<PathBuf> {
    match std::env::var_os("COLLAB_HOME") {
        Some(h) => Ok(PathBuf::from(h)),
        None => Ok(user_home().ok_or_else(|| io::Error::other("no HOME for ~/.collab"))?.join(".collab")),
    }
}

/// Shared by the account's project servers, independent of COLLAB_HOME.
#[cfg(all(not(test), any(target_os = "linux", target_os = "macos")))]
pub(crate) fn group_processes() -> Option<PathBuf> {
    user_home().filter(|home| home.is_absolute()).map(|home| home.join(".collab/group-processes"))
}

/// Replaces a credential file without changing the old file on failure.
pub fn write_secret(dir: &Path, file: &str, value: &impl serde::Serialize) -> io::Result<()> {
    secret_file(dir, file, value, true)
}

/// `write_secret` for a file that must be new: one there already stays as
/// it is, and the error is `AlreadyExists`.
pub fn create_secret(dir: &Path, file: &str, value: &impl serde::Serialize) -> io::Result<()> {
    secret_file(dir, file, value, false)
}

fn secret_file(dir: &Path, file: &str, value: &impl serde::Serialize, replace: bool) -> io::Result<()> {
    use std::io::Write;
    make_dir(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    super::files::set_private_mode(tmp.as_file())?;
    serde_json::to_writer_pretty(&mut tmp, value).map_err(io::Error::from)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    if replace {
        replace_kept(tmp, &dir.join(file))?;
    } else {
        tmp.persist_noclobber(dir.join(file)).map_err(|e| e.error)?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn replace_kept(tmp: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    tmp.persist(path).map(|_| ()).map_err(|e| e.error)
}

#[cfg(windows)]
pub(crate) fn replace_kept(tmp: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, SetFileAttributesW};

    let mut tmp = tmp.into_temp_path();
    let name: Vec<u16> = tmp.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the path is NUL-terminated and lives through the call.
    if unsafe { SetFileAttributesW(name.as_ptr(), FILE_ATTRIBUTE_NORMAL) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Unlike tempfile's MoveFileExW-only replace, std also tries POSIX
    // rename semantics. A reader with delete sharing can keep its old handle.
    retry_replace(|| std::fs::rename(&tmp, path))?;
    tmp.disable_cleanup(true);
    Ok(())
}

#[cfg(windows)]
fn retry_replace(mut replace: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION};

    let deadline = Instant::now() + Duration::from_millis(100);
    loop {
        let err = match replace() {
            Err(err) if matches!(err.raw_os_error().map(|code| code as u32), Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)) => err,
            result => return result,
        };
        let wait = deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(10));
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        if Instant::now() >= deadline {
            return Err(err);
        }
    }
}

/// A directory of collab's home, made its owner's alone when it is new.
pub fn make_dir(dir: &Path) -> io::Result<()> {
    make_private_dir(dir, true)
}

pub(crate) fn make_private_dir(dir: &Path, recursive: bool) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(recursive);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
}

/// The user's home from the environment only: HOME, else Windows'
/// USERPROFILE.
pub fn user_home() -> Option<PathBuf> {
    home_of(|name| std::env::var_os(name), || None)
}

/// The account's home, as `std::env::home_dir` finds it (on Unix HOME,
/// else the passwd entry). On Windows `home_dir` reads no HOME, so HOME
/// and USERPROFILE come first there.
pub fn account_home() -> Option<PathBuf> {
    if cfg!(windows) { home_of(|v| std::env::var_os(v), std::env::home_dir) } else { std::env::home_dir() }
}

pub(crate) fn home_of(var: impl Fn(&str) -> Option<std::ffi::OsString>, account: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    var("HOME").or_else(|| var("USERPROFILE")).map(PathBuf::from).or_else(account)
}

/// The folder of Claude Code's managed settings files on `os`, a name as
/// in `std::env::consts::OS`.
pub(crate) fn claude_policy(os: &str) -> &'static Path {
    Path::new(match os {
        "windows" => r"C:\Program Files\ClaudeCode",
        "macos" => "/Library/Application Support/ClaudeCode",
        _ => "/etc/claude-code",
    })
}

/// Claude Code's program: claude when it is on PATH, as before; else
/// where its native installer puts it, ~/.local/bin, which a shell (as
/// Windows' by default) may not have on PATH.
pub fn claude() -> PathBuf {
    claude_in(&std::env::var_os("PATH").unwrap_or_default(), user_home(), cfg!(windows))
}

/// npm on Windows puts a claude.cmd on PATH. A batch file takes no argument
/// with a line break, as a member's prompt has: its program is started.
fn claude_in(path: &std::ffi::OsStr, home: Option<PathBuf>, windows: bool) -> PathBuf {
    let name = if windows { "claude.exe" } else { "claude" };
    for dir in std::env::split_paths(path) {
        if dir.join(name).is_file() {
            return "claude".into();
        }
        if windows && dir.join("claude.cmd").is_file() {
            let program = dir.join("node_modules/@anthropic-ai/claude-code/bin/claude.exe");
            if program.is_file() {
                return program;
            }
        }
    }
    home.map(|h| h.join(".local").join("bin").join(name)).filter(|p| p.is_file()).unwrap_or_else(|| "claude".into())
}

/// `dir`'s absolute path with its links resolved, as `canonicalize`; on
/// Windows that is a verbatim `\\?\C:\…`, which the screen, status and
/// doctor would show and git and claude get as arguments: a drive's path
/// is given plain, `C:\…`.
pub fn canonical(dir: &Path) -> io::Result<PathBuf> {
    dir.canonicalize().map(plain)
}

/// The plain form of a drive's verbatim path. Other paths stay as they are.
pub(crate) fn plain(p: PathBuf) -> PathBuf {
    let plain =
        p.to_str().and_then(|s| s.strip_prefix(r"\\?\")).filter(|s| matches!(s.as_bytes(), [d, b':', b'\\', ..] if d.is_ascii_alphabetic())).map(PathBuf::from);
    plain.unwrap_or(p)
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// This program's path. Once a new build replaces the file, Linux reports
/// the running one as "path (deleted)": the path then names the new build,
/// which is what members and /restart should start.
pub fn exe() -> std::io::Result<PathBuf> {
    let p = std::env::current_exe()?;
    Ok(match p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => PathBuf::from(s),
        None => p,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_has_its_folder_of_managed_settings() {
        assert_eq!(claude_policy("windows"), Path::new(r"C:\Program Files\ClaudeCode"));
        assert_eq!(claude_policy("macos"), Path::new("/Library/Application Support/ClaudeCode"));
        assert_eq!(claude_policy("linux"), Path::new("/etc/claude-code"));
    }

    #[test]
    fn claude_is_found_on_path_then_as_npm_s_program_then_at_home() {
        let dir = tempfile::tempdir().unwrap();
        let [npm, bin, home] = ["npm", "bin", "home"].map(|d| dir.path().join(d));
        let program = npm.join("node_modules/@anthropic-ai/claude-code/bin/claude.exe");
        let local = home.join(".local").join("bin").join("claude.exe");
        for file in [&npm.join("claude.cmd"), &program, &bin.join("claude.exe"), &local] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let find = |dirs: &[&PathBuf], windows| claude_in(&std::env::join_paths(dirs).unwrap(), Some(home.clone()), windows);
        assert_eq!(find(&[&npm, &bin], true), program);
        assert_eq!(find(&[&bin, &npm], true), Path::new("claude"));
        assert_eq!(find(&[], true), local);
        assert_eq!(find(&[&npm], false), Path::new("claude"));
    }

    #[cfg(windows)]
    #[test]
    fn a_secret_can_be_replaced_while_a_reader_shares_delete_access() {
        use std::{io::Read, os::windows::fs::MetadataExt};
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TEMPORARY;

        let dir = tempfile::tempdir().unwrap();
        let file = "secret.json";
        let path = dir.path().join(file);
        write_secret(dir.path(), file, &"before").unwrap();
        let mut reader = std::fs::File::open(&path).unwrap();
        write_secret(dir.path(), file, &"after").unwrap();
        let mut old = String::new();
        reader.read_to_string(&mut old).unwrap();
        assert_eq!(old, "\"before\"");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"after\"");
        assert_eq!(std::fs::metadata(path).unwrap().file_attributes() & FILE_ATTRIBUTE_TEMPORARY, 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_reader_that_does_not_share_delete_access_cannot_hold_the_writer_forever() {
        use std::{
            os::windows::fs::OpenOptionsExt,
            time::{Duration, Instant},
        };
        use windows_sys::Win32::{
            Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION},
            Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE},
        };

        let dir = tempfile::tempdir().unwrap();
        let file = "secret.json";
        let path = dir.path().join(file);
        write_secret(dir.path(), file, &"before").unwrap();
        let reader = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(&path).unwrap();
        let start = Instant::now();
        let error = write_secret(dir.path(), file, &"after").unwrap_err();
        assert!(matches!(error.raw_os_error().map(|code| code as u32), Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)), "{error}");
        assert!(start.elapsed() >= Duration::from_millis(100));
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\"before\"");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        drop(reader);
        write_secret(dir.path(), file, &"after").unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "\"after\"");
    }

    #[cfg(windows)]
    #[test]
    fn a_rename_retries_after_a_reader_closes_but_not_for_an_unrelated_error() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::{
            Foundation::ERROR_FILE_NOT_FOUND,
            Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE},
        };

        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("new");
        let dst = dir.path().join("old");
        std::fs::write(&src, "after").unwrap();
        std::fs::write(&dst, "before").unwrap();
        let mut reader = Some(std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(&dst).unwrap());
        retry_replace(|| {
            let result = std::fs::rename(&src, &dst);
            if let Some(reader) = reader.take() {
                assert!(result.is_err());
                drop(reader);
            }
            result
        })
        .unwrap();
        assert_eq!(std::fs::read_to_string(dst).unwrap(), "after");

        let mut attempts = 0;
        let err = retry_replace(|| {
            attempts += 1;
            Err(io::Error::from_raw_os_error(ERROR_FILE_NOT_FOUND as i32))
        })
        .unwrap_err();
        assert_eq!(err.raw_os_error(), Some(ERROR_FILE_NOT_FOUND as i32));
        assert_eq!(attempts, 1);
    }

    /// The old picks file is read with its models as they are
    /// now until the new one is kept; a cut between the new one's write
    /// and the old one's removal reads the new one, nothing lost.
    #[test]
    fn the_old_picks_are_read_until_the_new_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        paths.make_data().unwrap();
        std::fs::write(paths.data.join(OLD_PICKS), "ann openai/gpt-x high\nbob native/gpt-y -\ncy opus -\n").unwrap();
        let read = |n: &str| paths.picks(n);
        assert_eq!(read("ann"), (Some("codex/gpt-x".into()), Some("high".into())));
        assert_eq!(read("bob"), (Some("openai/gpt-y".into()), None));
        assert_eq!(read("cy"), (Some("opus".into()), None));
        // cut after the new file is written: it is the one read
        whole(&paths.data.join(PICKS), "ann openai/gpt-x high\nbob openai/gpt-y -\ncy opus -\n").unwrap();
        assert_eq!(read("ann"), (Some("openai/gpt-x".into()), Some("high".into())));
        // kept: the old one goes, the new one stays as written
        paths.keep_picks([("ann", Some("openai/gpt-x"), Some("high")), ("cy", Some("opus"), None)].into_iter()).unwrap();
        assert!(!paths.data.join(OLD_PICKS).exists());
        assert_eq!((read("ann").0, read("bob").0), (Some("openai/gpt-x".into()), None));
    }

    #[test]
    fn data_is_in_collab_home_by_name_and_path() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let root = dir.path().join("api");
        std::fs::create_dir_all(&root).unwrap();
        // SAFETY: this test alone reads or sets COLLAB_HOME
        unsafe { std::env::set_var("COLLAB_HOME", &home) };
        let p = Paths::for_dir(&root).unwrap();
        // a drive's path, not Windows' verbatim \\?\C:\…
        assert!(!p.root.to_string_lossy().starts_with(r"\\?\"), "{}", p.root.display());
        let root = canonical(&root).unwrap();
        let id = format!("{:08x}", fnv1a(root.as_os_str().as_encoded_bytes()) >> 32);
        assert_eq!(p.data, home.join("api").join(&id));
        assert_eq!(p.sock, p.data.join("sock"));
        assert_eq!(p.dsn, format!("file://{}", p.data.join("db").display()));
        p.make_data().unwrap();
        // the data and collab's home above it are the user's alone
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for d in [&home, &p.data] {
                assert_eq!(std::fs::metadata(d).unwrap().permissions().mode() & 0o777, 0o700, "{}", d.display());
            }
            // one an older collab left open is closed
            std::fs::set_permissions(&p.data, std::fs::Permissions::from_mode(0o775)).unwrap();
            p.make_data().unwrap();
            assert_eq!(std::fs::metadata(&p.data).unwrap().permissions().mode() & 0o777, 0o700);
        }
        // from a subdirectory, the shell's commands find the group above
        // once one has run there, and the subdirectory itself before
        let sub = root.join("src");
        std::fs::create_dir(&sub).unwrap();
        assert_eq!(Paths::near(&sub).unwrap().root, sub);
        std::fs::write(p.data.join("db"), "").unwrap();
        assert_eq!(Paths::near(&sub).unwrap().root, root);
        assert_eq!(Paths::near(&root).unwrap().sock, p.sock);
        // a ? in its name, which a DSN would read as its query, is a _
        // (Windows allows no ? in a name)
        #[cfg(unix)]
        {
            let odd = dir.path().join("a?b");
            std::fs::create_dir(&odd).unwrap();
            let p = Paths::for_dir(&odd).unwrap();
            assert_eq!(p.data.parent().unwrap(), home.join("a_b"));
            p.make_data().unwrap();
            drop(stoolap::Database::open(&p.dsn).unwrap());
            assert!(p.data.join("db").exists());
        }
        unsafe { std::env::remove_var("COLLAB_HOME") };
    }

    #[test]
    fn the_home_is_home_else_userprofile_else_the_account() {
        let account = || Some(PathBuf::from("/account"));
        let vars = |home: Option<&'static str>, profile: Option<&'static str>| {
            move |v: &str| match v {
                "HOME" => home.map(Into::into),
                "USERPROFILE" => profile.map(Into::into),
                _ => None,
            }
        };
        let env = || None;
        // user_home: the environment only, so no HOME is no ~/.collab
        assert_eq!(home_of(vars(Some("/h"), Some("/p")), env), Some("/h".into()));
        assert_eq!(home_of(vars(None, Some("/p")), env), Some("/p".into()));
        assert_eq!(home_of(vars(None, None), env), None);
        // account_home on Windows: the environment, then the account
        assert_eq!(home_of(vars(Some("/h"), Some("/p")), account), Some("/h".into()));
        assert_eq!(home_of(vars(None, Some("/p")), account), Some("/p".into()));
        assert_eq!(home_of(vars(None, None), account), Some("/account".into()));
    }

    #[test]
    fn the_members_are_kept_for_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let p = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        p.make_data().unwrap();
        // a first run has none
        assert_eq!(p.last_members(), None);
        p.keep_members(&["alice".into(), "bob".into(), "claude".into()]).unwrap();
        assert_eq!(p.last_members().as_deref(), Some("alice,bob,claude"));
    }

    #[test]
    fn a_members_model_and_effort_are_kept_for_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let p = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        p.make_data().unwrap();
        assert_eq!(p.picks("alice"), (None, None));
        let picks = [("alice", Some("opus"), Some("high")), ("bob", None, Some("low")), ("carol", None, None)];
        p.keep_picks(picks.into_iter()).unwrap();
        assert_eq!(p.picks("alice"), (Some("opus".into()), Some("high".into())));
        assert_eq!(p.picks("bob"), (None, Some("low".into())));
        assert_eq!(p.picks("carol"), (None, None));
    }

    #[test]
    fn a_fast_mode_is_kept_after_the_effort_and_a_file_without_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let p = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        p.make_data().unwrap();
        let fast = Pick { name: "ann", model: None, effort: None, speed: Some("fast"), auto: false };
        p.keep_picks([fast, ("bob", Some("opus"), Some("high")).into()].into_iter()).unwrap();
        // a line with no mode is the one an older collab wrote
        assert_eq!(std::fs::read_to_string(p.data.join(PICKS)).unwrap(), "ann - - fast\nbob opus high\n");
        assert_eq!(p.pick("ann"), Picked { speed: Some("fast".into()), ..Picked::default() });
        assert_eq!(p.pick("bob"), Picked { model: Some("opus".into()), effort: Some("high".into()), ..Picked::default() });
        assert_eq!(p.picks("ann"), (None, None));
    }

    /// The model and the effort as `Paths::picks` of collab 0.8.0 reads them.
    fn read_by_0_8_0(text: &str, name: &str) -> (Option<String>, Option<String>) {
        let own = |w: Option<&str>| w.filter(|&w| w != "-").map(str::to_owned);
        text.lines().map(|l| l.split_whitespace()).find_map(|mut w| (w.next() == Some(name)).then(|| (own(w.next()), own(w.next())))).unwrap_or_default()
    }

    #[test]
    fn an_auto_effort_is_kept_and_an_older_collab_reads_past_it() {
        let dir = tempfile::tempdir().unwrap();
        let p = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
        p.make_data().unwrap();
        let pick = |name, model, speed| Pick { name, model, effort: None, speed, auto: true };
        p.keep_picks([pick("ann", Some("opus"), None), pick("bob", Some("opus"), Some("fast")), pick("cy", None, None)].into_iter()).unwrap();
        let text = std::fs::read_to_string(p.data.join(PICKS)).unwrap();
        assert_eq!(text, "ann opus - auto\nbob opus - fast auto\ncy - - auto\n");
        let opus = || Some("opus".to_owned());
        assert_eq!(p.pick("ann"), Picked { model: opus(), auto: true, ..Picked::default() });
        assert_eq!(p.pick("bob"), Picked { model: opus(), speed: Some("fast".into()), auto: true, ..Picked::default() });
        assert_eq!(p.pick("cy"), Picked { auto: true, ..Picked::default() });
        assert_eq!(read_by_0_8_0(&text, "ann"), (opus(), None));
        assert_eq!(read_by_0_8_0(&text, "bob"), (opus(), None));
        assert_eq!(read_by_0_8_0(&text, "cy"), (None, None));
    }
}
