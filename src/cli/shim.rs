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

//! `collab mcp --as NAME`: the MCP server a Claude Code member starts. It
//! introduces itself to the main process and then only copies bytes between
//! stdio and the socket; it parses nothing. `ask` is the shell's commands'
//! client: one command as the person, one answer.

use std::io::{self, Write};
use std::thread;

use crate::platform::ipc::{self, Stream};
use crate::platform::paths::Paths;

pub(super) fn connect(paths: &Paths) -> io::Result<Stream> {
    ipc::connect(&paths.sock).map_err(|e| io::Error::new(e.kind(), format!("collab is not running for {} (start it with `collab`): {e}", paths.root.display())))
}

/// `collab say`, `read`, `tasks`, `status`: sends command `cmd` with `arg`
/// to the running collab as `name`, the person, and returns its answer.
/// `body` follows the command (a say's text, which may have line ends).
pub fn ask(paths: &Paths, name: &str, cmd: &str, arg: &str, body: &str) -> io::Result<String> {
    if member_pairs(cmd, std::env::var_os("COLLAB_MEMBER").is_some()) {
        return Err(io::Error::other(crate::runtime::pairing::MEMBER));
    }
    ask_on(connect(paths)?, name, cmd, arg, body)
}

/// `ask` on a connection that the caller made and can close.
pub(super) fn ask_on(mut sock: Stream, name: &str, cmd: &str, arg: &str, body: &str) -> io::Result<String> {
    send(&mut sock, name, cmd, arg, body)?;
    read_answer(sock)
}

/// The first half of `ask_on`: `read_answer` is the other.
pub(super) fn send(sock: &mut Stream, name: &str, cmd: &str, arg: &str, body: &str) -> io::Result<()> {
    sock.write_all(crate::runtime::server::CLI)?;
    // a say's length for its arg: a named pipe cannot end the writing alone
    let arg = if cmd == "say" { body.len().to_string() } else { arg.to_owned() };
    sock.write_all(format!("{name} {cmd} {arg}\n").as_bytes())?;
    sock.write_all(body.as_bytes())
}

/// A member's shell asks for a pairing code. The server checks the process
/// too: this also stops one that left collab's process tree.
fn member_pairs(cmd: &str, member: bool) -> bool {
    cmd == "pair" && member
}

#[test]
fn only_a_member_s_pairing_is_refused() {
    assert!(member_pairs("pair", true));
    assert!(!member_pairs("pair", false) && !member_pairs("web", true) && !member_pairs("read", true));
}

pub(super) fn read_answer(mut sock: Stream) -> io::Result<String> {
    if let Err(e) = ipc::shutdown_write(&sock) {
        // macOS can report NotConnected after the peer has sent its answer and closed.
        if !cfg!(unix) || e.kind() != io::ErrorKind::NotConnected {
            return Err(e);
        }
    }
    let mut out = String::new();
    io::Read::read_to_string(&mut sock, &mut out)?;
    match out.strip_prefix("error: ") {
        Some(e) => Err(io::Error::other(e.to_owned())),
        None => Ok(out),
    }
}

/// `mode` is "managed", "acp" or "btw", said after the name in the hello.
pub fn run(paths: &Paths, name: &str, mode: Option<&str>) -> io::Result<()> {
    let sock = connect(paths)?;
    let mut up = ipc::clone(&sock)?;
    up.write_all(b"collab-hello ")?;
    up.write_all(name.as_bytes())?;
    if let Some(m) = mode {
        up.write_all(b" ")?;
        up.write_all(m.as_bytes())?;
    }
    up.write_all(b"\n")?;
    thread::spawn(move || {
        let _ = relay(&mut io::stdin().lock(), &mut up);
        let _ = ipc::shutdown_write(&up);
        // a named pipe's other end sees no end of the writing: Claude Code
        // is gone, so the shim goes, and collab sees the member leave
        #[cfg(windows)]
        std::process::exit(0);
    });
    let mut down = sock;
    relay(&mut down, &mut io::stdout().lock())
}

/// Copies `from` to `to` as each read comes, until `from` ends. Not
/// `io::copy`: under Codex's app-server the member's MCP requests never
/// reached collab through it, while this loop and a Python relay passed
/// them. Why is not proven; io::copy's splice path on Linux is
/// the suspect.
pub(super) fn relay(from: &mut impl io::Read, to: &mut impl Write) -> io::Result<()> {
    let mut buf = vec![0; 64 << 10];
    loop {
        match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                to.write_all(&buf[..n])?;
                to.flush()?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn reads_the_answer_after_the_peer_closes() {
        let (client, mut peer) = Stream::pair().unwrap();
        peer.write_all(b"answer").unwrap();
        drop(peer);
        assert_eq!(read_answer(client).unwrap(), "answer");
    }
}
