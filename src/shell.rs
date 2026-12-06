//! The shell the project's check and the person's `$ command` run in: sh
//! on Unix; on Windows the bash of Git for Windows, which runs the same
//! lines, else cmd (task 676).

use std::process::Command;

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
    use std::path::{Path, PathBuf};
    let on_path = std::env::var_os("PATH").into_iter().flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>());
    let from_git = on_path.filter(|d| d.join("git.exe").is_file()).filter_map(|d| Some(d.parent()?.join("bin").join("bash.exe")));
    let installed = ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .flat_map(|d| [Path::new(&d).join("Git").join("bin").join("bash.exe"), Path::new(&d).join("Programs").join("Git").join("bin").join("bash.exe")]);
    from_git.chain(installed).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("cmd"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn runs_a_line_with_its_errors_in_order() {
        let out = super::merged("echo a; echo b >&2; echo c").output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout).replace('\r', ""), "a\nb\nc\n");
        let out = super::command("echo out; echo err >&2; exit 3").output().unwrap();
        assert_eq!((out.status.code(), &out.stdout[..], &out.stderr[..]), (Some(3), &b"out\n"[..], &b"err\n"[..]));
    }
}
