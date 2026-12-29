// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Published releases: verify the signed checksums before extracting and
//! installing an archive. The screen then offers the restart.

use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub use crate::platform::version::{Version, current, parse};

/// Where releases are tagged.
pub const REPO: &str = "https://github.com/stoolap/collab";
const LOOKUP: Duration = Duration::from_secs(15);
const DOWNLOAD: Duration = Duration::from_secs(120);
const METADATA_LIMIT: usize = 4096;
const UPDATE_KEYS: &str = include_str!("../release/update-keys");
const TEST_KEY: &str = include_str!("../tests/fixtures/update-test.pub");

fn published_version(url: &[u8]) -> Result<Version, String> {
    std::str::from_utf8(url)
        .ok()
        .and_then(|url| url.strip_prefix(REPO)?.strip_prefix("/releases/tag/v"))
        .and_then(|tag| parse(tag).filter(|&v| shown(v) == tag))
        .ok_or_else(|| "GitHub did not return a published collab release URL".into())
}

/// The newest release of the repository, None while it has none.
pub fn latest() -> Result<Option<Version>, String> {
    latest_until(&|| false).map(Some)
}

fn latest_until(stopped: &dyn Fn() -> bool) -> Result<Version, String> {
    let mut cmd = curl();
    cmd.args(["--head", "-o"]).arg(if cfg!(windows) { "NUL" } else { "/dev/null" });
    cmd.args(["-w", "%{url_effective}", &format!("{REPO}/releases/latest")]);
    published_version(&output_capped(&mut cmd, LOOKUP, stopped, METADATA_LIMIT)?)
}

/// This platform as the release archives name it: "x86_64-unknown-linux-gnu".
pub fn target() -> String {
    let os = if cfg!(target_os = "macos") {
        "apple-darwin"
    } else if cfg!(windows) {
        "pc-windows-msvc"
    } else {
        "unknown-linux-gnu"
    };
    format!("{}-{os}", std::env::consts::ARCH)
}

/// The release's archive for this platform and the file in it: a zip with
/// collab.exe on Windows.
fn archive() -> (String, &'static str) {
    if cfg!(windows) { (format!("collab-{}.zip", target()), "collab.exe") } else { (format!("collab-{}.tar.gz", target()), "collab") }
}

fn check_active(stopped: &dyn Fn() -> bool) -> Result<(), String> {
    if stopped() { Err("update cancelled".into()) } else { Ok(()) }
}

fn curl() -> Command {
    let mut cmd = Command::new("curl");
    cmd.args(["-q", "-fsSL", "--proto", "=https", "--proto-redir", "=https"]);
    cmd
}

/// Runs a command in its own group, with a deadline and a stop check.
fn output(cmd: &mut Command, timeout: Duration, stopped: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
    output_capped(cmd, timeout, stopped, usize::MAX)
}

fn output_capped(cmd: &mut Command, timeout: Duration, stopped: &dyn Fn() -> bool, limit: usize) -> Result<Vec<u8>, String> {
    check_active(stopped)?;
    let start = Instant::now();
    let ran =
        crate::platform::proc::run_command_capped(cmd.stderr(Stdio::null()), &|| stopped() || start.elapsed() >= timeout, Duration::from_millis(50), limit);
    check_active(stopped)?;
    let name = cmd.get_program().to_string_lossy();
    let (bytes, status) = ran.map_err(|e| format!("running {name}: {e}"))?.ok_or_else(|| format!("{name} did not finish within {}s", timeout.as_secs()))?;
    if !status.success() {
        return Err(format!("{name} ended with {status}"));
    }
    if bytes.more != 0 {
        return Err(format!("{name} output exceeded {limit} bytes"));
    }
    Ok(bytes.kept)
}

