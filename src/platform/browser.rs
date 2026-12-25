/// The command that gives `url` to this machine's browser, if it has one
/// (`display`, from the stated run). Windows does not use cmd.exe `start`:
/// cmd splits the address at `&`.
pub(crate) fn opener(url: &str, display: bool) -> Option<std::process::Command> {
    if !display {
        return None;
    }
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    cmd.arg(url);
    Some(cmd)
}

/// Whether a provider's sign-in was seen to open nothing here after
/// `keep_closed`: with Claude Code 2.1.358 and agy 1.6.4, on Linux and macOS.
/// Not measured on Windows.
pub(crate) const STAYS_CLOSED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// `cmd` opens no browser on this machine: the person who asked is at
/// another one. Claude Code has no option for it and tries `BROWSER` first.
pub(crate) fn keep_closed(cmd: &mut std::process::Command) {
    cmd.env("BROWSER", "true").env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
}
