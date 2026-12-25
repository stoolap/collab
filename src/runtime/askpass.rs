//! The question a program of the person's `$` command asks: sudo, ssh and
//! git start a helper for a password (`SUDO_ASKPASS` and the like). The
//! helper is this binary under the name `HELPER`. It asks collab on the
//! project's socket, and collab asks the person. The kernel says which
//! process asks: only one in the session of a running `$` command gets a
//! question, so a member's command gets none. The answer goes from the
//! person's screen through memory to the helper's output, and nowhere else.
//! Collab Desktop asks in the same way for the `ssh` of its connections, on
//! a socket of its own and with its own binary as the helper. On Windows the
//! socket is a named pipe, and a job object stands for the session.

use std::collections::HashMap;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::process::{Child, Command, ExitCode};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use crate::platform::command_shell;
use crate::platform::ipc::{self, Stream};
use crate::platform::proc::{self, Caller};
use crate::text::plain;

/// The helper's file name, which selects this mode of the binary: the
/// programs give it nothing but the prompt.
pub const HELPER: &str = "collab-askpass";
/// The first line of the helper's request: this and the prompt's length,
/// then ` confirm` if ssh said that it wants only a yes or a no.
pub(crate) const HELLO: &[u8] = b"collab-askpass ";
const CONFIRM: &str = "confirm";
const HELLO_BYTES: u64 = 64;
/// How long a connection of the desktop's socket has to say its first line.
const HELLO_WAIT: Duration = Duration::from_secs(5);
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
pub struct Question {
    /// The `$` command, by its process.
    pub shell: u32,
    pub caller: Option<Caller>,
    /// The program's own text, with no control character.
    pub prompt: String,
    /// ssh said that it wants only a yes or a no.
    pub confirm: bool,
    pub answer: mpsc::Sender<String>,
}

/// What a question wants, as far as collab can tell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// ssh's hint says a yes or a no.
    Confirm,
    /// ssh's question about an unknown host's key, which comes with no hint.
    /// Only its text says so: what the person types stays hidden.
    HostKey,
    Password,
}

impl Question {
    pub fn kind(&self) -> Kind {
        // The fixed texts of OpenSSH's sshconnect.c.
        let asks =
            self.prompt.starts_with("The authenticity of host '") && ["(yes/no/[fingerprint])?", "(yes/no)?"].iter().any(|end| self.prompt.ends_with(end));
        let again = ["Please type 'yes' or 'no':", "Please type 'yes', 'no' or the fingerprint:"].contains(&self.prompt.as_str());
        match self.confirm {
            true => Kind::Confirm,
            false if asks || again => Kind::HostKey,
            false => Kind::Password,
        }
    }
}

type Ask = Arc<dyn Fn(Question) + Send + Sync>;

