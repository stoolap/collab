//! The PATH a desktop app gives its project processes. The Dock, Finder and
//! an app menu start an app without the PATH of the person's shell, so git,
//! gh, claude and what members run would not be found. Stoolap Desktop looks
//! up one tool at a time; members, hooks and MCP servers run any tool, so
//! collab builds the whole PATH.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
#[cfg(unix)]
use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Installers' folders under the home directory.
const HOME_DIRS: [&str; 5] = [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin", ".volta/bin"];
#[cfg(unix)]
const SHELL_WAIT: Duration = Duration::from_secs(3);
#[cfg(unix)]
const MARK: &str = "__collab_path__";
/// The most text that a shell can print with its answer.
#[cfg(unix)]
const ANSWER: usize = 1 << 20;

/// What the PATH is built from, read from this process's environment.
pub struct SearchPath {
    app: OsString,
    home: Option<PathBuf>,
    #[cfg(unix)]
    shell: Option<PathBuf>,
}

pub struct Found {
    /// What project processes get.
    pub path: OsString,
    /// The login shell's own part, if it answered.
    pub login: Option<OsString>,
}

impl SearchPath {
    /// Read the environment only: no process starts.
    pub fn from_env() -> Self {
        Self {
            app: std::env::var_os("PATH").unwrap_or_default(),
            home: super::paths::user_home(),
            #[cfg(unix)]
            shell: std::env::var_os("SHELL").map(PathBuf::from).filter(|shell| shell.is_absolute()),
        }
    }

    /// Build it on a thread of its own, as it can wait for the login shell.
    /// Do not deliver a result if the search stops before delivery starts.
    /// `found` runs on that thread and must end soon after the flag is set.
    pub fn find(self, found: impl FnOnce(Found, &AtomicBool) + Send + 'static) -> io::Result<Search> {
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let thread = thread::Builder::new().name("search-path".into()).spawn(move || {
            let path = self.full(&stop);
            if !stop.load(Ordering::Relaxed) {
                found(path, &stop);
            }
        })?;
        Ok(Search { stopped, thread: Mutex::new(Some(thread)) })
    }

    /// The login shell's PATH, then the app's own, then the install folders.
    #[cfg_attr(windows, expect(unused_variables, reason = "no shell to stop"))]
    fn full(&self, stopped: &AtomicBool) -> Found {
        #[cfg(unix)]
        let login = self.shell.as_deref().and_then(|shell| login_path(shell, self.home.as_deref(), SHELL_WAIT, stopped));
        #[cfg(windows)]
        let login: Option<OsString> = None;
        Found { path: join(&[login.as_deref().unwrap_or_default(), &self.app], self.install_dirs()), login }
    }

    /// Folders that need not exist yet: a tool installed while the app runs
    /// is found with no restart.
    fn install_dirs(&self) -> Vec<PathBuf> {
        let mut dirs: Vec<PathBuf> = self.home.iter().flat_map(|home| HOME_DIRS.map(|dir| home.join(dir))).collect();
        #[cfg(unix)]
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        #[cfg(windows)]
        {
            dirs.extend(std::env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("npm")));
            dirs.extend(std::env::var_os("ProgramFiles").map(|dir| PathBuf::from(dir).join("Git").join("cmd")));
            // installed with no administrator
            dirs.extend(std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs").join("Git").join("cmd")));
        }
        dirs
    }
}

/// A running search. Its thread ends a shell that hangs, so the app stops it
/// before the app itself ends.
pub struct Search {
    stopped: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Search {
    /// End the shell with what it started, and wait for that.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The first runnable Collab CLI on this PATH, with its resolved file path.
/// Do not search the working directory or start the file.
pub fn terminal_cli(path: &OsStr) -> Option<(PathBuf, PathBuf)> {
    let name = if cfg!(windows) { "collab.exe" } else { "collab" };
    std::env::split_paths(path).filter(|dir| dir.is_absolute()).find_map(|dir| {
        let entry = dir.join(name);
        if !super::files::runnable(&entry) {
            return None;
        }
        let resolved = super::paths::canonical(&entry).ok()?;
        Some((entry, resolved))
    })
}

/// The program `name` in `path` as a shell finds it, but in no folder with
/// the name `skip` and never this process's own file.
#[cfg(unix)]
pub(crate) fn program(name: &str, path: &OsStr, skip: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let own = std::env::current_exe().and_then(|exe| exe.canonicalize()).ok();
    std::env::split_paths(path)
        .filter(|dir| dir.file_name().is_none_or(|name| name != skip))
        // an empty entry is the current folder
        .map(|dir| if dir.as_os_str().is_empty() { Path::new(".").join(name) } else { dir.join(name) })
        .find(|file| {
            file.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                && file.canonicalize().is_ok_and(|file| own.as_ref() != Some(&file))
        })
}

/// Each absolute folder once, in order. An empty or relative entry names the
/// working directory, which is the project: a `git` file there must not run.
fn join(paths: &[&OsStr], more: Vec<PathBuf>) -> OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in paths.iter().flat_map(std::env::split_paths).chain(more) {
        if dir.is_absolute() && !dirs.contains(&dir) && std::env::join_paths([&dir]).is_ok() {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

/// PATH as `shell` has it after its login files. None when it fails, does not
/// answer in `wait` or is stopped: its process group is killed then.
#[cfg(unix)]
fn login_path(shell: &Path, home: Option<&Path>, wait: Duration, stopped: &AtomicBool) -> Option<OsString> {
    let mut cmd = Command::new(shell);
    cmd.arg("-l");
    if let Some(home) = home.filter(|home| home.is_dir()) {
        cmd.current_dir(home);
    }
    ask(&mut cmd, &["$PATH"], wait, stopped)?.pop()
}

/// The values of `words` in the shell `cmd`, after its settings files. None
/// when it fails, prints too much, does not answer in `wait` or is stopped:
/// its process group is killed then.
#[cfg(unix)]
pub(super) fn ask(cmd: &mut Command, words: &[&str], wait: Duration, stopped: &AtomicBool) -> Option<Vec<OsString>> {
    use std::os::unix::ffi::OsStringExt;

    // a settings file can print text of its own
    let words: String = words.iter().map(|word| format!(" \"{word}\" '{MARK}'")).collect();
    cmd.args(["-c", &format!("printf '%s' '{MARK}'{words}")]).stderr(Stdio::null());
    let end = Instant::now() + wait;
    let cancelled = || stopped.load(Ordering::Relaxed) || Instant::now() >= end;
    let (out, status) = super::proc::run_command_capped(cmd, &cancelled, Duration::from_millis(5), ANSWER).ok()??;
    if !status.success() || out.more > 0 {
        return None;
    }
    let find = |text: &[u8]| text.windows(MARK.len()).position(|part| part == MARK.as_bytes());
    let mut rest = &out.kept[find(&out.kept)? + MARK.len()..];
    let mut values = Vec::new();
    while let Some(end) = find(rest) {
        values.push(OsString::from_vec(rest[..end].to_vec()));
        rest = &rest[end + MARK.len()..];
    }
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_comes_once_and_never_from_the_working_directory() {
        let root = std::env::temp_dir();
        let [one, two, three] = ["one", "two", "three"].map(|dir| root.join(dir));
        let first = std::env::join_paths([&one, &"".into(), &".".into(), &"bin".into(), &two]).unwrap();
        let second = std::env::join_paths([&two, &one]).unwrap();
        let path = join(&[&first, &second, OsStr::new("")], vec![three.clone(), one.clone()]);
        assert_eq!(std::env::split_paths(&path).collect::<Vec<_>>(), [one, two, three]);
        assert_eq!(join(&[OsStr::new("")], Vec::new()), "");
    }

    #[cfg(unix)]
    mod shell {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        fn script(dir: &Path, body: &str) -> PathBuf {
            let file = dir.join("shell");
            std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
            file
        }

        #[test]
        fn text_a_login_file_prints_stays_out_of_the_path() {
            let dir = tempfile::tempdir().unwrap();
            let shell = script(dir.path(), "echo 'Welcome: /not/a/folder'\nPATH=/from/shell:/usr/bin\neval \"$3\"\necho bye");
            assert_eq!(login_path(&shell, Some(dir.path()), SHELL_WAIT, &AtomicBool::new(false)).unwrap(), "/from/shell:/usr/bin");
        }

        #[test]
        fn a_shell_that_fails_leaves_the_app_path_and_the_folders() {
            let dir = tempfile::tempdir().unwrap();
            let search = |shell| SearchPath { app: "/usr/bin".into(), home: Some(dir.path().into()), shell: Some(shell) };
            let fails = script(dir.path(), "PATH=/from/shell:/usr/bin\neval \"$3\"\nexit 1");
            for shell in [fails, dir.path().join("none")] {
                let found = search(shell).full(&AtomicBool::new(false));
                assert_eq!(found.login, None);
                let dirs: Vec<_> = std::env::split_paths(&found.path).collect();
                assert_eq!(dirs[..2], [PathBuf::from("/usr/bin"), dir.path().join(".local/bin")]);
                assert!(dirs.contains(&"/opt/homebrew/bin".into()));
            }
        }

        const HANGS: &str = "sleep 300 &\necho $! > new && mv new child\nwait";

        fn until(what: &str, done: impl Fn() -> bool) {
            let end = Instant::now() + Duration::from_secs(10);
            while !done() {
                assert!(Instant::now() < end, "{what}");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn child_is_gone(dir: &Path) {
            let child = std::fs::read_to_string(dir.join("child")).unwrap();
            let gone = || !Command::new("kill").args(["-0", child.trim()]).stderr(Stdio::null()).status().unwrap().success();
            until("the shell's child still runs", gone);
        }

        #[test]
        fn a_shell_that_hangs_ends_with_what_it_started() {
            let dir = tempfile::tempdir().unwrap();
            let shell = script(dir.path(), HANGS);
            let start = Instant::now();
            assert_eq!(login_path(&shell, Some(dir.path()), Duration::from_millis(500), &AtomicBool::new(false)), None);
            assert!(start.elapsed() < Duration::from_secs(5));
            child_is_gone(dir.path());
        }

        #[test]
        fn an_app_that_ends_early_leaves_no_shell() {
            use std::sync::mpsc::{TryRecvError, channel};

            let dir = tempfile::tempdir().unwrap();
            let shell = script(dir.path(), HANGS);
            let (tx, rx) = channel();
            let search = SearchPath { app: "/usr/bin".into(), home: Some(dir.path().into()), shell: Some(shell) }
                .find(move |found, _| tx.send(found.path).unwrap())
                .unwrap();
            until("the shell did not start", || dir.path().join("child").exists());
            let stop = Instant::now();
            drop(search);
            assert!(stop.elapsed() < SHELL_WAIT / 2, "the stop waited for the shell's limit");
            child_is_gone(dir.path());
            assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
        }

        /// `-l` reads no .zshrc: a folder named only there comes from the list.
        #[test]
        fn the_install_folders_cover_a_path_line_only_in_zshrc() {
            let Some(zsh) = ["/bin/zsh", "/usr/bin/zsh"].map(PathBuf::from).into_iter().find(|zsh| zsh.exists()) else { return };
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(".zshrc"), "PATH=$HOME/.local/bin:$PATH\n").unwrap();
            let found = SearchPath { app: "/usr/bin:/bin".into(), home: Some(dir.path().into()), shell: Some(zsh) }.full(&AtomicBool::new(false));
            let has = |path: &OsStr| std::env::split_paths(path).any(|entry| entry == dir.path().join(".local/bin"));
            assert!(has(&found.path) && !has(&found.login.unwrap()));
        }
    }
}
