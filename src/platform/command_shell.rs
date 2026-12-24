//! The shell the project's check and the person's `$ command` run in: sh
//! on Unix; on Windows the bash of Git for Windows, which runs the same
//! lines, else cmd.

use std::io;
use std::path::Path;
use std::process::Command;

#[cfg(unix)]
pub(crate) const CLAUDE_INSTALL_COMMAND: &str = "curl -q -fsSL --proto =https --proto-redir =https https://claude.ai/install.sh | bash";
#[cfg(windows)]
pub(crate) const CLAUDE_INSTALL_COMMAND: &str = "$src = curl.exe -q -fsSL --proto '=https' --proto-redir '=https' https://claude.ai/install.ps1; \
    if (!$?) { exit 1 }; iex ($src -join [Environment]::NewLine)";

/// Run the command shown in setup without starting an interactive shell.
pub(crate) fn claude_installer() -> Command {
    #[cfg(unix)]
    let (shell, flags) = ("/bin/bash", ["-o", "pipefail", "-c"]);
    #[cfg(windows)]
    let (shell, flags) = ("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command"]);
    let mut cmd = Command::new(shell);
    #[cfg(unix)]
    cmd.env_remove("BASH_ENV");
    cmd.args(flags).arg(CLAUDE_INSTALL_COMMAND);
    cmd
}

/// `cmd` in the shell, its errors written with its output, in order.
pub fn merged(cmd: &str) -> Command {
    let mut c = Command::new(bash());
    #[cfg(windows)]
    if c.get_program() == "cmd" {
        use std::os::windows::process::CommandExt;
        // cmd parses its own line: given as is, not quoted for a program
        c.arg("/C").raw_arg(format!("({cmd}) 2>&1"));
        return c;
    }
    c.arg("-c").arg(format!("exec 2>&1\n{cmd}"));
    c
}

/// sudo starts the askpass helper only with -A, which it refuses beside -S.
/// So the function reads sudo's own options, up to the command, for -S.
/// It stays on the line of `exec`: the person's line 1 stays line 2.
#[cfg(unix)]
const SUDO: &str = "sudo() { \
    collab_skip=; \
    for collab_arg do \
    if [ -n \"$collab_skip\" ]; then collab_skip=; continue; fi; \
    case $collab_arg in \
    --stdin|-S|-[AbBEeHhiKklnPsVv]*S*) command sudo \"$@\"; return;; \
    -[CDgpRrTtuU]|--chdir|--group|--prompt|--role|--type|--user|--other-user|--chroot|--command-timeout|--close-from|--host) collab_skip=1;; \
    --) break;; \
    -*|*=*) ;; \
    *) break;; \
    esac; done; \
    command sudo -A \"$@\"; }";

/// `merged`, for the person's own `$` command: its sudo can ask in collab.
pub fn personal(cmd: &str) -> Command {
    #[cfg(unix)]
    {
        let mut c = Command::new(bash());
        c.arg("-c").arg(format!("exec 2>&1; {SUDO}\n{cmd}"));
        c
    }
    #[cfg(windows)]
    merged(cmd)
}

/// `cmd`'s sudo, ssh and git start `program` for a password, by the name
/// `helper`: a link to it, as they give it no argument but the prompt.
#[cfg_attr(windows, expect(unused_variables, reason = "no helper on Windows"))]
pub(crate) fn askpass(cmd: &mut Command, helper: &Path, program: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        link(helper, program)?;
        cmd.env("SUDO_ASKPASS", helper).env("SSH_ASKPASS", helper).env("SSH_ASKPASS_REQUIRE", "force").env("GIT_ASKPASS", helper);
    }
    Ok(())
}

/// Makes `at` a link to `target`. A program that uses `at` at the same time
/// finds the old link or the new one.
#[cfg(unix)]
pub(crate) fn link(at: &Path, target: &Path) -> io::Result<()> {
    if std::fs::read_link(at).ok().as_deref() != Some(target) {
        let new = at.with_extension(std::process::id().to_string());
        let _ = std::fs::remove_file(&new);
        std::os::unix::fs::symlink(target, &new)?;
        std::fs::rename(&new, at)?;
    }
    Ok(())
}

/// `cmd` in the shell, its output and errors as the caller sets them.
pub fn command(cmd: &str) -> Command {
    let mut c = Command::new(bash());
    #[cfg(windows)]
    if c.get_program() == "cmd" {
        use std::os::windows::process::CommandExt;
        c.arg("/C").raw_arg(cmd);
        return c;
    }
    c.arg("-c").arg(cmd);
    c
}

#[cfg(unix)]
fn bash() -> std::path::PathBuf {
    "sh".into()
}

/// Git for Windows' bash, found by its git on PATH (Git\cmd\git.exe beside
/// Git\bin\bash.exe) or where it installs; not the bash on PATH, which may
/// be WSL's. None there: cmd.
#[cfg(windows)]
fn bash() -> std::path::PathBuf {
    windows_bash(|name| std::env::var_os(name))
}

#[cfg(any(windows, test))]
fn windows_bash(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> std::path::PathBuf {
    use std::path::PathBuf;
    let on_path = var("PATH").into_iter().flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>());
    let from_git = on_path.filter(|d| d.join("git.exe").is_file()).filter_map(|d| Some(d.parent()?.join("bin").join("bash.exe")));
    let installed = ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(var)
        .map(PathBuf::from)
        .flat_map(|d| [d.join("Git").join("bin").join("bash.exe"), d.join("Programs").join("Git").join("bin").join("bash.exe")]);
    from_git.chain(installed).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("cmd"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_shell_selection_uses_only_the_given_environment() {
        let root = tempfile::tempdir().unwrap();
        let path_git = root.path().join("Path Git");
        let installed = root.path().join("Program Files");
        let git_cmd = path_git.join("cmd");
        let path_bash = path_git.join("bin/bash.exe");
        let installed_bash = installed.join("Git/bin/bash.exe");
        for file in [&git_cmd.join("git.exe"), &path_bash, &installed_bash] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        let vars = |key: &str| match key {
            "PATH" => Some(std::env::join_paths([&git_cmd]).unwrap()),
            "ProgramFiles" => Some(installed.clone().into_os_string()),
            _ => None,
        };
        assert_eq!(super::windows_bash(vars), path_bash);
        std::fs::remove_file(path_bash).unwrap();
        assert_eq!(super::windows_bash(vars), installed_bash);
        assert_eq!(super::windows_bash(|_| None), std::path::Path::new("cmd"));
    }

    #[test]
    fn runs_a_line_with_its_errors_in_order() {
        let out = super::merged("echo a; echo b >&2; echo c").output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).replace('\r', ""), "a\nb\nc\n");
        let out = super::command("echo out; echo err >&2; exit 3").output().unwrap();
        assert_eq!((out.status.code(), &out.stdout[..], &out.stderr[..]), (Some(3), &b"out\n"[..], &b"err\n"[..]));
    }
}
