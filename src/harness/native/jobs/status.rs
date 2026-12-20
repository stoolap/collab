//! Read a member's job without waiting for the command to finish.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::TryLockError;

use super::*;

const MAX_LINES: usize = 100;
const MAX_BYTES: usize = 8 << 10;
const STOPPED: &str = "the person stopped the turn.";

fn cancellable_lock<'a, T>(mutex: &'a Mutex<T>, stop: &AtomicBool) -> Result<MutexGuard<'a, T>, &'static str> {
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(STOPPED);
        }
        match mutex.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(guard)) => return Ok(guard.into_inner()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

impl Jobs {
    pub(crate) fn status(&self, id: &str, lines: Option<u64>, stop: &AtomicBool) -> Result<String, String> {
        let lines = match lines {
            None => LINES,
            Some(n) if (1..=MAX_LINES as u64).contains(&n) => n as usize,
            _ => return Err(format!("lines must be an integer from 1 to {MAX_LINES}.")),
        };
        let unknown = || format!("no background job {id:?} belongs to this session.");
        if id.len() != 7 || !id.starts_with('b') || !id.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) {
            return Err("the background job ID is invalid.".into());
        }
        let running = cancellable_lock(&self.0.running, stop)?;
        let elapsed = running.iter().find(|r| r.id == id).map(|r| millis(r.since.elapsed()));
        let state = if let Some(ms) = elapsed {
            format!("Running. Elapsed: {ms} ms.")
        } else {
            let kept = cancellable_lock(&self.0.store, stop)?;
            let details = kept.db.job_end(&kept.session, id).map_err(|e| format!("collab cannot read the job: {e}"))?.ok_or_else(unknown)?;
            match serde_json::from_str::<Completion>(&details) {
                Ok(Completion { end, elapsed_ms }) => {
                    let outcome = match end {
                        End::Exited(Some(code)) => format!("Ended. Exit code: {code}."),
                        End::Exited(None) => "Ended. No exit code was recorded.".into(),
                        End::TimedOut(ms) => format!("Timed out. Limit: {ms} ms."),
                        End::Stopped(_) => "Stopped.".into(),
                    };
                    format!("{outcome} Elapsed: {elapsed_ms} ms.")
                }
                Err(_) => "No running job or recorded outcome. Elapsed: unknown.".into(),
            }
        };
        drop(running);
        let mut text = format!("Background job {id}: {state}");
        if let Some(dir) = &self.0.dir {
            let path = dir.join(format!("{id}.log"));
            text.push_str(&format!("\nLog: {}", path.display()));
            match read_log(&path, lines, || stop.load(Ordering::Acquire)) {
                Ok(log) => text.push_str(&log),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(STOPPED.into()),
                Err(e) => text.push_str(&format!("\nLog unavailable: {e}")),
            }
        } else {
            text.push_str("\nLog unavailable: no job directory.");
        }
        Ok(text)
    }
}

fn read_log(path: &Path, lines: usize, stopped: impl Fn() -> bool) -> io::Result<String> {
    let stop = || if stopped() { Err(io::Error::from(io::ErrorKind::Interrupted)) } else { Ok(()) };
    stop()?;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NONBLOCK | libc::O_NOFOLLOW);
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut file = opts.open(path)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return Err(io::Error::other("not a private log file"));
    }
    if !meta.is_file() || meta.len() > FILE_MAX {
        return Err(io::Error::other("not a regular job log within the file limit"));
    }
    let len = meta.len();
    let tail_start = len.saturating_sub(MAX_BYTES as u64);
    let mut count = 0;
    let mut bytes = [0; 32 << 10];
    let mut left = tail_start;
    while left > 0 {
        stop()?;
        let n = left.min(bytes.len() as u64) as usize;
        file.read_exact(&mut bytes[..n])?;
        count += bytes[..n].iter().filter(|&&b| b == b'\n').count();
        left -= n as u64;
    }
    stop()?;
    // Determine whether the byte limit starts inside a line.
    let boundary = if tail_start == 0 {
        true
    } else {
        file.seek(SeekFrom::Start(tail_start - 1))?;
        let mut previous = [0];
        file.read_exact(&mut previous)?;
        previous[0] == b'\n'
    };
    let mut tail = vec![0; (len - tail_start) as usize];
    file.read_exact(&mut tail)?;
    let tail_lines = tail.iter().filter(|&&b| b == b'\n').count() + usize::from(tail.last().is_some_and(|&b| b != b'\n'));
    count += tail_lines;
    let mut text = format!("\nLines in file: {count}.");
    if len == FILE_MAX {
        text.push_str(" Log reached its file size limit.");
    }
    if tail.is_empty() {
        return Ok(text);
    }
    let end = tail.len() - usize::from(tail.last() == Some(&b'\n'));
    let start = tail[..end].iter().enumerate().rev().filter(|(_, b)| **b == b'\n').nth(lines - 1).map_or(0, |(at, _)| at + 1);
    let mut shown = &tail[start..];
    let byte_cut = start == 0 && !boundary;
    if byte_cut {
        let skip = shown.iter().take_while(|&&b| b & 0xc0 == 0x80).count();
        shown = &shown[skip..];
    }
    let shown = String::from_utf8_lossy(shown);
    let from = shown.ceil_char_boundary(shown.len().saturating_sub(MAX_BYTES));
    if byte_cut || from != 0 || tail_lines < lines.min(count) {
        text.push_str(" Last lines cut to 8 KiB.");
    }
    text.push('\n');
    text.push_str(&shown[from..]);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_log_counts_lines_limits_utf8_and_can_stop_during_a_scan() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let contents = format!("first\n{}last", "é界".repeat(10_000));
        std::fs::write(file.path(), &contents).unwrap();
        let text = read_log(file.path(), 40, || false).unwrap();
        let (report, shown) = text[1..].split_once('\n').unwrap();
        assert_eq!(report, "Lines in file: 2. Last lines cut to 8 KiB.");
        assert!(shown.len() <= MAX_BYTES && shown.ends_with("last") && !shown.contains('\u{fffd}'));
        let calls = std::cell::Cell::new(0);
        let error = read_log(file.path(), 40, || {
            calls.set(calls.get() + 1);
            calls.get() == 3
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn job_log_marks_a_whole_line_omitted_by_the_byte_limit() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), format!("first\n{}", "x".repeat(MAX_BYTES))).unwrap();
        assert!(read_log(file.path(), 2, || false).unwrap().contains("Lines in file: 2. Last lines cut to 8 KiB."));
        assert!(!read_log(file.path(), 1, || false).unwrap().contains("cut"));
    }

    #[cfg(unix)]
    #[test]
    fn job_log_rejects_links() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("real.log");
        let link = dir.path().join("link.log");
        std::fs::write(&file, "data").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(read_log(&link, 40, || false).is_err());
        std::fs::remove_file(&link).unwrap();
        std::fs::hard_link(file, &link).unwrap();
        assert!(read_log(&link, 40, || false).is_err());
    }
}
