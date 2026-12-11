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

//! The person approves remote MCP tools before Collab saves their settings.

use std::io::{self, BufRead, Write};
use std::path::Path;

use crate::mcp::Discovery;
use crate::mcp_config;

pub fn require_person(interactive: bool, member: bool) -> io::Result<()> {
    if member {
        return Err(io::Error::other("Only the person can change MCP servers. Run this outside the member."));
    }
    if !interactive {
        return Err(io::Error::other("Change MCP servers in an interactive terminal."));
    }
    Ok(())
}

pub fn add(
    dir: &Path,
    name: &str,
    address: &str,
    token: Option<&str>,
    mut input: impl BufRead,
    mut output: impl Write,
    discover: impl FnOnce(&str, &str, Option<&str>) -> io::Result<Discovery>,
) -> io::Result<bool> {
    if mcp_config::read(dir, name)?.is_some() {
        return Err(io::Error::other(format!("Remove MCP server {name} before adding it again.")));
    }
    mcp_config::endpoint(address).map_err(io::Error::other)?;
    if token.is_some_and(|t| !mcp_config::valid_token(t)) {
        return Err(io::Error::other("Enter one valid MCP bearer token."));
    }
    let Discovery { tools, refused } = discover(name, address, token)?;
    writeln!(output, "Tools from {}:", address.escape_debug())?;
    for tool in &tools {
        writeln!(output, "  {}: {}", tool.name.escape_debug(), tool.description.escape_debug())?;
    }
    if tools.is_empty() {
        writeln!(output, "  No usable tools.")?;
    }
    for tool in refused {
        writeln!(output, "  Skipped {}: {}", tool.name.escape_debug(), tool.why)?;
    }
    write!(output, "Add {name} with these tools? Type yes: ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 || answer.trim() != "yes" {
        return Ok(false);
    }
    mcp_config::save(dir, name, address, token, &tools)?;
    Ok(true)
}

pub fn list(dir: &Path, mut output: impl Write) -> io::Result<()> {
    for (name, server) in mcp_config::list(dir)? {
        let host = mcp_config::endpoint(&server.address).map_err(io::Error::other)?;
        writeln!(output, "{name}\t{}", host.escape_debug())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{Refused, Tool};

    #[test]
    fn mcp_add_discovers_before_it_saves_and_requires_explicit_consent() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let address = "https://example.invalid:8443/a";
        let mut out = Vec::new();
        let discover = |name: &str, addr: &str, token: Option<&str>| {
            assert_eq!((name, addr, token), ("one", address, None));
            assert!(!dir.exists());
            Ok(Discovery {
                tools: vec![Tool { name: "peek".to_owned(), description: "Look\n\x1b[31m".to_owned(), input_schema: serde_json::json!({}) }],
                refused: vec![Refused { name: "long".to_owned(), why: "the name is too long" }],
            })
        };
        assert!(!add(&dir, "one", address, None, &b"no\n"[..], &mut out, discover).unwrap());
        assert!(!dir.exists());
        assert!(add(&dir, "one", address, None, &b"yes\n"[..], &mut out, discover).unwrap());
        assert_eq!(mcp_config::list(&dir).unwrap().len(), 1);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(r"peek: Look\n\u{1b}[31m"));
        assert!(text.contains("Skipped long: the name is too long"));
        assert!(!text.contains('\x1b'));
        let mut out = Vec::new();
        list(&dir, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "one\texample.invalid\n");
    }

    #[test]
    fn mcp_mutations_require_the_persons_terminal() {
        assert!(require_person(true, false).is_ok());
        assert!(require_person(false, false).is_err());
        assert!(require_person(true, true).is_err());
    }
}
