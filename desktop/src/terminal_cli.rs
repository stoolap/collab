//! The start window's card about the `collab` command of a terminal. An
//! installed app sets the command up on the search thread at each start; the
//! card says once what changed and offers Undo.

use std::path::Path;
use std::sync::atomic::AtomicBool;
#[cfg(unix)]
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, PoisonError};

use collab::platform::paths;
use collab::platform::search_path::{self, Found};
#[cfg(unix)]
use collab::platform::terminal_command::{Linked, ShellPath, State, TerminalCommand, Undo};
use tauri::{AppHandle, Manager};

use crate::recent::display_path;

/// The page shows a text between two backticks as code.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(super) struct Card {
    /// What Dismiss remembers. With none, the card shows only when the
    /// person asks for it.
    key: Option<String>,
    title: String,
    lines: Vec<String>,
    /// A line or a folder to copy into a settings file.
    code: Option<String>,
    /// How to use the packaged CLI, behind a button.
    detail: Option<String>,
    action: Option<Action>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Undo,
    SetUp,
}

#[derive(Default)]
pub(super) struct Terminal {
    card: Mutex<Option<Card>>,
    /// Held while the command changes. None until the first start's work ends.
    #[cfg(unix)]
    setup: Mutex<Option<Setup>>,
    #[cfg(unix)]
    stopped: AtomicBool,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Terminal {
    pub(super) fn card(&self) -> Option<Card> {
        lock(&self.card).clone()
    }

    /// End a change that waits for a shell, before the app ends.
    pub(super) fn stop(&self) {
        #[cfg(unix)]
        {
            self.stopped.store(true, Ordering::Relaxed);
            drop(lock(&self.setup));
        }
    }

    /// Do what the card's button says. This can wait for a shell.
    #[cfg(unix)]
    pub(super) fn act(&self, action: Action) -> Result<(), String> {
        let setup = lock(&self.setup);
        let setup = setup.as_ref().filter(|setup| setup.place == Place::Installed).ok_or("Collab did not set up the terminal command")?;
        if lock(&self.card).as_ref().and_then(|card| card.action) != Some(action) {
            return Err("The terminal command changed. Open the start window again".into());
        }
        let card = match action {
            Action::Undo => setup.undo().map_err(|error| error.to_string())?,
            Action::SetUp => setup.card(setup.command.link_again(&self.stopped)),
        };
        *lock(&self.card) = card;
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn act(&self, _: Action) -> Result<(), String> {
        Err("Collab did not set up the terminal command".into())
    }
}

/// Set the command up if this app is installed, and show the result.
pub(super) fn publish(app: &AppHandle, found: &Found, cli: &Path, stopped: &AtomicBool) {
    #[cfg(unix)]
    if let Ok(command) = TerminalCommand::at(cli)
        && let Some(place) = place(std::env::consts::OS, command.cli(), command.home())
    {
        return start(app, Setup { command, place, path: found.path.clone(), login: found.login.clone() }, stopped);
    }
    let _ = stopped;
    show(app, other_cli(found, cli, paths::user_home().as_deref()));
}

#[cfg(unix)]
pub(super) fn start(app: &AppHandle, setup: Setup, stopped: &AtomicBool) {
    let card = setup.start(stopped);
    *lock(&app.state::<Terminal>().setup) = Some(setup);
    show(app, card);
}

fn show(app: &AppHandle, card: Option<Card>) {
    if card.is_some() {
        *lock(&app.state::<Terminal>().card) = card;
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || crate::transport::recent_changed(&handle));
    }
}

/// A CLI that is not the package's and that a terminal can run.
fn other_cli(found: &Found, cli: &Path, home: Option<&Path>) -> Option<Card> {
    let cli = paths::canonical(cli).ok()?;
    let (entry, resolved) = search_path::terminal_cli(&found.path)?;
    if resolved == cli {
        return None;
    }
    Some(Card {
        key: Some(resolved.to_string_lossy().into_owned()),
        title: "Another Collab CLI was found".into(),
        lines: vec![format!("Found at `{}`. Desktop updates do not replace it.", display_path(&entry, home))],
        detail: Some(format!("To use the packaged CLI without changing your terminal setup, run the executable at {}.", cli.display())),
        ..Card::default()
    })
}

/// Where the app runs from. Only an installed one changes the command: a
/// build, a disk image or a trial copy must not take it over.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Installed,
    /// A Mac app that is not in an Applications folder.
    Outside,
}

/// None for a build that is not a package.
#[cfg(unix)]
fn place(os: &str, cli: &Path, home: &Path) -> Option<Place> {
    let bundle = || cli.ancestors().any(|dir| dir.extension().is_some_and(|end| end == "app"));
    match os {
        "linux" if cli.starts_with("/usr/lib/collab-desktop") => Some(Place::Installed),
        "macos" if bundle() => {
            let applications = cli.starts_with("/Applications") || cli.starts_with(home.join("Applications"));
            Some(if applications { Place::Installed } else { Place::Outside })
        }
        _ => None,
    }
}

/// The `collab` that a new terminal runs.
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum First {
    Package,
    Other(std::path::PathBuf),
}

/// Look at the order after the link and the PATH line were written. None if
/// it is not known: the interactive settings can put the folder anywhere.
/// `shell` is this start's answer. A line from an earlier start proves
/// nothing: the person can have changed the settings since.
#[cfg(unix)]
fn first(login: Option<&std::ffi::OsStr>, command: &TerminalCommand, shell: Option<&ShellPath>) -> Option<First> {
    // the new last line puts the folder before all that is set above it
    if matches!(shell, Some(ShellPath::Added(_))) {
        return Some(First::Package);
    }
    let login = login?;
    let command_path = command.command();
    match search_path::terminal_cli(login) {
        Some((_, resolved)) if resolved == command.cli() => Some(First::Package),
        Some((entry, _)) => std::env::split_paths(login).any(|dir| Some(&*dir) == command_path.parent()).then_some(First::Other(entry)),
        // a new terminal has the folder, and the login files have no other CLI
        None => (shell == Some(&ShellPath::Found)).then_some(First::Package),
    }
}

