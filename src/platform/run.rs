//! How this process runs collab. The caller states it once, before the
//! runtime starts: the CLI reads its environment here, and a desktop
//! project's process then sets what its window decides. The runtime reads
//! this value and never guesses from DISPLAY, SSH or terminal variables.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const REMOTE_START: &str = "COLLAB_REMOTE_START";

#[derive(Clone)]
pub struct Run {
    /// The `collab` command that hooks and member tools start; none when
    /// the CLI cannot find its own file.
    pub cli: Option<PathBuf>,
    /// A browser can open on this machine.
    pub display: bool,
    /// The person works over SSH, so a local address needs a tunnel.
    pub remote: bool,
    /// The SSH relay starts this group. Only explicit pairing requests get a code.
    pub remote_start: bool,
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
    /// Collab Desktop's image runs it (COLLAB_CONTAINER=1): the repository
    /// is the computer's, whose own worktrees are not in sight here.
    pub container: bool,
}

static RUN: OnceLock<Run> = OnceLock::new();

/// The relay's lock stays with `web serve`, including across its restart.
#[derive(Default)]
pub struct StartLock(Option<std::fs::File>);

impl StartLock {
    #[cfg(unix)]
    pub(crate) fn with_lock(lock: std::fs::File) -> Self {
        Self(Some(lock))
    }

    pub fn for_exec(self, command: &mut std::process::Command) {
        if let Some(lock) = self.0 {
            command.stdin(lock).env(REMOTE_START, "1");
        }
    }
}

impl Run {
    /// The CLI's run: read from its environment.
    pub fn from_env() -> Self {
        Self::from_vars(super::paths::exe(), |key| std::env::var_os(key))
    }

    /// Consume the relay's mark before any provider or member can inherit it.
    /// Call during main's single-threaded startup, before any command runs.
    ///
    /// # Safety
    /// No other thread may read or change the environment.
    pub unsafe fn take_remote_start(&mut self, args: &[OsString]) -> std::io::Result<StartLock> {
        #[cfg(unix)]
        {
            if std::env::var_os(REMOTE_START).is_none_or(|value| value != "1") {
                return Ok(StartLock::default());
            }
            // SAFETY: the caller has not started threads.
            unsafe { std::env::remove_var(REMOTE_START) };
            if matches!(args, [web, serve, _] if web == "web" && serve == "serve") {
                self.remote_start = true;
                return super::proc::take_start_lock().map(StartLock::with_lock);
            }
        }
        #[cfg(not(unix))]
        let _ = args;
        Ok(StartLock::default())
    }

    fn from_vars(exe: std::io::Result<PathBuf>, var: impl Fn(&str) -> Option<OsString>) -> Self {
        let set = |key: &str| var(key).is_some_and(|v| !v.is_empty());
        let cli = exe.ok();
        let container = var("COLLAB_CONTAINER").is_some_and(|v| v == "1");
        // A packaged CLI, checkout build, or missing program file updates
        // nothing, and a container's comes with its image.
        let update = !cfg!(feature = "packaged-cli")
            && !container
            && var("COLLAB_NO_UPDATE").is_none()
            && cli.as_ref().is_some_and(|cli| !cli.components().any(|c| c.as_os_str() == "target"));
        Self {
            display: cfg!(any(target_os = "macos", windows)) || var("DISPLAY").is_some() || var("WAYLAND_DISPLAY").is_some(),
            remote: ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].into_iter().any(|key| var(key).is_some()),
            remote_start: false,
            tern: var("TERM_PROGRAM").is_some_and(|t| t == "tern"),
            tsp: var("COLLAB_TSP").is_none_or(|v| v != "0"),
            sdk_connect: set("TMUX") || set("STY") || set("ZELLIJ") || var("TERN_TSP").is_some_and(|v| v == "0"),
            recording: var("TERN_TSP_RECORD").is_some(),
            mouse: var("COLLAB_MOUSE").is_none_or(|v| v != "0"),
            update,
            container,
            cli,
        }
    }

    /// No terminal, browser or updates, and nothing read from the
    /// environment: a unit test's run.
    pub(crate) fn unstated() -> Self {
        Self {
            cli: super::paths::exe().ok(),
            display: false,
            remote: false,
            remote_start: false,
            tern: false,
            tsp: false,
            sdk_connect: false,
            recording: false,
            mouse: false,
            update: false,
            container: false,
        }
    }

    /// State this process's run. Call once, before the runtime starts.
    /// A second call keeps the first value and returns false.
    pub fn state(self) -> bool {
        RUN.set(self).is_ok()
    }

    /// The `collab` command a member's hooks and tools start.
    pub fn cli(&self) -> std::io::Result<&Path> {
        self.cli.as_deref().ok_or_else(|| std::io::Error::other("collab cannot find its own program file, so it cannot start a member"))
    }

    /// The folder of `cli` for a PATH on Windows; none when a shell does not
    /// find the program there as `collab`. Collab Desktop starts it by a
    /// verbatim path, which Git's bash cannot search.
    pub(crate) fn windows_path_dir(&self) -> Option<PathBuf> {
        let cli = super::paths::plain(self.cli.clone()?);
        cli.file_name()?.eq_ignore_ascii_case("collab.exe").then(|| cli.parent().map(Path::to_owned))?
    }
}

/// The stated run, else `unstated`, so no test reads the person's
/// environment or opens a page.
pub fn get() -> &'static Run {
    RUN.get_or_init(Run::unstated)
}

/// Whether this group runs in Collab Desktop's container.
pub fn container() -> bool {
    #[cfg(test)]
    if IN_CONTAINER.load(std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    get().container
}

#[cfg(test)]
static IN_CONTAINER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Runs `f` as in a container, with every thread of the test's process.
#[cfg(test)]
pub(crate) fn in_container<T>(f: impl FnOnce() -> T) -> T {
    use std::sync::atomic::Ordering::Relaxed;
    struct Out;
    impl Drop for Out {
        fn drop(&mut self) {
            IN_CONTAINER.store(false, Relaxed);
        }
    }
    IN_CONTAINER.store(true, Relaxed);
    let _out = Out;
    f()
}

pub(crate) fn env_key(key: &str, name: &str) -> bool {
    key == name || cfg!(windows) && key.eq_ignore_ascii_case(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unstated_run_neither_updates_nor_reads_a_terminal_nor_opens_a_page() {
        let run = get();
        assert!(!run.update && !run.tern && !run.tsp && !run.sdk_connect && !run.recording && !run.mouse && !run.remote && !run.display);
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
        for (value, container) in [("1", true), ("0", false), ("", false)] {
            let run = Run::from_vars(Ok("/usr/local/bin/collab".into()), |k| (k == "COLLAB_CONTAINER").then(|| value.into()));
            assert_eq!((run.container, run.update), (container, !container && !cfg!(feature = "packaged-cli")), "{value:?}");
        }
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
