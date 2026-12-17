//! Build the browser page from the running binary's source, not the checked-out files.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::web::{Assets, check_private_dir};

const LOGO: &str = "src/tui/logo.svg";

pub(super) struct Revision {
    root: PathBuf,
    commit: String,
    pub(super) tree: String,
}

pub(super) fn revision(stopped: &dyn Fn() -> bool) -> io::Result<Revision> {
    let exe = crate::platform::paths::exe()?;
    let root = exe
        .ancestors()
        .filter(|dir| dir.file_name().is_some_and(|name| name == "target"))
        .filter_map(Path::parent)
        .find(|root| super::own_build(root).is_some())
        .ok_or_else(|| io::Error::other("Run Collab from its source build, or use a release with the web page included."))?;
    Revision::at_main(root, stopped)
}

impl Revision {
    fn at_main(root: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Self> {
        let start = Instant::now();
        let stopped = || stopped() || start.elapsed() >= Duration::from_secs(5);
        let commit = oid(&run(git(root).args(["rev-parse", "--verify", "refs/heads/main^{commit}"]), &stopped)?)?;
        let ids = run(git(root).args(["rev-parse", &format!("{commit}:web"), &format!("{commit}:{LOGO}")]), &stopped)?;
        let (web, logo) = ids.trim().split_once('\n').ok_or_else(|| io::Error::other("Could not identify the web build inputs."))?;
        // A logo-only merge must invalidate the served web package as well.
        let tree = format!("{}/{}", oid(web)?, oid(logo)?);
        Ok(Self { root: root.to_owned(), commit, tree })
    }

    pub(super) fn load(&self, data: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Assets> {
        let assets = self.install(data, stopped)?;
        if !stopped() {
            prune(&data.join("web"), &self.commit, stopped);
        }
        Ok(assets)
    }

    fn install(&self, data: &Path, stopped: &dyn Fn() -> bool) -> io::Result<Assets> {
        check_private_dir(data)?;
        let cache = data.join("web");
        crate::platform::paths::make_dir(&cache)?;
        check_private_dir(&cache)?;

        let start = Instant::now();
        let cancelled = || stopped() || start.elapsed() >= Duration::from_secs(300);
        let dest = cache.join(&self.commit);
        match Assets::from_disk(&dest) {
            Ok(assets) => return Ok(assets),
            Err(error) if error.kind() == io::ErrorKind::NotFound && dest.symlink_metadata().is_err_and(|meta| meta.kind() == io::ErrorKind::NotFound) => {}
            Err(error) => return Err(error),
        }

        let scratch = work_dir(data)?;
        let archive = scratch.path().join("web.tar");
        run(git(&self.root).args(["archive", "--format=tar", "--output"]).arg(&archive).args([&self.commit, "web", LOGO]), &cancelled)?;
        run(Command::new("tar").arg("-xf").arg(&archive).current_dir(scratch.path()), &cancelled)?;

        let page = scratch.path().join("page");
        // deps.sh publishes dependencies by rename into its cache in /tmp.
        // Own the working copy there so it is removed even if the shell dies.
        let work = tempfile::Builder::new().permissions(fs::Permissions::from_mode(0o700)).tempdir_in("/tmp")?;
        run(Command::new("sh").arg("web/build.sh").arg(&page).env("COLLAB_WEB_BUILD_WORK", work.path()).current_dir(scratch.path()), &cancelled)?;
        // Stage the finished package on the cache filesystem for atomic install.
        // Validate the copy that will actually be loaded, not just its source.
        let stage = tempfile::Builder::new().permissions(fs::Permissions::from_mode(0o700)).tempdir_in(&cache)?;
        let install = stage.path().join("page");
        run(Command::new("cp").arg("-RP").arg(&page).arg(&install), &cancelled)?;
        let assets = Assets::from_disk(&install)?;
        if cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Web page build stopped or timed out."));
        }
        match fs::rename(&install, &dest) {
            Ok(()) => Ok(assets),
            Err(_) if dest.symlink_metadata().is_ok() => Assets::from_disk(&dest),
            Err(error) => Err(error),
        }
    }
}

fn is_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|c| c.is_ascii_hexdigit())
}

