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

//! `collab verify -- COMMAND`, the member's side: runs the command in the
//! member's shell and tells collab how it ended
//! (`runtime::server::verify`).

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, PipeReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::names::VERIFY_USAGE;
use crate::platform::ipc::{self, Stream};
use crate::platform::paths::Paths;
use crate::platform::{files, proc};
use crate::runtime::server::verify::{Answer, HELLO, Request, Said, write_line};
use crate::runtime::server::{TAIL_BYTES, last_lines};

const POLL: Duration = Duration::from_millis(20);
/// How long the output can go on after the command's end: a program that it
/// left behind can hold the pipe for ever.
const LEFT: Duration = Duration::from_secs(1);
/// The most bytes of the output's start that the log keeps, and of its end.
const LOG_HALF: usize = 2 << 20;
/// The exit code of a shell for a command that it cannot start.
const NOT_STARTED: i32 = 127;

/// Returns the command's own exit code, or why it did not run.
pub fn run(args: &[OsString]) -> io::Result<u8> {
    let usage = || io::Error::new(io::ErrorKind::InvalidInput, VERIFY_USAGE);
    let words = args.iter().map(|arg| arg.to_str().map(str::to_owned)).collect::<Option<Vec<_>>>();
    let words = words.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "The command must be UTF-8."))?;
    let (task, argv) = match &words[..] {
        [flag, id, end, argv @ ..] if flag == "--task" && end == "--" => (Some(id.parse::<i64>().map_err(|_| usage())?), argv),
        [end, argv @ ..] if end == "--" => (None, argv),
        _ => return Err(usage()),
    };
    if argv.first().is_none_or(String::is_empty) {
        return Err(usage());
    }
    let member = std::env::var("COLLAB_MEMBER").ok().filter(|name| crate::names::valid_name(name));
    let member = member.ok_or_else(|| io::Error::other("Only a member that Collab runs can use collab verify."))?;
    let dir = std::env::current_dir()?;
    let stream = super::shim::connect(&Paths::near(&dir)?)?;
    let code = verify(stream, &Request { member, task, argv: argv.to_vec(), dir }, &mut io::stdout().lock())?;
    Ok(u8::try_from(code & 0xff).unwrap_or(1))
}

fn answer(reader: &mut impl BufRead) -> Option<Result<Answer, String>> {
    let mut line = String::new();
    let read = reader.read_line(&mut line).ok()?;
    (read > 0).then(|| serde_json::from_str(&line).map_err(|_| line.trim().trim_start_matches("error: ").to_owned()))
}

/// Runs what `request` asks for once collab allows it. Its exit code.
fn verify(mut stream: Stream, request: &Request, out: &mut impl Write) -> io::Result<i32> {
    stream.write_all(HELLO.as_bytes())?;
    write_line(&mut stream, request)?;
    let mut reader = BufReader::new(ipc::clone(&stream)?);
    let log = match answer(&mut reader) {
        Some(Ok(Answer::Run { log })) => log,
        Some(Ok(Answer::Refused { why }) | Err(why)) => return Err(io::Error::other(why)),
        _ => return Err(io::Error::other("The running Collab did not answer. It closed, or it is older than this program.")),
    };
    let mut program = match Program::start(request, &log) {
        Ok(program) => program,
        Err(e) => {
            let _ = write_line(&mut stream, &Said::Failed { why: e.to_string() });
            writeln!(out, "`{}` could not start: {e}", request.argv[0])?;
            writeln!(out, "{}", saved(answer(&mut reader)))?;
            return Ok(NOT_STARTED);
        }
    };
    // a collab that closed does not end the command
    let _ = write_line(&mut stream, &Said::Started { pid: program.child.id() });
    let (tx, answers) = mpsc::channel();
    thread::spawn(move || while answer(&mut reader).is_some_and(|answer| tx.send(answer).is_ok()) {});
    let start = Instant::now();
    let status = program.wait(&answers)?;
    let ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX);
    let tail = program.output.finish();
    let (exit, signal) = (status.code(), proc::signal_of(status));
    let _ = write_line(&mut stream, &Said::Ended { exit, signal, ms });
    let end = answers.into_iter().find(|answer| !matches!(answer, Ok(Answer::Stop)));
    if !tail.is_empty() {
        writeln!(out, "{tail}")?;
    }
    writeln!(out, "Output: {}", log.display())?;
    writeln!(out, "{}", saved(end))?;
    Ok(exit.or(signal.map(|n| 128 + n)).unwrap_or(1))
}

