//! One line in the settings file of the account's shell, so that a new
//! terminal finds the folder of the `collab` command. macOS terminals do not
//! have `~/.local/bin` on PATH by themselves.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{files, paths, search_path};

/// A test starts real shells, also on a loaded machine.
const TEST_WAIT: Duration = Duration::from_secs(30);
const ASK_WAIT: Duration = if cfg!(test) { TEST_WAIT } else { Duration::from_secs(3) };
/// Ends our line, so that the person knows where it comes from.
const SIGN: &str = "# added by Collab";

/// What `add` wrote. It is stored before the write.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct Added {
    pub file: PathBuf,
    /// All the text, with the line break before it if the file had none.
    added: String,
    /// The file did not exist.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    created: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ShellPath {
    /// A new terminal finds the folder already. Nothing was written.
    Found,
    /// This file has the line now.
    Added(PathBuf),
    /// Nothing was written. The person can add this.
    Manual(Manual),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Manual {
    /// The line to add, or the folder alone if we do not know the shell's
    /// syntax.
    pub text: String,
    /// The settings file that needs it, if we know the shell and it answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
}

impl Manual {
    pub fn is_folder(&self) -> bool {
        Path::new(&self.text).is_absolute()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Zsh,
    Bash,
    Fish,
    Other,
}

pub(super) struct Shell {
    program: PathBuf,
    kind: Kind,
    home: PathBuf,
    /// The folder's name below the home directory.
    folder: &'static str,
    wait: Duration,
}

impl Shell {
    pub fn new(program: PathBuf, home: &Path, folder: &'static str) -> Self {
        let kind = match program.file_name().and_then(|name| name.to_str()) {
            Some("zsh") => Kind::Zsh,
            Some("bash") => Kind::Bash,
            Some("fish") => Kind::Fish,
            _ => Kind::Other,
        };
        Self { program, kind, home: home.into(), folder, wait: ASK_WAIT }
    }

    /// For a test of another crate: `cfg!(test)` is false here then.
    #[cfg(feature = "package-lock-test")]
    pub fn for_test(self) -> Self {
        Self { wait: TEST_WAIT, ..self }
    }

