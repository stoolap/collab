//! A message from a member of another project on this machine. The server of
//! that group sends it, over the socket of the shell's commands:
//! "collab-cli MEMBER post LEN PROJECT". The header gets "ok" or "error: "
//! and why; only then the sender writes the LEN bytes of text, and gets
//! "#ID" or "error: " and why. A collab without this command answers the
//! header with its "no command" error.
//!
//! The check of the sender is no full isolation: a process of the same user
//! account can write the record that it reads.

use super::*;
use crate::platform::proc::PeerServer;
use std::time::Instant;

pub(super) const UNCHECKED: &str = "This group cannot check which group sends a message to it. Collab on Windows never can. Nothing was written. Ask the person to give the message to this group.";
pub(super) const NOT_SERVER: &str =
    "Collab cannot confirm that a group server which the person started sent this message. Nothing was written. Use the post tool of your own group.";
pub(super) const SAME_GROUP: &str = "This message comes from the same group. Nothing was written. Use the post tool without another project.";
pub(super) const BAD_HEADER: &str = "The header of this message is not valid. Nothing was written. Update Collab in both projects.";
pub(super) const EMPTY: &str = "The message is empty. Nothing was written. Send some text.";
pub(super) const INCOMPLETE: &str = "The text of this message did not arrive whole. Nothing was written. Send the message again.";
pub(super) const CLOSED: &str = "This group is closing. Nothing was written. Send the message again after it opens.";

/// How long the text may take after "ok".
const TEXT_TIME: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 30 });

pub(super) fn receive(shared: &door::Shared, member: &str, arg: &str, reader: BufReader<Stream>, mut stream: Stream) -> io::Result<()> {
    match accept(shared, member, arg, reader, &mut stream) {
        Ok(id) => write!(stream, "#{id}"),
        Err(why) => write!(stream, "error: {why}"),
    }
}

fn accept(shared: &door::Shared, member: &str, arg: &str, reader: BufReader<Stream>, stream: &mut Stream) -> Result<i64, String> {
    match shared.peer_server(stream) {
        PeerServer::Group => {}
        PeerServer::Own => return Err(SAME_GROUP.into()),
        PeerServer::NotServer => return Err(NOT_SERVER.into()),
        PeerServer::Unknown => return Err(UNCHECKED.into()),
    }
    let (len, project) =
        arg.split_once(' ').and_then(|(len, project)| Some((len.parse::<usize>().ok()?, project))).filter(|_| hub::valid_name(member)).ok_or(BAD_HEADER)?;
    if len == 0 {
        return Err(EMPTY.into());
    }
    if len > FRAME_MAX {
        return Err(FRAME_TOO_LONG.into());
    }
    if shared.is_stopping() {
        return Err(CLOSED.into());
    }
    let hub = shared.group()?.hub;
    stream.write_all(b"ok\n").map_err(|e| e.to_string())?;
    // Read outside admission, as the text of a `say`. The end of the group
    // closes the connection, and with it this read.
    let text = text(reader, stream, len).ok_or(INCOMPLETE)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(EMPTY.into());
    }
    let _work = hub.admit().filter(|_| !shared.is_stopping()).ok_or(CLOSED)?;
    hub.post(&crate::names::foreign_author(member, project), store::FOREIGN, text).map_err(|e| e.to_string())
}

/// The `len` bytes of text. None: they did not come whole in `TEXT_TIME`.
fn text(mut reader: BufReader<Stream>, stream: &Stream, len: usize) -> Option<String> {
    let end = Instant::now() + TEXT_TIME;
    let mut bytes = Vec::new();
    while bytes.len() < len {
        let left = end.checked_duration_since(Instant::now()).filter(|t| !t.is_zero())?;
        ipc::read_timeout(stream, Some(left)).ok()?;
        let part = match reader.fill_buf() {
            Ok(part) => &part[..part.len().min(len - bytes.len())],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if part.is_empty() {
            return None;
        }
        bytes.extend_from_slice(part);
        let read = part.len();
        reader.consume(read);
    }
    String::from_utf8(bytes).ok()
}