/// Release `v`'s build for this platform, downloaded and put in place of
/// the running file (a rename, so the running collab is not touched).
fn install(v: Version, keys: &[minisign_verify::PublicKey], stopped: &dyn Fn() -> bool) -> Result<(), String> {
    check_active(stopped)?;
    // macOS names it by the link in a member's PATH: replace the file, not the link
    let exe = crate::platform::paths::exe().and_then(|exe| crate::platform::paths::canonical(&exe)).map_err(|e| format!("this collab's file: {e}"))?;
    let floor = INSTALLED.get().copied().unwrap_or_else(current).max(current());
    install_release(&exe, v, floor, keys, stopped, |cmd, timeout| output_capped(cmd, timeout, stopped, METADATA_LIMIT))
}

fn install_release(
    exe: &std::path::Path,
    v: Version,
    floor: Version,
    keys: &[minisign_verify::PublicKey],
    stopped: &dyn Fn() -> bool,
    run: impl Fn(&mut Command, Duration) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    check_active(stopped)?;
    if v < floor {
        return Err(format!("refusing older release v{}; this collab has v{}", shown(v), shown(floor)));
    }
    let (name, file) = archive();
    fetch(exe, v, &name, file, keys, stopped, run)
}

/// Puts the Linux collab of release `v` for `arch` ("x86_64" or "aarch64")
/// into the folder `dir`, which has none yet, and returns its path. It
/// passes the checks of an update; the running file stays as it is.
pub fn linux_binary(v: Version, arch: &str, dir: &std::path::Path, stopped: &dyn Fn() -> bool) -> Result<std::path::PathBuf, String> {
    let keys = update_keys(UPDATE_KEYS)?;
    linux_binary_with(v, arch, dir, &keys, stopped, |cmd, timeout| output_capped(cmd, timeout, stopped, METADATA_LIMIT))
}

fn linux_binary_with(
    v: Version,
    arch: &str,
    dir: &std::path::Path,
    keys: &[minisign_verify::PublicKey],
    stopped: &dyn Fn() -> bool,
    run: impl Fn(&mut Command, Duration) -> Result<Vec<u8>, String>,
) -> Result<std::path::PathBuf, String> {
    if !matches!(arch, "x86_64" | "aarch64") {
        return Err(format!("collab has no Linux build for {arch}"));
    }
    let to = dir.join("collab");
    if to.symlink_metadata().is_ok() {
        return Err(format!("{} already exists", to.display()));
    }
    fetch(&to, v, &format!("collab-{arch}-unknown-linux-gnu.tar.gz"), "collab", keys, stopped, run)?;
    Ok(to)
}

/// Downloads the archive `name` of release `v`, checks it against the signed
/// checksums, and puts its `file` at `exe`.
fn fetch(
    exe: &std::path::Path,
    v: Version,
    name: &str,
    file: &str,
    keys: &[minisign_verify::PublicKey],
    stopped: &dyn Fn() -> bool,
    run: impl Fn(&mut Command, Duration) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let release_url = format!("{REPO}/releases/download/v{}", shown(v));
    let metadata = |asset: &str| {
        let mut cmd = curl();
        cmd.args(["--max-filesize", &METADATA_LIMIT.to_string(), &format!("{release_url}/{asset}")]);
        run(&mut cmd, LOOKUP).map_err(|e| format!("cannot download {asset} for v{}: {e}", shown(v)))
    };
    let signature = metadata("SHA256SUMS.minisig")?;
    let sums = metadata("SHA256SUMS")?;
    let want = signed_hash(keys, &sums, &signature, v, name)?;
    let url = format!("{release_url}/{name}");
    // tar -m: the file's time is now, which the restart seg compares on macOS;
    // Windows' tar (bsdtar) reads the zip as it is
    install_at(exe, file, stopped, |tmp| {
        let tgz = tmp.join(name);
        run(curl().arg("-o").arg(&tgz).arg(&url), DOWNLOAD)?;
        matches(&tgz, &want)?;
        run(Command::new("tar").arg(if cfg!(windows) { "-xmf" } else { "-xzmf" }).arg(&tgz).arg("-C").arg(tmp).arg(file), DOWNLOAD)?;
        Ok(())
    })
}

