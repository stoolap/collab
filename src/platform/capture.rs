// Copyright 2026 Stoolap Contributors
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Capture a command's output without waiting for a Unix pipe to close.
//! The reader writes into a `Sink` it shares: kept in memory for a
//! foreground command, or a file for a background job. A foreground sink
//! becomes a file sink under its lock (`Capture::hand`), so the same
//! reader goes on and no byte is lost or written twice.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
#[cfg(unix)]
use std::{
    os::fd::AsRawFd,
    time::{Duration, Instant},
};

#[cfg(unix)]
pub(crate) trait Pipe: Read + Send + AsRawFd {}
#[cfg(unix)]
impl<T: Read + Send + AsRawFd> Pipe for T {}

#[cfg(windows)]
pub(crate) trait Pipe: Read + Send {}
#[cfg(windows)]
impl<T: Read + Send> Pipe for T {}

/// The most of an output's end that is kept with a file.
pub(crate) const TAIL: usize = 4 << 10;

/// What a foreground capture gives back.
#[derive(Default)]
pub(crate) struct Output {
    pub kept: Vec<u8>,
    pub more: usize,
    pub cut: bool,
}

/// The last bytes of an output, and how many it had in all.
#[derive(Default)]
pub(crate) struct Tail {
    pub last: VecDeque<u8>,
    pub total: u64,
}

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        let bytes = &bytes[bytes.len().saturating_sub(TAIL)..];
        let over = (self.last.len() + bytes.len()).saturating_sub(TAIL);
        self.last.drain(..over);
        self.last.extend(bytes);
    }
}

static NO_TAIL: Tail = Tail { last: VecDeque::new(), total: 0 };

/// An output file: written up to `max` bytes; its end and size counted
/// past that too.
pub(crate) struct Written {
    file: File,
    path: PathBuf,
    written: u64,
    max: u64,
    tail: Tail,
    /// The first write that failed: the file stops there.
    failed: Option<String>,
}

impl Written {
    pub(crate) fn new(file: File, path: PathBuf, max: u64) -> Self {
        Self { file, path, written: 0, max, tail: Tail::default(), failed: None }
    }

    fn write(&mut self, bytes: &[u8]) {
        let room = usize::try_from(self.max.saturating_sub(self.written)).unwrap_or(usize::MAX).min(bytes.len());
        if room > 0 && self.failed.is_none() {
            match self.file.write_all(&bytes[..room]) {
                Ok(()) => self.written += room as u64,
                Err(e) => self.failed = Some(format!("could not write {}: {e}", self.path.display())),
            }
        }
        self.tail.push(bytes);
    }

    /// Its path, if it holds every byte written to it so far.
    fn whole(&self) -> io::Result<PathBuf> {
        match &self.failed {
            Some(why) => Err(io::Error::other(why.clone())),
            None => Ok(self.path.clone()),
        }
    }
}

/// Opens the file a foreground output moves to.
pub(crate) type Open = Box<dyn FnOnce() -> io::Result<Written> + Send>;

/// Where the reader writes.
pub(crate) enum Sink {
    /// A foreground command's: up to `limit` bytes kept, the rest
    /// counted. With `open`, the output past the limit opens a file
    /// (`spill`) that gets all of it from the first byte, so a move to the
    /// background loses none.
    Memory { kept: Vec<u8>, more: usize, limit: usize, open: Option<Open>, spill: Option<Written> },
    /// A background job's file.
    File(Written),
}

impl Sink {
    pub(crate) fn memory(limit: usize, open: Option<Open>) -> Self {
        Self::Memory { kept: Vec::new(), more: 0, limit, open, spill: None }
    }

    fn write(&mut self, bytes: &[u8]) {
        match self {
            Self::File(file) => file.write(bytes),
            Self::Memory { kept, more, limit, open, spill } => {
                let room = limit.saturating_sub(kept.len()).min(bytes.len());
                kept.extend_from_slice(&bytes[..room]);
                *more += bytes.len() - room;
                // a file prepared for a move gets every byte after it
                if let Some(file) = spill {
                    file.write(bytes);
                } else if room < bytes.len()
                    && let Some(open) = open.take()
                    && let Ok(mut file) = open()
                {
                    file.write(kept);
                    file.write(&bytes[room..]);
                    *spill = Some(file);
                }
            }
        }
    }

