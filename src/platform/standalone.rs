//! A CLI that `install.sh`, `install.ps1` or an update put on this computer.
//! The desktop package takes the place of such a file and of no other.

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::version::{self, Version};
use super::{files, proc};

/// Each published CLI holds the address that its updater reads.
pub(super) const MARKER: &[u8] = b"api.github.com/repos/stoolap/collab/releases";
#[cfg(target_os = "macos")]
pub(super) const PROGRAM: &[&[u8]] = &[&[0xcf, 0xfa, 0xed, 0xfe], &[0xca, 0xfe, 0xba, 0xbe]];
#[cfg(windows)]
pub(super) const PROGRAM: &[&[u8]] = &[b"MZ"];
#[cfg(not(any(target_os = "macos", windows)))]
pub(super) const PROGRAM: &[&[u8]] = &[b"\x7fELF"];
pub(super) const VERSION_WAIT: Duration = Duration::from_secs(3);

/// The CLI's metadata if it is a known one: this account's own program, not a
/// link or a script, with the updater's address. This reads the file and does
/// not start it. It is not a signature check. Windows does not tell the owner:
/// the caller gives only a file in the account's own folder there.
pub(super) fn find(path: &Path) -> Option<Metadata> {
    let mut options = File::options();
    let options = files::nonblocking_no_follow(options.read(true));
    let mut file = files::open_reparse_point(options).open(path).ok()?;
    let meta = file.metadata().ok()?;
    if files::is_link(&meta) || !files::is_executable_file(&meta) || cfg!(unix) && !files::owned_by_euid(&meta) {
        return None;
    }
    let mut magic = [0; 4];
    file.read_exact(&mut magic).ok()?;
    (PROGRAM.iter().any(|start| magic.starts_with(start)) && holds(file, MARKER).ok()?).then_some(meta)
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
pub(super) fn version(cli: &Path, wait: Duration, stopped: &AtomicBool) -> Option<Version> {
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

    #[test]
    fn only_this_systems_program_with_the_address_is_a_known_cli() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cli");
        for (bytes, known) in [
            ([PROGRAM[0], b"text", MARKER].concat(), true),
            ([PROGRAM[0], b"text"].concat(), false),
            ([b"#!/bin/sh\n# ", MARKER].concat(), false),
            (Vec::new(), false),
        ] {
            std::fs::write(&file, bytes).unwrap();
            #[cfg(unix)]
            files::set_unix_mode(&file, 0o755).unwrap();
            assert_eq!(find(&file).is_some(), known);
        }
        assert!(find(&dir.path().join("none")).is_none());
        assert!(find(dir.path()).is_none());
    }

    #[test]
    fn the_address_is_found_across_two_reads() {
        let text = |before: usize| [vec![b'x'; before], MARKER.to_vec()].concat();
        for before in [0, (1 << 20) - 10, (1 << 20) + 5] {
            assert!(holds(&text(before)[..], MARKER).unwrap());
            assert!(!holds(&text(before)[..before + MARKER.len() - 1], MARKER).unwrap());
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_an_exact_version_in_time_counts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cli");
        let answer = |body: &str, wait| {
            std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            files::set_unix_mode(&file, 0o755).unwrap();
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
}
