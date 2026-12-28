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

/// Site browsing requires proof from the running Chromium process.
pub(crate) const SITE_SUPPORTED: bool = cfg!(target_os = "linux");

#[cfg(target_os = "linux")]
pub(crate) fn sandboxed_renderers(browser: u32, renderers: &[u32]) -> bool {
    let read = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/status")).ok();
    let Some(browser) = read(browser) else { return false };
    !renderers.is_empty() && renderers.iter().all(|&pid| read(pid).is_some_and(|renderer| renderer_is_sandboxed(&browser, &renderer)))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn sandboxed_renderers(_: u32, _: &[u32]) -> bool {
    false
}

#[cfg(target_os = "linux")]
fn renderer_is_sandboxed(browser: &str, renderer: &str) -> bool {
    fn namespaces(status: &str) -> usize {
        status.lines().find_map(|line| line.strip_prefix("NSpid:")).map_or(0, |ids| ids.split_whitespace().count())
    }
    fn filters(status: &str) -> Option<u64> {
        status.lines().find_map(|line| line.strip_prefix("Seccomp_filters:"))?.trim().parse().ok()
    }
    let outer = namespaces(browser);
    outer != 0
        && namespaces(renderer) > outer
        && renderer.lines().any(|line| line.strip_prefix("Seccomp:").is_some_and(|mode| mode.trim() == "2"))
        && matches!((filters(browser), filters(renderer)), (Some(outer), Some(inner)) if inner > outer)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn browser_site_sandbox_requires_an_inner_pid_namespace_and_an_extra_seccomp_filter() {
    let browser = "NSpid:\t123\t15\nSeccomp:\t2\nSeccomp_filters:\t1\n";
    let renderer = "NSpid:\t234\t16\t1\nSeccomp:\t2\nSeccomp_filters:\t2\n";
    assert!(renderer_is_sandboxed(browser, renderer));
    assert!(!renderer_is_sandboxed(browser, &renderer.replace("16\t1", "16")));
    assert!(!renderer_is_sandboxed(browser, &renderer.replace("filters:\t2", "filters:\t1")));
    assert!(!renderer_is_sandboxed(browser, &renderer.replace("Seccomp:\t2", "Seccomp:\t0")));
    assert!(!renderer_is_sandboxed(browser, ""));
}