    /// Gives a foreground sink its file, if it has none, with every byte
    /// so far: each byte after goes to it too. Why not if a byte would be
    /// lost or its file could not be written. Its file's path.
    fn prepare(&mut self) -> io::Result<PathBuf> {
        match self {
            Self::File(file) => file.whole(),
            Self::Memory { kept, more, open, spill, .. } => {
                let file = match spill {
                    Some(file) => file,
                    None if *more == 0 => {
                        let open = open.take().ok_or_else(|| io::Error::other("the output has no file"))?;
                        let mut file = open()?;
                        file.write(kept);
                        spill.insert(file)
                    }
                    None => return Err(io::Error::other("the output past its first bytes has no file")),
                };
                file.whole()
            }
        }
    }

    /// Makes a prepared foreground sink a file sink. The job is kept by
    /// then: a write that failed since `prepare` is told at its end.
    fn hand(&mut self) {
        if let Self::Memory { spill, .. } = self
            && let Some(file) = spill.take()
        {
            *self = Self::File(file);
        }
    }

    /// The end of a file sink's output; none for a foreground one.
    pub(crate) fn tail(&self) -> &Tail {
        match self {
            Self::File(file) => &file.tail,
            Self::Memory { .. } => &NO_TAIL,
        }
    }

    /// Why a file sink's file stopped short, if a write failed.
    pub(crate) fn failed(&self) -> Option<&str> {
        match self {
            Self::File(file) => file.failed.as_deref(),
            Self::Memory { .. } => None,
        }
    }
}

pub(crate) fn lock(sink: &Mutex<Sink>) -> MutexGuard<'_, Sink> {
    sink.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Capture {
    /// True if it stopped before EOF.
    reader: std::thread::JoinHandle<io::Result<bool>>,
    #[cfg(unix)]
    wake: io::PipeWriter,
    sink: Arc<Mutex<Sink>>,
}

impl Capture {
    /// `pipe` must have no other reader. Keep up to `limit` bytes.
    pub(crate) fn start(pipe: impl Pipe + 'static, limit: usize) -> io::Result<Self> {
        Self::into(pipe, Sink::memory(limit, None))
    }

    /// `pipe` must have no other reader. Its bytes go to `sink`.
    pub(crate) fn into(mut pipe: impl Pipe + 'static, sink: Sink) -> io::Result<Self> {
        #[cfg(unix)]
        let (closed, wake) = io::pipe()?;
        let sink = Arc::new(Mutex::new(sink));
        let to = sink.clone();
        let reader = std::thread::Builder::new().spawn(move || {
            let mut buf = [0; 8192];
            #[cfg(unix)]
            let mut deadline = None;
            loop {
                #[cfg(unix)]
                if !readable(&pipe, &closed, &mut deadline)? {
                    return Ok(true);
                }
                let n = match pipe.read(&mut buf) {
                    Ok(0) => return Ok(false),
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                };
                lock(&to).write(&buf[..n]);
            }
        })?;
        Ok(Self {
            reader,
            #[cfg(unix)]
            wake,
            sink,
        })
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.reader.is_finished()
    }

    /// The sink it writes, shared.
    pub(crate) fn sink(&self) -> Arc<Mutex<Sink>> {
        self.sink.clone()
    }

    /// Writes all the output so far, and the rest after it, to a file as
    /// well: why not if a byte would be lost. Its path. A `finish` after
    /// it removes the file and gives the output as before.
    pub(crate) fn prepare(&self) -> io::Result<PathBuf> {
        lock(&self.sink).prepare()
    }

    /// After `prepare`, keeps the output in the file only.
    pub(crate) fn hand(&self) {
        lock(&self.sink).hand();
    }

    /// The caller ends the command's group first. On Windows, closing
    /// the job must close the command's output before the reader joins.
    /// A foreground output's file, if it opened one, is removed.
    pub(crate) fn finish(self) -> io::Result<Output> {
        #[cfg(unix)]
        drop(self.wake);
        let cut = self.reader.join().map_err(|_| io::Error::other("the command's output reader panicked"))??;
        let mut sink = lock(&self.sink);
        match &mut *sink {
            Sink::File(_) => Ok(Output { cut, ..Output::default() }),
            Sink::Memory { kept, more, spill, .. } => {
                if let Some(file) = spill.take() {
                    let _ = std::fs::remove_file(&file.path);
                }
                Ok(Output { kept: std::mem::take(kept), more: *more, cut })
            }
        }
    }
}

