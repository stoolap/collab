//! The start of Windows' own `ssh.exe`.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

use super::Failure;

/// The SSH server of Windows leaves it in the environment of its sessions.
/// With it `ssh.exe` takes its pipes for another kind and stops before its
/// first question.
pub(super) const PIPE_KINDS: &str = "c28fc6f98a2c44abbbd89d6a3037d0d9_POSIX_FD_STATE";

/// The full path: a search could find another `ssh.exe` in a folder of the
/// PATH or in the current one. The system names its folder, because an
/// environment variable can name another.
pub(super) fn client() -> io::Result<PathBuf> {
    let mut folder = [0; 260];
    // SAFETY: the call writes at most the length of this slice.
    let length = unsafe { GetSystemDirectoryW(Some(&mut folder)) } as usize;
    let folder = folder.get(..length).filter(|folder| !folder.is_empty()).ok_or_else(io::Error::last_os_error)?;
    Ok(PathBuf::from(OsString::from_wide(folder)).join(r"OpenSSH\ssh.exe"))
}

/// Fails before a process starts when Windows has no OpenSSH client.
pub(super) fn prepare(command: &mut Command, client: &Path) -> Result<(), Failure> {
    let folder = client.parent().filter(|_| client.is_file()).ok_or(Failure::NoClient)?;
    command.current_dir(folder).env_remove(PIPE_KINDS);
    Ok(())
}

#[cfg(test)]
pub(super) mod tests;
