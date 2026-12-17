//! Build the browser page from the running binary's source, not the checked-out files.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::web::{Assets, check_private_dir};

pub(super) fn load(data: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Assets> {
    let exe = crate::platform::paths::exe()?;
    let root = exe
        .ancestors()
        .filter(|dir| dir.file_name().is_some_and(|name| name == "target"))
        .filter_map(Path::parent)
        .find(|root| super::own_build(root).is_some())
        .ok_or_else(|| io::Error::other("Run Collab from its source build, or use a release with the web page included."))?;
    load_from(root, data, stopped)
}

fn load_from(root: &Path, data: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Assets> {
    check_private_dir(data)?;
    let cache = data.join("web");
    crate::platform::paths::make_dir(&cache)?;
    check_private_dir(&cache)?;

    let start = Instant::now();
    let cancelled = || stopped() || start.elapsed() >= Duration::from_secs(300);
    let commit = run(git(root).args(["rev-parse", "--verify", "refs/heads/main^{commit}"]), &cancelled)?;
    let commit = commit.trim();
    if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(io::Error::other("Could not identify the commit on the Collab source repository's main branch."));
    }
    let dest = cache.join(commit);
    match Assets::from_disk(&dest) {
        Ok(assets) => return Ok(assets),
        Err(error) if error.kind() == io::ErrorKind::NotFound && dest.symlink_metadata().is_err_and(|meta| meta.kind() == io::ErrorKind::NotFound) => {}
        Err(error) => return Err(error),
    }

    let scratch = tempfile::Builder::new().permissions(fs::Permissions::from_mode(0o700)).tempdir_in(&cache)?;
    let archive = scratch.path().join("web.tar");
    run(git(root).args(["archive", "--format=tar", "--output"]).arg(&archive).args([commit, "web"]), &cancelled)?;
    run(Command::new("tar").arg("-xf").arg(&archive).current_dir(scratch.path()), &cancelled)?;

    let page = scratch.path().join("page");
    run(Command::new("sh").arg("web/build.sh").arg(&page).current_dir(scratch.path()), &cancelled)?;
    let assets = Assets::from_disk(&page)?;
    if cancelled() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Web page build stopped or timed out."));
    }
    match fs::rename(&page, &dest) {
        Ok(()) => Ok(assets),
        Err(_) if dest.symlink_metadata().is_ok() => Assets::from_disk(&dest),
        Err(error) => Err(error),
    }
}

fn git(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(root).arg("--no-replace-objects");
    // A Git hook or shell may set these for a different repository.
    for name in ["GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"] {
        command.env_remove(name);
    }
    command
}

fn run(command: &mut Command, cancelled: &dyn Fn() -> bool) -> io::Result<String> {
    const LIMIT: usize = 4096;
    let mut errors = tempfile::tempfile()?;
    let name = command.get_program().to_string_lossy().into_owned();
    let result = crate::harness::run_command_capped(command.stderr(errors.try_clone()?), cancelled, Duration::from_millis(20), LIMIT)?;
    let Some((out, status)) = result else {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Web page build stopped or timed out."));
    };
    if status.success() {
        return Ok(String::from_utf8_lossy(&out.kept).into_owned());
    }
    let offset = errors.metadata()?.len().saturating_sub(LIMIT as u64);
    errors.seek(SeekFrom::Start(offset))?;
    let mut tail = Vec::new();
    errors.take(LIMIT as u64).read_to_end(&mut tail)?;
    Err(io::Error::other(format!("Building the web page: {name} ended with {status}. {}", String::from_utf8_lossy(&tail).trim())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_main_and_refuse_a_damaged_cache() {
        let repo = tempfile::tempdir().unwrap();
        let data = tempfile::Builder::new().permissions(fs::Permissions::from_mode(0o700)).tempdir().unwrap();
        let root = repo.path();
        let git = |args: &[&str]| run(git(root).args(args), &|| false).unwrap();
        git(&["init", "-b", "main"]);
        let web = root.join("web");
        fs::create_dir(&web).unwrap();
        fs::write(web.join("build.sh"), "set -eu\numask 077\nmkdir \"$1\"\ncp web/live.html web/licenses.txt web/SHA256SUMS \"$1\"\n").unwrap();
        let mut manifest = String::new();
        for (file, body) in [("licenses.txt", "License."), ("live.html", "<title>Collab</title>")] {
            fs::write(web.join(file), body).unwrap();
            for byte in ring::digest::digest(&ring::digest::SHA256, body.as_bytes()).as_ref() {
                use std::fmt::Write as _;
                write!(manifest, "{byte:02x}").unwrap();
            }
            manifest.push_str(&format!("  {file}\n"));
        }
        fs::write(web.join("SHA256SUMS"), manifest).unwrap();
        git(&["add", "web"]);
        git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Web fixture"]);
        let commit = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-b", "other"]);
        fs::write(web.join("build.sh"), "exit 99\n").unwrap();
        load_from(root, data.path(), &|| false).unwrap();
        let installed = data.path().join("web").join(commit.trim()).join("live.html");
        fs::write(&installed, "untrusted").unwrap();
        assert!(load_from(root, data.path(), &|| false).is_err());
        assert_eq!(fs::read_to_string(installed).unwrap(), "untrusted");
    }

    #[test]
    fn can_stop_before_start_and_while_the_build_runs() {
        let temp = tempfile::tempdir().unwrap();
        let mut shell = Command::new("sh");
        shell.current_dir(temp.path()).args(["-c", ": > started; sleep 30"]);
        assert_eq!(run(&mut shell, &|| true).unwrap_err().kind(), io::ErrorKind::Interrupted);
        let started = temp.path().join("started");
        assert!(!started.exists());
        let end = Instant::now() + Duration::from_secs(2);
        assert_eq!(run(&mut shell, &|| started.exists() || Instant::now() >= end).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(started.exists());
    }
}
