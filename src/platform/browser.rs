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
