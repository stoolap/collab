//! The `collab` command of a terminal, from the desktop package. The command
//! is a link to the package's CLI, so a terminal and the desktop run one file.
//! It is at `install.sh`'s place. Only a CLI from there is replaced, and it
//! stays beside the link as a backup.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::shell_path::{self, Added, Shell};
pub use super::shell_path::{Manual, ShellPath};
use super::version::{self, Version};
use super::{files, package, paths, proc};

/// `install.sh`'s folder, below the home directory.
const FOLDER: &str = ".local/bin";
const RECORD: &str = "terminal.json";
const BACKUP: &str = "collab.before-desktop";
/// Each published CLI holds the address that its updater reads.
const MARKER: &[u8] = b"api.github.com/repos/stoolap/collab/releases";
#[cfg(target_os = "macos")]
const PROGRAM: [[u8; 4]; 2] = [[0xcf, 0xfa, 0xed, 0xfe], [0xca, 0xfe, 0xba, 0xbe]];
#[cfg(not(target_os = "macos"))]
const PROGRAM: [[u8; 4]; 1] = [*b"\x7fELF"];
const VERSION_WAIT: Duration = Duration::from_secs(3);

/// What the package did, so that it can find its link and undo it.
#[derive(Default, Deserialize, Serialize)]
struct Record {
    /// The target of the link that we wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<PathBuf>,
    /// The person chose Undo. No update or later start clears it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    undone: bool,
    /// The line in a shell's settings file that we wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path_line: Option<Added>,
    /// When the link was made or repaired, in Unix seconds. A start that
    /// finds it right does not change this: it names what the person saw.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<i64>,
    /// The line that the person must add. Never together with `path_line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    line: Option<Manual>,
    /// Fields of another part or version stay as they are.
    #[serde(flatten)]
    more: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum State {
    /// The command already ran the package's CLI.
    Ready,
    /// The link is new or repaired.
    Linked,
    /// The link replaced a standalone CLI, which is now the backup.
    TakenOver,
    /// A standalone CLI newer than the package stays.
    Newer(Version),
    /// A file that is not a known Collab CLI stays.
    Kept,
    /// The person chose Undo before.
    Undone,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Undo {
    /// The backup is the command again.
    Restored,
    /// There was no backup, so there is no command.
    Removed,
    /// Our link is not there any more. What is there and the backup stay.
    Kept,
}

/// What our link changed, for the person to read.
#[derive(Debug, PartialEq, Eq)]
pub struct Linked {
    pub since: i64,
    /// The standalone CLI that Undo puts back.
    pub backup: Option<PathBuf>,
    /// The settings file that has our PATH line.
    pub settings: Option<PathBuf>,
    /// The PATH line that we could not write.
    pub line: Option<Manual>,
}

enum Found {
    Nothing,
    Ours(PathBuf),
    Standalone((u64, u64)),
    Foreign,
}

pub struct TerminalCommand {
    home: PathBuf,
    records: PathBuf,
    bin: PathBuf,
    cli: PathBuf,
    /// The shell whose settings can get a PATH line.
    shell: Option<Shell>,
}

impl TerminalCommand {
    /// `cli` is the package's own. A terminal uses the account's home and
    /// shell, not this process's HOME and SHELL. Only macOS gets a PATH line:
    /// the Linux package puts its command in /usr/bin.
    pub fn at(cli: &Path) -> io::Result<Self> {
        let account = package::account()?;
        Self::in_home(&account.home, cli, cfg!(target_os = "macos").then_some(account.shell))
    }

    /// Use a disposable account directory in tests outside this crate.
    #[cfg(feature = "package-lock-test")]
    pub fn for_test(home: &Path, cli: &Path, shell: Option<PathBuf>) -> io::Result<Self> {
        Self::in_home(home, cli, shell)
    }

    fn in_home(home: &Path, cli: &Path, shell: Option<PathBuf>) -> io::Result<Self> {
        let shell = shell.map(|shell| Shell::new(shell, home, FOLDER));
        Ok(Self { home: home.into(), records: package::records(home), bin: home.join(FOLDER), cli: paths::canonical(cli)?, shell })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The package's own CLI.
    pub fn cli(&self) -> &Path {
        &self.cli
    }

    pub fn command(&self) -> PathBuf {
        self.bin.join("collab")
    }

    pub fn backup(&self) -> PathBuf {
        self.bin.join(BACKUP)
    }

    /// Link the command to the package, or finish an Undo that was cut short.
    /// This can read a whole CLI, start it and wait for the shell: call it off
    /// the main thread. The shell's answer comes only with a new link.
    pub fn apply(&self, stopped: &AtomicBool) -> io::Result<(State, Option<ShellPath>)> {
        self.apply_with(stopped, |cli| version(cli, VERSION_WAIT, stopped))
    }

    fn apply_with(&self, stopped: &AtomicBool, version: impl FnOnce(&Path) -> Option<Version>) -> io::Result<(State, Option<ShellPath>)> {
        let mut record = self.read()?;
        if record.undone {
            if record.link.is_some() {
                self.finish_undo(&mut record)?;
            }
            return Ok((State::Undone, None));
        }
        // The link comes last in each arm: a start cut short before it does
        // all of it again.
        let state = match self.find(&record)? {
            Found::Nothing => {
                self.remember(&mut record)?;
                let path = self.add_path(&mut record, stopped)?;
                fs::create_dir_all(&self.bin)?;
                // fails if another program made the command since
                symlink(&self.cli, self.command())?;
                return Ok((State::Linked, path));
            }
            Found::Ours(target) if target == self.cli => {
                // else a start was cut short after it repaired the link
                if record.link.as_ref() != Some(&target) {
                    self.remember(&mut record)?;
                }
                State::Ready
            }
            // The record names the old target until the link has the new one:
            // a start cut short here must still know the link as ours.
            Found::Ours(_) => {
                let path = self.add_path(&mut record, stopped)?;
                self.link_over()?;
                self.remember(&mut record)?;
                return Ok((State::Linked, path));
            }
            Found::Standalone(id) => match version(&self.command()) {
                Some(found) if found > version::current() => State::Newer(found),
                Some(_) if self.back_up(id)? => {
                    self.remember(&mut record)?;
                    let path = self.add_path(&mut record, stopped)?;
                    if file_id(&self.command()) != Some(id) {
                        return Ok((State::Kept, path));
                    }
                    self.link_over()?;
                    return Ok((State::TakenOver, path));
                }
                _ => State::Kept,
            },
            Found::Foreign if paths::canonical(&self.command()).is_ok_and(|cli| cli == self.cli) => State::Ready,
            Found::Foreign => State::Kept,
        };
        Ok((state, None))
    }

    fn add_path(&self, record: &mut Record, stopped: &AtomicBool) -> io::Result<Option<ShellPath>> {
        let Some(shell) = &self.shell else { return Ok(None) };
        let store = |line: Option<&Added>| {
            record.path_line = line.cloned();
            self.write(record)
        };
        let path = shell.add(stopped, store)?;
        let line = match &path {
            ShellPath::Manual(line) if record.path_line.is_none() => Some(line.clone()),
            _ => None,
        };
        if record.line != line {
            record.line = line;
            self.write(record)?;
        }
        Ok(Some(path))
    }

    /// What our link changed. None if the command is not our link: a person's
    /// own link to the package is not in the record.
    pub fn linked(&self) -> io::Result<Option<Linked>> {
        let record = self.read()?;
        if record.undone || !matches!(self.find(&record)?, Found::Ours(_)) {
            return Ok(None);
        }
        Ok(Some(Linked {
            since: record.since.unwrap_or_default(),
            backup: standalone(&self.backup()).map(|_| self.backup()),
            settings: record.path_line.map(|line| line.file),
            line: record.line,
        }))
    }

    /// The person takes Undo back. This is the only way to clear the choice.
    pub fn link_again(&self, stopped: &AtomicBool) -> io::Result<(State, Option<ShellPath>)> {
        let mut record = self.read()?;
        if record.undone {
            if record.link.is_some() {
                self.finish_undo(&mut record)?;
            }
            record.undone = false;
            self.write(&record)?;
        }
        self.apply(stopped)
    }

    /// Give the command back. The choice is stored first, so that the next
    /// start finishes an Undo that was cut short. The path is a settings file
    /// whose PATH line the person changed, so that it stays.
    pub fn undo(&self) -> io::Result<(Undo, Option<PathBuf>)> {
        let mut record = self.read()?;
        record.undone = true;
        self.write(&record)?;
        self.finish_undo(&mut record)
    }

    fn finish_undo(&self, record: &mut Record) -> io::Result<(Undo, Option<PathBuf>)> {
        let found = self.find(record)?;
        // A command that is not ours can need the PATH line.
        let needed = matches!(found, Found::Standalone(_) | Found::Foreign);
        let line = if needed { None } else { record.path_line.take() };
        let left = line.filter(|line| !shell_path::remove(&self.home, line).unwrap_or(false)).map(|line| line.file);
        let undo = match found {
            Found::Ours(_) if standalone(&self.backup()).is_some() => {
                fs::rename(self.backup(), self.command())?;
                Undo::Restored
            }
            Found::Ours(_) => {
                fs::remove_file(self.command())?;
                Undo::Removed
            }
            Found::Nothing | Found::Standalone(_) | Found::Foreign => Undo::Kept,
        };
        record.link = None;
        record.since = None;
        record.line = None;
        self.write(record)?;
        Ok((undo, left))
    }

    fn find(&self, record: &Record) -> io::Result<Found> {
        let command = self.command();
        let meta = match command.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Found::Nothing),
            Err(error) => return Err(error),
        };
        if meta.is_symlink() {
            let target = fs::read_link(&command)?;
            // With no record it is the person's own link, also to the package.
            let ours = record.link.as_ref().is_some_and(|link| *link == target || target == self.cli);
            return Ok(if ours { Found::Ours(target) } else { Found::Foreign });
        }
        Ok(standalone(&command).map_or(Found::Foreign, Found::Standalone))
    }

    /// Keep the CLI `id` under the backup's name too. A hard link, not a
    /// rename: a running session would take a renamed file for its own program
    /// and start the old build at /restart. False if an unknown file is there.
    fn back_up(&self, id: (u64, u64)) -> io::Result<bool> {
        let backup = self.backup();
        if file_id(&backup) == Some(id) {
            return Ok(true);
        }
        if backup.symlink_metadata().is_ok() && standalone(&backup).is_none() {
            return Ok(false);
        }
        self.put(&backup, |next| fs::hard_link(self.command(), next))?;
        Ok(file_id(&backup) == Some(id))
    }

    fn link_over(&self) -> io::Result<()> {
        self.put(&self.command(), |next| symlink(&self.cli, next))
    }

    /// Make a file under a new name, then rename it over `to`: `to` always
    /// exists, and no other file is touched.
    fn put(&self, to: &Path, make: impl FnMut(&Path) -> io::Result<()>) -> io::Result<()> {
        let next = tempfile::Builder::new().prefix(".collab.desktop-").make_in(&self.bin, make)?;
        next.into_temp_path().persist(to).map_err(|error| error.error)
    }

    fn remember(&self, record: &mut Record) -> io::Result<()> {
        record.link = Some(self.cli.clone());
        record.since = Some(chrono::Utc::now().timestamp());
        self.write(record)
    }

    fn read(&self) -> io::Result<Record> {
        let file = self.records.join(RECORD);
        let unreadable = |error: &dyn std::fmt::Display| {
            io::Error::other(format!("Could not read {}: {error}. Delete this file to set up the terminal command again.", file.display()))
        };
        match fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).map_err(|error| unreadable(&error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Record::default()),
            Err(error) => Err(unreadable(&error)),
        }
    }

