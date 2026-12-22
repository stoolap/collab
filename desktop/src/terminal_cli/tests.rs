use super::*;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

use collab::platform::terminal_command::Manual;

fn program(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"same build").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

/// An app and an account in `home`, whose login shell has `login` on PATH.
fn setup(home: &Path, shell: Option<&str>, login: &[&str]) -> Setup {
    let cli = home.join("Collab.app/collab");
    program(&cli);
    let command = TerminalCommand::for_test(home, &cli, shell.map(PathBuf::from)).unwrap();
    let login = std::env::join_paths(login.iter().map(|dir| home.join(dir))).unwrap();
    Setup { command, place: Place::Installed, path: login.clone(), login: Some(login) }
}

fn go(setup: &Setup) -> Card {
    setup.card(setup.command.apply(&AtomicBool::new(false))).unwrap()
}

#[test]
fn finds_the_first_runnable_cli_without_mistaking_a_package_link_for_another_install() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let [standalone, link, directory, inert, package] = ["bin", "links", "folder", "inert", "package"].map(|part| home.join(part));
    for dir in [&standalone, &link, &directory, &inert, &package] {
        fs::create_dir(dir).unwrap();
    }
    let bundled = package.join("collab");
    let separate = standalone.join("collab");
    for file in [&separate, &bundled] {
        program(file);
    }
    fs::create_dir(directory.join("collab")).unwrap();
    fs::write(inert.join("collab"), b"not executable").unwrap();
    symlink(&bundled, link.join("first-link")).unwrap();
    symlink("first-link", link.join("collab")).unwrap();
    let find = |dirs: [&PathBuf; 3]| other_cli(&Found { path: std::env::join_paths(dirs).unwrap(), login: None }, &bundled, Some(home));
    let found = find([&directory, &inert, &standalone]).unwrap();
    assert_eq!(found.lines, ["Found at `~/bin/collab`. Desktop updates do not replace it."]);
    assert_eq!(Path::new(&found.key.unwrap()), fs::canonicalize(separate).unwrap());
    assert!(found.detail.unwrap().ends_with("package/collab."));
    assert!(find([&directory, &link, &standalone]).is_none());
    assert!(find([&directory, &inert, &home.join("absent")]).is_none());
}

#[test]
fn only_an_installed_app_touches_the_command() {
    let home = Path::new("/Users/robin");
    let (installed, outside) = (Some(Place::Installed), Some(Place::Outside));
    for (os, cli, expected) in [
        ("macos", "/Applications/Collab.app/Contents/MacOS/collab", installed),
        ("macos", "/Users/robin/Applications/Collab.app/Contents/MacOS/collab", installed),
        ("macos", "/Users/robin/Downloads/Collab.app/Contents/MacOS/collab", outside),
        ("macos", "/Volumes/Collab/Collab.app/Contents/MacOS/collab", outside),
        ("macos", "/private/var/folders/x/AppTranslocation/y/d/Collab.app/Contents/MacOS/collab", outside),
        ("macos", "/Applications.old/Collab.app/Contents/MacOS/collab", outside),
        ("macos", "/Users/robin/collab/target/debug/collab", None),
        ("linux", "/usr/lib/collab-desktop/collab", installed),
        ("linux", "/tmp/root/usr/lib/collab-desktop/collab", None),
    ] {
        assert_eq!(place(os, Path::new(cli), home), expected, "{os} {cli}");
    }

    let dir = tempfile::tempdir().unwrap();
    let mut setup = setup(dir.path(), None, &[]);
    setup.place = Place::Outside;
    let card = setup.start(&AtomicBool::new(false)).unwrap();
    assert_eq!(card.title, "Move Collab to Applications");
    // the page can call the command with no button on the card
    let terminal = Terminal::default();
    *lock(&terminal.setup) = Some(setup);
    for offered in [None, Some(Action::Undo), Some(Action::SetUp)] {
        *lock(&terminal.card) = Some(Card { action: offered, ..card.clone() });
        for action in [Action::Undo, Action::SetUp] {
            assert!(terminal.act(action).is_err(), "{offered:?} {action:?}");
        }
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "the app wrote a file");
}

