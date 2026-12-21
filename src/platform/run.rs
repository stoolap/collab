//! How this process runs collab. The caller states it once, before the
//! runtime starts: the CLI reads its environment here, and an app that
//! embeds collab gives fixed values. The runtime reads this value and
//! never guesses from DISPLAY, SSH or terminal variables.

use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The `collab` command in a terminal or with `collab web`.
    Cli,
    /// An app that links the library and owns its own updates.
    Embedded,
}

#[derive(Clone, Debug)]
pub struct Run {
    pub mode: Mode,
    /// The `collab` command that hooks and member tools start.
    pub cli: PathBuf,
    /// A browser can open on this machine.
    pub display: bool,
    /// The person works over SSH, so a local address needs a tunnel.
    pub remote: bool,
    /// The terminal is Tern, also without its surface protocol.
    pub tern: bool,
    /// Tern's surface protocol may draw the screen (COLLAB_TSP=0 refuses it).
    pub tsp: bool,
    /// Tern records the session, so no secret goes to its screen.
    pub recording: bool,
    /// The terminal screen takes the mouse (COLLAB_MOUSE=0 leaves it).
    pub mouse: bool,
    /// collab installs its own updates in the background.
    pub update: bool,
}

static RUN: OnceLock<Run> = OnceLock::new();

impl Run {
    /// The CLI's run: read from its environment.
    pub fn from_env() -> std::io::Result<Self> {
        let var = |key: &str| std::env::var_os(key);
        let cli = super::paths::exe()?;
        let update = var("COLLAB_NO_UPDATE").is_none() && !cli.components().any(|c| c.as_os_str() == "target");
        Ok(Self {
            mode: Mode::Cli,
            display: cfg!(any(target_os = "macos", windows)) || var("DISPLAY").is_some() || var("WAYLAND_DISPLAY").is_some(),
            remote: ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].into_iter().any(|key| var(key).is_some()),
            tern: var("TERM_PROGRAM").is_some_and(|t| t == "tern"),
            tsp: var("COLLAB_TSP").is_none_or(|v| v != "0"),
            recording: var("TERN_TSP_RECORD").is_some(),
            mouse: var("COLLAB_MOUSE").is_none_or(|v| v != "0"),
            update,
            cli,
        })
    }

    /// An embedding app's run: no terminal, its own window and updater.
    pub fn embedded(cli: PathBuf) -> Self {
        Self { mode: Mode::Embedded, cli, display: true, remote: false, tern: false, tsp: false, recording: false, mouse: false, update: false }
    }

    /// State this process's run. Call once, before the runtime starts.
    /// A second call keeps the first value and returns false.
    pub fn state(self) -> bool {
        RUN.set(self).is_ok()
    }
}

/// The stated run. A unit test that states none gets the embedded run of
/// its own binary with no browser, so no test reads the person's
/// environment or opens a page.
pub fn get() -> &'static Run {
    RUN.get_or_init(|| Run { display: false, ..Run::embedded(super::paths::exe().unwrap_or_else(|_| "collab".into())) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_embedded_run_neither_updates_nor_reads_a_terminal() {
        let run = Run::embedded("/opt/collab/bin/collab".into());
        assert_eq!(run.mode, Mode::Embedded);
        assert!(!run.update && !run.tern && !run.tsp && !run.recording && !run.mouse && !run.remote);
        assert!(run.display);
    }
}
