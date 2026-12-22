//! The question a program of the person's `$` command asks: sudo, ssh and
//! git start a helper for a password (`SUDO_ASKPASS` and the like). The
//! helper is this binary under the name `HELPER`. It asks collab on the
//! project's socket, and collab asks the person. The kernel says which
//! process asks: only one in the session of a running `$` command gets a
//! question, so a member's command gets none. The answer goes from the
//! person's screen through memory to the helper's output, and nowhere else.

use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitCode};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use crate::platform::command_shell;
use crate::platform::ipc::{self, Stream};
use crate::platform::proc::{self, Caller};

/// The helper's file name, which selects this mode of the binary: the
/// programs give it nothing but the prompt.
pub const HELPER: &str = "collab-askpass";
/// The first line of the helper's request: this and the prompt's length.
pub(crate) const HELLO: &[u8] = b"collab-askpass ";
const ANSWER: &[u8] = b"answer\n";
/// The helper's variable for the project's socket.
const SOCKET: &str = "COLLAB_ASKPASS_SOCKET";
const PROMPT_BYTES: usize = 4096;
const PROMPT_CHARS: usize = 1000;
/// The most questions that wait at once, over all `$` commands.
const WAITING: usize = 8;

const NOT_YOURS: &str = "Collab asks for a password only for a running `$` command of the person.";
const TOO_MANY: &str = "Too many programs wait for a password in Collab.";
const NO_ANSWER: &str = "No password was given in Collab.";
const OLD_COLLAB: &str = "The running Collab is older than this program and cannot ask for a password. Restart Collab, then try again.";

/// One question for the person. A dropped `answer` tells the program no.
pub(crate) struct Question {
    /// The `$` command, by its process.
    pub shell: u32,
    pub caller: Option<Caller>,
    /// The program's own text, with no control character.
    pub prompt: String,
    pub answer: mpsc::Sender<String>,
}

type Ask = Arc<dyn Fn(Question) + Send + Sync>;

#[derive(Default)]
pub(crate) struct Askpass(Mutex<State>);

#[derive(Default)]
struct State {
    shells: HashMap<u32, Ask>,
    waiting: usize,
}

/// A question that waits: its end makes room for another.
struct Waiting<'a>(&'a Askpass);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.state().waiting -= 1;
    }
}

impl Askpass {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a `$` command, whose session's programs can ask through `ask`
    /// until `end`. The lock makes a program that asks at once
    /// wait until its command is known.
    pub fn start(&self, command: &mut Command, ask: impl Fn(Question) + Send + Sync + 'static) -> io::Result<Child> {
        let mut state = self.state();
        let child = proc::spawn_group(command)?;
        state.shells.insert(child.id(), Arc::new(ask));
        Ok(child)
    }

    /// The `$` command ended or was stopped: what it left behind asks nothing.
    pub fn end(&self, shell: u32) {
        self.state().shells.remove(&shell);
    }

    fn may_ask(&self, shell: u32) -> bool {
        self.state().shells.contains_key(&shell)
    }

    fn admit(&self, shell: Option<u32>) -> Result<(u32, Ask, Waiting<'_>), &'static str> {
        let mut state = self.state();
        let (shell, ask) = shell.and_then(|shell| Some((shell, state.shells.get(&shell)?.clone()))).ok_or(NOT_YOURS)?;
        if state.waiting == WAITING {
            return Err(TOO_MANY);
        }
        state.waiting += 1;
        Ok((shell, ask, Waiting(self)))
    }

    /// Serves one helper whose first line had `length` after `HELLO`.
    pub fn serve(&self, length: &[u8], reader: impl BufRead, mut stream: Stream, stopping: impl Fn() -> bool) -> io::Result<()> {
        let caller = ipc::peer_pid(&stream);
        match self.ask(length, reader, caller, stopping) {
            Ok(answer) => {
                stream.write_all(ANSWER)?;
                stream.write_all(answer.as_bytes())
            }
            Err(why) => write!(stream, "error: {why}"),
        }
    }

    fn ask(&self, length: &[u8], reader: impl BufRead, helper: Option<u32>, stopping: impl Fn() -> bool) -> Result<String, &'static str> {
        let (shell, ask, _waiting) = self.admit(helper.and_then(proc::session_of))?;
        let length = std::str::from_utf8(length).ok().and_then(|n| n.trim_end().parse::<usize>().ok()).filter(|&n| n <= PROMPT_BYTES).ok_or(OLD_COLLAB)?;
        let mut prompt = Vec::with_capacity(length);
        reader.take(length as u64).read_to_end(&mut prompt).map_err(|_| NO_ANSWER)?;
        let (answer, answered) = mpsc::channel();
        ask(Question { shell, caller: helper.and_then(proc::caller_of), prompt: plain(&String::from_utf8_lossy(&prompt)), answer });
        loop {
            match answered.recv_timeout(Duration::from_millis(200)) {
                Ok(answer) => return Ok(answer),
                Err(mpsc::RecvTimeoutError::Timeout) if !stopping() && self.may_ask(shell) => {}
                Err(_) => return Err(NO_ANSWER),
            }
        }
    }
}

/// `text` as plain lines: no control or direction character, so a program
/// cannot draw over the question's own lines.
fn plain(text: &str) -> String {
    let hidden = |c: char| (c.is_control() && c != '\n') || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars().filter(|&c| !hidden(c)).take(PROMPT_CHARS).collect::<String>().trim().to_owned()
}

/// Lets `command`'s programs start the helper, kept in `data`.
pub(crate) fn offer(command: &mut Command, data: &Path, socket: &Path, program: &Path) -> io::Result<()> {
    command.env(SOCKET, socket);
    command_shell::askpass(command, &data.join(HELPER), program)
}

/// Whether this process was started as the helper.
pub fn is_helper(program: Option<&std::ffi::OsStr>) -> bool {
    program.is_some_and(|program| Path::new(program).file_name().is_some_and(|name| name == HELPER))
}

/// The helper: the prompt is its argument, the answer its output.
pub fn helper(prompt: &str) -> ExitCode {
    // ssh only tells something, or asks for a yes with no text: collab does neither.
    if std::env::var_os("SSH_ASKPASS_PROMPT").is_some_and(|hint| !hint.is_empty()) {
        return ExitCode::FAILURE;
    }
    let answer = match std::env::var_os(SOCKET) {
        Some(socket) => request(Path::new(&socket), prompt),
        None => Err(io::Error::other(NOT_YOURS)),
    };
    let written = answer.and_then(|mut answer| {
        answer.push(b'\n');
        io::stdout().write_all(&answer)
    });
    match written {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("collab: {e}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn request(socket: &Path, prompt: &str) -> io::Result<Vec<u8>> {
    let mut stream = ipc::connect(socket).map_err(|e| io::Error::new(e.kind(), format!("Collab does not answer: {e}")))?;
    let prompt = &prompt[..prompt.floor_char_boundary(PROMPT_BYTES)];
    stream.write_all(HELLO)?;
    stream.write_all(format!("{}\n{prompt}", prompt.len()).as_bytes())?;
    let mut reply = Vec::new();
    // An older collab closes with the prompt unread, which can be a reset.
    let _ = stream.read_to_end(&mut reply);
    if let Some(answer) = reply.strip_prefix(ANSWER) {
        return Ok(answer.to_vec());
    }
    Err(io::Error::other(match reply.strip_prefix(b"error: ") {
        Some(why) => String::from_utf8_lossy(why).into_owned(),
        None => OLD_COLLAB.into(),
    }))
}

#[cfg(all(test, unix))]
mod tests;