#[test]
fn only_the_action_on_the_card_runs() {
    let dir = tempfile::tempdir().unwrap();
    let setup = setup(dir.path(), None, &[]);
    program(&setup.command.command());
    let card = setup.card(Ok((State::Newer((9, 1, 2)), None))).unwrap();
    let terminal = Terminal::default();
    *lock(&terminal.setup) = Some(setup);
    *lock(&terminal.card) = Some(card);
    for action in [Action::Undo, Action::SetUp] {
        assert!(terminal.act(action).is_err(), "{action:?}");
    }
    assert!(!dir.path().join(".collab").exists(), "the app wrote a record");
}

/// A bash account, whose login files set the order that a terminal has.
#[test]
fn a_line_from_an_earlier_start_does_not_prove_the_order() {
    let bash = Path::new("/bin/bash");
    if !bash.exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    fs::write(home.join(".bash_profile"), "# mine\n").unwrap();
    program(&home.join("bin/collab"));
    let mut setup = setup(home, bash.to_str(), &["bin"]);
    let ready = "Open a new terminal and type `collab`.";
    let card = go(&setup);
    assert_eq!(card.title, "Collab is ready in your terminal", "the line is new");
    assert!(card.lines.iter().any(|line| line == ready), "{card:?}");

    // then the person puts another folder first, below our line
    let login = |dirs: [&str; 2]| Some(std::env::join_paths(dirs.map(|dir| home.join(dir))).unwrap());
    for (path, title, line) in [
        (login([".local/bin", "bin"]), "Collab is ready in your terminal", Some(ready)),
        (
            login(["bin", ".local/bin"]),
            "Collab set up the terminal command",
            Some("A terminal still runs `~/bin/collab`, because its folder comes first on your PATH."),
        ),
        (login(["bin", "other"]), "Collab set up the terminal command", None),
        (login(["none", "other"]), "Collab set up the terminal command", None),
        (None, "Collab set up the terminal command", None),
    ] {
        setup.login = path;
        let card = go(&setup);
        assert_eq!(card.title, title);
        assert!(card.lines[1].starts_with("Collab added one line to `~/.bash_profile`"), "{card:?}");
        assert_eq!(card.lines.get(2).map(String::as_str), line);
    }
}

/// /usr/bin/collab comes from the package there.
#[cfg(target_os = "linux")]
#[test]
fn linux_makes_no_command_where_none_was() {
    let dir = tempfile::tempdir().unwrap();
    let setup = setup(dir.path(), None, &["bin"]);
    assert_eq!(setup.start(&AtomicBool::new(false)), None);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn the_card_says_what_a_new_terminal_runs_only_if_the_order_is_known() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut setup = setup(home, None, &[]);
    program(&home.join("bin/collab"));
    setup.command.apply(&AtomicBool::new(false)).unwrap();
    let path = |dirs: &[&str]| Some(std::env::join_paths(dirs.iter().map(|dir| home.join(dir))).unwrap());
    let other = || Some(First::Other(home.join("bin/collab")));
    let linked = Linked { since: 1, backup: None, settings: None, line: None };
    let added = || Some(ShellPath::Added("/home/.zshrc".into()));
    for (login, shell, expected) in [
        (path(&["bin", ".local/bin"]), None, other()),
        (path(&[".local/bin", "bin"]), None, Some(First::Package)),
        // our new line comes after the login files
        (path(&["bin", ".local/bin"]), added(), Some(First::Package)),
        (None, added(), Some(First::Package)),
        // the folder comes from the interactive settings, or the shell did not answer
        (path(&["bin"]), Some(ShellPath::Found), None),
        (path(&["none"]), Some(ShellPath::Found), Some(First::Package)),
        (path(&["none"]), None, None),
        (None, Some(ShellPath::Found), None),
        (None, None, None),
    ] {
        assert_eq!(first(login.as_deref(), &setup.command, shell.as_ref()), expected, "{login:?} {shell:?}");
        setup.login = login;
        let text = setup.linked(&linked, shell.as_ref()).lines.join("\n");
        assert_eq!(text.contains("Open a new terminal and type `collab`."), expected == Some(First::Package), "{text}");
        assert_eq!(text.contains("A terminal still runs `~/bin/collab`"), expected == other(), "{text}");
    }
}