#[derive(Default)]
pub struct Askpass(Mutex<State>);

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
        self.start_with(proc::spawn_group, command, ask)
    }

    /// `start` for the desktop, which has no console: on Windows the command
    /// opens no window, and it ends with this process.
    pub fn start_hidden(&self, command: &mut Command, ask: impl Fn(Question) + Send + Sync + 'static) -> io::Result<Child> {
        self.start_with(proc::spawn_hidden, command, ask)
    }

    fn start_with(
        &self,
        spawn: fn(&mut Command) -> io::Result<Child>,
        command: &mut Command,
        ask: impl Fn(Question) + Send + Sync + 'static,
    ) -> io::Result<Child> {
        let mut state = self.state();
        let child = spawn(command)?;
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

    /// Serves one connection of a socket that only helpers use.
    pub fn serve_helper(&self, stream: Stream, stopping: impl Fn() -> bool) -> io::Result<()> {
        ipc::read_timeout(&stream, Some(HELLO_WAIT))?;
        // A pipe has no such limit. Only a process of a running command may
        // make this read wait: it ends with its command.
        #[cfg(windows)]
        if !ipc::peer_pid(&stream).and_then(proc::session_of).is_some_and(|shell| self.may_ask(shell)) {
            return write!(&stream, "error: {NOT_YOURS}");
        }
        let mut reader = io::BufReader::new(ipc::clone(&stream)?);
        let mut line = Vec::new();
        reader.by_ref().take(HELLO_BYTES).read_until(b'\n', &mut line)?;
        match line.strip_prefix(HELLO) {
            Some(request) => self.serve(request, reader, stream, stopping),
            None => Ok(()),
        }
    }

    /// Serves one helper whose first line had `request` after `HELLO`.
    pub(crate) fn serve(&self, request: &[u8], reader: impl BufRead, mut stream: Stream, stopping: impl Fn() -> bool) -> io::Result<()> {
        let caller = ipc::peer_pid(&stream);
        match self.ask(request, reader, caller, stopping) {
            Ok(answer) => {
                stream.write_all(ANSWER)?;
                stream.write_all(answer.as_bytes())
            }
            Err(why) => write!(stream, "error: {why}"),
        }
    }

    fn ask(&self, request: &[u8], reader: impl BufRead, helper: Option<u32>, stopping: impl Fn() -> bool) -> Result<String, &'static str> {
        let (shell, ask, _waiting) = self.admit(helper.and_then(proc::session_of))?;
        let request = std::str::from_utf8(request).map_err(|_| OLD_COLLAB)?.trim_end();
        let (length, confirm) = match request.split_once(' ') {
            Some((length, CONFIRM)) => (length, true),
            _ => (request, false),
        };
        let length = length.parse::<usize>().ok().filter(|&n| n <= PROMPT_BYTES).ok_or(OLD_COLLAB)?;
        let mut prompt = Vec::with_capacity(length);
        reader.take(length as u64).read_to_end(&mut prompt).map_err(|_| NO_ANSWER)?;
        let (answer, answered) = mpsc::channel();
        ask(Question { shell, caller: helper.and_then(proc::caller_of), prompt: plain(&String::from_utf8_lossy(&prompt), PROMPT_CHARS), confirm, answer });
        loop {
            match answered.recv_timeout(Duration::from_millis(200)) {
                Ok(answer) => return Ok(answer),
                Err(mpsc::RecvTimeoutError::Timeout) if !stopping() && self.may_ask(shell) => {}
                Err(_) => return Err(NO_ANSWER),
            }
        }
    }
}

/// Lets `command`'s programs start the helper, kept in `data`.
pub fn offer(command: &mut Command, data: &Path, socket: &Path, program: &Path) -> io::Result<()> {
    command.env(SOCKET, socket);
    command_shell::askpass(command, &data.join(HELPER), program)
}

/// `offer` for the desktop's `ssh.exe`. Most people have no right to make a
/// link on Windows, so `program` is the helper under its own name.
#[cfg(windows)]
pub fn offer_program(command: &mut Command, socket: &Path, program: &Path) {
    command.env(SOCKET, socket).env("SSH_ASKPASS", program).env("SSH_ASKPASS_REQUIRE", "force");
}

/// Whether this process was started as the helper: under its name, or on
/// Windows as the program of `offer_program`.
pub fn is_helper(program: Option<&std::ffi::OsStr>) -> bool {
    #[cfg(windows)]
    if std::env::var_os(SOCKET).is_some()
        && let Some(helper) = std::env::var_os("SSH_ASKPASS")
        && let (Ok(helper), Ok(this)) = (Path::new(&helper).canonicalize(), std::env::current_exe().and_then(|this| this.canonicalize()))
        && helper == this
    {
        return true;
    }
    program.is_some_and(|program| Path::new(program).file_name().is_some_and(|name| name == HELPER))
}

/// The helper: the prompt is its argument, the answer its output.
pub fn helper(prompt: &str) -> ExitCode {
    let hint = std::env::var_os("SSH_ASKPASS_PROMPT").filter(|hint| !hint.is_empty());
    let confirm = hint.as_ref().is_some_and(|hint| hint == CONFIRM);
    // With another hint, ssh only tells something and reads no answer.
    if hint.is_some() && !confirm {
        return ExitCode::FAILURE;
    }
    let answer = match std::env::var_os(SOCKET) {
        Some(socket) => request(Path::new(&socket), prompt, confirm),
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

pub(crate) fn request(socket: &Path, prompt: &str, confirm: bool) -> io::Result<Vec<u8>> {
    let mut stream = ipc::connect(socket).map_err(|e| io::Error::new(e.kind(), format!("Collab does not answer: {e}")))?;
    let prompt = &prompt[..prompt.floor_char_boundary(PROMPT_BYTES)];
    stream.write_all(HELLO)?;
    let hint = if confirm { format!(" {CONFIRM}") } else { String::new() };
    stream.write_all(format!("{}{hint}\n{prompt}", prompt.len()).as_bytes())?;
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
