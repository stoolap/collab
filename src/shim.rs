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
//! stdio and the socket; it parses nothing.

use std::io::{self, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::thread;

use crate::paths::Paths;

pub fn run(paths: &Paths, name: &str, managed: bool) -> io::Result<()> {
    let sock = UnixStream::connect(&paths.sock)
        .map_err(|e| io::Error::new(e.kind(), format!("collab is not running for {} (start it with `collab`): {e}", paths.root.display())))?;
    let mut up = sock.try_clone()?;
    up.write_all(b"collab-hello ")?;
    up.write_all(name.as_bytes())?;
    if managed {
        up.write_all(b" managed")?;
    }
    up.write_all(b"\n")?;
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut up);
        let _ = up.shutdown(Shutdown::Write);
    });
    let mut down = sock;
    io::copy(&mut down, &mut io::stdout().lock())?;
    Ok(())
}