fn install_at(
    exe: &std::path::Path,
    file: &str,
    stopped: &dyn Fn() -> bool,
    download: impl FnOnce(&std::path::Path) -> Result<(), String>,
) -> Result<(), String> {
    check_active(stopped)?;
    let dir = exe.parent().ok_or("this collab's file has no directory")?;
    // beside it, so the rename stays on one file system
    let tmp = dir.join(format!(".collab-update-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let done = download(&tmp).and_then(|()| {
        check_active(stopped)?;
        put(&tmp.join(file), exe).map_err(|e| format!("{}: {e}", exe.display()))
    });
    let _ = std::fs::remove_dir_all(&tmp);
    done
}

/// Puts the new build `new` in place of the running file `exe`. Windows
/// cannot replace a running .exe but can rename it: it goes aside as
/// collab.old-PID.exe first, and earlier ones no longer running go. (A
/// second update before the restart replaces a file no one runs, at once.)
fn put(new: &std::path::Path, exe: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if std::fs::rename(new, exe).is_ok() {
            return Ok(());
        }
        // the asides of earlier updates go, but one still running (the
        // first collab, which restarts the group, runs the whole session)
        // cannot: each aside has a name of its own
        let dir = exe.parent().unwrap_or(std::path::Path::new("."));
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("collab.old-") && name.ends_with(".exe") {
                let _ = std::fs::remove_file(e.path());
            }
        }
        let old = dir.join(format!("collab.old-{}.exe", std::process::id()));
        std::fs::rename(exe, &old)?;
        if let Err(e) = std::fs::rename(new, exe) {
            let _ = std::fs::rename(&old, exe);
            return Err(e);
        }
        Ok(())
    }
    #[cfg(unix)]
    std::fs::rename(new, exe)
}

/// Whether a standalone installation updates itself in the background:
/// COLLAB_NO_UPDATE is not set and it is not a build in a checkout's `target`.
pub fn automatic() -> bool {
    crate::platform::run::get().update
}

/// Stop and join the updater before the session returns or restarts.
pub struct Background(Option<(mpsc::Sender<()>, thread::JoinHandle<()>)>);

impl Background {
    pub fn start(session_stopping: impl Fn() -> bool + Send + 'static) -> std::io::Result<Self> {
        Self::spawn(session_stopping, once)
    }

    fn spawn(
        session_stopping: impl Fn() -> bool + Send + 'static,
        update: impl Fn(&dyn Fn() -> bool) -> Result<Option<Version>, String> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (stop, rx) = mpsc::channel::<()>();
        let worker = crate::platform::log::spawn(thread::Builder::new().name("update".into()), move || {
            let stopped = || matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)) || session_stopping();
            while !stopped() {
                match update(&stopped) {
                    Ok(Some(_)) => break,
                    Ok(None) => {}
                    Err(_) if stopped() => break,
                    Err(e) => crate::log!("collab: update: {e}"),
                }
                if matches!(rx.recv_timeout(Duration::from_secs(3600)), Err(mpsc::RecvTimeoutError::Disconnected)) {
                    break;
                }
            }
        })?;
        Ok(Self(Some((stop, worker))))
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        if let Some((stop, worker)) = self.0.take() {
            drop(stop);
            let _ = worker.join();
        }
    }
}

/// A container's collab comes with its image, which the desktop builds.
pub(crate) const IN_CONTAINER: &str = "This Collab follows the version of Collab Desktop.";

/// Installs a newer release than this one, if there is one: the release
/// installed, or None.
pub fn once(stopped: &dyn Fn() -> bool) -> Result<Option<Version>, String> {
    if cfg!(feature = "packaged-cli") {
        return Err("This CLI is part of Collab Desktop. Update the Collab Desktop installation instead.".into());
    }
    if crate::platform::run::container() {
        return Err(format!("{IN_CONTAINER} Update Collab Desktop, then open the project again."));
    }
    // Fail locally in source builds that cannot verify a release.
    check_active(stopped)?;
    let keys = update_keys(UPDATE_KEYS)?;
    let v = latest_until(stopped)?;
    if v == current() || INSTALLED.get() == Some(&v) {
        return Ok(None);
    }
    install(v, &keys, stopped)?;
    let _ = INSTALLED.set(v);
    Ok(Some(v))
}

