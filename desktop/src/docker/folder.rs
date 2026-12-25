//! The folder of a Docker project: whether a container can have it, its names
//! in Docker, and which parts of its repository the container only reads.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant, UNIX_EPOCH};

use collab::platform::paths::{self, Paths};
use collab::platform::proc;
use collab::runtime::worktree::LOCKED;
use serde::{Deserialize, Serialize};

use super::{LeftWorktree, Reason, Trouble, engine};

/// Git reads its config and hooks from the folder that this file names. With
/// this content that is the folder itself, and in a read-only file it stays so.
const COMMONDIR: &str = ".git/commondir";
const ITSELF: &str = ".\n";
const WORKTREES: &str = ".git/worktrees";
/// A container's own folders. The computer has no worktree there.
const INSIDE: [&str; 2] = ["/work/", "/home/collab/"];
const NAME_CHARS: usize = 40;
const GIT: Duration = Duration::from_secs(20);

/// The second `--force` is for the lock. Nothing that an agent wrote runs here.
fn remove_worktree_args<'a>(folder: &'a str, place: &'a str) -> [&'a str; 12] {
    ["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-C", folder, "worktree", "remove", "--force", "--force", "--", place]
}

fn remove_worktree_command(args: &[&str]) -> String {
    let mut command = "git".to_owned();
    for arg in args {
        command.push(' ');
        if !arg.is_empty() && arg.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_=./".contains(&byte)) {
            command.push_str(arg);
        } else {
            command.push('\'');
            command.push_str(&arg.replace('\'', "'\\''"));
            command.push('\'');
        }
    }
    command
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Folder {
    path: String,
    name: String,
}

/// The folder, or one part of its repository. A mounted part cannot be moved
/// or replaced in the container.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Mount {
    /// Empty for the folder itself.
    pub(super) part: String,
    pub(super) read_only: bool,
}

/// One file or folder of the repository as it was at one moment. A program can
/// put another one in its place.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Part {
    path: String,
    device: u64,
    inode: u64,
    /// A new file can get the number of the old one.
    born: Option<u64>,
}

impl Part {
    pub(super) fn of(folder: &Folder, path: &str) -> Option<Self> {
        let found = Path::new(folder.path()).join(path).symlink_metadata().ok()?;
        let born = found.created().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).and_then(|time| u64::try_from(time.as_nanos()).ok());
        Some(Self { path: path.to_owned(), device: found.dev(), inode: found.ino(), born })
    }

    pub(super) fn path(&self) -> &str {
        &self.path
    }

    /// Whether no later file can look like this one. Not each file system says when a file was made.
    fn is_known(&self) -> bool {
        self.born.is_some()
    }

    pub(super) fn is_in(&self, folder: &Folder) -> bool {
        Self::of(folder, &self.path).as_ref() == Some(self)
    }
}

impl Folder {
    /// The one that the person picked, before anything is made for it.
    pub(super) fn picked(path: &Path) -> Result<Self, Trouble> {
        let folder = Self::at(path)?;
        let running = Paths::for_dir(path).ok().and_then(Paths::running);
        if running.is_some() { Err(Reason::RunsHere.into()) } else { Ok(folder) }
    }

    /// Refuses a path that leads to another folder now: a link can take the
    /// place of any part of it. The project's volume is not for that folder.
    pub(super) fn check(&self) -> Result<(), Trouble> {
        let now = Self::at(Path::new(&self.path))?;
        if now == *self { Ok(()) } else { Err(Reason::Folder.with(format!("{} leads to {} now", self.path, now.path))) }
    }

