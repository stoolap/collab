use super::*;
use std::sync::atomic::AtomicBool;

use collab::platform::{search_path::Found, terminal_command::TerminalCommand};

use crate::terminal_cli::{Place, Setup};

#[test]
fn the_start_window_shows_a_terminal_cli_without_waiting_for_it() {
    let Ok(dir) = std::env::var("COLLAB_DESKTOP_TEST_DIR") else {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        run_window_test(
            "lifecycle::tests::terminal_cli_cases::the_start_window_shows_a_terminal_cli_without_waiting_for_it",
            dir.path(),
            &home,
            dir.path(),
            None,
        );
        return;
    };
    let dir = PathBuf::from(dir);
    let app = transport::builder(tauri::Builder::default().any_thread())
        .manage(Projects::default())
        .setup(|app| {
            app.state::<Projects>().open(app.handle(), Ok(None))?;
            Ok(())
        })
        .build(tauri::tauri_build_context!())
        .unwrap();
    let (send, result) = channel();
    let trial = dir.clone();
    app.run_return(move |app, event| {
        if !matches!(event, tauri::RunEvent::Ready) {
            return;
        }
        let window = app.state::<Projects>().chooser(app).unwrap();
        let (app, send, trial) = (app.clone(), send.clone(), trial.clone());
        thread::spawn(move || {
            let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| exercise(&app, &window, &trial)));
            send.send(checked).unwrap();
            app.exit(0);
        });
    });
    if let Err(panic) = result.try_recv().unwrap() {
        std::panic::resume_unwind(panic);
    }
    fs::write(dir.join("returned"), []).unwrap();
}

fn exercise(app: &tauri::AppHandle, window: &WebviewWindow, dir: &Path) {
    let home = collab::platform::paths::user_home().unwrap();
    let bin = home.join("<standalone>");
    fs::create_dir(&bin).unwrap();
    let standalone = bin.join("collab");
    let bundle = dir.join("paired-cli");
    for file in [&standalone, &bundle] {
        fs::write(file, "not run").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    const PAINTED: &str = "!document.getElementById('project-empty').hidden";
    const NOTICE: &str = "document.getElementById('terminal-cli')";
    const DETAIL: &str = "document.getElementById('terminal-cli-detail')";
    const FOUND: &str = "document.querySelector('#terminal-cli-lines code')?.textContent === '~/<standalone>/collab'";
    let hidden = format!("{PAINTED} && {NOTICE}.hidden");
    let shown = format!("{PAINTED} && !{NOTICE}.hidden && ({FOUND})");
    page_shows(window, "start-before-cli", &hidden);
    if std::env::var("COLLAB_DESKTOP_SHOT_THEME").as_deref() == Ok("dark") {
        window.eval("for (let i = 0; i < 3 && !collabTheme.snapshot().dark; i++) collabTheme.advance()").unwrap();
    }
    let found = Found { path: std::env::join_paths([bin]).unwrap(), login: None };
    let go = AtomicBool::new(false);
    crate::terminal_cli::publish(app, &found, &bundle, &go);
    page_shows(window, "terminal-cli-visible", &shown);
    screenshot(window, "terminal-cli-visible", &shown);
    window.eval("document.getElementById('terminal-cli-help').click()").unwrap();
    let detail = format!("{shown} && !{DETAIL}.hidden && {DETAIL}.textContent.includes('paired-cli')");
    screenshot(window, "terminal-cli-how", &detail);
    page_shows(window, "terminal-cli-help-open", &detail);
    window.eval("document.body.dataset.oldPage = '1'; document.getElementById('terminal-cli-dismiss').click(); location.replace('/projects.html')").unwrap();
    page_shows(window, "terminal-cli-dismissed", &format!("!document.body.dataset.oldPage && ({hidden})"));
    window.eval("localStorage.setItem('collab.desktop.dismissed-cli', '/other/cli'); location.replace('/projects.html')").unwrap();
    page_shows(window, "terminal-cli-different-path", &shown);
    assert_eq!(fs::read_to_string(&standalone).unwrap(), "not run");

    installed(app, window, dir, &bundle, &go);
}

/// An installed app with an account in a temporary home.
fn installed(app: &tauri::AppHandle, window: &WebviewWindow, dir: &Path, bundle: &Path, go: &AtomicBool) {
    let shown = |text: &str| {
        format!("!document.getElementById('terminal-cli').hidden && document.getElementById('terminal-cli').innerText.replace(/\\s+/g, ' ').includes({text:?})")
    };
    let start = |name: &str, shell: Option<&str>, place, backup: bool| {
        let home = dir.join(name);
        fs::create_dir(&home).unwrap();
        fs::write(home.join(".zshrc"), "# mine\n").unwrap();
        let shell = shell.map(PathBuf::from).filter(|shell| shell.exists() || shell.ends_with("tcsh"));
        let command = TerminalCommand::for_test(&home, bundle, shell).unwrap();
        if place == Place::Installed {
            // Linux takes the place of a command that is there
            command.apply(go).unwrap();
        }
        if backup {
            fs::write(command.backup(), b"\x7fELF api.github.com/repos/stoolap/collab/releases").unwrap();
            fs::set_permissions(command.backup(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        let link = command.command();
        let login = Some(home.join(".local/bin").into_os_string());
        crate::terminal_cli::start(app, Setup { command, place, path: "/usr/bin".into(), login }, go);
        link
    };
    let click = |id: &str| window.eval(format!("document.getElementById('{id}').click()")).unwrap();
    let hidden = "document.getElementById('terminal-cli').hidden && !document.getElementById('terminal-cli-show').hidden";

    start("outside", None, Place::Outside, false);
    page_shows(window, "terminal-outside", &shown("Move Collab to Applications"));
    screenshot(window, "terminal-outside", &shown("Move Collab to Applications"));

    start("manual", Some("/bin/tcsh"), Place::Installed, false);
    page_shows(window, "terminal-manual", &shown("Add this folder to PATH"));
    screenshot(window, "terminal-manual", &shown("Add this folder to PATH"));

    let linked = start("linked", Some("/usr/bin/zsh"), Place::Installed, false);
    let ready = shown("Open a new terminal and type collab.");
    page_shows(window, "terminal-linked", &ready);
    screenshot(window, "terminal-linked", &ready);

    let restored = start("taken", Some("/usr/bin/zsh"), Place::Installed, true);
    let taken = shown("The earlier CLI is kept at ~/.local/bin/collab.before-desktop.");
    page_shows(window, "terminal-taken-over", &taken);
    screenshot(window, "terminal-taken-over", &taken);

    // Undo can be reached after Dismiss
    click("terminal-cli-dismiss");
    page_shows(window, "terminal-dismissed", hidden);
    screenshot(window, "terminal-dismissed", hidden);
    click("terminal-cli-show");
    page_shows(window, "terminal-asked", &taken);
    click("terminal-cli-action");
    let off = shown("is the earlier CLI again.");
    page_shows(window, "terminal-undone", &off);
    screenshot(window, "terminal-undone", &off);
    assert!(linked.is_symlink() && !restored.is_symlink());
    window.eval("document.body.dataset.oldPage = '1'; location.replace('/projects.html')").unwrap();
    page_shows(window, "terminal-undone-stays-quiet", &format!("!document.body.dataset.oldPage && {hidden}"));
}
