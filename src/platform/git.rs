use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) fn tools_probe() -> Command {
    #[cfg(test)]
    if let Some(probe) = std::env::var_os("COLLAB_TEST_APPLE_GIT_PROBE") {
        let mut cmd = Command::new(probe);
        cmd.arg("-p");
        return cmd;
    }
    let mut cmd = Command::new("/usr/bin/xcode-select");
    cmd.arg("-p");
    cmd
}

/// Do not run the Apple stub unless its tools are installed. This probe
/// cannot open the installer and is bounded even without a caller deadline.
pub(crate) fn apple_tools_available(stopped: &dyn Fn() -> bool) -> bool {
    if !apple_git_shim() {
        return true;
    }
    let until = Instant::now() + Duration::from_secs(1);
    let mut cmd = tools_probe();
    cmd.stderr(Stdio::null());
    super::proc::run_command_capped(&mut cmd, &|| stopped() || Instant::now() >= until, Duration::from_millis(2), 0)
        .is_ok_and(|result| result.is_some_and(|(_, status)| status.success()))
}

pub(crate) struct Installer {
    pub label: &'static str,
    pub command: fn() -> Option<Command>,
}

pub(crate) fn installer() -> Option<Installer> {
    if cfg!(target_os = "macos") {
        Some(Installer {
            label: "Start Apple’s installer",
            command: || {
                let mut cmd = Command::new("/usr/bin/xcode-select");
                cmd.arg("--install");
                Some(cmd)
            },
        })
    } else if cfg!(windows) {
        Some(Installer { label: "Open Git download page", command: || super::browser::opener("https://git-scm.com/download/win", true) })
    } else {
        None
    }
}

/// The Apple Git stub can start a system dialog even for a read-only Git command.
pub(crate) fn apple_git_shim() -> bool {
    (cfg!(test) && std::env::var_os("COLLAB_TEST_APPLE_GIT_PROBE").is_some()) || uses_apple_git()
}

fn uses_apple_git() -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
        std::env::split_paths(&path)
            .map(|dir| dir.join("git"))
            .find(|git| git.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
            .is_some_and(|git| git.canonicalize().is_ok_and(|git| git == Path::new("/usr/bin/git")))
    }
    #[cfg(not(target_os = "macos"))]
    false
}
