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

//! `collab stack pr`, `adopt` and `sync`: asks the running collab for a pull
//! request branch of the stack (`runtime::server::stack::build`), or for the
//! stack's move to the new origin/main (`moves` there).

use std::io::{self, Write};

use crate::platform::paths::Paths;
use crate::runtime::server::stack::build::{Ask, HELLO, Request};
use crate::runtime::server::verify::write_line;

/// What `args`, the words after `collab stack`, ask for. None: not a use of
/// it.
fn asked(args: &[String]) -> Option<Ask> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    if words.iter().skip(2).any(|word| word.starts_with('-')) {
        return None;
    }
    match words[..] {
        ["sync"] => Some(Ask::Sync),
        ["pr", "--continue", branch] => Some(Ask::Continue { branch: branch.into() }),
        ["pr", "--abort", branch] => Some(Ask::Abort { branch: branch.into() }),
        ["pr", branch, first, ref rest @ ..] if !branch.starts_with('-') => Some(Ask::Pr { branch: branch.into(), names: names(&[&[first], rest].concat()) }),
        ["adopt", branch, ref rest @ ..] if !branch.starts_with('-') => Some(Ask::Adopt { branch: branch.into(), names: names(rest) }),
        _ => None,
    }
}

/// Asks as the member that runs this, or as the user `person`. None: `args`
/// are not a use of it.
pub fn run(args: &[String], person: String) -> Option<io::Result<()>> {
    asked(args).map(|ask| send(ask, person))
}

fn send(ask: Ask, person: String) -> io::Result<()> {
    let member = std::env::var("COLLAB_MEMBER").ok();
    let request = Request { member: member.is_some(), name: member.unwrap_or(person), ask };
    let mut stream = super::shim::connect(&Paths::near(&std::env::current_dir()?)?)?;
    stream.write_all(HELLO.as_bytes())?;
    write_line(&mut stream, &request)?;
    match super::shim::read_answer(stream)?.trim_end() {
        "" => Err(io::Error::other("The running Collab did not answer. It closed, or it is older than this program.")),
        text => {
            println!("{text}");
            Ok(())
        }
    }
}

#[test]
fn the_words_after_stack_are_one_of_its_uses() {
    let shown = |line: &str| {
        let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
        asked(&args).map(|ask| serde_json::to_string(&ask).unwrap())
    };
    for (line, ask) in [
        ("pr b 12 a1b2..c3d4", r#"{"pr":{"branch":"b","names":["12","a1b2..c3d4"]}}"#),
        ("pr --continue b", r#"{"continue":{"branch":"b"}}"#),
        ("pr --abort b", r#"{"abort":{"branch":"b"}}"#),
        ("adopt b", r#"{"adopt":{"branch":"b","names":[]}}"#),
        ("adopt b 12", r#"{"adopt":{"branch":"b","names":["12"]}}"#),
        ("sync", r#""sync""#),
    ] {
        assert_eq!(shown(line).as_deref(), Some(ask), "{line}");
    }
    for line in
        ["pr", "pr b", "pr --continue", "pr --continue b 12", "pr b --abort", "pr --force b 12", "adopt", "adopt --all", "list", "sync b", "sync --force"]
    {
        assert_eq!(shown(line), None, "{line}");
    }
}