/// The release this run installed over its own file, for the restart seg.
pub static INSTALLED: std::sync::OnceLock<Version> = std::sync::OnceLock::new();

/// The release installed, the first time it is asked: the stream says it once.
pub fn announce() -> Option<Version> {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let v = *INSTALLED.get()?;
    (!SAID.swap(true, std::sync::atomic::Ordering::Relaxed)).then_some(v)
}

/// A version as people read it: "0.1.1".
pub fn shown(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

/// A release's page.
pub fn page(v: Version) -> String {
    format!("{REPO}/releases/tag/v{}.{}.{}", v.0, v.1, v.2)
}

/// A release's notes, as release.yml wrote them; None offline or with no
/// such release.
pub fn notes(v: Version) -> Option<String> {
    // it is read as collab starts: a slow network does not hold it long
    let release = release(v, 3, &|| false)?;
    let body = release["body"].as_str()?.trim();
    (!body.is_empty()).then(|| body.to_owned())
}

/// Release `v` as GitHub's API gives it, waiting at most `secs`; None
/// offline or with no such release.
fn release(v: Version, secs: u32, stopped: &dyn Fn() -> bool) -> Option<serde_json::Value> {
    let url = format!("https://api.github.com/repos/stoolap/collab/releases/tags/v{}.{}.{}", v.0, v.1, v.2);
    let out = output(
        Command::new("curl").args(["-fsS", "--max-time", &secs.to_string(), "-H", "Accept: application/vnd.github+json", &url]),
        Duration::from_secs(u64::from(secs)),
        stopped,
    )
    .ok()?;
    serde_json::from_slice(&out).ok()
}

fn update_keys(lines: &str) -> Result<Vec<minisign_verify::PublicKey>, String> {
    let keys = lines.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'));
    if keys.clone().any(|line| !matches!(line.as_bytes(), [b'R', b'W', b'Q'..=b'T', ..]) || (!cfg!(test) && line == TEST_KEY.trim())) {
        return Err("this build has an invalid collab update key".into());
    }
    let keys = keys.map(minisign_verify::PublicKey::from_base64).collect::<Result<Vec<_>, _>>().map_err(|_| "this build has an invalid collab update key")?;
    if keys.is_empty() {
        return Err("this build has no collab update key; use a release from the official collab release page".into());
    }
    Ok(keys)
}

fn signed_hash(keys: &[minisign_verify::PublicKey], sums: &[u8], sig: &[u8], v: Version, name: &str) -> Result<String, String> {
    let invalid = || format!("invalid or untrusted update signature; see {} for update and key transition instructions", page(v));
    let sig = std::str::from_utf8(sig).ok().and_then(|s| minisign_verify::Signature::decode(s).ok()).ok_or_else(invalid)?;
    if !keys.iter().any(|key| key.verify(sums, &sig, false).is_ok()) {
        return Err(invalid());
    }
    if sig.trusted_comment() != format!("collab-update-v1 stoolap/collab v{}", shown(v)) {
        return Err("signed update metadata does not match the collab repository and release version".into());
    }
    let sums = std::str::from_utf8(sums).map_err(|_| "invalid signed SHA256SUMS text")?;
    summed(sums, name)
}

/// The sha256 of `name` in sha256sum's output: "HASH  NAME" lines.
fn summed(sums: &str, name: &str) -> Result<String, String> {
    let mut entries = sums.lines().filter_map(|l| {
        let (hash, file) = l.split_once(char::is_whitespace)?;
        let file = file.trim_start();
        (file.strip_prefix('*').unwrap_or(file) == name).then_some(hash)
    });
    let hash = entries.next().ok_or_else(|| format!("signed SHA256SUMS does not name {name}"))?;
    if entries.next().is_some() || hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("signed SHA256SUMS has duplicate or invalid hashes for {name}"));
    }
    Ok(hash.to_ascii_lowercase())
}

