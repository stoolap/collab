/// The command that gives `url` to this machine's browser, if it has one.
/// Windows does not use cmd.exe `start`: cmd splits the address at `&`.
pub(crate) fn opener(url: &str) -> Option<std::process::Command> {
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
    } else if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else if std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        std::process::Command::new("xdg-open")
    } else {
        return None;
    };
    cmd.arg(url);
    Some(cmd)
}