#[test]
fn the_card_stays_until_dismiss_and_undo_can_be_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let setup = setup(dir.path(), None, &[".local/bin"]);
    let first = go(&setup);
    assert_eq!(first.title, "Collab is ready in your terminal");
    assert_eq!(first.lines, ["`~/.local/bin/collab` opens this app’s CLI.", "Open a new terminal and type `collab`."]);
    assert_eq!(first.action, Some(Action::Undo));
    assert_eq!(go(&setup), first, "the next start makes a new card");

    let terminal = Terminal::default();
    assert!(terminal.act(Action::Undo).is_err(), "a change before the first start's work");
    *lock(&terminal.setup) = Some(setup);
    *lock(&terminal.card) = Some(first);
    terminal.act(Action::Undo).unwrap();
    let off = terminal.card().unwrap();
    assert_eq!((off.key, off.action), (None, Some(Action::SetUp)));
    assert_eq!(off.lines, ["`~/.local/bin/collab` was removed."]);
    let next = go(lock(&terminal.setup).as_ref().unwrap());
    assert_eq!((next.key, next.action), (None, Some(Action::SetUp)));
    terminal.act(Action::SetUp).unwrap();
    assert!(terminal.card().unwrap().key.unwrap().starts_with("linked:"));
}

#[test]
fn the_card_names_a_takeover_a_manual_line_and_a_problem() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let setup = setup(home, Some("/bin/tcsh"), &[".local/bin"]);
    let card = go(&setup);
    assert_eq!(Path::new(&card.code.unwrap()), setup.command.command().parent().unwrap());
    assert_eq!(card.lines[1], "Add this folder to PATH in your shell’s settings, then open a new terminal and type `collab`:");
    let line = Some(Manual { text: "export PATH=…".into(), file: Some(home.join(".zshrc")) });
    let card = setup.linked(&Linked { since: 1, backup: None, settings: None, line }, None);
    assert_eq!(card.lines[1], "Add this line to `~/.zshrc`, then open a new terminal and type `collab`:");

    let linked = Linked { since: 1, backup: Some(setup.command.backup()), settings: Some(home.join(".zshrc")), line: None };
    assert_eq!(
        setup.linked(&linked, None).lines,
        [
            "`~/.local/bin/collab` now opens this app’s CLI. The earlier CLI is kept at `~/.local/bin/collab.before-desktop`.",
            "Collab added one line to `~/.zshrc`, so that a terminal finds it.",
            "Open a new terminal and type `collab`.",
            "Restart Collab sessions that are already open in a terminal.",
        ]
    );
    let card = setup.card(Ok((State::Newer((9, 1, 2)), None))).unwrap();
    assert!(card.lines[0].contains("is 9.1.2") && card.lines[0].contains("Update the app"), "{card:?}");
    assert_eq!(card.action, None);
    let card = setup.card(Err(std::io::Error::other("No space"))).unwrap();
    assert_eq!(card.lines, ["No space"]);
    assert_eq!(setup.card(Err(std::io::ErrorKind::Interrupted.into())), None);
}

#[test]
fn a_foreign_command_shows_only_when_asked_unless_a_terminal_runs_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut setup = setup(dir.path(), None, &[]);
    program(&setup.command.command());
    setup.path = OsString::new();
    let card = go(&setup);
    assert_eq!((card.key, card.action), (None, None));
    setup.path = dir.path().join(".local/bin").into();
    assert_eq!(go(&setup).title, "Another Collab CLI was found");
}