/// Whether the file's sha256 is `want`, in hex.
fn matches(path: &std::path::Path, want: &str) -> Result<(), String> {
    use sha2::Digest;
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let got = format!("{:x}", sha2::Sha256::digest(&bytes));
    (got == want).then_some(()).ok_or_else(|| format!("archive SHA-256 mismatch: got {got}, signed SHA256SUMS gives {want}"))
}

/// What a start on this version after `last` says, as omp's What's New: its
/// head, and its notes with a link to its page; None when `last` is not
/// older, or unknown.
pub fn news(last: &str, notes: impl FnOnce(Version) -> Option<String>) -> Option<(String, String)> {
    let (last, now) = (parse(last.trim())?, current());
    if last >= now {
        return None;
    }
    let head = format!("Updated to collab {} (was {})", shown(now), shown(last));
    let link = format!("[Release page]({})", page(now));
    Some((head, notes(now).map_or(link.clone(), |n| format!("{}\n\n{link}", short(&n)))))
}

/// The part of a release's notes the start shows: its first 5 Highlights,
/// written by hand for it, each by its name and first sentence; else its
/// first 5 changes, each by its name, the subject before its first ": ";
/// and how many more the release page has. Highlights written as a
/// paragraph show by its first sentence.
fn short(notes: &str) -> String {
    fn first_sentence(l: &str) -> &str {
        l.find(". ").map_or(l, |end| &l[..=end])
    }
    let highlights = notes.split_once("## Highlights").map(|(_, rest)| rest.split("\n## ").next().unwrap_or(rest).trim());
    let mut changes: Vec<&str> = highlights.map_or(Vec::new(), |h| h.lines().filter(|l| l.starts_with("- ")).map(first_sentence).collect());
    if changes.is_empty() {
        if let Some(h) = highlights.filter(|h| !h.is_empty()) {
            return first_sentence(h.lines().next().unwrap_or(h)).to_owned();
        }
        changes = notes.lines().filter(|l| l.starts_with("- ")).map(|l| l.split_once(": ").map_or(l, |(name, _)| name)).collect();
    }
    if changes.is_empty() {
        return notes.to_owned();
    }
    let more = changes.len().saturating_sub(5);
    let first = changes[..changes.len() - more].join("\n");
    if more == 0 { first } else { format!("{first}\n\n… {more} more") }
}