    /// Make a new terminal find the folder. `store` keeps what to undo. An
    /// error if it is stopped: then nothing stays written.
    pub fn add(&self, stopped: &AtomicBool, mut store: impl FnMut(Option<&Added>) -> io::Result<()>) -> io::Result<ShellPath> {
        let manual = |file| {
            if stopped.load(Ordering::Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            Ok(ShellPath::Manual(Manual { text: self.line(), file }))
        };
        let Some((found, settings)) = self.ask(stopped) else { return manual(None) };
        if found {
            return Ok(ShellPath::Found);
        }
        let Some(file) = self.file(&settings) else { return manual(None) };
        let Some(added) = self.allows(&file).then(|| self.prepare(file.clone())).flatten() else { return manual(Some(file)) };
        store(Some(&added))?;
        let written = append(&added).is_ok();
        // The answer after the write counts: a settings file can end early
        // or set PATH again.
        if written && self.ask(stopped).is_some_and(|(found, _)| found) {
            return Ok(ShellPath::Added(added.file));
        }
        if !written || remove(&self.home, &added)? {
            store(None)?;
        }
        manual(Some(added.file))
    }

    /// What finds the folder. No file gets the text of an unknown shell.
    fn line(&self) -> String {
        match self.kind {
            Kind::Fish => format!("set -gx PATH \"$HOME/{}\" $PATH {SIGN}", self.folder),
            Kind::Zsh | Kind::Bash => format!("export PATH=\"$HOME/{}:$PATH\" {SIGN}", self.folder),
            Kind::Other => self.home.join(self.folder).to_string_lossy().into_owned(),
        }
    }

    /// Whether a new terminal's shell has the folder on PATH, and the shell's
    /// own settings folder. None if it does not answer: it can wait for a
    /// person, start another program or fail.
    fn ask(&self, stopped: &AtomicBool) -> Option<(bool, PathBuf)> {
        let settings = match self.kind {
            Kind::Zsh => "${ZDOTDIR:-$HOME}",
            Kind::Bash => "$HOME",
            Kind::Fish => "$__fish_config_dir",
            Kind::Other => return None,
        };
        let mut cmd = Command::new(&self.program);
        // The app's own PATH can hold the folder already, so a terminal's
        // first PATH stands in for it.
        cmd.env_clear().env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin").env("HOME", &self.home).env("SHELL", &self.program).env("TERM", "xterm-256color");
        for name in ["USER", "LOGNAME", "LANG", "TMPDIR"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        cmd.args(["-l", "-i"]).current_dir(&self.home);
        let answer = search_path::ask(&mut cmd, &[settings, "$PATH"], self.wait, stopped)?;
        let [settings, path] = answer.try_into().ok()?;
        let folder = self.home.join(self.folder);
        Some((std::env::split_paths(&path).any(|dir| dir == folder), settings.into()))
    }

    /// The file that each new terminal reads. A login bash reads only the
    /// first of its three files.
    fn file(&self, settings: &Path) -> Option<PathBuf> {
        let file = match self.kind {
            Kind::Zsh => settings.join(".zshrc"),
            Kind::Bash => {
                let files = [".bash_profile", ".bash_login", ".profile"].map(|name| settings.join(name));
                files.iter().find(|file| file.symlink_metadata().is_ok()).unwrap_or(&files[0]).clone()
            }
            Kind::Fish => settings.join("conf.d").join("collab.fish"),
            Kind::Other => return None,
        };
        file.is_absolute().then_some(file)
    }

    /// Whether we write to it: a regular file below the home directory, or a
    /// new one there.
    fn allows(&self, file: &Path) -> bool {
        match file.symlink_metadata() {
            Ok(_) => regular_file(&self.home, file).is_some(),
            Err(_) => file.ancestors().skip(1).find_map(|dir| paths::canonical(dir).ok()).is_some_and(|dir| is_below(&self.home, &dir)),
        }
    }

    fn prepare(&self, file: PathBuf) -> Option<Added> {
        let old = match fs::read(&file) {
            Ok(old) => Some(old),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        let open_line = old.as_ref().is_some_and(|old| !old.is_empty() && !old.ends_with(b"\n"));
        let added = format!("{}{}\n", if open_line { "\n" } else { "" }, self.line());
        Some(Added { file, added, created: old.is_none() })
    }
}

fn append(line: &Added) -> io::Result<()> {
    if line.created
        && let Some(dir) = line.file.parent()
    {
        fs::create_dir_all(dir)?;
    }
    // One write at the end keeps the file, its mode and a link to it.
    OpenOptions::new().append(true).create_new(line.created).open(&line.file)?.write_all(line.added.as_bytes())
}

fn is_below(home: &Path, real: &Path) -> bool {
    paths::canonical(home).is_ok_and(|home| real.starts_with(home))
}

/// The file itself, through its links, if it is a regular file below the
/// home directory. No other file is read or written.
fn regular_file(home: &Path, file: &Path) -> Option<PathBuf> {
    paths::canonical(file).ok().filter(|real| real.is_file() && is_below(home, real))
}

/// Take our line out. False if the person changed it, or if the file is not
/// one that we write to any more: then it stays as it is.
pub(super) fn remove(home: &Path, line: &Added) -> io::Result<bool> {
    if line.file.symlink_metadata().is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        return Ok(true);
    }
    let Some(real) = regular_file(home, &line.file) else { return Ok(false) };
    let mut options = OpenOptions::new();
    let mut file = files::nonblocking_no_follow(options.read(true).write(true)).open(&real)?;
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    // Only a whole line counts: with "# " before it, it is the person's.
    let ours = line.added.trim_start_matches('\n').as_bytes();
    let mut places = Vec::new();
    let mut signed = false;
    let mut at = 0;
    for row in text.split_inclusive(|&byte| byte == b'\n') {
        if row == ours {
            places.push(at);
        }
        signed |= row.windows(SIGN.len()).any(|part| part == SIGN.as_bytes());
        at += row.len();
    }
    let [mut start] = places[..] else { return Ok(places.is_empty() && !signed) };
    let after = &text[start + ours.len()..];
    // The line break before our line ends the line above it now, if the
    // person wrote more below. Else the old file had none.
    if after.is_empty() && start > 0 && line.added.starts_with('\n') {
        start -= 1;
    }
    if line.created && text.len() == ours.len() && !line.file.is_symlink() {
        fs::remove_file(real)?;
        return Ok(true);
    }
    file.seek(SeekFrom::Start(start as u64))?;
    file.write_all(after)?;
    file.set_len((start + after.len()) as u64)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::super::proc;
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::process::Stdio;

    const FOLDER: &str = ".local/bin";

    /// The real shells on this machine. FISH names one that is not installed.
    fn shells() -> Vec<PathBuf> {
        let named = std::env::var_os("COLLAB_TEST_FISH").map(PathBuf::from);
        let fish = ["/opt/homebrew/bin/fish", "/usr/local/bin/fish", "/usr/bin/fish"].map(PathBuf::from);
        let one = |names: &[&str]| names.iter().map(PathBuf::from).find(|shell| shell.exists());
        [one(&["/bin/zsh", "/usr/bin/zsh"]), one(&["/bin/bash", "/usr/bin/bash"]), named.or_else(|| fish.into_iter().find(|shell| shell.exists()))]
            .into_iter()
            .flatten()
            .collect()
    }

    /// `store` comes before each write: print the resolved file there and
    /// refuse one that is not in a temporary folder.
    fn add(shell: &Shell) -> (ShellPath, Option<Added>) {
        let mut stored = None;
        let trial = paths::canonical(&std::env::temp_dir()).unwrap();
        assert!(is_below(&trial, &paths::canonical(&shell.home).unwrap()));
        let result = shell.add(&AtomicBool::new(false), |line| {
            if let Some(line) = line {
                let real = line.file.ancestors().find_map(|path| paths::canonical(path).ok()).unwrap();
                println!("{} writes {} (resolved: {})", shell.program.display(), line.file.display(), real.display());
                assert!(is_below(&shell.home, &real));
            }
            stored = line.cloned();
            Ok(())
        });
        (result.unwrap(), stored)
    }

    fn manual(shell: &Shell, file: Option<&PathBuf>) -> ShellPath {
        ShellPath::Manual(Manual { text: shell.line(), file: file.cloned() })
    }

    /// A program with a shell's name that does what `body` says.
    fn fake(dir: &Path, body: &str) -> PathBuf {
        let file = dir.join("zsh");
        fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        file
    }

    fn settings(program: &Path) -> &'static str {
        match program.file_name().unwrap().to_str().unwrap() {
            "zsh" => ".zshrc",
            "bash" => ".bash_profile",
            _ => ".config/fish/conf.d/collab.fish",
        }
    }

    #[test]
    fn a_new_terminal_finds_the_folder_and_the_line_comes_once() {
        for program in shells() {
            let home = tempfile::tempdir().unwrap();
            let shell = Shell::new(program.clone(), home.path(), FOLDER);
            let file = home.path().join(settings(&program));
            let (result, stored) = add(&shell);
            assert_eq!(result, ShellPath::Added(file.clone()), "{program:?}");
            let text = fs::read_to_string(&file).unwrap();
            assert_eq!(text, format!("{}\n", shell.line()));
            // the shell finds a program there
            let bin = home.path().join(FOLDER);
            fs::create_dir_all(&bin).unwrap();
            fs::write(bin.join("collab"), "#!/bin/sh\necho trial\n").unwrap();
            fs::set_permissions(bin.join("collab"), fs::Permissions::from_mode(0o755)).unwrap();
            // started as `ask` starts it: an interactive shell can stop at the
            // terminal of the person who runs the tests
            let mut cmd = Command::new(&program);
            cmd.env("HOME", home.path()).env("PATH", "/usr/bin:/bin").args(["-l", "-i", "-c", "collab"]).stderr(Stdio::null());
            let (out, _) = proc::run_command(&mut cmd, &|| false).unwrap().unwrap();
            assert_eq!(String::from_utf8_lossy(&out), "trial\n", "{program:?}");

            assert_eq!(add(&shell), (ShellPath::Found, None), "{program:?}");
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
            assert!(remove(home.path(), &stored.unwrap()).unwrap());
            assert!(!file.exists(), "{program:?}");
        }
    }

    /// An interactive shell in the session of collab's terminal stops there,
    /// and the question gets no answer.
    #[test]
    fn the_shell_answers_a_collab_in_a_terminal_too() {
        proc::tests::in_a_terminal("platform::shell_path::tests::a_new_terminal_finds_the_folder_and_the_line_comes_once");
    }

    #[test]
    fn undo_gives_the_old_file_back_byte_for_byte() {
        for program in shells() {
            for old in ["# mine\nalias x=ls\n", "# no line break at the end", ""] {
                let home = tempfile::tempdir().unwrap();
                let file = home.path().join(settings(&program));
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(&file, old).unwrap();
                fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
                let (result, stored) = add(&Shell::new(program.clone(), home.path(), FOLDER));
                assert_eq!(result, ShellPath::Added(file.clone()), "{program:?} {old:?}");
                assert!(remove(home.path(), stored.as_ref().unwrap()).unwrap());
                assert_eq!(fs::read_to_string(&file).unwrap(), old);
                assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
            }
        }
    }

    #[test]
    fn bash_gets_the_line_in_the_first_login_file_that_exists() {
        let Some(bash) = shells().into_iter().find(|shell| shell.ends_with("bash")) else { return };
        let home = tempfile::tempdir().unwrap();
        for name in [".profile", ".bash_login"] {
            fs::write(home.path().join(name), "# mine\n").unwrap();
            let (result, stored) = add(&Shell::new(bash.clone(), home.path(), FOLDER));
            assert_eq!(result, ShellPath::Added(home.path().join(name)));
            remove(home.path(), &stored.unwrap()).unwrap();
        }
    }

    #[test]
    fn zsh_gets_the_line_where_it_reads_its_settings() {
        let Some(zsh) = shells().into_iter().find(|shell| shell.ends_with("zsh")) else { return };
        let home = tempfile::tempdir().unwrap();
        let shell = Shell::new(zsh, home.path(), FOLDER);
        fs::create_dir(home.path().join("zsh")).unwrap();
        fs::write(home.path().join(".zshenv"), "ZDOTDIR=$HOME/zsh\n").unwrap();
        let (result, stored) = add(&shell);
        assert_eq!(result, ShellPath::Added(home.path().join("zsh/.zshrc")));
        remove(home.path(), &stored.unwrap()).unwrap();

        // outside the home directory
        let other = tempfile::tempdir().unwrap();
        fs::write(home.path().join(".zshenv"), format!("ZDOTDIR={}\n", other.path().display())).unwrap();
        let file = other.path().join(".zshrc");
        assert_eq!(add(&shell), (manual(&shell, Some(&file)), None));
        assert!(!file.exists());
    }

    #[test]
    fn a_linked_settings_file_stays_a_link() {
        for program in shells() {
            let home = tempfile::tempdir().unwrap();
            let shell = Shell::new(program.clone(), home.path(), FOLDER);
            let file = home.path().join(settings(&program));
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            let real = home.path().join("dotfiles");
            fs::write(&real, "# mine\n").unwrap();
            symlink(&real, &file).unwrap();
            let (result, stored) = add(&shell);
            assert_eq!(result, ShellPath::Added(file.clone()), "{program:?}");
            assert!(file.is_symlink());
            assert!(remove(home.path(), &stored.unwrap()).unwrap());
            assert!(file.is_symlink());
            assert_eq!(fs::read_to_string(&real).unwrap(), "# mine\n");

            // a link that leaves the home directory is not followed
            let other = tempfile::NamedTempFile::new().unwrap();
            fs::remove_file(&file).unwrap();
            symlink(other.path(), &file).unwrap();
            assert_eq!(add(&shell), (manual(&shell, Some(&file)), None), "{program:?}");
            assert_eq!(other.path().metadata().unwrap().len(), 0);
        }
    }

    #[test]
    fn a_line_that_does_not_help_or_cannot_be_written_is_shown_instead() {
        let Some(bash) = shells().into_iter().find(|shell| shell.ends_with("bash")) else { return };
        for (old, mode) in [("return\n", 0o644), ("exec true\n", 0o644), ("# mine\n", 0o444)] {
            let home = tempfile::tempdir().unwrap();
            let file = home.path().join(".bash_profile");
            fs::write(&file, old).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            let shell = Shell::new(bash.clone(), home.path(), FOLDER);
            // root can write a read-only file
            if mode == 0o444 && OpenOptions::new().append(true).open(&file).is_ok() {
                continue;
            }
            let (result, _) = add(&shell);
            let ends_early = old == "exec true\n";
            assert_eq!(result, manual(&shell, (!ends_early).then_some(&file)), "{old:?}");
            assert_eq!(fs::read_to_string(&file).unwrap(), old);
        }
        let home = tempfile::tempdir().unwrap();
        let shell = Shell::new("/bin/tcsh".into(), home.path(), FOLDER);
        let folder = Manual { text: home.path().join(FOLDER).to_str().unwrap().into(), file: None };
        assert!(folder.is_folder());
        assert_eq!(add(&shell), (ShellPath::Manual(folder), None));
        for (name, line) in [
            ("zsh", "export PATH=\"$HOME/.local/bin:$PATH\""),
            ("bash", "export PATH=\"$HOME/.local/bin:$PATH\""),
            ("fish", "set -gx PATH \"$HOME/.local/bin\" $PATH"),
        ] {
            let text = Shell::new(name.into(), home.path(), FOLDER).line();
            assert_eq!(text, format!("{line} # added by Collab"));
            assert!(!Manual { text, file: None }.is_folder());
        }
    }

    #[test]
    fn undo_leaves_a_line_that_the_person_changed_or_copied() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rc");
        let added = format!("export PATH=\"$HOME/x:$PATH\" {SIGN}\n");
        let line = Added { file: file.clone(), added: added.clone(), created: false };
        for (text, left, removed) in [
            (format!("a\n{added}b\n"), "a\nb\n".to_owned(), true),
            ("a\n".to_owned(), "a\n".to_owned(), true),
            (added.replace("/x", "/y"), added.replace("/x", "/y"), false),
            (added.repeat(2), added.repeat(2), false),
            (format!("a\n# {added}b\n"), format!("a\n# {added}b\n"), false),
            (format!("a\n  {added}"), format!("a\n  {added}"), false),
        ] {
            fs::write(&file, &text).unwrap();
            assert_eq!(remove(dir.path(), &line).unwrap(), removed, "{text:?}");
            assert_eq!(fs::read_to_string(&file).unwrap(), left);
        }
        // a file that we made stays when the person used it too
        fs::write(&file, format!("{added}mine\n")).unwrap();
        assert!(remove(dir.path(), &Added { created: true, ..line.clone() }).unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), "mine\n");
        // a damaged record
        for added in ["", "\n"] {
            remove(dir.path(), &Added { added: added.into(), ..line.clone() }).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), "mine\n");
        }
    }

    #[test]
    fn undo_keeps_the_line_break_that_later_text_needs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rc");
        fs::write(&file, "# mine").unwrap();
        let line = Shell::new("/bin/zsh".into(), dir.path(), FOLDER).prepare(file.clone()).unwrap();
        for (more, left) in [("", "# mine"), ("alias x=ls\n", "# mine\nalias x=ls\n")] {
            fs::write(&file, "# mine").unwrap();
            append(&line).unwrap();
            OpenOptions::new().append(true).open(&file).unwrap().write_all(more.as_bytes()).unwrap();
            assert!(remove(dir.path(), &line).unwrap());
            assert_eq!(fs::read_to_string(&file).unwrap(), left);
        }
    }

    #[test]
    fn undo_checks_again_where_the_file_leads() {
        let [home, other] = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let file = home.path().join(".zshrc");
        let [inside, outside] = [home.path().join("dotfiles"), other.path().join("dotfiles")];
        fs::write(&inside, "# mine\n").unwrap();
        symlink(&inside, &file).unwrap();
        let line = Shell::new("/bin/zsh".into(), home.path(), FOLDER).prepare(file.clone()).unwrap();
        append(&line).unwrap();
        fs::copy(&inside, &outside).unwrap();
        let text = fs::read_to_string(&inside).unwrap();
        fs::remove_file(&file).unwrap();
        symlink(&outside, &file).unwrap();
        assert!(!remove(home.path(), &line).unwrap());
        assert_eq!([&inside, &outside].map(|file| fs::read_to_string(file).unwrap()), [&text[..]; 2]);
        // not a file any more
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(!remove(home.path(), &line).unwrap());
        fs::remove_dir(&file).unwrap();
        assert!(remove(home.path(), &line).unwrap(), "a deleted file has no line");
    }

    #[test]
    fn a_shell_that_waits_or_is_stopped_gets_no_line() {
        let home = tempfile::tempdir().unwrap();
        let never = |line: Option<&Added>| panic!("{line:?} was stored");
        let mut shell = Shell::new(fake(home.path(), "sleep 60"), home.path(), FOLDER);
        shell.wait = Duration::from_millis(200);
        assert_eq!(shell.add(&AtomicBool::new(false), never).unwrap(), manual(&shell, None));

        shell.wait = Duration::from_secs(60);
        let stopped = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let run = scope.spawn(|| shell.add(&stopped, never));
            std::thread::sleep(Duration::from_millis(100));
            stopped.store(true, Ordering::Relaxed);
            assert_eq!(run.join().unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
        });
        assert!(!home.path().join(".zshrc").exists());

        // stopped after the write: the line goes out again
        let stopped = AtomicBool::new(false);
        let shell = Shell::new(fake(home.path(), "eval \"$4\""), home.path(), FOLDER);
        let mut stored = Vec::new();
        let result = shell.add(&stopped, |line| {
            stored.push(line.is_some());
            stopped.store(true, Ordering::Relaxed);
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(stored, [true, false]);
        assert!(!home.path().join(".zshrc").exists());
    }
}
