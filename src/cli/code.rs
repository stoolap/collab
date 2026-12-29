//! Send one code question to the running group. The group checks the read rules.

use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};

use crate::platform::paths::Paths;
use crate::runtime::server::{code, verify::write_line};

pub const HELP: &str = "usage: collab code NAME [WORD ...]\n\
                      \x20      collab code PATH\n\
                      \x20      collab code PATH:NAME\n\n\
                      Find definitions, callers and tests. Give a path for an outline.\n\
                      Give a path and a name for one definition. Run it in your worktree.";

pub fn run(args: &[OsString]) -> io::Result<()> {
    let member = std::env::var("COLLAB_MEMBER").ok().filter(|name| crate::names::valid_name(name));
    let member = member.ok_or_else(|| io::Error::other("Only a member that Collab runs can use collab code."))?;
    let words = args.iter().map(|arg| arg.to_str().map(str::to_owned)).collect::<Option<Vec<_>>>();
    let words = words.filter(|v| code::valid_question(v)).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Give a name, words or a path."))?;
    let dir = std::env::current_dir()?;
    let mut stream = super::shim::connect(&Paths::near(&dir)?)?;
    stream.write_all(code::HELLO.as_bytes())?;
    write_line(&mut stream, &code::Request { member, words, dir })?;
    let mut line = String::new();
    BufReader::new(stream).take(code::FRAME_BYTES).read_line(&mut line)?;
    let reply: code::Reply = serde_json::from_str(&line).map_err(|_| io::Error::other("The running Collab did not answer the question."))?;
    writeln!(io::stdout().lock(), "{}", reply.text)
}