#[cfg(test)]
mod signed_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_release_keys_are_valid() {
        assert!(!update_keys(UPDATE_KEYS).unwrap().is_empty());
    }

    #[test]
    fn new_release_notes_keep_the_installed_version_summary() {
        let old = include_str!("../tests/fixtures/release-notes-open.md");
        let new = include_str!("../tests/fixtures/release-notes.md");
        assert_eq!(short(new), short(old));
        let downloads = new.split_once("## Highlights").unwrap().0;
        let changes = old.split_once("## All changes\n\n").unwrap().1;
        assert_eq!(short(&format!("{downloads}{changes}")), short(changes));
    }

    #[cfg(unix)]
    #[test]
    fn closing_the_session_waits_for_partial_download_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("collab");
        std::fs::write(&exe, "installed").unwrap();
        let (staged, partial) = mpsc::channel();
        let installed = exe.clone();
        let update = Background::spawn(
            || false,
            move |stopped| {
                install_at(&installed, "collab", stopped, |tmp| {
                    staged.send(tmp.to_path_buf()).unwrap();
                    output(Command::new("/bin/sh").args(["-c", "printf downloading > partial; exec sleep 10"]).current_dir(tmp), DOWNLOAD, stopped).map(|_| ())
                })?;
                Ok(None)
            },
        )
        .unwrap();
        let tmp = partial.recv_timeout(Duration::from_secs(5)).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while !tmp.join("partial").exists() && Instant::now() < until {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(tmp.join("partial").exists());
        let start = Instant::now();
        drop(update);
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(!tmp.exists());
        assert_eq!(std::fs::read_to_string(exe).unwrap(), "installed");
    }

    #[test]
    fn closing_the_session_wakes_the_idle_updater() {
        let (ran, first) = mpsc::channel();
        let update = Background::spawn(
            || false,
            move |_| {
                ran.send(()).unwrap();
                Ok(None)
            },
        )
        .unwrap();
        first.recv_timeout(Duration::from_secs(5)).unwrap();
        let (closed, done) = mpsc::channel();
        thread::spawn(move || {
            drop(update);
            closed.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[cfg(unix)]
    #[test]
    fn update_commands_finish_timeout_or_stop_before_spawn() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "printf https://github.com/stoolap/collab/releases/tag/v999.1.0"]);
        let got = output(&mut cmd, Duration::from_secs(5), &|| false).unwrap();
        assert_eq!(published_version(&got), Ok((999, 1, 0)));
        assert!(output_capped(&mut cmd, Duration::from_secs(5), &|| false, 12).unwrap_err().contains("exceeded 12 bytes"));

        let mut sleeper = Command::new("/bin/sleep");
        sleeper.arg("10");
        let start = Instant::now();
        assert!(output(&mut sleeper, Duration::from_millis(80), &|| false).unwrap_err().contains("did not finish"));
        assert!(start.elapsed() < Duration::from_secs(5));

        let mut missing = Command::new("/no-update-test-command");
        assert_eq!(output(&mut missing, Duration::from_secs(5), &|| true), Err("update cancelled".into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_detached_update_helper_keeps_stdout_open() {
        let Some(ready) = std::env::var_os("COLLAB_TEST_UPDATE_PIPE") else { return };
        // SAFETY: setsid has no pointer arguments. This test runs in a subprocess.
        assert!(unsafe { libc::setsid() } > 0);
        let ready = std::path::Path::new(&ready);
        std::fs::write(ready, "ready").unwrap();
        let end = Instant::now() + Duration::from_secs(6);
        while ready.exists() && Instant::now() < end {
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn update_returns_on_timeout_or_stop_with_stdout_still_open() {
        for stop in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let ready = dir.path().join("ready");
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", "\"$1\" --exact update::tests::a_detached_update_helper_keeps_stdout_open --nocapture & exec /bin/sleep 10", "sh"])
                .arg(std::env::current_exe().unwrap())
                .env("COLLAB_TEST_UPDATE_PIPE", &ready);
            let start = Instant::now();
            let status = output(&mut cmd, Duration::from_secs(2), &|| stop && ready.exists());
            assert!(ready.exists(), "the helper did not start");
            let error = status.unwrap_err();
            assert!(if stop { error == "update cancelled" } else { error.contains("did not finish") }, "{error}");
            assert!(start.elapsed() < Duration::from_secs(4), "waited for a detached helper's stdout");
        }
    }

    #[test]
    fn only_an_exact_published_release_url_names_an_update() {
        assert_eq!(parse("v0.10.2"), Some((0, 10, 2)));
        assert_eq!((parse("1.2"), parse("v1.2.3.4"), parse("v1.2.x")), (None, None, None));
        assert_eq!(published_version(page((0, 10, 2)).as_bytes()), Ok((0, 10, 2)));
        for url in [
            "",
            "https://github.com/stoolap/collab/releases/latest",
            "https://github.com/stoolap/collab/releases/tag/v0.010.2",
            "https://github.com/stoolap/collab/releases/tag/v0.10.2?draft=1",
            "https://github.com/another/collab/releases/tag/v0.10.2",
        ] {
            assert!(published_version(url.as_bytes()).is_err(), "{url}");
        }
        assert!(current() >= (0, 1, 0));
        // as release.yml names the archives
        assert!(
            [
                "x86_64-unknown-linux-gnu",
                "aarch64-unknown-linux-gnu",
                "x86_64-apple-darwin",
                "aarch64-apple-darwin",
                "x86_64-pc-windows-msvc",
                "aarch64-pc-windows-msvc"
            ]
            .contains(&target().as_str())
        );
        let (name, file) = archive();
        assert!(name.starts_with(&format!("collab-{}.", target())) && file.starts_with("collab"));
    }

    #[test]
    fn a_signed_checksum_must_name_the_archive_once_with_a_sha256() {
        let hash = "aB".repeat(32);
        assert_eq!(summed(&format!("{hash} *target.zip\n"), "target.zip"), Ok(hash.to_ascii_lowercase()));
        for text in [
            format!("{hash}  other.zip\n"),
            format!("{hash}  target.zip\n{hash} *target.zip\n"),
            "bad  target.zip\n".into(),
            format!("{}  target.zip\n", "z".repeat(64)),
        ] {
            assert!(summed(&text, "target.zip").is_err(), "{text}");
        }
    }

    #[test]
    fn a_start_on_a_newer_version_says_it_once_with_its_notes() {
        let now = shown(current());
        let link = format!("[Release page]({REPO}/releases/tag/v{now})");
        assert_eq!(
            news("0.0.1", |_| Some("- Diffs show as an edit's".into())),
            Some((format!("Updated to collab {now} (was 0.0.1)"), format!("- Diffs show as an edit's\n\n{link}")))
        );
        // a long list: its first 5 and how many more
        let list: String = (1..=8).map(|n| format!("- change {n}\n")).collect();
        let (_, shown) = news("0.0.1", |_| Some(list.trim().to_owned())).unwrap();
        assert_eq!(shown, format!("- change 1\n- change 2\n- change 3\n- change 4\n- change 5\n\n… 3 more\n\n{link}"));
        // a change by its name, not the explanation after it
        let (_, shown) = news("0.0.1", |_| Some("- Context picker: the long why, in detail\n- Help".into())).unwrap();
        assert_eq!(shown, format!("- Context picker\n- Help\n\n{link}"));
        // written Highlights: only they, not all the changes under them
        let notes = format!("## Highlights\n\n- Context picker\n- Usage limit card\n\n## All changes\n\n{list}");
        assert_eq!(news("0.0.1", |_| Some(notes)).unwrap().1, format!("- Context picker\n- Usage limit card\n\n{link}"));
        // a Highlight by its name and first sentence, the first 5 of them
        let notes = "## Highlights\n\n- **Spend**: click a name to show its lines. Click again to deselect.\n- **Shutdown**: shorter lines.\n- 3\n- 4\n- 5\n- 6\n\n## All changes\n\n- Filter Spend";
        assert_eq!(
            news("0.0.1", |_| Some(notes.into())).unwrap().1,
            format!("- **Spend**: click a name to show its lines.\n- **Shutdown**: shorter lines.\n- 3\n- 4\n- 5\n\n… 1 more\n\n{link}")
        );
        // 0.4.6's notes, as release.yml writes them: each item one short line
        let notes = format!("## Highlights\n\n{}\n## All changes\n\n{list}", include_str!("../.github/highlights/v0.4.6.md"));
        let shown = news("0.0.1", |_| Some(notes)).unwrap().1;
        assert!(shown.starts_with("- **Antigravity on Windows**: set up and start Antigravity members on Windows.\n- **Spend**: "), "{shown}");
        assert!(shown.lines().count() == 7 && shown.lines().all(|l| l.len() <= 140) && !shown.contains("change 1"), "{shown}");
        // Highlights as a paragraph: its first sentence, not the changes
        let notes = format!("## Highlights\n\nMaintenance release. Many small fixes.\n\n## All changes\n\n{list}");
        assert_eq!(news("0.0.1", |_| Some(notes)).unwrap().1, format!("Maintenance release.\n\n{link}"));
        // empty Highlights: the changes by name
        let notes = "## Highlights\n\n## All changes\n\n- Help: why\n";
        assert_eq!(news("0.0.1", |_| Some(notes.into())).unwrap().1, format!("- Help\n\n{link}"));
        // offline: the link alone
        assert_eq!(news("0.0.1", |_| None).map(|n| n.1), Some(link));
        // the same version, a newer one or nothing known: nothing
        assert_eq!((news(&now, |_| None), news("99.0.0", |_| None), news("", |_| None)), (None, None, None));
    }
}