#[cfg(unix)]
pub(super) struct Setup {
    pub command: TerminalCommand,
    pub place: Place,
    pub path: std::ffi::OsString,
    pub login: Option<std::ffi::OsString>,
}

#[cfg(unix)]
impl Setup {
    fn start(&self, stopped: &AtomicBool) -> Option<Card> {
        match self.place {
            // the package has /usr/bin/collab: only take over what comes before it
            Place::Installed if cfg!(target_os = "linux") && self.command.command().symlink_metadata().is_err() => self.other_cli(),
            Place::Installed => self.card(self.command.apply(stopped)),
            Place::Outside => Some(Card {
                key: Some("outside-applications".into()),
                title: "Move Collab to Applications".into(),
                lines: vec!["Then open it again. Collab sets up the `collab` command of your terminal only from there.".into()],
                ..Card::default()
            }),
        }
    }

    fn other_cli(&self) -> Option<Card> {
        let found = Found { path: self.path.clone(), login: None };
        other_cli(&found, self.command.cli(), Some(self.command.home()))
    }

    fn name(&self, path: &Path) -> String {
        format!("`{}`", display_path(path, Some(self.command.home())))
    }

    fn card(&self, result: std::io::Result<(State, Option<ShellPath>)>) -> Option<Card> {
        let command = self.name(&self.command.command());
        let card = match result {
            Ok((State::Ready | State::Linked | State::TakenOver, shell)) => match self.command.linked() {
                Ok(Some(linked)) => self.linked(&linked, shell.as_ref()),
                Ok(None) => return self.other_cli(),
                Err(error) => failed(&error),
            },
            Ok((State::Newer(version), _)) => newer(&command, version),
            Ok((State::Kept, _)) => {
                return self.other_cli().or_else(|| {
                    Some(Card {
                        title: "Terminal command".into(),
                        lines: vec![format!("{command} is not from Collab, so it stays as it is.")],
                        ..Card::default()
                    })
                });
            }
            Ok((State::Undone, _)) => off(vec![format!("You chose Undo, so Collab leaves {command} as it is.")]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => return None,
            Err(error) => failed(&error),
        };
        Some(card)
    }

    fn linked(&self, linked: &Linked, shell: Option<&ShellPath>) -> Card {
        let command = self.name(&self.command.command());
        let mut lines = vec![match &linked.backup {
            Some(backup) => format!("{command} now opens this app’s CLI. The earlier CLI is kept at {}.", self.name(backup)),
            None => format!("{command} opens this app’s CLI."),
        }];
        lines.extend(linked.settings.as_deref().map(|file| format!("Collab added one line to {}, so that a terminal finds it.", self.name(file))));
        let first = first(self.login.as_deref(), &self.command, shell);
        if let Some(line) = &linked.line {
            let place = line.file.as_deref().map_or_else(|| "your shell’s settings".into(), |file| self.name(file));
            let what = if line.is_folder() { "folder to PATH in" } else { "line to" };
            lines.push(format!("Add this {what} {place}, then open a new terminal and type `collab`:"));
        } else if let Some(First::Other(other)) = &first {
            lines.push(format!("A terminal still runs {}, because its folder comes first on your PATH.", self.name(other)));
        } else if first.is_some() {
            lines.push("Open a new terminal and type `collab`.".into());
        }
        if linked.backup.is_some() {
            lines.push("Restart Collab sessions that are already open in a terminal.".into());
        }
        let title = match first {
            Some(First::Package) if linked.line.is_none() => "Collab is ready in your terminal",
            _ => "Collab set up the terminal command",
        };
        Card {
            key: Some(format!("linked:{}", linked.since)),
            title: title.into(),
            lines,
            code: linked.line.as_ref().map(|line| line.text.clone()),
            detail: None,
            action: Some(Action::Undo),
        }
    }

    fn undo(&self) -> std::io::Result<Option<Card>> {
        let command = self.name(&self.command.command());
        let (undo, left) = self.command.undo()?;
        let mut lines = vec![match undo {
            Undo::Restored => format!("{command} is the earlier CLI again."),
            Undo::Removed => format!("{command} was removed."),
            Undo::Kept => format!("{command} is not Collab’s link any more, so Collab did not change it."),
        }];
        lines.extend(left.map(|file| format!("{} still has the line for the terminal, because the file changed. You can delete that line.", self.name(&file))));
        Ok(Some(off(lines)))
    }
}

#[cfg(unix)]
fn off(lines: Vec<String>) -> Card {
    Card { title: "The terminal command is off".into(), lines, action: Some(Action::SetUp), ..Card::default() }
}

#[cfg(unix)]
fn newer(command: &str, (major, minor, patch): (u64, u64, u64)) -> Card {
    let version = format!("{major}.{minor}.{patch}");
    Card {
        title: "Your terminal has a newer Collab".into(),
        lines: vec![format!(
            "{command} is {version} and this app is {}. Update the app to use one version. Collab did not change the command.",
            env!("CARGO_PKG_VERSION")
        )],
        key: Some(format!("newer:{version}")),
        ..Card::default()
    }
}

#[cfg(unix)]
fn failed(error: &std::io::Error) -> Card {
    Card { key: Some(format!("failed:{error}")), title: "Could not set up the terminal command".into(), lines: vec![error.to_string()], ..Card::default() }
}

#[cfg(all(test, unix))]
mod tests;
