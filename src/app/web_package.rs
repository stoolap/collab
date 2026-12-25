//! Build the browser page from the running binary's source, not the checked-out files.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::platform::files::{check_private_dir, private_temp_dir};
use crate::web::{Assets, Cause};

#[path = "web_inputs.rs"]
mod inputs;
use inputs::LOGO;

const HISTORY_LIMIT: &str = "--max-count=32";
const TREE_LIMIT: usize = 128 * 1024;

pub(super) struct Revision {
    root: PathBuf,
    commit: String,
    pub(super) tree: String,
}

pub(super) fn revision(keep_serving: bool, stopped: &dyn Fn() -> bool) -> io::Result<Option<Revision>> {
    let exe = crate::platform::paths::exe()?;
    let root = exe
        .ancestors()
        .filter(|dir| dir.file_name().is_some_and(|name| name == "target"))
        .filter_map(Path::parent)
        .find(|root| super::own_build(root).is_some())
        .ok_or_else(|| no_page("Run Collab from its source build, or use a release with the web page included."))?;
    let identity = env!("COLLAB_WEB_RUST_INPUTS");
    if identity.is_empty() {
        return Err(no_page("This build has no Web package identity. Rebuild Collab from source."));
    }
    select(root, identity, keep_serving, stopped)
}

fn main_commit(root: &Path, stopped: &dyn Fn() -> bool) -> io::Result<String> {
    oid(&run(git(root).args(["rev-parse", "--verify", "refs/heads/main^{commit}"]), stopped)?)
}

fn select(root: &Path, identity: &str, keep_serving: bool, stopped: &dyn Fn() -> bool) -> io::Result<Option<Revision>> {
    let start = Instant::now();
    let stopped = || stopped() || start.elapsed() >= Duration::from_secs(5);
    let main = main_commit(root, &stopped)?;
    if rust_identity(root, &main, &stopped)? == identity {
        return Revision::at(root, main, &stopped).map(Some);
    }
    if keep_serving {
        return Ok(None);
    }

    // Each first parent of a Rust change is the newest commit in the preceding
    // run of equal inputs. Include any Web-only merges in that run.
    let parents = read_input_list(
        git(root)
            .args(["log", "--first-parent", "--format=%P", HISTORY_LIMIT, &main, "--", inputs::SOURCE])
            .args(inputs::FILES)
            .arg(format!(":(exclude){LOGO}")),
        &stopped,
    )?;
    for parent in parents.lines().filter_map(|line| line.split_whitespace().next()) {
        let parent = oid(parent)?;
        if rust_identity(root, &parent, &stopped)? == identity {
            return Revision::at(root, parent, &stopped).map(Some);
        }
    }
    Err(Cause::NoMatch.error(io::ErrorKind::Other, "No committed Web package matches this Collab build. Rebuild Collab from main and restart."))
}

fn rust_identity(root: &Path, commit: &str, stopped: &dyn Fn() -> bool) -> io::Result<String> {
    let manifest = read_input_list(git(root).args(["ls-tree", "-rz", "--full-tree", commit, "--", inputs::SOURCE]).args(inputs::FILES), stopped)?;
    let mut entries = Vec::new();
    let bad_tree = || io::Error::other("Could not identify the committed Rust inputs.");
    for entry in manifest.split_terminator('\0') {
        let (info, path) = entry.split_once('\t').ok_or_else(bad_tree)?;
        if path == LOGO {
            continue;
        }
        let (kind, blob) = info.rsplit_once(' ').ok_or_else(bad_tree)?;
        if !matches!(kind, "100644 blob" | "100755 blob") || !is_oid(blob) {
            return Err(bad_tree());
        }
        entries.push((path, blob));
    }
    Ok(inputs::identity(entries))
}

