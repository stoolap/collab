//! How this process runs collab. The caller states it once, before the
//! runtime starts: the CLI reads its environment here, and an app that
//! embeds collab gives fixed values. The runtime reads this value and
//! never guesses from DISPLAY, SSH or terminal variables.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The `collab` command in a terminal or with `collab web`.
    Cli,
    /// An app that links the library and owns its own updates.
    Embedded,
}

#[derive(Clone)]
pub struct Run {
    pub mode: Mode,
    /// The `collab` command that hooks and member tools start; none when
    /// the CLI cannot find its own file.
    pub cli: Option<PathBuf>,
    /// A browser can open on this machine.
    pub display: bool,
    /// The person works over SSH, so a local address needs a tunnel.
    pub remote: bool,
    /// The terminal is Tern, also without its surface protocol.
    pub tern: bool,
    /// Tern's surface protocol may draw the screen (COLLAB_TSP=0 refuses it).
    pub tsp: bool,
    /// The Tern SDK's own connect judges the terminal: in tmux, screen or
    /// zellij, or with TERN_TSP=0.
    pub sdk_connect: bool,
    /// Tern records the session, so no secret goes to its screen.
    pub recording: bool,
    /// The terminal screen takes the mouse (COLLAB_MOUSE=0 leaves it).
    pub mouse: bool,
    /// collab installs its own updates in the background.
    pub update: bool,
    pub(crate) host: Option<Host>,
}

/// Defaults from the app that starts the runtime, not from a project.
#[derive(Clone)]
pub(crate) struct Host {
    vars: Vec<(OsString, OsString)>,
    cwd: PathBuf,
    temp: PathBuf,
    home: Option<PathBuf>,
}

static RUN: OnceLock<Run> = OnceLock::new();

impl Run {
    /// The CLI's run: read from its environment.
    pub fn from_env() -> Self {
        Self::from_vars(super::paths::exe(), |key| std::env::var_os(key))
    }

    fn from_vars(exe: std::io::Result<PathBuf>, var: impl Fn(&str) -> Option<OsString>) -> Self {
        let set = |key: &str| var(key).is_some_and(|v| !v.is_empty());
        let cli = exe.ok();
        // A packaged CLI, checkout build, or missing program file updates nothing.
        let update = !cfg!(feature = "packaged-cli")
            && var("COLLAB_NO_UPDATE").is_none()
            && cli.as_ref().is_some_and(|cli| !cli.components().any(|c| c.as_os_str() == "target"));
        Self {
            mode: Mode::Cli,
            display: cfg!(any(target_os = "macos", windows)) || var("DISPLAY").is_some() || var("WAYLAND_DISPLAY").is_some(),
            remote: ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].into_iter().any(|key| var(key).is_some()),
            tern: var("TERM_PROGRAM").is_some_and(|t| t == "tern"),
            tsp: var("COLLAB_TSP").is_none_or(|v| v != "0"),
            sdk_connect: set("TMUX") || set("STY") || set("ZELLIJ") || var("TERN_TSP").is_some_and(|v| v == "0"),
            recording: var("TERN_TSP_RECORD").is_some(),
            mouse: var("COLLAB_MOUSE").is_none_or(|v| v != "0"),
            update,
            cli,
            host: None,
        }
    }

    /// An embedding app's run: no terminal, its own window and updater.
    pub fn embedded(cli: PathBuf) -> Self {
        Self {
            mode: Mode::Embedded,
            cli: Some(cli),
            display: true,
            remote: false,
            tern: false,
            tsp: false,
            sdk_connect: false,
            recording: false,
            mouse: false,
            update: false,
            host: None,
        }
    }

    /// State this process's run. Call once, before the runtime starts.
    /// A second call keeps the first value and returns false.
    pub fn state(mut self) -> bool {
        if self.mode == Mode::Embedded {
            let Ok(cwd) = std::env::current_dir() else { return false };
            self.host = Some(Host {
                vars: std::env::vars_os().collect(),
                temp: cwd.join(std::env::temp_dir()),
                home: super::paths::account_home_from_env().map(|home| cwd.join(home)),
                cwd,
            });
        }
        RUN.set(self).is_ok()
    }

    /// The `collab` command a member's hooks and tools start.
    pub fn cli(&self) -> std::io::Result<&Path> {
        self.cli.as_deref().ok_or_else(|| std::io::Error::other("collab cannot find its own program file, so it cannot start a member"))
    }
}