fn oid(output: &str) -> io::Result<String> {
    let id = output.trim();
    if !is_oid(id) {
        return Err(io::Error::other("Could not identify the Collab source repository's main revision."));
    }
    Ok(id.to_owned())
}

fn work_dir(data: &Path) -> io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.permissions(fs::Permissions::from_mode(0o700));
    if let Some(root) = crate::platform::scratch::build_root(data).and_then(Result::ok) {
        return builder.tempdir_in(root);
    }
    #[cfg(target_os = "linux")]
    if let Ok(dir) = builder.tempdir_in("/dev/shm") {
        return Ok(dir);
    }
    builder.tempdir()
}

fn prune(cache: &Path, keep: &str, stopped: &dyn Fn() -> bool) {
    if check_private_dir(cache).is_err() {
        return;
    }
    for entry in fs::read_dir(cache).into_iter().flatten().flatten().take_while(|_| !stopped()) {
        if entry.file_name().to_str().is_some_and(|name| name != keep && is_oid(name))
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && let Err(error) = fs::remove_dir_all(entry.path())
        {
            crate::log!("collab: removing old web package {}: {error}", entry.path().display());
        }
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
        fs::create_dir_all(root.join("src/tui")).unwrap();
        fs::write(root.join(LOGO), "<svg/>").unwrap();
        fs::write(
            web.join("build.sh"),
            "set -eu\ntest -s src/tui/logo.svg\numask 077\nmkdir \"$1\"\ncp web/live.html web/licenses.txt web/SHA256SUMS \"$1\"\n",
        )
        .unwrap();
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
        git(&["add", "web", LOGO]);
        git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Web fixture"]);
        let first = Revision::at_main(root, &|| false).unwrap();
        git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-m", "Non-web change"]);
        let next = Revision::at_main(root, &|| false).unwrap();
        assert_ne!(first.commit, next.commit);
        assert_eq!(first.tree, next.tree);
        fs::write(root.join(LOGO), "<svg><circle/></svg>").unwrap();
        git(&["add", LOGO]);
        git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Logo-only change"]);
        let logo = Revision::at_main(root, &|| false).unwrap();
        assert_ne!(next.tree, logo.tree);
        git(&["checkout", "-b", "other"]);
        fs::write(web.join("build.sh"), "exit 99\n").unwrap();
        first.load(data.path(), &|| false).unwrap();
        let cache = data.path().join("web");
        let installed = cache.join(&first.commit).join("live.html");
        fs::write(&installed, "untrusted").unwrap();
        assert!(first.load(data.path(), &|| false).is_err());
        assert_eq!(fs::read_to_string(installed).unwrap(), "untrusted");
        let unrelated = cache.join("other-files");
        fs::create_dir(&unrelated).unwrap();
        let link = cache.join("a".repeat(40));
        std::os::unix::fs::symlink(root, &link).unwrap();
        next.load(data.path(), &|| false).unwrap();
        assert!(!cache.join(first.commit).exists());
        assert!(cache.join(&next.commit).is_dir());
        assert!(unrelated.is_dir());
        assert!(link.symlink_metadata().unwrap().is_symlink());

        git(&["checkout", "-f", "main"]);
        let work = root.join("work-path");
        fs::write(web.join("build.sh"), format!("printf '%s' \"$COLLAB_WEB_BUILD_WORK\" > '{}'; sleep 30\n", work.display())).unwrap();
        git(&["add", "web"]);
        git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Slow web build"]);
        let slow = Revision::at_main(root, &|| false).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let error = slow.load(data.path(), &|| work.is_file() || Instant::now() >= deadline).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        let work = fs::read_to_string(work).unwrap();
        assert!(work.starts_with("/tmp/"));
        assert!(!Path::new(&work).exists());
        assert!(cache.join(next.commit).is_dir());
        assert!(!cache.join(slow.commit).exists());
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