    fn write(&self, record: &Record) -> io::Result<()> {
        paths::write_secret(&self.records, RECORD, record)
    }
}

fn file_id(path: &Path) -> Option<(u64, u64)> {
    files::unix_id(&path.symlink_metadata().ok()?)
}

/// The identity of a CLI that `install.sh` or an update put there: this
/// account's own program, not a link or a script, with the updater's address.
/// This reads the file and does not start it. It is not a signature check.
fn standalone(path: &Path) -> Option<(u64, u64)> {
    let mut options = File::options();
    let mut file = files::nonblocking_no_follow(options.read(true)).open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !files::is_executable_file(&meta) || !files::owned_by_euid(&meta) {
        return None;
    }
    let mut magic = [0; 4];
    file.read_exact(&mut magic).ok()?;
    if !PROGRAM.contains(&magic) || !holds(file, MARKER).ok()? {
        return None;
    }
    files::unix_id(&meta)
}

fn holds(mut from: impl Read, text: &[u8]) -> io::Result<bool> {
    let mut buf = vec![0; 1 << 20];
    let mut kept = 0;
    loop {
        let read = match from.read(&mut buf[kept..]) {
            Ok(0) => return Ok(false),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let end = kept + read;
        if buf[..end].windows(text.len()).any(|part| part == text) {
            return Ok(true);
        }
        // the text can lie across two reads
        kept = end.min(text.len() - 1);
        buf.copy_within(end - kept..end, 0);
    }
}

/// The version that a known CLI prints, as exactly `collab X.Y.Z` and a line
/// break. None if it prints anything else, does
/// not answer in `wait` or is stopped: its process group is killed then.
fn version(cli: &Path, wait: Duration, stopped: &AtomicBool) -> Option<Version> {
    let end = Instant::now() + wait;
    let cancelled = || stopped.load(Ordering::Relaxed) || Instant::now() >= end;
    let mut cmd = Command::new(cli);
    cmd.arg("--version").current_dir(cli.parent()?).stderr(Stdio::null());
    let (out, status) = proc::run_command_capped(&mut cmd, &cancelled, Duration::from_millis(5), 64).ok()??;
    let text = std::str::from_utf8(&out.kept).ok().filter(|_| status.success())?;
    let version = version::parse(text.strip_prefix("collab ")?.strip_suffix('\n')?)?;
    // the parser also takes a tag's "v", a sign and leading zeros
    let (major, minor, patch) = version;
    (text == format!("collab {major}.{minor}.{patch}\n")).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Account {
        home: tempfile::TempDir,
        terminal: TerminalCommand,
    }

    fn put(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A program file with the updater's address, and `name` to tell it apart.
    fn cli(name: &str) -> Vec<u8> {
        [&PROGRAM[0][..], name.as_bytes(), MARKER, b"/tags"].concat()
    }

    fn not_run(_: &Path) -> Option<Version> {
        panic!("a file that is not a known CLI was run")
    }

    fn same(_: &Path) -> Option<Version> {
        Some(version::current())
    }

    impl TerminalCommand {
        fn start(&self, version: impl FnOnce(&Path) -> Option<Version>) -> io::Result<State> {
            self.apply_with(&AtomicBool::new(false), version).map(|(state, _)| state)
        }
    }

    impl Account {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let package = home.path().join("Collab.app/collab");
            put(&package, b"package");
            let terminal = TerminalCommand::in_home(home.path(), &package, None).unwrap();
            // before any write: no path is the account's own
            for path in [terminal.command(), terminal.backup(), terminal.records.join(RECORD)] {
                println!("trial path {}", path.display());
                assert!(path.starts_with(std::env::temp_dir()) && path.starts_with(home.path()));
            }
            Self { home, terminal }
        }

        fn with(command: &[u8]) -> Self {
            let account = Self::new();
            put(&account.terminal.command(), command);
            account
        }

        /// The same account after the person moved the app.
        fn moved(&self) -> TerminalCommand {
            let to = self.home.path().join("Moved.app");
            fs::rename(self.home.path().join("Collab.app"), &to).unwrap();
            TerminalCommand::in_home(self.home.path(), &to.join("collab"), None).unwrap()
        }

        fn files(&self) -> Vec<String> {
            let mut names: Vec<_> = fs::read_dir(&self.terminal.bin).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
            names.sort();
            names
        }
    }

    fn runs_package(terminal: &TerminalCommand) -> bool {
        fs::read_link(terminal.command()).unwrap() == terminal.cli && fs::read(terminal.command()).unwrap() == b"package"
    }

    #[test]
    fn a_clean_account_gets_a_link_and_undo_removes_it_for_good() {
        let account = Account::new();
        let terminal = &account.terminal;
        assert_eq!(terminal.start(not_run).unwrap(), State::Linked);
        assert!(runs_package(terminal));
        assert_eq!(terminal.start(not_run).unwrap(), State::Ready);
        assert_eq!(account.files(), ["collab"]);

        assert_eq!(terminal.undo().unwrap().0, Undo::Removed);
        assert_eq!(terminal.start(not_run).unwrap(), State::Undone);
        assert_eq!(account.moved().start(not_run).unwrap(), State::Undone, "another package place asks again");
        assert!(account.files().is_empty());
    }

    #[test]
    fn a_link_to_a_moved_app_is_repaired() {
        let account = Account::new();
        account.terminal.start(not_run).unwrap();
        let moved = account.moved();
        assert!(fs::metadata(moved.command()).is_err());
        assert_eq!(moved.start(not_run).unwrap(), State::Linked);
        assert!(runs_package(&moved));
        assert_eq!(moved.read().unwrap().link.unwrap(), moved.cli);
    }

    #[test]
    fn a_standalone_cli_is_replaced_with_a_backup_and_undo_restores_it() {
        let account = Account::with(&cli("old"));
        let terminal = &account.terminal;
        let id = file_id(&terminal.command());
        assert_eq!(terminal.start(same).unwrap(), State::TakenOver);
        assert!(runs_package(terminal));
        assert_eq!(file_id(&terminal.backup()), id);
        assert_eq!(account.files(), ["collab", BACKUP]);

        assert_eq!(terminal.undo().unwrap().0, Undo::Restored);
        assert_eq!(file_id(&terminal.command()), id);
        assert_eq!(account.files(), ["collab"]);
        assert_eq!(terminal.start(not_run).unwrap(), State::Undone);
    }

    #[test]
    fn a_newer_or_silent_standalone_cli_stays() {
        let (major, minor, patch) = version::current();
        let newer = (major, minor, patch + 1);
        for (answer, state) in [(Some(newer), State::Newer(newer)), (None, State::Kept)] {
            let account = Account::with(&cli("other"));
            assert_eq!(account.terminal.start(|_| answer).unwrap(), state);
            assert_eq!(fs::read(account.terminal.command()).unwrap(), cli("other"));
            assert_eq!(account.files(), ["collab"]);
        }
    }

    #[test]
    fn a_file_that_is_not_a_known_cli_is_neither_run_nor_changed() {
        let script = [b"#!/bin/sh\n# ", MARKER].concat();
        let program = [&PROGRAM[0][..], b"another program"].concat();
        for foreign in [&script[..], &program, b"#!/bin/sh\necho mine\n", b""] {
            let account = Account::with(foreign);
            let terminal = &account.terminal;
            let id = file_id(&terminal.command());
            assert_eq!(terminal.start(not_run).unwrap(), State::Kept);
            assert_eq!(terminal.undo().unwrap().0, Undo::Kept);
            assert_eq!((file_id(&terminal.command()), fs::read(terminal.command()).unwrap()), (id, foreign.to_vec()));
            assert_eq!(account.files(), ["collab"]);
        }
        let account = Account::with(&cli("not executable"));
        fs::set_permissions(account.terminal.command(), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(account.terminal.start(not_run).unwrap(), State::Kept);
    }

    #[test]
    fn the_persons_own_link_stays() {
        let account = Account::new();
        let terminal = &account.terminal;
        let own = account.home.path().join("build/collab");
        put(&own, &cli("own build"));
        fs::create_dir_all(&terminal.bin).unwrap();
        symlink(&own, terminal.command()).unwrap();
        assert_eq!(terminal.start(not_run).unwrap(), State::Kept);
        assert_eq!(terminal.undo().unwrap().0, Undo::Kept);
        assert_eq!(fs::read_link(terminal.command()).unwrap(), own);
    }

    #[test]
    fn the_persons_own_link_to_the_package_gets_no_record_undo_or_repair() {
        let account = Account::new();
        let terminal = &account.terminal;
        fs::create_dir_all(&terminal.bin).unwrap();
        symlink(&terminal.cli, terminal.command()).unwrap();
        assert_eq!(terminal.start(not_run).unwrap(), State::Ready);
        assert_eq!(terminal.linked().unwrap(), None);
        assert!(!terminal.records.join(RECORD).exists());
        let moved = account.moved();
        assert_eq!(moved.start(not_run).unwrap(), State::Kept);
        assert_eq!(moved.undo().unwrap().0, Undo::Kept);
        assert_eq!(fs::read_link(moved.command()).unwrap(), terminal.cli);
    }

    #[test]
    fn only_a_new_or_repaired_link_changes_its_time() {
        let account = Account::with(&cli("old"));
        let terminal = &account.terminal;
        terminal.start(same).unwrap();
        let linked = terminal.linked().unwrap().unwrap();
        assert!(linked.since > 0);
        assert_eq!((linked.backup, linked.settings, linked.line), (Some(terminal.backup()), None, None));

        let long_ago = |terminal: &TerminalCommand| {
            let mut record = terminal.read().unwrap();
            record.since = Some(5);
            terminal.write(&record).unwrap();
            file_id(&terminal.records.join(RECORD))
        };
        let file = long_ago(terminal);
        assert_eq!(terminal.start(not_run).unwrap(), State::Ready);
        assert_eq!(file_id(&terminal.records.join(RECORD)), file, "a start with nothing to do wrote the record");
        assert_eq!(terminal.linked().unwrap().unwrap().since, 5);
        let moved = account.moved();
        moved.start(not_run).unwrap();
        assert!(moved.linked().unwrap().unwrap().since > 5);
        // the repaired link is there, but its record is not
        let mut record = moved.read().unwrap();
        record.link = Some(terminal.cli.clone());
        moved.write(&record).unwrap();
        long_ago(&moved);
        assert_eq!(moved.start(not_run).unwrap(), State::Ready);
        assert!(moved.linked().unwrap().unwrap().since > 5);
    }

    #[test]
    fn only_the_person_takes_undo_back() {
        let account = Account::with(&cli("old"));
        let terminal = &account.terminal;
        let stopped = AtomicBool::new(false);
        terminal.start(same).unwrap();
        terminal.undo().unwrap();
        assert_eq!(terminal.linked().unwrap(), None);
        // the restored CLI is no program here, so it stays
        assert_eq!(terminal.link_again(&stopped).unwrap(), (State::Kept, None));
        fs::remove_file(terminal.command()).unwrap();
        assert_eq!(terminal.start(not_run).unwrap(), State::Linked);
        terminal.undo().unwrap();
        assert_eq!(terminal.link_again(&stopped).unwrap(), (State::Linked, None));
        assert!(terminal.linked().unwrap().is_some());
    }

    #[test]
    fn undo_leaves_a_cli_that_replaced_the_link_and_its_backup() {
        let account = Account::with(&cli("old"));
        let terminal = &account.terminal;
        terminal.start(same).unwrap();
        fs::remove_file(terminal.command()).unwrap();
        put(&terminal.command(), &cli("installed again"));
        assert_eq!(terminal.undo().unwrap().0, Undo::Kept);
        assert_eq!(fs::read(terminal.command()).unwrap(), cli("installed again"));
        assert_eq!(fs::read(terminal.backup()).unwrap(), cli("old"));
    }

    #[test]
    fn a_replaced_link_is_repaired_and_only_a_known_backup_is_replaced() {
        for (backup, state) in [(cli("old"), State::TakenOver), (b"notes".to_vec(), State::Kept)] {
            let account = Account::with(&cli("installed again"));
            let terminal = &account.terminal;
            put(&terminal.backup(), &backup);
            let taken = state == State::TakenOver;
            assert_eq!(terminal.start(same).unwrap(), state);
            assert_eq!(terminal.command().is_symlink(), taken);
            assert_eq!(fs::read(terminal.backup()).unwrap(), if taken { cli("installed again") } else { backup });
        }
    }

    #[test]
    fn a_start_cut_short_is_finished_by_the_next_one() {
        // the record and the backup are there, the link is not
        let account = Account::with(&cli("old"));
        let terminal = &account.terminal;
        terminal.remember(&mut Record::default()).unwrap();
        fs::hard_link(terminal.command(), terminal.backup()).unwrap();
        assert_eq!(terminal.start(same).unwrap(), State::TakenOver);
        assert_eq!(account.files(), ["collab", BACKUP]);

        // only the choice to undo is stored
        let mut record = terminal.read().unwrap();
        record.undone = true;
        terminal.write(&record).unwrap();
        assert_eq!(terminal.start(not_run).unwrap(), State::Undone);
        assert_eq!(fs::read(terminal.command()).unwrap(), cli("old"));
        assert_eq!(account.files(), ["collab"]);
    }

    #[test]
    fn undo_after_the_person_deleted_the_link_leaves_the_backup() {
        for cut_short in [false, true] {
            let account = Account::with(&cli("old"));
            let terminal = &account.terminal;
            terminal.start(same).unwrap();
            fs::remove_file(terminal.command()).unwrap();
            if cut_short {
                let mut record = terminal.read().unwrap();
                record.undone = true;
                terminal.write(&record).unwrap();
            } else {
                assert_eq!(terminal.undo().unwrap(), (Undo::Kept, None));
            }
            assert_eq!(terminal.start(not_run).unwrap(), State::Undone);
            assert_eq!(account.files(), [BACKUP]);
            assert_eq!(fs::read(terminal.backup()).unwrap(), cli("old"));
        }
    }

    #[test]
    fn a_takeover_touches_no_other_file_in_the_folder() {
        let account = Account::with(&cli("old"));
        let terminal = &account.terminal;
        put(&terminal.backup(), &cli("older"));
        put(&terminal.bin.join(".collab.desktop-next"), b"my notes");
        symlink("elsewhere", terminal.bin.join(".collab.desktop-link")).unwrap();
        terminal.start(same).unwrap();
        terminal.undo().unwrap();
        assert_eq!(account.files(), [".collab.desktop-link", ".collab.desktop-next", "collab"]);
        assert_eq!(fs::read(terminal.bin.join(".collab.desktop-next")).unwrap(), b"my notes");
        assert_eq!(fs::read_link(terminal.bin.join(".collab.desktop-link")).unwrap(), Path::new("elsewhere"));
    }

    #[test]
    fn a_damaged_record_changes_nothing_and_unknown_fields_stay() {
        let account = Account::with(&cli("old"));
        let terminal = &account.terminal;
        let file = terminal.records.join(RECORD);
        put(&file, b"{");
        for error in [terminal.start(not_run).unwrap_err(), terminal.undo().unwrap_err()] {
            assert!(error.to_string().contains(&*file.to_string_lossy()), "{error}");
        }
        assert_eq!(fs::read(terminal.command()).unwrap(), cli("old"));
        assert_eq!(fs::read(&file).unwrap(), b"{");

        put(&file, br#"{"user_path": {"written": "a"}}"#);
        terminal.start(same).unwrap();
        terminal.undo().unwrap();
        let record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(record, serde_json::json!({"undone": true, "user_path": {"written": "a"}}));
    }

    /// The shell comes from the account and answers through its real settings.
    #[test]
    fn a_new_link_brings_the_path_line_and_undo_takes_both() {
        let Some(zsh) = ["/bin/zsh", "/usr/bin/zsh"].map(PathBuf::from).into_iter().find(|zsh| zsh.exists()) else { return };
        let account = Account::new();
        let rc = account.home.path().join(".zshrc");
        fs::write(&rc, "# mine\n").unwrap();
        let go = AtomicBool::new(false);
        let mut terminal = TerminalCommand::in_home(account.home.path(), &account.terminal.cli, Some(zsh)).unwrap();
        assert_eq!(terminal.apply(&go).unwrap(), (State::Linked, Some(ShellPath::Added(rc.clone()))));
        assert_eq!(terminal.apply(&go).unwrap(), (State::Ready, None), "a start with nothing to do asks the shell");
        // a repaired link finds the line
        fs::remove_file(terminal.command()).unwrap();
        assert_eq!(terminal.apply(&go).unwrap(), (State::Linked, Some(ShellPath::Found)));
        assert_eq!(terminal.undo().unwrap(), (Undo::Removed, None));
        assert_eq!(fs::read_to_string(&rc).unwrap(), "# mine\n");
        assert_eq!(terminal.apply(&go).unwrap(), (State::Undone, None));

        // Undo leaves the line that a new standalone CLI needs, and names a changed one
        fs::remove_file(terminal.records.join(RECORD)).unwrap();
        terminal.apply(&go).unwrap();
        let text = fs::read_to_string(&rc).unwrap();
        fs::remove_file(terminal.command()).unwrap();
        put(&terminal.command(), &cli("installed again"));
        assert_eq!(terminal.undo().unwrap(), (Undo::Kept, None));
        assert_eq!(fs::read_to_string(&rc).unwrap(), text);
        fs::remove_file(terminal.command()).unwrap();
        fs::write(&rc, text.replace("$HOME", "~")).unwrap();
        assert_eq!(terminal.undo().unwrap(), (Undo::Kept, Some(rc)));

        // a shell that we do not know
        fs::remove_file(terminal.records.join(RECORD)).unwrap();
        terminal.shell = Some(Shell::new("/bin/tcsh".into(), account.home.path(), FOLDER));
        assert!(matches!(terminal.apply(&go).unwrap(), (State::Linked, Some(ShellPath::Manual(_)))));
        let linked = terminal.linked().unwrap().unwrap();
        assert!(linked.line.is_some() && linked.settings.is_none());
        terminal.undo().unwrap();
        let record = terminal.read().unwrap();
        assert!(record.line.is_none() && record.since.is_none());
    }

    #[test]
    fn the_address_is_found_across_two_reads() {
        let text = |before: usize| [vec![b'x'; before], MARKER.to_vec()].concat();
        for before in [0, (1 << 20) - 10, (1 << 20) + 5] {
            assert!(holds(&text(before)[..], MARKER).unwrap());
            assert!(!holds(&text(before)[..before + MARKER.len() - 1], MARKER).unwrap());
        }
    }

    #[test]
    fn only_an_exact_version_in_time_counts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cli");
        let answer = |body: &str, wait| {
            put(&file, format!("#!/bin/sh\n{body}\n").as_bytes());
            version(&file, wait, &AtomicBool::new(false))
        };
        assert_eq!(answer("[ \"$*\" = --version ] && echo collab 0.8.12", VERSION_WAIT), Some((0, 8, 12)));
        for text in ["collab 0.8.12 extra", "0.8.12", "collab v0.8.12", "collab +0.8.12", "collab 0.08.12", "collab  0.8.12", "collab 0.8"] {
            assert_eq!(answer(&format!("echo '{text}'"), VERSION_WAIT), None, "{text}");
        }
        for body in ["echo collab 0.8.12; echo more", "echo collab 0.8.12; exit 1", "printf 'collab 0.8.12'", "yes | head -c 100000"] {
            assert_eq!(answer(body, VERSION_WAIT), None, "{body}");
        }
        let start = Instant::now();
        assert_eq!(answer("sleep 60", Duration::from_millis(200)), None);
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    /// `paths::exe` reads this name and takes " (deleted)" off, so /restart
    /// starts the package. A backup by rename would name the backup here.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_running_old_cli_names_the_command_as_its_program() {
        let shell = [fs::read("/bin/sh").unwrap(), MARKER.to_vec()].concat();
        let account = Account::with(&shell);
        let terminal = &account.terminal;
        let mut old = Command::new(terminal.command()).args(["-c", "read line"]).stdin(Stdio::piped()).spawn().unwrap();
        let state = terminal.start(same);
        let name = fs::read_link(format!("/proc/{}/exe", old.id()));
        old.kill().unwrap();
        old.wait().unwrap();
        assert_eq!(state.unwrap(), State::TakenOver);
        assert_eq!(name.unwrap().to_str().unwrap(), format!("{} (deleted)", terminal.command().display()));
        assert!(runs_package(terminal));
    }
}