/// The stated run. A unit test that states none gets the embedded run of
/// its own binary with no browser, so no test reads the person's
/// environment or opens a page.
pub fn get() -> &'static Run {
    RUN.get_or_init(|| Run { display: false, cli: super::paths::exe().ok(), ..Run::embedded(PathBuf::new()) })
}

fn host() -> Option<&'static Host> {
    RUN.get().and_then(|run| run.host.as_ref())
}

pub(crate) fn var_os(name: &str) -> Option<OsString> {
    match host() {
        Some(host) => host.vars.iter().find(|(key, _)| env_key(key, name)).map(|(_, v)| v.clone()),
        None => std::env::var_os(name),
    }
}

pub(crate) fn env_key(key: &std::ffi::OsStr, name: &str) -> bool {
    key == name || cfg!(windows) && key.to_str().is_some_and(|key| key.eq_ignore_ascii_case(name))
}

pub(crate) fn inherit(cmd: &mut Command) {
    if let Some(host) = host() {
        cmd.env_clear().envs(host.vars.iter().map(|(k, v)| (k, v)));
    }
}

pub fn absolute(path: &Path) -> io::Result<PathBuf> {
    if host().is_none() {
        return std::path::absolute(path);
    }
    app_path(path.to_owned())
}

/// Resolve app defaults without changing how a standalone CLI uses its
/// own working directory.
pub(crate) fn app_path(path: PathBuf) -> io::Result<PathBuf> {
    match host() {
        Some(host) => {
            let path = host.cwd.join(path);
            if !path.is_absolute() {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "use an absolute path or a path relative to the app directory"));
            }
            Ok(path)
        }
        None => Ok(path),
    }
}

pub(crate) fn temp_dir() -> PathBuf {
    host().map_or_else(std::env::temp_dir, |host| host.temp.clone())
}

pub(crate) fn account_home() -> Option<PathBuf> {
    match host() {
        Some(host) => host.home.clone(),
        None => super::paths::account_home_from_env(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_embedded_run_neither_updates_nor_reads_a_terminal() {
        let run = Run::embedded("/opt/collab/bin/collab".into());
        assert_eq!(run.mode, Mode::Embedded);
        assert!(!run.update && !run.tern && !run.tsp && !run.sdk_connect && !run.recording && !run.mouse && !run.remote);
        assert!(run.display);
    }

    #[test]
    fn a_cli_without_its_own_file_runs_without_updates_or_members() {
        let none = |_: &str| None;
        let lost = Run::from_vars(Err(std::io::Error::other("no /proc")), none);
        assert!(lost.cli.is_none() && !lost.update);
        assert_eq!(lost.cli().unwrap_err().to_string(), "collab cannot find its own program file, so it cannot start a member");
        let found = Run::from_vars(Ok("/usr/local/bin/collab".into()), none);
        assert_eq!(found.cli().unwrap(), Path::new("/usr/local/bin/collab"));
        assert_eq!(found.update, !cfg!(feature = "packaged-cli"));
        assert!(found.tsp && found.mouse && !found.sdk_connect);
        let built = Run::from_vars(Ok("/src/collab/target/debug/collab".into()), none);
        assert!(!built.update);
    }

    #[test]
    fn a_multiplexer_or_tern_tsp_0_leaves_the_connect_to_the_sdk() {
        for (key, value, sdk) in
            [("TMUX", "/tmp/tmux", true), ("STY", "1.pts", true), ("ZELLIJ", "0", true), ("TERN_TSP", "0", true), ("TMUX", "", false), ("TERN_TSP", "1", false)]
        {
            let run = Run::from_vars(Ok("/usr/bin/collab".into()), |k| (k == key).then(|| value.into()));
            assert_eq!(run.sdk_connect, sdk, "{key}={value}");
        }
    }
}