    fn at(path: &Path) -> Result<Self, Trouble> {
        let path = paths::canonical(path).map_err(|error| Reason::Folder.with(error.to_string()))?;
        let folder = path.to_str().and_then(Self::saved).ok_or(Reason::Characters)?;
        match fs::symlink_metadata(path.join(".git")) {
            Ok(git) if git.is_file() => return Err(Reason::OtherFolder.into()),
            Ok(_) => folder.look()?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(top) = path.ancestors().skip(1).find(|above| above.join(".git").symlink_metadata().is_ok()) {
                    return Err(Reason::InsideRepository.with(top.to_string_lossy()));
                }
            }
            Err(error) => return Err(Reason::Folder.with(error.to_string())),
        }
        Ok(folder)
    }

    /// The one of a record: it can be gone. None for a path that no mount can have.
    pub(super) fn saved(path: &str) -> Option<Self> {
        let name = Path::new(path).file_name()?.to_str()?;
        let folder = || Self { path: path.to_owned(), name: name.to_owned() };
        (path.starts_with('/') && !path.contains([',', '"', '\n', '\r'])).then(folder)
    }

    pub(super) fn path(&self) -> &str {
        &self.path
    }

    pub(super) fn name(&self) -> &str {
        &self.name
    }

    /// The name of its container, volume and network. No text reads the folder's name from it.
    pub(super) fn docker_name(&self) -> String {
        let mut clean = String::new();
        for c in self.name.chars().map(|c| c.to_ascii_lowercase()) {
            match c {
                'a'..='z' | '0'..='9' => clean.push(c),
                _ if clean.is_empty() || clean.ends_with('-') => {}
                _ => clean.push('-'),
            }
        }
        clean.truncate(NAME_CHARS);
        let clean = Some(clean.trim_end_matches('-')).filter(|clean| !clean.is_empty()).unwrap_or("project");
        format!("collab-{clean}-{:08x}", paths::project_id(Path::new(&self.path)) >> 32)
    }

    /// Where the container has it.
    pub(super) fn target(&self) -> String {
        format!("/work/{}", self.name)
    }

    fn has_repository(&self) -> bool {
        Path::new(&self.path).join(".git").symlink_metadata().is_ok()
    }

    /// Makes the parts of the repository that git does not always have, so that
    /// the container cannot. Returns the file that git itself never makes here,
    /// when it is a new one: `forget` takes it back.
    pub(super) fn prepare(&self) -> Result<Option<Part>, Trouble> {
        self.check()?;
        if !self.has_repository() {
            return Ok(None);
        }
        let made = |result: io::Result<()>| match result {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            result => result.map(|()| true),
        };
        let folder = Path::new(&self.path);
        let write = |part: &str, text: &str| {
            let file = folder.join(part);
            // Half a file would mean something else to git.
            made(fs::File::create_new(&file).and_then(|mut new| new.write_all(text.as_bytes()).inspect_err(|_| _ = fs::remove_file(&file))))
        };
        let make = || {
            made(fs::create_dir(folder.join(".git/hooks")))?;
            write(".git/config", "")?;
            write(COMMONDIR, ITSELF)
        };
        let new = make().map_err(|error| Reason::Folder.with(error.to_string()))?;
        Ok(if new { Part::of(self, COMMONDIR).filter(Part::is_known) } else { None })
    }

    /// The folder and each part of its repository that the container must not replace.
    pub(super) fn mounts(&self) -> Result<Vec<Mount>, Trouble> {
        // A container or a program can have changed it since `picked`.
        self.check()?;
        let mut mounts = vec![Mount { part: String::new(), read_only: false }];
        if self.has_repository() {
            mounts.extend(self.parts().map_err(|error| Reason::Folder.with(error.to_string()))?);
        }
        if mounts.iter().any(|mount| mount.part.contains([',', '"', '\n', '\r'])) {
            return Err(Reason::Characters.with(WORKTREES));
        }
        Ok(mounts)
    }

    /// What `--mount` gets.
    pub(super) fn argument(&self, mount: &Mount) -> String {
        let part = if mount.part.is_empty() { String::new() } else { format!("/{}", mount.part) };
        let option = if mount.read_only { ",readonly" } else { "" };
        format!("type=bind,source={}{part},target={}{part}{option}", self.path, self.target())
    }

    /// A link in the repository can be replaced in the container, and what it
    /// names is not mounted: git here would then read what an agent wrote.
    fn look(&self) -> Result<(), Trouble> {
        let folder = Path::new(&self.path);
        let is_link = |part: &str| folder.join(part).symlink_metadata().is_ok_and(|found| found.is_symlink());
        let fixed = [".git", ".git/config", ".git/hooks", COMMONDIR, ".git/config.worktree", WORKTREES];
        if let Some(link) = fixed.into_iter().find(|part| is_link(part)) {
            return Err(Reason::Link.with(link));
        }
        let worktrees = self.worktrees().map_err(|error| Reason::Folder.with(error.to_string()))?;
        if let Some(link) = worktrees.into_iter().find(|part| is_link(part)) {
            return Err(Reason::Link.with(link));
        }
        match fs::read(folder.join(COMMONDIR)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(Reason::Folder.with(format!("{COMMONDIR} · {error}"))),
            // Git drops line ends only: a space is part of the name.
            Ok(text) if String::from_utf8_lossy(&text).trim_end_matches(['\n', '\r']) == "." => Ok(()),
            Ok(_) => Err(Reason::OtherFolder.into()),
        }
    }

    /// What git keeps for each linked worktree.
    fn worktrees(&self) -> io::Result<Vec<String>> {
        let entries = match fs::read_dir(Path::new(&self.path).join(WORKTREES)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let name = |entry: io::Result<fs::DirEntry>| {
            entry?.file_name().into_string().map(|name| format!("{WORKTREES}/{name}")).map_err(|_| io::Error::other("a worktree's name is not UTF-8"))
        };
        let mut names = entries.map(name).collect::<io::Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    }

    fn parts(&self) -> io::Result<Vec<Mount>> {
        let part = |path: &str, read_only| Mount { part: path.to_owned(), read_only };
        // A folder above a read-only part is one too: moved away, it would take the part with it.
        let mut parts = vec![part(".git", false), part(".git/config", true), part(".git/hooks", true), part(COMMONDIR, true)];
        if Path::new(&self.path).join(".git/config.worktree").try_exists()? {
            parts.push(part(".git/config.worktree", true));
        }
        let worktrees = self.worktrees()?;
        if !worktrees.is_empty() {
            parts.push(part(WORKTREES, false));
            parts.extend(worktrees.iter().filter(|worktree| self.is_the_computers(worktree)).map(|worktree| part(worktree, true)));
        }
        Ok(parts)
    }

    /// Whether git on the computer uses this worktree. An agent's own ones stay writable.
    fn is_the_computers(&self, worktree: &str) -> bool {
        let read = |file: &str| fs::read_to_string(Path::new(&self.path).join(worktree).join(file)).unwrap_or_default();
        let place = read("gitdir");
        let inside = INSIDE.iter().any(|start| place.starts_with(start)) && !Path::new(place.trim_end()).exists();
        Path::new(&self.path).join(worktree).is_dir() && !inside && read("locked").trim_end() != LOCKED
    }

    /// Removes the records of the group's own worktrees, whose files were in the volume. Their branches stay.
    /// Returns the ones that are still there, because no `git` is on `path`. Another repository in its place is not touched.
    pub(super) fn drop_worktrees(&self, path: &OsStr) -> io::Result<Vec<LeftWorktree>> {
        let mut left = Vec::new();
        if self.check().is_err() {
            return Ok(left);
        }
        for record in self.worktrees()? {
            let read = |file: &str| fs::read_to_string(Path::new(&self.path).join(&record).join(file)).unwrap_or_default();
            let (reason, place) = (read("locked"), read("gitdir"));
            let Some(place) = place.trim_end().strip_suffix("/.git") else { continue };
            if reason.trim_end() != LOCKED || !INSIDE.iter().any(|start| place.starts_with(start)) || Path::new(place).exists() {
                continue;
            }
            let mut git = Command::new("git");
            let args = remove_worktree_args(&self.path, place);
            git.env("PATH", path).args(args);
            let end = Instant::now() + GIT;
            match proc::run_with_errors(&mut git, &|| Instant::now() >= end, 64 << 10) {
                Ok(Some(ran)) if ran.status.success() => {}
                Ok(Some(ran)) => return Err(io::Error::other(format!("git · {}", engine::first_error(&String::from_utf8_lossy(&ran.errors))))),
                Ok(None) => return Err(io::Error::other("git gave no answer")),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    left.push(LeftWorktree { path: place.to_owned(), command: remove_worktree_command(&args) })
                }
                Err(error) => return Err(error),
            }
        }
        Ok(left)
    }

    /// Takes back the file that `prepare` made, when it is still that one and has its text.
    pub(super) fn forget(&self, made: &Part) {
        let file = Path::new(&self.path).join(COMMONDIR);
        // The record can hold anything: it never says which file goes.
        let known = made.path == COMMONDIR && made.is_known();
        let own = known && self.check().is_ok() && made.is_in(self) && fs::read(&file).is_ok_and(|text| text == ITSELF.as_bytes());
        if own && let Err(error) = fs::remove_file(&file) {
            eprintln!("Could not remove {}: {error}", file.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use super::*;

    fn name(path: &str) -> String {
        Folder::saved(path).unwrap().docker_name()
    }

    #[test]
    fn docker_gets_a_name_that_it_takes_and_that_no_other_folder_has() {
        for (path, start) in [
            ("/home/robin/kite", "collab-kite-"),
            ("/home/robin/Masaüstü", "collab-masa-st-"),
            ("/home/robin/My  Kite (2)", "collab-my-kite-2-"),
            ("/home/robin/пример", "collab-project-"),
            ("/home/robin/_-kite", "collab-kite-"),
        ] {
            let name = name(path);
            let short = name.strip_prefix(start).unwrap_or_else(|| panic!("{path}: {name}"));
            assert!(short.len() == 8 && short.bytes().all(|b| b.is_ascii_hexdigit()), "{name}");
        }
        let long = name(&format!("/home/robin/{}", "k".repeat(80)));
        assert_eq!(long.len(), "collab-".len() + NAME_CHARS + 9, "{long}");
        assert_ne!(name("/home/robin/kite"), name("/home/ada/kite"));
        assert_eq!(Folder::saved("/home/robin/Masaüstü").unwrap().target(), "/work/Masaüstü");
        for path in ["/", "kite", "/a,b", "/a\"b", "/a\nb", "/a\rb", "/a,b/kite"] {
            assert_eq!(Folder::saved(path), None, "{path}");
        }
    }

    struct Trial(tempfile::TempDir);

    impl Trial {
        fn new() -> Self {
            let trial = Self(tempfile::tempdir().unwrap());
            fs::create_dir(trial.path("")).unwrap();
            trial
        }

        /// The folder has a character that `-v` could not take.
        fn path(&self, part: &str) -> PathBuf {
            paths::canonical(self.0.path()).unwrap().join("a kite:1").join(part)
        }

        fn git(&self) -> &Self {
            fs::create_dir(self.path(".git")).unwrap();
            fs::write(self.path(".git/config"), "[core]\n").unwrap();
            self
        }

        fn worktree(&self, name: &str, place: &str, locked: Option<&str>) {
            let record = self.path(WORKTREES).join(name);
            fs::create_dir_all(&record).unwrap();
            fs::write(record.join("gitdir"), format!("{place}/.git\n")).unwrap();
            locked.iter().for_each(|reason| fs::write(record.join("locked"), format!("{reason}\n")).unwrap());
        }

        fn check(&self) -> Result<Folder, Trouble> {
            Folder::at(&self.path(""))
        }

        /// The parts of the repository, with `=` before a read-only one.
        fn mounts(&self) -> Vec<String> {
            let (folder, target) = (self.path(""), "/work/a kite:1");
            let folder = folder.to_str().unwrap().trim_end_matches('/');
            let checked = self.check().unwrap();
            checked.prepare().unwrap();
            let mounts = checked.mounts().unwrap();
            mounts
                .iter()
                .map(|mount| {
                    let mount = checked.argument(mount);
                    let (mount, start) = mount.strip_suffix(",readonly").map_or((mount.as_str(), ""), |mount| (mount, "="));
                    let (source, to) = mount.strip_prefix("type=bind,source=").unwrap().split_once(",target=").unwrap();
                    assert_eq!(source.strip_prefix(folder).unwrap(), to.strip_prefix(target).unwrap());
                    format!("{start}{}", source.strip_prefix(folder).unwrap())
                })
                .collect()
        }
    }

    #[test]
    fn a_folder_with_no_repository_is_mounted_alone() {
        let trial = Trial::new();
        assert_eq!(trial.mounts(), [""]);
        assert!(!trial.path(".git").exists());
    }

    #[test]
    fn the_container_cannot_replace_what_git_on_the_computer_runs() {
        let trial = Trial::new();
        let always = ["", "/.git", "=/.git/config", "=/.git/hooks", "=/.git/commondir"];
        assert_eq!(trial.git().mounts(), always);
        assert!(trial.path(".git/hooks").is_dir());
        assert_eq!(fs::read_to_string(trial.path(COMMONDIR)).unwrap(), ".\n");
        assert_eq!(fs::read_to_string(trial.path(".git/config")).unwrap(), "[core]\n");
        // The second time everything is there, and an own file of the same meaning stays.
        fs::write(trial.path(COMMONDIR), ".").unwrap();
        assert_eq!(trial.mounts(), always);
        assert_eq!(fs::read_to_string(trial.path(COMMONDIR)).unwrap(), ".");

        fs::write(trial.path(".git/config.worktree"), "").unwrap();
        fs::remove_file(trial.path(".git/config")).unwrap();
        assert_eq!(trial.mounts(), [&always[..], &["=/.git/config.worktree"]].concat());
        assert_eq!(fs::read_to_string(trial.path(".git/config")).unwrap(), "");
    }

    #[test]
    fn only_the_file_that_collab_made_goes_and_only_from_its_place() {
        let trial = Trial::new();
        let folder = trial.git().check().unwrap();
        let file = trial.path(COMMONDIR);
        fs::write(&file, ITSELF).unwrap();
        assert_eq!(folder.prepare(), Ok(None), "a file that was there is not Collab's");
        fs::remove_file(&file).unwrap();
        let made = folder.prepare().unwrap().unwrap();
        assert_eq!(folder.prepare(), Ok(None));
        // A record that names another file, or does not know when the file was made.
        fs::write(trial.path(".git/other"), ITSELF).unwrap();
        folder.forget(&Part::of(&folder, ".git/other").unwrap());
        folder.forget(&Part { path: ".git/other".into(), ..made.clone() });
        folder.forget(&Part { born: None, ..made.clone() });
        assert!(file.exists() && trial.path(".git/other").exists());
        folder.forget(&made);
        assert!(!file.exists());

        // Another file with the same text.
        let made = folder.prepare().unwrap().unwrap();
        fs::write(trial.path("new"), ITSELF).unwrap();
        fs::rename(trial.path("new"), &file).unwrap();
        folder.forget(&made);
        assert!(file.exists());
        fs::remove_file(&file).unwrap();

        // The same file, which another text or a link above it makes someone else's.
        let made = folder.prepare().unwrap().unwrap();
        fs::write(&file, ".").unwrap();
        folder.forget(&made);
        assert!(file.exists());
        fs::write(&file, ITSELF).unwrap();
        let (top, away) = (Path::new(folder.path()), trial.0.path().join("away"));
        for part in [top.join(".git"), top.to_owned()] {
            fs::rename(&part, &away).unwrap();
            symlink(&away, &part).unwrap();
            folder.forget(&made);
            assert!(file.exists() && made.is_in(&folder), "{}", part.display());
            assert!(folder.check().is_err() && folder.prepare().is_err() && folder.mounts().is_err());
            fs::remove_file(&part).unwrap();
            fs::rename(&away, &part).unwrap();
        }
        folder.forget(&made);
        assert!(!file.exists());
    }

    #[test]
    fn a_common_folder_that_cannot_be_read_is_refused() {
        let trial = Trial::new();
        let file = trial.git().path(COMMONDIR);
        for (text, good) in [(&b"."[..], true), (b".\n", true), (b".\r\n", true), (b"", false), (b". \n", false), (b"\n.", false), (b".\xff\n", false)] {
            fs::write(&file, text).unwrap();
            let expected = if good { Ok(()) } else { Err(Reason::OtherFolder.into()) };
            assert_eq!(trial.check().map(|_| ()), expected, "{text:?}");
        }
        fs::remove_file(&file).unwrap();
        let folder = trial.check().unwrap();
        fs::create_dir(&file).unwrap();
        let refused = folder.prepare().unwrap_err();
        assert!(refused.reason == Reason::Folder && refused.detail.starts_with(".git/commondir · "), "{refused:?}");
        assert!(!trial.path(".git/hooks").exists(), "a refused folder was changed");
    }

    #[test]
    fn only_the_computers_own_worktrees_are_read_only() {
        let trial = Trial::new();
        trial.git().worktree("away", "/media/disk/kite", None);
        trial.worktree("member", "/home/collab/.collab/kite", Some(LOCKED));
        trial.worktree("agents", "/work/a kite:1/.claude/worktrees/x", None);
        trial.worktree("side", trial.path("side").to_str().unwrap(), Some("on a disk"));
        let mounts = trial.mounts();
        assert_eq!(mounts[5..], ["/.git/worktrees", "=/.git/worktrees/away", "=/.git/worktrees/side"]);
        trial.worktree("a,b", "/media/disk/kite", None);
        assert_eq!(trial.check().unwrap().mounts(), Err(Reason::Characters.with(WORKTREES)));
    }

    #[test]
    fn the_groups_own_worktrees_go_with_its_volume_and_their_branches_stay() {
        let trial = Trial::new();
        let git = |args: &[&str]| {
            let mut git = Command::new("git");
            git.arg("-C").arg(trial.path("")).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args);
            let ran = git.output().unwrap();
            assert!(ran.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ran.stderr));
            String::from_utf8(ran.stdout).unwrap()
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "-q", "--no-gpg-sign", "--allow-empty", "-m", "base"]);
        for (name, locked) in [("opus", Some(LOCKED)), ("side", None), ("disk", Some("on a disk"))] {
            let place = trial.0.path().join(name);
            git(&["worktree", "add", "-q", "-b", &format!("collab-docker/{name}"), place.to_str().unwrap()]);
            locked.iter().for_each(|reason| _ = git(&["worktree", "lock", "--reason", reason, place.to_str().unwrap()]));
        }
        // The container has its files in the volume, which the computer does not see.
        fs::write(trial.path(".git/worktrees/opus/gitdir"), "/home/collab/.collab/kite/worktrees/opus/.git\n").unwrap();
        // The computer's own one, at a place that is not there now.
        fs::remove_dir_all(trial.0.path().join("disk")).unwrap();

        let folder = trial.check().unwrap();
        let nowhere = trial.0.path().join("no-git");
        assert_eq!(folder.drop_worktrees(nowhere.as_os_str()).unwrap()[0].path, "/home/collab/.collab/kite/worktrees/opus");
        assert_eq!(folder.worktrees().unwrap().len(), 3);
        let path = std::env::var_os("PATH").unwrap();
        assert!(folder.drop_worktrees(&path).unwrap().is_empty());
        assert_eq!(folder.worktrees().unwrap(), [".git/worktrees/disk", ".git/worktrees/side"]);
        assert_eq!(git(&["branch", "--list", "--format=%(refname:short)", "collab-docker/*"]).lines().count(), 3);
    }

    #[test]
    fn the_worktree_command_for_the_person_keeps_each_argument() {
        use std::os::unix::fs::PermissionsExt;

        let trial = Trial::new();
        let git = trial.0.path().join("git");
        fs::write(&git, "#!/bin/sh\nprintf '%s\\0' \"$@\"\n").unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
        let folder = "/work/kite's $HOME";
        let place = "/home/collab/branch '$HOME'";
        let args = remove_worktree_args(folder, place);
        let direct = Command::new(&git).args(args).output().unwrap();
        let displayed = Command::new("/bin/sh").env("PATH", git.parent().unwrap()).args(["-c", &remove_worktree_command(&args)]).output().unwrap();
        assert!(direct.status.success() && displayed.status.success(), "{direct:?} {displayed:?}");
        assert_eq!(direct.stdout, displayed.stdout);
        assert_eq!(displayed.stdout.split(|byte| *byte == 0).nth(11), Some(place.as_bytes()));
    }

    #[test]
    fn a_folder_that_a_container_must_not_have_is_refused_and_not_changed() {
        let trial = Trial::new();
        fs::write(trial.path(".git"), "gitdir: ../other\n").unwrap();
        assert_eq!(trial.check(), Err(Reason::OtherFolder.into()));
        fs::remove_file(trial.path(".git")).unwrap();

        trial.git();
        let below = trial.path("tools/deep");
        fs::create_dir_all(&below).unwrap();
        let top = trial.path("");
        assert_eq!(Folder::at(&below), Err(Reason::InsideRepository.with(top.to_str().unwrap().trim_end_matches('/'))));

        fs::write(trial.path(COMMONDIR), "../alt\n").unwrap();
        assert_eq!(trial.check(), Err(Reason::OtherFolder.into()));
        fs::remove_file(trial.path(COMMONDIR)).unwrap();

        fs::create_dir(trial.path("inside")).unwrap();
        for link in [".git/hooks", COMMONDIR, ".git/config.worktree", WORKTREES, ".git/config"] {
            for to in [trial.path("inside"), "/etc".into(), "/nowhere".into()] {
                let _ = fs::remove_file(trial.path(link));
                symlink(to, trial.path(link)).unwrap();
                assert_eq!(trial.check(), Err(Reason::Link.with(link)));
            }
            fs::remove_file(trial.path(link)).unwrap();
        }
        fs::create_dir(trial.path(WORKTREES)).unwrap();
        symlink("/etc", trial.path(WORKTREES).join("side")).unwrap();
        assert_eq!(trial.check(), Err(Reason::Link.with(".git/worktrees/side")));
        assert!(!trial.path(".git/hooks").exists() && !trial.path(COMMONDIR).exists(), "a refused folder was changed");

        fs::remove_dir_all(trial.path(".git")).unwrap();
        symlink("inside", trial.path(".git")).unwrap();
        assert_eq!(trial.check(), Err(Reason::Link.with(".git")));
        assert_eq!(Folder::at(&trial.path("gone")).unwrap_err().reason, Reason::Folder);
        let comma = trial.0.path().join("a,b");
        fs::create_dir(&comma).unwrap();
        assert_eq!(Folder::at(&comma), Err(Reason::Characters.into()));
    }
}
