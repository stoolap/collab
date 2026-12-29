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

/// Deletes the folder in `temp` that the ended Chromium of `profile` made for
/// its socket. A killed one leaves it there. The profile links to the socket,
/// and both folders hold a cookie link with the same random number. Without
/// that proof the folder stays. Chromium makes none on Windows.
pub(crate) fn remove_socket_folder(profile: &std::path::Path, temp: &std::path::Path) {
    const SOCKET: &str = "SingletonSocket";
    const COOKIE: &str = "SingletonCookie";
    if cfg!(windows) {
        return;
    }
    let Ok(socket) = std::fs::read_link(profile.join(SOCKET)) else { return };
    let Some(dir) = socket.parent() else { return };
    let cookie = |dir: &std::path::Path| std::fs::read_link(dir.join(COOKIE)).ok();
    if temp.is_absolute() && socket.ends_with(SOCKET) && dir.parent() == Some(temp) && cookie(profile).is_some_and(|ours| cookie(dir) == Some(ours)) {
        for name in [SOCKET, COOKIE] {
            let _ = std::fs::remove_file(dir.join(name));
        }
        let _ = std::fs::remove_dir(dir);
    }
}

#[cfg(all(test, unix))]
#[test]
fn browser_socket_folder_goes_only_with_proof_that_it_is_the_profiles() {
    use std::os::unix::fs::symlink;
    use std::path::Path;

    // Whether the folder `at` in the root stays, when the profile links to `link`.
    let stays = |at: &str, link: &dyn Fn(&Path) -> std::path::PathBuf, cookie: Option<&str>| {
        let root = tempfile::tempdir().unwrap();
        let (profile, temp, dir) = (root.path().join("profile"), root.path().join("temp"), root.path().join(at));
        for dir in [&profile, &temp, &dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(dir.join("SingletonSocket"), "").unwrap();
        if let Some(cookie) = cookie {
            symlink(cookie, dir.join("SingletonCookie")).unwrap();
        }
        symlink("123", profile.join("SingletonCookie")).unwrap();
        symlink(link(&dir), profile.join("SingletonSocket")).unwrap();
        remove_socket_folder(&profile, &temp);
        let all = dir.join("SingletonSocket").exists() && std::fs::read_link(dir.join("SingletonCookie")).ok().as_deref() == cookie.map(Path::new);
        assert!(all || !dir.exists(), "only a part of {at} went");
        all
    };
    let socket = |dir: &Path| dir.join("SingletonSocket");
    assert!(!stays("temp/chrome", &socket, Some("123")));
    assert!(stays("temp/chrome", &socket, Some("456")), "another browser's cookie");
    assert!(stays("temp/chrome", &socket, None), "no cookie");
    assert!(stays("other/chrome", &socket, Some("123")), "not in the temp folder");
    assert!(stays("temp/chrome", &|dir| dir.join("other"), Some("123")), "not a socket link");
    // From the working directory, this path leads to the folder.
    let relative = |dir: &Path| {
        let up: std::path::PathBuf = std::env::current_dir().unwrap().components().skip(1).map(|_| "..").collect();
        let path = up.join(dir.strip_prefix("/").unwrap()).join("SingletonSocket");
        assert!(path.is_relative() && path.exists());
        path
    };
    assert!(stays("temp/chrome", &relative, Some("123")), "a relative link");
}

/// Site browsing requires proof from the running Chromium process.
pub(crate) const SITE_SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// Whether the system holds every renderer in a sandbox that `browser`, the
/// process that started them, is not in. `private` is a file that `browser`
/// can read and a sandboxed page cannot.
#[cfg(target_os = "linux")]
pub(crate) fn sandboxed_renderers(browser: u32, renderers: &[u32], _private: &std::path::Path) -> bool {
    let read = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/status")).ok();
    let Some(browser) = read(browser) else { return false };
    !renderers.is_empty() && renderers.iter().all(|&pid| read(pid).is_some_and(|renderer| renderer_is_sandboxed(&browser, &renderer)))
}

#[cfg(target_os = "macos")]
pub(crate) fn sandboxed_renderers(browser: u32, renderers: &[u32], private: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStringExt;
    // The kernel compares real paths, and the temporary folder is behind a link.
    let Some(private) = private.canonicalize().ok().and_then(|path| std::ffi::CString::new(path.into_os_string().into_vec()).ok()) else { return false };
    let is = |pid, state| sandbox_of(pid, None) == Some(state) && sandbox_of(pid, Some(&private)) == Some(state);
    // The parent is read again so that both answers are about one process.
    let ours = |pid| super::proc::parent_of(pid) == Some(browser);
    // A renderer takes over a sandbox that already holds the browser. That
    // one says nothing about Chromium's own.
    is(browser, Sandbox::Open) && !renderers.is_empty() && renderers.iter().all(|&pid| ours(pid) && is(pid, Sandbox::Closed) && ours(pid))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn sandboxed_renderers(_: u32, _: &[u32], _: &std::path::Path) -> bool {
    false
}

/// Whether a sandbox around `pid` hides Chromium's own from `sandboxed_renderers`.
pub(crate) fn inside_a_sandbox(pid: u32) -> bool {
    #[cfg(target_os = "macos")]
    return sandbox_of(pid, None) == Some(Sandbox::Closed);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        false
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sandbox {
    Open,
    Closed,
}

/// Whether `pid` is in a sandbox or, with `file`, in one that keeps it from
/// reading that file. `None` for any answer that the system does not define.
#[cfg(target_os = "macos")]
fn sandbox_of(pid: u32, file: Option<&std::ffi::CStr>) -> Option<Sandbox> {
    use libc::{c_char, c_int, pid_t};
    // libSystem has this call, but no SDK header or `libc` declares it.
    // Chromium asks the same of itself: sandbox/mac/seatbelt.cc:25, 205 in 161.
    unsafe extern "C" {
        // The arguments must stay variadic: arm64 passes them on the stack.
        fn sandbox_check(pid: pid_t, operation: *const c_char, kind: c_int, ...) -> c_int;
        /// Without it a refused question goes to the system log.
        static SANDBOX_CHECK_NO_REPORT: c_int;
    }
    // WebKit, Source/WTF/wtf/spi/darwin/SandboxSPI.h:42-44, 71.
    const NONE: c_int = 0;
    const PATH: c_int = 1;
    let pid = pid_t::try_from(pid).ok()?;
    // SAFETY: NONE takes no more arguments and PATH takes one C string,
    // which outlives the call. The static is a constant of the library.
    let answer = unsafe {
        match file {
            None => sandbox_check(pid, std::ptr::null(), NONE),
            Some(file) => sandbox_check(pid, c"file-read-data".as_ptr(), PATH | SANDBOX_CHECK_NO_REPORT, file.as_ptr()),
        }
    };
    match answer {
        0 => Some(Sandbox::Open),
        1 => Some(Sandbox::Closed),
        _ => None,
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn browser_site_sandbox_requires_a_child_that_the_system_keeps_from_a_file() {
    use std::io::{BufRead as _, BufReader};
    use std::process::{Child, Command, Stdio};

    let root = tempfile::tempdir().unwrap();
    let private = root.path().join("private");
    std::fs::write(&private, "private").unwrap();
    let real = private.canonicalize().unwrap();
    // A process and its own child, in the sandbox of `rule`. Both end with their input.
    let start = |rule: Option<&str>| -> (Child, u32) {
        let mut cmd = Command::new(if rule.is_some() { "/usr/bin/sandbox-exec" } else { "/bin/sh" });
        if let Some(rule) = rule {
            cmd.args(["-p", &format!("(version 1)(allow default){rule}"), "/bin/sh"]);
        }
        let mut child = cmd.args(["-c", "/bin/cat <&0 & echo $!; wait"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        (child, line.trim().parse().unwrap())
    };
    let deny = format!("(deny file-read-data (literal {real:?}))");
    let (mut plain, inner) = start(None);
    let (mut closed, closed_inner) = start(Some(&deny));
    // In a sandbox, but one that lets it read the file.
    let (mut weak, _) = start(Some("(deny nvram*)"));
    let us = std::process::id();
    // The path must reach the system: the same process gets both answers.
    let ask = |pid, path: &std::path::Path| {
        use std::os::unix::ffi::OsStrExt as _;
        sandbox_of(pid, Some(&std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap()))
    };
    let other = real.with_file_name("other");
    std::fs::write(&other, "other").unwrap();
    assert_eq!((ask(closed.id(), &real), ask(closed.id(), &other)), (Some(Sandbox::Closed), Some(Sandbox::Open)));
    assert_eq!((ask(plain.id(), &real), ask(weak.id(), &real)), (Some(Sandbox::Open), Some(Sandbox::Open)));
    assert_eq!([us, plain.id(), closed.id(), weak.id()].map(inside_a_sandbox), [false, false, true, true]);
    let holds = |pids: &[u32]| sandboxed_renderers(us, pids, &private);
    assert!(holds(&[closed.id()]));
    assert!(!holds(&[]));
    assert!(!holds(&[plain.id()]));
    assert!(!holds(&[weak.id()]));
    assert!(!holds(&[closed.id(), plain.id()]));
    assert!(!holds(&[closed_inner]), "another process started it");
    assert!(!sandboxed_renderers(plain.id(), &[inner], &private));
    assert!(!sandboxed_renderers(closed.id(), &[closed_inner], &private), "the browser is in the sandbox too");
    assert!(!sandboxed_renderers(us, &[closed.id()], &root.path().join("missing")));
    for child in [&mut plain, &mut closed, &mut weak] {
        child.wait().unwrap();
    }
    assert!(!holds(&[closed.id()]), "it ended");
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
