use super::*;
use crate::platform::run::Run as Stated;
use std::process::Command;

fn stated(cli: &str) -> Stated {
    Stated { cli: Some(cli.into()), ..Stated::unstated() }
}

#[test]
fn only_a_program_that_a_shell_finds_as_collab_gives_its_folder() {
    for (cli, dir) in [
        (r"C:\Collab App\bin\collab.exe", Some(r"C:\Collab App\bin")),
        (r"\\?\C:\Collab App\bin\Collab.exe", Some(r"C:\Collab App\bin")),
        (r"C:\trial\collab-1a2b.exe", None),
    ] {
        assert_eq!(stated(cli).windows_path_dir().as_deref(), dir.map(Path::new), "{cli}");
    }
    assert_eq!(Stated { cli: None, ..Stated::unstated() }.windows_path_dir(), None);
}

/// nextest runs each test in its own process, so this one states the run.
/// Two programs of the system stand in for two builds of collab: only
/// `whoami` writes a `\`.
#[test]
fn a_member_s_shell_runs_the_group_s_collab_not_an_older_one_on_path() {
    let dir = tempfile::tempdir().unwrap();
    let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
    let program = |folder: &str, stand_in: &str| {
        let file = dir.path().join(folder).join("collab.exe");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::copy(system.join(stand_in), &file).unwrap();
        file
    };
    let old = program("old", "whoami.exe");
    let running = program("running group", "hostname.exe");
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    std::fs::create_dir_all(paths.data.join("env")).unwrap();
    let own_path = format!("{};{}", old.parent().unwrap().display(), system.display());

    let shells = || {
        let mut cmd = Command::new("cmd");
        cmd.args(["/d", "/c", "collab"]);
        let mut powershell = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
        powershell.args(["-NoProfile", "-NonInteractive", "-Command", "collab"]);
        // Git's bash, as a native member's shell
        [cmd, powershell, crate::platform::command_shell::merged("collab")]
    };
    let runs_old = |mut cmd: Command| {
        let out = cmd.current_dir(dir.path()).output().unwrap();
        assert!(out.status.success() && !out.stdout.is_empty(), "{:?}", cmd.get_program());
        out.stdout.contains(&b'\\')
    };
    for mut cmd in shells() {
        cmd.env("PATH", &own_path);
        assert!(runs_old(cmd), "the member's own PATH has the older one");
    }

    // as Collab Desktop starts it
    let verbatim = running.canonicalize().unwrap();
    assert!(verbatim.to_str().unwrap().starts_with(r"\\?\"));
    assert!(stated(verbatim.to_str().unwrap()).state(), "another test stated the run first");
    install(&paths, &running).unwrap();
    assert!(!paths.data.join(OWN_DIR).exists(), "Windows needs no folder");
    for own in [format!("PATH={own_path}\n"), format!("Path={own_path}\nCOLLAB_RUN_WATCH=0\n")] {
        std::fs::write(paths.data.join("env/ann"), &own).unwrap();
        // Claude Code and Antigravity start with `own_env`
        for mut cmd in shells() {
            crate::harness::own_env(&mut cmd, &paths, "ann");
            assert!(!runs_old(cmd), "{own}");
        }
        // a native member's shell call has these
        let mut native = crate::runtime::worktree::vars_in(&paths.data, "ann");
        native.extend(vars(&paths.data, &native));
        for mut cmd in shells() {
            cmd.envs(native.iter().map(|(key, value)| (key, value)));
            assert!(!runs_old(cmd), "{own}");
        }
    }
}