/// Wait for stdout or for its owner to end capture. After that signal,
/// collect the bytes still arriving, but never wait long for EOF. This is
/// the sole reader; nothing else can consume bytes after poll reports them.
#[cfg(unix)]
fn readable(pipe: &impl AsRawFd, closed: &io::PipeReader, deadline: &mut Option<Instant>) -> io::Result<bool> {
    const DRAIN: Duration = Duration::from_millis(50);
    loop {
        let wait = match *deadline {
            Some(end) if Instant::now() >= end => return Ok(false),
            Some(end) => end.saturating_duration_since(Instant::now()).as_millis().max(1) as i32,
            None => -1,
        };
        let mut fds = [
            libc::pollfd { fd: pipe.as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: if deadline.is_none() { closed.as_raw_fd() } else { -1 }, events: libc::POLLIN, revents: 0 },
        ];
        // SAFETY: both descriptors are held by the reader and `fds` is writable.
        match unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait) } {
            -1 => {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
            0 => return Ok(false),
            _ => {
                if fds[1].revents != 0 {
                    *deadline = Some(Instant::now() + DRAIN);
                }
                if fds[0].revents != 0 {
                    return Ok(true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn file(dir: &Path, name: &str) -> Written {
        let path = dir.join(name);
        Written::new(File::create(&path).unwrap(), path, 1 << 20)
    }

    /// A foreground sink handed over before and after its limit, with a
    /// write between its file's start and the move: its file holds every
    /// byte once, in order, and the end and size are right.
    #[test]
    fn a_handed_sink_keeps_every_byte_once() {
        let dir = tempfile::tempdir().unwrap();
        for (before, name) in [(10usize, "short"), (100, "spilled")] {
            let at = dir.path().to_path_buf();
            let mut sink = Sink::memory(64, Some(Box::new(move || Ok(file(&at, name)))));
            let bytes: Vec<u8> = (0..before + 50).map(|i| (i % 251) as u8).collect();
            for chunk in bytes[..before].chunks(7) {
                sink.write(chunk);
            }
            assert_eq!(matches!(sink, Sink::Memory { spill: Some(_), .. }), before > 64, "{name}");
            let path = sink.prepare().unwrap();
            sink.write(&bytes[before..before + 1]);
            sink.hand();
            for chunk in bytes[before + 1..].chunks(7) {
                sink.write(chunk);
            }
            let Sink::File(written) = &mut sink else { panic!("not a file") };
            written.file.flush().unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}");
            assert_eq!(sink.tail().total, bytes.len() as u64);
            assert_eq!(sink.tail().last.iter().copied().collect::<Vec<_>>(), bytes, "{name}");
        }
    }

    /// Past its limit with no file, a foreground sink cannot hand over.
    #[test]
    fn a_sink_that_lost_bytes_does_not_hand_over() {
        let mut sink = Sink::memory(4, Some(Box::new(|| Err(io::Error::other("no room")))));
        sink.write(b"0123456789");
        assert!(sink.prepare().is_err());
        let Sink::Memory { kept, more, .. } = &sink else { panic!("handed") };
        assert_eq!((kept.as_slice(), *more), (&b"0123"[..], 6));
    }

    /// A file that cannot be written gives no move, whether it opened when
    /// the output passed its limit or at the move: the bytes stay kept.
    #[test]
    fn a_file_that_cannot_be_written_does_not_hand_over() {
        let dir = tempfile::tempdir().unwrap();
        for (bytes, name) in [(&b"0123456789"[..], "spilled"), (&b"01"[..], "prepared")] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"").unwrap();
            let open = path.clone();
            // opened to read only, so its first write fails
            let mut sink = Sink::memory(4, Some(Box::new(move || Ok(Written::new(File::open(&open)?, open, 1 << 20)))));
            sink.write(bytes);
            let why = sink.prepare().unwrap_err().to_string();
            assert!(why.contains("could not write") && why.contains(name), "{why}");
            let Sink::Memory { kept, .. } = &sink else { panic!("{name} handed over") };
            assert_eq!(kept.as_slice(), &bytes[..bytes.len().min(4)], "{name}");
        }
    }

    /// A move that is prepared and not made leaves the foreground output
    /// as it was and removes its file.
    #[cfg(unix)]
    #[test]
    fn a_prepared_move_not_made_gives_the_output_and_removes_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().to_path_buf();
        let (read, mut write) = io::pipe().unwrap();
        let capture = Capture::into(read, Sink::memory(64, Some(Box::new(move || Ok(file(&at, "moved")))))).unwrap();
        write.write_all(b"before ").unwrap();
        let path = capture.prepare().unwrap();
        write.write_all(b"after").unwrap();
        drop(write);
        let out = capture.finish().unwrap();
        assert_eq!((out.kept.as_slice(), out.more, out.cut), (&b"before after"[..], 0, false));
        assert!(!path.exists());
    }
}
