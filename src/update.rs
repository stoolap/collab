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

//! New releases: a release is a `vX.Y.Z` tag of the repository, read with
//! git; its build for this platform is downloaded with curl and put in
//! place of the running file; the screen then offers the restart. No HTTP
//! client of its own.

use std::process::{Command, Stdio};

/// Where releases are tagged.
pub const REPO: &str = "https://github.com/stoolap/collab";

/// A version as its numbers, to compare.
pub type Version = (u64, u64, u64);

/// "1.2.3" (or "v1.2.3") as its numbers.
pub fn parse(v: &str) -> Option<Version> {
    let mut n = v.strip_prefix('v').unwrap_or(v).split('.').map(|p| p.parse().ok());
    let v = (n.next()??, n.next()??, n.next()??);
    n.next().is_none().then_some(v)
}

/// This build's version.
pub fn current() -> Version {
    parse(env!("CARGO_PKG_VERSION")).unwrap_or_default()
}

/// The newest release in `git ls-remote --tags` output.
pub fn newest(refs: &str) -> Option<Version> {
    refs.lines().filter_map(|l| parse(l.split_once("refs/tags/")?.1)).max()
}

/// The newest release of the repository, None while it has none.
pub fn latest() -> Result<Option<Version>, String> {
    // no password prompt: a repository it cannot read is an error
    let out = Command::new("git")
        .args(["ls-remote", "--tags", "--refs", REPO])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("running git: {e}"))?;
    if !out.status.success() {
        return Err(format!("could not read the releases of {REPO}"));
    }
    Ok(newest(&String::from_utf8_lossy(&out.stdout)))
}

/// This platform as the release archives name it: "x86_64-unknown-linux-gnu".
pub fn target() -> String {
    let os = if cfg!(target_os = "macos") { "apple-darwin" } else { "unknown-linux-gnu" };
    format!("{}-{os}", std::env::consts::ARCH)
}

/// Runs a command, its stderr the error.
fn run(cmd: &mut Command) -> Result<(), String> {
    let o = cmd.stdin(Stdio::null()).output().map_err(|e| format!("running {:?}: {e}", cmd.get_program()))?;
    o.status.success().then_some(()).ok_or_else(|| String::from_utf8_lossy(&o.stderr).trim().to_owned())
}

/// Release `v`'s build for this platform, downloaded and put in place of
/// the running file (a rename, so the running collab is not touched).
pub fn install(v: Version) -> Result<(), String> {
    let exe = crate::paths::exe().map_err(|e| format!("this collab's file: {e}"))?;
    let dir = exe.parent().ok_or("this collab's file has no directory")?;
    // beside it, so the rename stays on one file system
    let tmp = dir.join(format!(".collab-update-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let url = format!("{REPO}/releases/download/v{}.{}.{}/collab-{}.tar.gz", v.0, v.1, v.2, target());
    let tgz = tmp.join("collab.tar.gz");
    // tar -m: the file's time is now, which the restart seg compares on macOS
    let done = run(Command::new("curl").args(["-fsSL", "-o"]).arg(&tgz).arg(&url))
        .and_then(|()| run(Command::new("tar").arg("-xzmf").arg(&tgz).arg("-C").arg(&tmp).arg("collab")))
        .and_then(|()| std::fs::rename(tmp.join("collab"), &exe).map_err(|e| format!("{}: {e}", exe.display())));
    let _ = std::fs::remove_dir_all(&tmp);
    done
}

/// Whether collab updates itself in the background: COLLAB_NO_UPDATE is not
/// set and it is installed, not a build in a checkout's `target`.
pub fn automatic() -> bool {
    std::env::var_os("COLLAB_NO_UPDATE").is_none() && crate::paths::exe().is_ok_and(|e| !e.components().any(|c| c.as_os_str() == "target"))
}

/// Installs a newer release than this one, if there is one: the release
/// installed, or None.
pub fn once() -> Result<Option<Version>, String> {
    match latest()? {
        Some(v) if v > current() => install(v).map(|()| Some(v)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_release_is_the_highest_version_tag() {
        assert_eq!(parse("v0.10.2"), Some((0, 10, 2)));
        assert_eq!((parse("1.2"), parse("v1.2.3.4"), parse("v1.2.x")), (None, None, None));
        let refs = "a1\trefs/tags/v0.2.0\nb2\trefs/tags/v0.10.0\nc3\trefs/tags/nightly\nd4\trefs/tags/v0.9.9\n";
        assert_eq!(newest(refs), Some((0, 10, 0)));
        assert_eq!(newest(""), None);
        assert!(current() >= (0, 1, 0));
        // as release.yml names the archives
        assert!(["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "x86_64-apple-darwin", "aarch64-apple-darwin"].contains(&target().as_str()));
    }
}