impl Revision {
    fn at(root: &Path, commit: String, stopped: &dyn Fn() -> bool) -> io::Result<Self> {
        let ids = run(git(root).args(["rev-parse", &format!("{commit}:web"), &format!("{commit}:{LOGO}")]), stopped)?;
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
        let work = private_temp_dir().tempdir_in("/tmp")?;
        run(Command::new("sh").arg("web/build.sh").arg(&page).env("COLLAB_WEB_BUILD_WORK", work.path()).current_dir(scratch.path()), &cancelled)?;
        // Stage the finished package on the cache filesystem for atomic install.
        // Validate the copy that will actually be loaded, not just its source.
        let stage = private_temp_dir().tempdir_in(&cache)?;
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
    let builder = private_temp_dir();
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
    let out = run_limited(command, cancelled, LIMIT)?;
    Ok(String::from_utf8_lossy(&out.kept).into_owned())
}

fn read_input_list(command: &mut Command, cancelled: &dyn Fn() -> bool) -> io::Result<String> {
    let out = run_limited(command, cancelled, TREE_LIMIT)?;
    if out.more != 0 {
        return Err(io::Error::other("The Git input list is too large."));
    }
    String::from_utf8(out.kept).map_err(io::Error::other)
}

fn run_limited(command: &mut Command, cancelled: &dyn Fn() -> bool, limit: usize) -> io::Result<crate::platform::capture::Output> {
    const ERROR_LIMIT: usize = 4096;
    let mut errors = tempfile::tempfile()?;
    let name = command.get_program().to_string_lossy().into_owned();
    let result = crate::platform::proc::run_command_capped(command.stderr(errors.try_clone()?), cancelled, Duration::from_millis(20), limit)?;
    let Some((out, status)) = result else {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Web page build stopped or timed out."));
    };
    if status.success() {
        return Ok(out);
    }
    let offset = errors.metadata()?.len().saturating_sub(ERROR_LIMIT as u64);
    errors.seek(SeekFrom::Start(offset))?;
    let mut tail = Vec::new();
    errors.take(ERROR_LIMIT as u64).read_to_end(&mut tail)?;
    let message = format!("Building the web page: {name} ended with {status}. {}", String::from_utf8_lossy(&tail).trim());
    Err(status.code().map_or(Cause::Stopped, Cause::Exit).error(io::ErrorKind::Other, message))
}

fn no_page(text: &'static str) -> io::Error {
    Cause::NoPage(text).error(io::ErrorKind::Other, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_only_the_package_matching_the_compiled_inputs() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        let live = root.join("web/live.html");
        let source = root.join("src/lib.rs");
        let commit = |message: &str| {
            run(git(root).args(["add", "."]), &|| false).unwrap();
            run(git(root).args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", message]), &|| false).unwrap();
            main_commit(root, &|| false).unwrap()
        };
        run(git(root).args(["init", "-b", "main"]), &|| false).unwrap();
        fs::create_dir_all(root.join(Path::new(LOGO).parent().unwrap())).unwrap();
        fs::create_dir_all(root.join("web/src/tsp")).unwrap();
        fs::write(&source, "const ROLE: &str = \"old\";").unwrap();
        fs::write(root.join(LOGO), "First logo").unwrap();
        fs::write(&live, "First page").unwrap();
        let first = rust_identity(root, &commit("First build"), &|| false).unwrap();

        fs::write(root.join(LOGO), "New logo").unwrap();
        fs::write(root.join("web/src/tsp/theme.css"), "New theme").unwrap();
        fs::write(&live, "Compatible page").unwrap();
        let last_compatible = commit("Web only");
        assert_eq!(select(root, &first, true, &|| false).unwrap().unwrap().commit, last_compatible);

        fs::write(&source, "const ROLE: &str = \"new\";").unwrap();
        let rust_change = commit("Rust only");
        fs::write(&live, "New roles").unwrap();
        let mixed_main = commit("Web after Rust");
        assert!(select(root, &first, true, &|| false).unwrap().is_none());
        assert_eq!(select(root, &first, false, &|| false).unwrap().unwrap().commit, last_compatible);
        let next = rust_identity(root, &rust_change, &|| false).unwrap();
        assert_eq!(select(root, &next, false, &|| false).unwrap().unwrap().commit, mixed_main);

        let shallow = tempfile::tempdir().unwrap();
        run(git(root).args(["clone", "--quiet", "--depth=1", "--no-local", "."]).arg(shallow.path()), &|| false).unwrap();
        let error = select(shallow.path(), &first, false, &|| false).err().unwrap();
        assert!(error.to_string().contains("No committed Web package matches"));

        fs::write(&source, "const ROLE: &str = \"dirty\";").unwrap();
        let blob = oid(&run(git(root).args(["hash-object", "--no-filters", "src/lib.rs"]), &|| false).unwrap()).unwrap();
        let dirty = inputs::identity([("src/lib.rs", blob.as_str())]);
        let error = select(root, &dirty, false, &|| false).err().unwrap();
        assert!(error.to_string().contains("No committed Web package matches"));

        fs::rename(&source, root.join("src/renamed.rs")).unwrap();
        let renamed = rust_identity(root, &commit("Move dirty source"), &|| false).unwrap();
        assert_ne!(dirty, renamed);
        fs::remove_file(root.join("src/renamed.rs")).unwrap();
        let removed = rust_identity(root, &commit("Remove source file"), &|| false).unwrap();
        assert_ne!(renamed, removed);
        fs::write(root.join("web/src/tsp/role-prefixes.txt"), "changed").unwrap();
        assert_ne!(removed, rust_identity(root, &commit("Change role prefixes"), &|| false).unwrap());
        assert_eq!(select(root, &first, false, &|| true).err().unwrap().kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn use_main_and_refuse_a_damaged_cache() {
        let repo = tempfile::tempdir().unwrap();
        let data = private_temp_dir().tempdir().unwrap();
        let root = repo.path();
        let git = |args: &[&str]| run(git(root).args(args), &|| false).unwrap();
        let main = || Revision::at(root, main_commit(root, &|| false).unwrap(), &|| false).unwrap();
        git(&["init", "-b", "main"]);
        let web = root.join("web");
        fs::create_dir(&web).unwrap();
        fs::create_dir_all(root.join(Path::new(LOGO).parent().unwrap())).unwrap();
        fs::write(root.join(LOGO), "<svg/>").unwrap();
        fs::write(
            web.join("build.sh"),
            "set -eu\ntest -s src/app/logo.svg\numask 077\nmkdir \"$1\"\ncp web/live.html web/licenses.txt web/SHA256SUMS \"$1\"\n",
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
        let first = main();
        git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-m", "Non-web change"]);
        let next = main();
        assert_ne!(first.commit, next.commit);
        assert_eq!(first.tree, next.tree);
        fs::write(root.join(LOGO), "<svg><circle/></svg>").unwrap();
        git(&["add", LOGO]);
        git(&["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "Logo-only change"]);
        let logo = main();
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
        let slow = main();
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
    fn a_failed_command_keeps_its_output_apart_from_its_cause() {
        let mut shell = Command::new("sh");
        let error = run(shell.args(["-c", "echo output of the build >&2; exit 3"]), &|| false).unwrap_err();
        assert!(error.to_string().contains("output of the build"));
        assert_eq!(Cause::of(&error), Cause::Exit(3));
        let error = run(Command::new("sh").args(["-c", "kill -9 $$"]), &|| false).unwrap_err();
        assert_eq!(Cause::of(&error), Cause::Stopped);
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
