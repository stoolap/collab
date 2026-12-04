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

use std::path::Path;
use std::process::ExitCode;

use collab::agents::Options;
use collab::hub::valid_name;
use collab::paths::Paths;
use collab::{server, shim, tui};

#[global_allocator]
static GLOBAL: stoolap_jemalloc::Jemalloc = stoolap_jemalloc::Jemalloc::new();

const USAGE: &str = "\
collab: a group of Claude Code agents and you, working on one repository

  collab            run the group for this directory: the members it last ran
                    with here, each going on with its session; alice, bob
                    and carol the first time

usage:
  collab [up] [DIR] [--members a,b,c] [--resume NAME=SESSION]... [--model M] [--permission-mode M]
        run the group for the project in DIR (default .) on this screen;
        members default to the last ones there, else alice,bob,carol;
        --members a,b,c starts those instead; --resume makes NAME a member
        that goes on with a Claude Code session of DIR (as a copy);
        the members' permission mode defaults to auto
  collab serve [DIR]
        run the group without a screen, for members that join on their own
  collab mcp --as NAME [--managed] [DIR]
        the MCP server of member NAME (for claude --mcp-config)
  collab screen [SCENE] [--width W] [--height H]
        draw the screen with made-up data, to see a change to it without
        running the group; in color on a terminal, as text otherwise;
        scenes: group (default), commands, tasks, members, welcome
  collab update
        download the newest release's build and put it in place of this
        one; a running collab does it on its own, hourly, unless it was
        built in a checkout or COLLAB_NO_UPDATE is set
  collab hook DATA
        a member's PreToolUse hook: refuses a call that breaks a rule in
        DATA/rules (collab writes the file, with its first rules, on up)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") || args.first().is_some_and(|a| a == "help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let result = match args.first().map(String::as_str) {
        Some("up") => up(&args[1..]),
        None => up(&[]),
        Some(a) if a.starts_with("--") => up(&args),
        Some("serve") if args.len() <= 2 => serve(args.get(1).map_or(".", String::as_str)),
        Some("mcp") => mcp(&args[1..]),
        Some("screen") => screen(&args[1..]),
        Some("hook") if args.len() == 2 => hook(&args[1]),
        Some("update") if args.len() == 1 => update(),
        // last: a directory named like a command is still the command
        Some(d) if Path::new(d).is_dir() => up(&args),
        _ => Err(usage()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
        Err(e) => {
            eprintln!("collab: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `collab update`: the newest release installed, or this one said to be it.
fn update() -> std::io::Result<()> {
    let (a, b, c) = collab::update::current();
    match collab::update::once().map_err(bad)? {
        Some((x, y, z)) => println!("collab {x}.{y}.{z} is installed; a running collab offers its restart"),
        None => println!("collab {a}.{b}.{c} is the newest release"),
    }
    Ok(())
}

/// Claude Code's PreToolUse hook of a member: the group's rules in its data
/// directory `data`, the event on stdin, a refusal on stdout.
fn hook(data: &str) -> std::io::Result<()> {
    let mut event = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut event)?;
    if let Some(out) = collab::rules::hook(Path::new(data), &event) {
        println!("{out}");
    }
    Ok(())
}

fn usage() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, USAGE)
}

fn bad(msg: String) -> std::io::Error {
    std::io::Error::other(msg)
}

fn up(args: &[String]) -> std::io::Result<()> {
    let mut dir = ".";
    let mut members = None;
    let mut opts = Options { model: None, permission_mode: None, human: String::new(), resume: Vec::new(), name: None };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--members" => members = Some(it.next().ok_or_else(usage)?.clone()),
            "--model" => opts.model = Some(it.next().ok_or_else(usage)?.clone()),
            "--permission-mode" => opts.permission_mode = Some(it.next().ok_or_else(usage)?.clone()),
            "--resume" => {
                let (n, s) = it.next().and_then(|v| v.split_once('=')).ok_or_else(usage)?;
                opts.resume.push((n.to_owned(), s.to_owned()));
            }
            d if !d.starts_with('-') && dir == "." => dir = d,
            _ => return Err(usage()),
        }
    }
    let paths = Paths::for_dir(Path::new(dir))?;
    // without --members, the group goes on with the members it last ran with here
    let members = members.or_else(|| paths.last_members()).unwrap_or_else(|| "alice,bob,carol".into());
    let mut names: Vec<String> = members.split(',').map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect();
    for (n, _) in &opts.resume {
        if !names.contains(n) {
            names.insert(0, n.clone());
        }
    }
    for n in &names {
        if !valid_name(n) {
            return Err(bad(format!("{n:?} is not a member name: use 1 to 32 of a-z 0-9 _ -")));
        }
    }
    opts.human = std::env::var("USER").map(|u| u.to_lowercase()).ok().filter(|u| valid_name(u)).unwrap_or_else(|| "you".into());
    if names.contains(&opts.human) {
        return Err(bad(format!("a member cannot be named {}: that is you", opts.human)));
    }
    if tui::run(paths, names, opts)? {
        // the same command again, from the file a new build may have replaced
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(collab::paths::exe()?).args(std::env::args_os().skip(1)).exec();
        return Err(bad(format!("restart: {err}")));
    }
    Ok(())
}

fn screen(args: &[String]) -> std::io::Result<()> {
    use std::io::IsTerminal;
    let (mut scene, mut width, mut height) = ("group", 120, 30);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut num = || it.next().and_then(|v| v.parse::<u16>().ok()).filter(|&n| n >= 10).ok_or_else(usage);
        match a.as_str() {
            "--width" => width = num()?,
            "--height" => height = num()?,
            s if !s.starts_with('-') => scene = s,
            _ => return Err(usage()),
        }
    }
    print!("{}", tui::screen(scene, width, height, std::io::stdout().is_terminal())?);
    Ok(())
}

fn serve(dir: &str) -> std::io::Result<()> {
    let paths = Paths::for_dir(Path::new(dir))?;
    let (_hub, accept) = server::start(&paths)?;
    eprintln!("collab: serving {} on {}", paths.root.display(), paths.sock.display());
    let _ = accept.join();
    Ok(())
}

fn mcp(args: &[String]) -> std::io::Result<()> {
    let (name, rest) = match args {
        [flag, name, rest @ ..] if flag == "--as" => (name.as_str(), rest),
        _ => return Err(usage()),
    };
    let (managed, rest) = match rest {
        [m, rest @ ..] if m == "--managed" => (true, rest),
        _ => (false, rest),
    };
    let dir = match rest {
        [] => ".",
        [d] => d.as_str(),
        _ => return Err(usage()),
    };
    if !valid_name(name) {
        return Err(bad(format!("{name:?} is not a member name: use 1 to 32 of a-z 0-9 _ -")));
    }
    shim::run(&Paths::for_dir(Path::new(dir))?, name, managed)
}