/// What collab says of the result that it got; none when it closed.
fn saved(end: Option<Result<Answer, String>>) -> String {
    match end {
        Some(Ok(Answer::Saved { text })) => {
            format!("{text}\nCommit and rebase first. The result counts at this commit. A later commit or a rebase needs a new run.")
        }
        Some(Err(text)) => text,
        _ => "Collab closed before it stored this result. Run the command again.".into(),
    }
}

struct Program {
    child: Child,
    output: Output,
}

impl Program {
    /// Runs the command in the folder that collab checked.
    fn start(Request { argv, dir, .. }: &Request, log: &Path) -> io::Result<Self> {
        let log = files::private_mode(OpenOptions::new().write(true).create(true).truncate(true)).open(log)?;
        // one pipe for both keeps the order of the lines
        let (from, to) = io::pipe()?;
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).current_dir(dir).stdin(Stdio::null()).stdout(to.try_clone()?).stderr(to);
        let child = proc::spawn_inside(&mut cmd)?;
        // the write ends that `cmd` has would keep the pipe open
        drop(cmd);
        Ok(Self { child, output: Output::read(from, log) })
    }

    /// Waits for the command's end, and ends it when collab says stop.
    fn wait(&mut self, answers: &Receiver<Result<Answer, String>>) -> io::Result<ExitStatus> {
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            match answers.recv_timeout(POLL) {
                Ok(Ok(Answer::Stop)) => proc::kill_inside(&mut self.child),
                Err(RecvTimeoutError::Disconnected) => thread::sleep(POLL),
                _ => {}
            }
        }
    }
}

/// The command's output, which a thread writes to the log.
struct Output {
    log: Arc<Mutex<Log>>,
    over: Receiver<()>,
}

impl Output {
    fn read(mut from: PipeReader, file: File) -> Self {
        let log = Arc::new(Mutex::new(Log { file, half: LOG_HALF, head: 0, end: VecDeque::new(), all: 0 }));
        let (tx, over) = mpsc::channel();
        let to = log.clone();
        thread::spawn(move || {
            let _over = tx;
            let mut buf = vec![0; TAIL_BYTES];
            loop {
                match from.read(&mut buf) {
                    Ok(0) => return,
                    Ok(n) => lock(&to).add(&buf[..n]),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => return,
                }
            }
        });
        Self { log, over }
    }

    /// Ends the log. The output's last lines.
    fn finish(&self) -> String {
        // the thread sends nothing: its end closes the channel
        let _ = self.over.recv_timeout(LEFT);
        lock(&self.log).finish()
    }
}

fn lock(log: &Mutex<Log>) -> MutexGuard<'_, Log> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A file of limited size: the scratch folder can be in memory. It keeps the
/// output's first and last bytes, `half` of each.
struct Log {
    file: File,
    half: usize,
    /// How much of the start it has.
    head: usize,
    /// The last `half` bytes until now: the file gets the ones after its
    /// start when the output has ended.
    end: VecDeque<u8>,
    /// How many bytes came.
    all: usize,
}

impl Log {
    fn add(&mut self, bytes: &[u8]) {
        let head = &bytes[..bytes.len().min(self.half - self.head)];
        // a full disk must not end the command
        let _ = self.file.write_all(head);
        self.head += head.len();
        self.all += bytes.len();
        self.end.extend(bytes);
        self.end.drain(..self.end.len().saturating_sub(self.half));
    }

    fn finish(&mut self) -> String {
        let end = self.end.make_contiguous();
        let from = self.all - end.len();
        if from > self.head {
            let _ = write!(self.file, "\n[collab left out {} bytes here]\n", from - self.head);
        }
        let _ = self.file.write_all(&end[self.head.saturating_sub(from)..]);
        last_lines(end)
    }
}

#[cfg(test)]
mod tests;
