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
use collab::cli::{locks, mcp_server, shim, stack, verify};
use collab::platform::paths::{MainFlow, Paths, person};
use collab::runtime::hub::valid_name;
use collab::runtime::mcp::Query;
use collab::runtime::member::sign_in::Provider;
use collab::runtime::server;
use collab::{app, tui};

mod project_worker;

fn login_api_key() -> std::io::Result<()> {
    if let Some(key) = hidden_input("OpenAI API key", "Enter the API key in an interactive terminal.")? {
        let stop = std::sync::atomic::AtomicBool::new(false);
        let note = Provider::group_account().save_key(key, &stop).map_err(|e| bad(e.into()))?;
        println!("{note}");
    }
    Ok(())
}

fn hidden_input(label: &str, not_terminal: &str) -> std::io::Result<Option<String>> {
    use crossterm::{event, terminal};
    use std::io::{self, IsTerminal, Write};

    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return Err(bad(not_terminal.into()));
    }
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = crossterm::execute!(std::io::stderr(), event::DisableBracketedPaste);
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }

    let key = {
        terminal::enable_raw_mode()?;
        let _restore = Restore;
        let mut out = io::stderr();
        crossterm::execute!(out, event::EnableBracketedPaste)?;
        write!(out, "{label} (input is hidden): ")?;
        out.flush()?;
        let mut key = String::new();
        loop {
            match event::read()? {
                event::Event::Key(k) if k.kind != event::KeyEventKind::Release => match k.code {
                    event::KeyCode::Enter => break Some(key),
                    event::KeyCode::Esc => break None,
                    event::KeyCode::Char('c' | 'd') if k.modifiers.contains(event::KeyModifiers::CONTROL) => break None,
                    event::KeyCode::Backspace => {
                        key.pop();
                    }
                    event::KeyCode::Char(c) if !k.modifiers.intersects(event::KeyModifiers::CONTROL | event::KeyModifiers::ALT) => {
                        key.push(c);
                    }
                    _ => {}
                },
                event::Event::Paste(paste) => key.push_str(&paste),
                _ => {}
            }
            if key.len() > 16 * 1024 {
                return Err(bad(format!("The {label} is too long.")));
            }
        }
    };
    eprintln!();
    Ok(key)
}

#[global_allocator]
static GLOBAL: stoolap_jemalloc::Jemalloc = stoolap_jemalloc::Jemalloc::new();

/// The commands: their section in `collab help`, name, one line there,
/// and the whole help `collab help NAME` shows.
const COMMANDS: &[(&str, &str, &str, &str)] = &[
    (
        "Run the group",
        "up",
        "run the group for a directory on this screen (the default)",
        "\
usage: collab [up] [DIR] [--members a,b,c] [--resume NAME=SESSION]... [--model M] [--permission-mode M] [--allow-origin HTTPS_ORIGIN] [--port N]

Runs the group for the project in DIR (default .) on this screen. The members
are the ones it last ran with there, each going on with its session; alice,
bob and carol the first time.

  --members a,b,c        start these members instead
  --resume NAME=SESSION  make NAME a member that goes on with a Claude Code
                         session of DIR (as a copy)
  --model M              set and keep the model for members with no saved model:
                         Antigravity: google/gemini-4-hydrogen
                         Claude Code: sonnet
                         OpenAI:      openai/gpt-6.2-astra
                         /model @name switches one member
  --permission-mode M    set when members ask before they act
                         auto: Claude Code checks each action for risk.
                           OpenAI and other endpoints run commands and
                           edits without asking.
                         default: ask before commands and edits.
                         acceptEdits: edit without asking, ask for commands.
                         plan: read only.
                         bypassPermissions: run commands and edits without
                           asking.
                         A command that only reads does not ask.
                         The group's rules always apply.
                         Members start in auto. Antigravity starts in
                         default and uses default for auto and
                         bypassPermissions.
  --port N               in Tern, serve the web page that /web opens on
                         127.0.0.1:N (1 to 65535); later starts keep N.
                         In a terminal, use collab web serve --port N

In the group, /help lists the screen's commands.

examples:
  collab                          the group for this directory
  collab ~/src/app --members ann,bob
  collab --resume ann=4f1c2e9a    ann goes on with that Claude Code session",
    ),
    (
        "Run the group",
        "serve",
        "run the group without a screen",
        "\
usage: collab serve [DIR]

Runs the group for DIR (default .) without a screen: the database and the
socket only, for members that join on their own (collab mcp --as NAME).",
    ),
    (
        "Run the group",
        "web",
        "open the group in a local browser",
        "\
usage: collab web serve [DIR] [--allow-origin HTTPS_ORIGIN] [--port N]

Run the group for DIR (default .) and print a loopback address and pairing code.
With --port N, use 127.0.0.1:N (1 to 65535); later starts keep N.
Press Enter for a new code. Press Ctrl+C to stop the group.
In a running Tern session, use /web instead.

Unless both stdin and stdout are a terminal, the address and the code go to
stdout, and the paired page asks the setup questions. /quit on the page stops
the group.",
    ),
    (
        "Work with the group",
        "status",
        "whether the group runs, who does what, your unread, the board",
        "\
usage: collab status [DIR]

Shows the group of the project in DIR (default .), or of the nearest
directory above it where a group has run, as git finds its repository: from
the running collab, who is online and what each does, the messages for you
not read yet on its screen, and the open and claimed tasks; when it does not
run, the members it last ran with and the board, read from its database
without changing it.

example:
  collab status ~/src/app",
    ),
    (
        "Work with the group",
        "say",
        "post a message to the group as you",
        "\
usage: collab say TEXT

Posts TEXT to the group running for this directory, or for the nearest one
above it, as you, the same as writing it on its screen: @name wakes that
member. Prints the message's id.

examples:
  collab say @alice the build is green again
  collab say \"$(cat notes.md)\"",
    ),
    (
        "Work with the group",
        "read",
        "print the group's latest messages",
        "\
usage: collab read [--json] [-n N]

Prints the latest N messages (default 20) of the group running for this
directory, or for the nearest one above it, oldest first. It marks nothing
read.

--json prints the same messages as one JSON object per line: id, author,
kind, at (the time in UTC), task (the task's number, or null) and body.

examples:
  collab read -n 50
  collab read --json -n 50",
    ),
    (
        "Work with the group",
        "tasks",
        "print the open and claimed tasks and polls",
        "\
usage: collab tasks

Prints the board of the group running for this directory, or for the
nearest one above it: the open and claimed tasks, and the open polls.",
    ),
    (
        "Work with the group",
        "stack",
        "print the commits on main that origin/main does not have, by task",
        "\
usage: collab stack
       collab stack pr BRANCH TASK|SHA|SHA..SHA ...
       collab stack pr --continue|--abort BRANCH
       collab stack adopt BRANCH [TASK|SHA|SHA..SHA ...]
       collab stack sync

For a project in the stack flow (collab main-flow stack). Prints each task
with commits on the local main that origin/main does not have, and each
such commit that belongs to no task, with the pull request branches that
carry them. It fetches and pushes nothing.

When a pull request of the stack merges, collab moves the local main to the
new origin/main with the rest of the stack. It does so by itself only when
no file on main changes. Otherwise it posts the difference and waits.

pr makes BRANCH from origin/main, or extends it, with the named commits in
the stack's order. A..B names the commits after A, up to B. It leaves out those that BRANCH carries. After a fix
merged, name the same task again. When a commit conflicts, resolve it in the
worktree that the reply names, run `git add` there, then use --continue.
--abort removes a build that did not end.

adopt records the stack commits that a branch made in another way carries,
and its head now. Without names it keeps the known commits: use it after
another program moved BRANCH.

sync fetches origin/main and tries that move now. If files on main would
change, it shows them and moves nothing. The user accepts exactly that
change with a second sync. The old main stays as refs/collab/main-before/N.",
    ),
    (
        "Tools",
        "screen",
        "draw the screen with made-up data",
        "\
usage: collab screen [SCENE] [--width W] [--height H] [--live]

Draws the screen with made-up data, to see a change to it without running the
group: in color on a terminal, as text otherwise. W and H are at least 10
(default 120x30). --live opens it in this terminal instead, its keys, clicks
and wheel working, still with no member running; Ctrl+D leaves. In tern,
--live draws it on tern's own screen (COLLAB_TSP=0: the terminal's).

scenes: group (default), commands, tasks, members, messages, message, spend,
tape, markdown, mcp-ask, mcp-ask-local, question, welcome, help

example:
  collab screen tasks --width 100
  collab screen group --live",
    ),
    (
        "Tools",
        "update",
        "install the newest release",
        "\
usage: collab update

Downloads the newest release's build and replaces a standalone collab. A
running collab does it on its own, hourly, unless it was built in a checkout
or COLLAB_NO_UPDATE is set. For a CLI bundled with Collab Desktop, update
the desktop installation instead.",
    ),
    (
        "Tools",
        "doctor",
        "check what collab needs here, with the fixes",
        "\
usage: collab doctor [DIR]

Checks what collab needs for the project in DIR (default .), a line each:
Claude Code, OpenAI and Antigravity sign-in; the endpoints saved for
Others; the agy path and version; git and whether DIR is a repository; gh
and its sign-in; the release, data and whether collab runs there. What is
missing comes with its fix after →; ✗ stops something and ! only takes
something from it.

In a saved group, a line for each member says whether its provider can
start it: ready, cannot start, or cannot tell. ready reads local state
only: it does not check the key, the quota or the endpoint over the
network. The command fails only when no member can start. With no group,
it fails when no provider is ready.

example:
  collab doctor ~/src/app",
    ),
    ("Tools", "mcp-server", "manage MCP servers for new member sessions", mcp_server::HELP),
    (
        "Tools",
        "lock",
        "run a command with a named resource lock",
        "usage: collab lock NAME -- COMMAND [ARGS ...]\n\
         Linux/macOS: wait for NAME under COLLAB_HOME, in arrival order. Run collab locks to see the holders and waiters.\n\
         Use a harness background job if waiting plus work can exceed the foreground timeout.\n\
         The lock ends when COMMAND exits, even if children keep running.\n\
         Commands that close or reuse the inherited lock descriptor can release the lock early and are not supported.\n\
         Example: collab lock build -- sh -c 'cargo fmt --check && cargo nextest run'",
    ),
    (
        "Tools",
        "locks",
        "list held resource locks",
        "usage: collab locks\n\
        List active resource locks under COLLAB_HOME on Linux and macOS, each with its waiters in order.",
    ),
    (
        "Tools",
        "verify",
        "run a member's test and keep its result",
        "usage: collab verify [--task ID] -- COMMAND [ARGS ...]\n\
         For members. Run COMMAND in the root of your worktree and keep its result on the receipt of your task.\n\
         Commit and rebase first. The result counts at this commit. A later commit or a rebase needs a new run.\n\
         It runs only when each file is in a commit or ignored.\n\
         It prints the last 15 lines, the file with the output (4 MiB at most) and the result. Its exit code is COMMAND's.\n\
         done does not run a $ line of the task again when each run of it at that commit passed.\n\
         Example: collab verify -- cargo nextest run lexer",
    ),
    (
        "Tools",
        "main-flow",
        "show or set how this project advances main",
        "usage: collab main-flow [local|pr|stack]\n\n\
         Without a mode, show the current setting. Local is the default.\n\
         In PR mode, deliver commits with done and a PR number. Only GitHub merges them.\n\
         In stack mode, collab merges approved work into the local main, as in local mode.\n\
         It records the commits of each task, and collab stack lists them. It pushes nothing.\n\
         Stop the group before changing its mode.",
    ),
    (
        "Tools",
        "scratch",
        "list the members' scratch directories, or delete finished tasks'",
        "\
usage: collab scratch [--clean] [DIR]

Lists the scratch directory of each member's task for the project in DIR
(default .): member, task, the task's state and size. A directory of a
merged or dropped task, or of a done task with no commit, can be deleted.

With --clean, it lists those directories and their total, then deletes
them. It keeps a member's own files outside its task directories, the
directories of members no longer in the group, and unfinished tasks'.
Collab never deletes scratch on its own.

example:
  collab scratch --clean",
    ),
    (
        "Tools",
        "retention",
        "preview or remove old OpenAI data in a stopped group",
        "\
usage: collab retention [DIR] [--sessions] [--apply]

Stop the group first. Without --apply, show what the 30-day cut can remove.
Use --sessions to preview unheld conversations older than 90 days instead.
With --apply, check a private backup and ask for typed confirmation in a
terminal before removing the listed data. This runs once. Ctrl-C stops it.
Spend totals are kept. Collab does not remove backups.",
    ),
    (
        "Tools",
        "login",
        "sign in with ChatGPT or save an OpenAI API key",
        "\
usage: collab login openai [--no-browser | --api-key]

Signs in with ChatGPT in a browser, so that OpenAI members use
your ChatGPT plan. collab registers as its own app the first time; the tokens
stay in collab's home (~/.collab/codex-login.json), yours alone, and collab
refreshes them.

With no browser here (or --no-browser), the command prints the steps: open
the address in a browser on any machine, sign in, and paste here the address
the browser ends on. Its page does not open there; this is expected.

  --no-browser   open no browser here, only print the steps
  --api-key      enter an API key without echo. API use is billed separately.

For API use, you can also set OPENAI_API_KEY instead of saving a key.

With `ssh -L 1455:127.0.0.1:1455 HOST`, a browser on your machine reaches
collab on HOST, and no paste is needed.",
    ),
    (
        "Tools",
        "logout",
        "sign out of ChatGPT or remove the saved OpenAI API key",
        "\
usage: collab logout openai --chatgpt | --api-key

--chatgpt revokes the ChatGPT sign-in and removes its tokens here.
--api-key removes the saved key. It does not unset OPENAI_API_KEY.",
    ),
    ("Tools", "version", "print collab's version (also --version, -V)", "usage: collab version\n\nPrints collab's version."),
    (
        "Run by collab itself",
        "mcp",
        "a member's MCP server",
        "\
usage: collab mcp --as NAME [--managed | --acp | --btw] [DIR]

The MCP server of member NAME, for claude --mcp-config: it joins the group
running for DIR (default .). --managed is a member collab started; --acp
one it started over ACP (Antigravity); --btw is a side question's fork of
one, which joins nothing and runs no tool.",
    ),
    (
        "Run by collab itself",
        "hook",
        "a member's PreToolUse hook",
        "\
usage: collab hook DATA [NAME]

A member's PreToolUse hook: refuses a call that breaks a rule in DATA/rules
(collab writes the file, with its first rules, when it runs the group), and
an edit of a file in DATA outside member NAME's own worktree.",
    ),
];

/// `collab help`: every command in its section, one line each.
fn overview() -> String {
    let mut out =
        String::from("collab: a group for you and your Antigravity, Claude Code and OpenAI agents on one repository\n\nusage: collab [COMMAND] [ARGS]");
    let width = COMMANDS.iter().map(|c| c.1.len()).max().unwrap_or(0) + 2;
    let mut section = "";
    for (s, name, line, _) in COMMANDS {
        if *s != section {
            section = s;
            out.push_str(&format!("\n\n{s}:"));
        }
        out.push_str(&format!("\n  {name:<width$}{line}"));
    }
    out.push_str("\n\ncollab help COMMAND shows a command's options and examples.");
    out
}

/// A command's whole help.
fn help_of(cmd: &str) -> Option<&'static str> {
    COMMANDS.iter().find(|c| c.1 == cmd).map(|c| c.3)
}

#[cfg(test)]
#[test]
fn the_overview_keeps_two_spaces_after_the_longest_name() {
    let text = overview();
    let mut columns = COMMANDS.iter().map(|(_, name, line, _)| {
        let row = text.lines().find(|l| l.starts_with(&format!("  {name}  "))).unwrap_or_else(|| panic!("{name}"));
        row.find(line).unwrap_or_else(|| panic!("{row}"))
    });
    let first = columns.next().unwrap();
    assert!(columns.all(|c| c == first));
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if collab::runtime::askpass::is_helper(std::env::args_os().next().as_deref()) {
        return collab::runtime::askpass::helper(&args.first().map(|prompt| prompt.to_string_lossy()).unwrap_or_default());
    }
    #[cfg(unix)]
    if let Some(tool) = collab::cli::watched::tool(std::env::args_os().next().as_deref()) {
        return collab::cli::watched::run(tool);
    }
    let _package = if cfg!(feature = "packaged-cli") {
        use collab::platform::{
            package::{self, Package},
            paths,
        };
        // The installer waits for its command while it holds the package lock.
        if let Some(result) = package::installer_command(&args) {
            return exit(result);
        }
        match paths::exe().and_then(|cli| Package::at(&cli)).and_then(|package| package.running()) {
            Ok(lock) => Some(lock),
            Err(error) => return exit(Err(error)),
        }
    } else {
        None
    };
    if let Some(result) = project_worker::command(&args) {
        return exit(result);
    }
    let resume = std::env::var_os(app::ResumeToken::ENV).and_then(|value| {
        // SAFETY: main has not started threads or child processes.
        unsafe { std::env::remove_var(app::ResumeToken::ENV) };
        app::ResumeToken::new(value)
    });
    // The runtime reads how it runs from this value, not from the environment.
    let mut run = collab::platform::run::Run::from_env();
    // SAFETY: main has not started threads or child processes.
    let start_lock = match unsafe { run.take_remote_start(&args) } {
        Ok(lock) => lock,
        Err(error) => return exit(Err(error)),
    };
    run.state();
    // A command's arguments are not collab flags. Keep their original bytes.
    if let [cmd, rest @ ..] = args.as_slice()
        && !matches!(rest, [flag] if flag == "-h" || flag == "--help")
    {
        if cmd == "lock" {
            return exit(locks::run(rest));
        }
        if cmd == "verify" {
            return verify::run(rest).map_or_else(|e| exit(Err(e)), ExitCode::from);
        }
    }
    let args: Vec<String> = args.into_iter().map(|arg| arg.into_string().expect("command arguments must be UTF-8")).collect();
    let first = args.first().map(String::as_str);
    // help on a command: `collab help up`, `collab up --help`; else the list
    let help = match first {
        Some("help") => Some(args.get(1).map_or("", String::as_str)),
        _ if args.iter().any(|a| a == "-h" || a == "--help") => Some(first.filter(|c| help_of(c).is_some()).unwrap_or("")),
        _ => None,
    };
    if let Some(cmd) = help {
        return match (cmd, help_of(cmd)) {
            ("", _) => {
                println!("{}", overview());
                ExitCode::SUCCESS
            }
            (_, Some(h)) => {
                println!("{h}");
                ExitCode::SUCCESS
            }
            (c, None) => {
                eprintln!("collab: no command {c:?}; collab help lists them");
                ExitCode::from(2)
            }
        };
    }
    let result = match first {
        Some("up") => up(&args[1..], resume.as_ref(), false, start_lock),
        None => up(&[], resume.as_ref(), false, start_lock),
        Some("--version" | "-V" | "version") if args.len() == 1 => {
            println!("collab {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(a) if a.starts_with("--") => up(&args, resume.as_ref(), false, start_lock),
        Some("serve") if args.len() <= 2 => serve(args.get(1).map(String::as_str)),
        Some("web") if args.get(1).is_some_and(|arg| arg == "serve") => {
            up(&args[2..], None, true, start_lock)
        }
        // Collab Desktop starts it over SSH; the help names no command for the person.
        #[cfg(unix)]
        Some("web") if args.len() == 2 && args[1] == "remote" => collab::cli::remote::run(),
        #[cfg(not(unix))]
        Some("web") if args.len() == 2 && args[1] == "remote" => {
            println!("{}", serde_json::json!({ "v": 1, "collab": env!("CARGO_PKG_VERSION") }));
            println!("{}", serde_json::json!({ "error": "listen", "text": "Collab Desktop cannot connect over SSH to a group on Windows." }));
            Ok(())
        }
        Some("stack") if args.len() > 1 => stack::run(&args[1..], person()).unwrap_or_else(|| Err(usage("stack"))),
        Some(c @ ("say" | "read" | "tasks" | "stack")) =>group(c, &args[1..]),
        Some("status") if args.len() <= 2 => status(&args[1..]),
        Some("mcp") => mcp(&args[1..]),
        Some("mcp-server") => mcp_server::configure(&args[1..], || usage("mcp-server"), hidden_input),
        Some("main-flow") => main_flow(&args[1..]),
        Some("locks") if args.len() == 1 => locks::list(),
        Some("screen") => screen(&args[1..]),
        Some("hook") if args.len() == 4 && args[3] == "--btw" => std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).map(|_| {
            println!(
                "{}",
                serde_json::json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"a side question runs no tool"}})
            );
        }),
        Some("hook") if args.len() == 7 && args[3] == "--agy" => agy_hook(&args[1], &args[2], &args[4], &args[5], &args[6], false),
        Some("hook") if args.len() == 8 && args[3] == "--agy" && args[7] == "--plan" => agy_hook(&args[1], &args[2], &args[4], &args[5], &args[6], true),
        Some("hook") if (2..=3).contains(&args.len()) => hook(&args[1], args.get(2).map(String::as_str)),
        Some("update") if args.len() == 1 => update(),
        Some(c @ ("login" | "logout")) if let Some(asked) = account(c, &args[1..]) => {
            let stop = std::sync::atomic::AtomicBool::new(false);
            match asked {
                Account::SaveKey => login_api_key(),
                Account::SignIn { browser } => Provider::group_account().sign_in_cli(&mut std::io::stdout(), browser, &stop).map_err(bad),
                Account::RemoveKey => Provider::group_account().remove_key().map(|note| println!("{note}")).map_err(bad),
                Account::SignOut => Provider::group_account().sign_out_cli(&mut std::io::stdout(), &stop).map_err(bad),
            }
        }
        Some("doctor") if args.len() <= 2 => doctor(args.get(1).map_or(".", String::as_str)),
        Some("retention") => retention(&args[1..]),
        Some("scratch") => scratch(&args[1..]),
        // a directory named like a command is still the command
        Some(d) if d != "web" && Path::new(d).is_dir() => up(&args, resume.as_ref(), false, start_lock),
        Some(c) if help_of(c).is_some() => Err(usage(c)),
        Some(c) => {
            eprintln!("collab: no command or directory {c:?}; collab help lists the commands");
            return ExitCode::from(2);
        }
    };
    exit(result)
}

fn exit(result: std::io::Result<()>) -> ExitCode {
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
    let interrupt = collab::platform::proc::Interrupt::catch();
    match collab::update::once(&|| interrupt.flag().load(std::sync::atomic::Ordering::Relaxed)).map_err(bad)? {
        Some((x, y, z)) => println!("collab {x}.{y}.{z} is installed; a running collab offers its restart"),
        None => println!("collab {a}.{b}.{c} is the newest release"),
    }
    Ok(())
}

/// `collab doctor [DIR]`: what collab needs there, a line each; it fails
/// when something stops collab.
fn doctor(dir: &str) -> std::io::Result<()> {
    if !Path::new(dir).is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("collab: {dir} is not a directory")));
    }
    match collab::cli::doctor::run(Path::new(dir))? {
        Ok(summary) => {
            println!("{summary}");
            Ok(())
        }
        Err(blocker) => Err(bad(blocker)),
    }
}

/// Claude Code's PreToolUse hook of a member: the group's rules in its data
/// directory `data`, the event on stdin, a refusal on stdout; `name` is the
/// member's, whose worktree is its own to edit.
fn hook(data: &str, name: Option<&str>) -> std::io::Result<()> {
    // a refusal's reason goes to collab's log, not to the member's stderr
    let log = collab::platform::log::Target::open(&Path::new(data).join("collab.log")).ok();
    let _scope = log.as_ref().map(|log| log.enter());
    let mut event = String::new();
    let read = std::io::Read::read_to_string(&mut std::io::stdin(), &mut event).map(|_| event);
    if let Some(out) = hook_answer(read, |event| collab::rules::hook_with_lock(Path::new(data), name, event, collab::cli::locks::held)) {
        // stdout gone: exit 2, which Claude Code takes as a refusal
        if std::io::Write::write_all(&mut std::io::stdout(), format!("{out}\n").as_bytes()).is_err() {
            std::process::exit(2);
        }
    }
    Ok(())
}

/// The hook's answer to the event it read: no failure lets the call go
/// on, so a hook that cannot answer refuses it.
fn hook_answer(read: std::io::Result<String>, answer: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    match read {
        Err(e) => Some(collab::rules::unread(&format!("stdin: {e}"))),
        Ok(event) => {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| answer(&event))).unwrap_or_else(|_| Some(collab::rules::unread("the hook panicked")))
        }
    }
}

#[cfg(test)]
#[test]
fn the_hook_refuses_when_it_cannot_read_stdin_or_panics() {
    let refused = collab::rules::unread("test");
    let read_failed = hook_answer(Err(std::io::Error::other("closed")), |_| None);
    assert_eq!(read_failed.as_deref(), Some(refused.as_str()));
    let panicked = hook_answer(Ok("{}".into()), |_| panic!("a bug in a rule"));
    assert_eq!(panicked.as_deref(), Some(refused.as_str()));
    assert_eq!(hook_answer(Ok("{}".into()), |_| None), None);
}

/// `plan`: the member started with `--permission-mode plan`.
fn agy_hook(data: &str, name: &str, cwd: &str, probe: &str, key: &str, plan: bool) -> std::io::Result<()> {
    use collab::harness::antigravity::{hook, plan_hook};
    let mut event = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut event)?;
    let hook = if plan { plan_hook } else { hook };
    println!("{}", hook(Path::new(data), name, Path::new(cwd), Path::new(probe), key, &event));
    Ok(())
}

/// Wrong arguments to `cmd`: its help, to stderr, exit 2.
fn usage(cmd: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, help_of(cmd).unwrap_or_default())
}

/// What `collab login` or `collab logout` asks for.
#[derive(Debug, PartialEq)]
enum Account {
    SignIn { browser: bool },
    SaveKey,
    SignOut,
    RemoveKey,
}

/// `cmd`'s arguments `rest` read; anything else gets the command's usage.
fn account(cmd: &str, rest: &[String]) -> Option<Account> {
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    match (cmd, rest.as_slice()) {
        ("login", ["openai", "--api-key"]) => Some(Account::SaveKey),
        ("login", ["openai"]) => Some(Account::SignIn { browser: true }),
        ("login", ["openai", "--no-browser"]) => Some(Account::SignIn { browser: false }),
        ("logout", ["openai", "--api-key"]) => Some(Account::RemoveKey),
        ("logout", ["openai", "--chatgpt"]) => Some(Account::SignOut),
        _ => None,
    }
}

#[cfg(test)]
#[test]
fn login_and_logout_take_openai_and_no_longer_codex() {
    let asked = |cmd: &str, rest: &[&str]| account(cmd, &rest.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>());
    assert_eq!(asked("login", &["openai"]), Some(Account::SignIn { browser: true }));
    assert_eq!(asked("login", &["openai", "--no-browser"]), Some(Account::SignIn { browser: false }));
    assert_eq!(asked("logout", &["openai", "--chatgpt"]), Some(Account::SignOut));
    assert_eq!(asked("login", &["openai", "--api-key"]), Some(Account::SaveKey));
    assert_eq!(asked("logout", &["openai", "--api-key"]), Some(Account::RemoveKey));
    for wrong in [&["codex"][..], &["codex", "--no-browser"], &["openai"], &[]] {
        assert_eq!(asked("logout", wrong), None, "{wrong:?}");
        if wrong != ["openai"] {
            assert_eq!(asked("login", wrong), None, "{wrong:?}");
        }
    }
}

fn bad(msg: String) -> std::io::Error {
    std::io::Error::other(msg)
}

/// The `--permission-mode` value as collab keeps it, or why no member starts:
/// an unknown mode would run commands unasked on an OpenAI member.
fn permission_mode(mode: &str) -> std::io::Result<&str> {
    match mode {
        "auto" | "default" | "acceptEdits" | "plan" | "bypassPermissions" => Ok(mode),
        "accept-edits" => Ok("acceptEdits"),
        _ => Err(bad(format!("unknown permission mode {mode:?}: use auto, default, acceptEdits, plan or bypassPermissions"))),
    }
}

#[cfg(test)]
#[test]
fn permission_mode_takes_only_the_modes_collab_knows() {
    for mode in ["auto", "default", "acceptEdits", "plan", "bypassPermissions"] {
        assert_eq!(permission_mode(mode).unwrap(), mode);
    }
    assert_eq!(permission_mode("accept-edits").unwrap(), "acceptEdits");
    for mode in ["dontAsk", "manual", "defualt", "Auto", ""] {
        let err = permission_mode(mode).unwrap_err().to_string();
        assert_eq!(err, format!("unknown permission mode {mode:?}: use auto, default, acceptEdits, plan or bypassPermissions"));
    }
}

fn warn_renamed_openai_env() {
    let renamed = ["COLLAB_NATIVE_URL", "COLLAB_NATIVE_TOKEN"];
    if renamed.iter().any(|name| std::env::var_os(name).is_some()) {
        eprintln!("collab: Use COLLAB_OPENAI_URL and COLLAB_OPENAI_TOKEN. Collab ignores the old names.");
    }
}

/// Registration only names a plain `up`. Do not discard a startup option
/// unless its effect is saved (the member list), or change the environment.
fn can_report_resume(args: &[String], env_set: impl Fn(&str) -> bool) -> bool {
    args.iter().filter(|arg| arg.starts_with('-')).all(|arg| arg == "--members")
        && !["COLLAB_HOME", "COLLAB_OPENAI_URL", "COLLAB_OPENAI_TOKEN"].into_iter().any(env_set)
}

#[cfg(test)]
#[test]
fn program_resume_only_reports_starts_that_plain_up_can_restore() {
    let eligible = |args: &[&str]| can_report_resume(&args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>(), |_| false);
    assert!(eligible(&[]));
    assert!(eligible(&["/repo"]));
    assert!(eligible(&["/repo", "--members", "ann,bob"]));
    for option in ["--resume", "--permission-mode", "--model", "--future-option"] {
        assert!(!eligible(&[option, "value"]), "{option}");
    }
    for key in ["COLLAB_HOME", "COLLAB_OPENAI_URL", "COLLAB_OPENAI_TOKEN"] {
        assert!(!can_report_resume(&[], |k| k == key), "{key}");
    }
}

fn up(args: &[String], resume: Option<&app::ResumeToken>, browser_only: bool, _start_lock: collab::platform::run::StartLock) -> std::io::Result<()> {
    warn_renamed_openai_env();
    let mut dir = None;
    let mut members = None;
    let mut allowed = None;
    let mut port = None;
    let mut opts = Options { model: None, permission_mode: None, human: String::new(), resume: Vec::new(), name: None, hub: None };
    let mut it = args.iter();
    let usage = || usage(if browser_only { "web" } else { "up" });
    while let Some(a) = it.next() {
        match a.as_str() {
            "--allow-origin" if allowed.is_none() => allowed = Some(collab::web::AllowedOrigin::parse(it.next().ok_or_else(usage)?)?),
            "--port" if port.is_none() => port = Some(it.next().and_then(|n| n.parse::<u16>().ok()).filter(|&n| n != 0).ok_or_else(usage)?),
            "--members" if !browser_only => members = Some(it.next().ok_or_else(usage)?.clone()),
            "--model" if !browser_only => opts.model = Some(it.next().ok_or_else(usage)?.clone()),
            "--permission-mode" if !browser_only => opts.permission_mode = Some(permission_mode(it.next().ok_or_else(usage)?)?.into()),
            "--resume" if !browser_only => {
                let (n, s) = it.next().and_then(|v| v.split_once('=')).ok_or_else(usage)?;
                opts.resume.push((n.to_owned(), s.to_owned()));
            }
            d if !d.starts_with('-') && dir.is_none() => dir = Some(d),
            _ => return Err(usage()),
        }
    }
    let paths = match dir {
        Some(dir) => Paths::for_dir(Path::new(dir))?,
        None => Paths::near(Path::new("."))?,
    };
    let attended = std::io::IsTerminal::is_terminal(&std::io::stdin()) && std::io::IsTerminal::is_terminal(&std::io::stdout());
    // `collab web serve` asks for the provider only on its page.
    let asks = !browser_only || !attended;
    let setup = asks && members.is_none() && opts.model.is_none() && opts.resume.is_empty() && !paths.has_group();
    // without --members, the group goes on with the members it last ran with here
    let mut names = match members {
        Some(m) => collab::platform::paths::names(&m),
        None => paths.members(),
    };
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
    opts.human = person();
    if names.contains(&opts.human) {
        return Err(bad(format!("a member cannot be named {}: that is you", opts.human)));
    }
    let resume = resume.filter(|_| can_report_resume(args, |key| std::env::var_os(key).is_some()));
    #[cfg(windows)]
    let expected = windows_restarts(resume, browser_only)?;
    #[cfg(not(windows))]
    let expected = true; // The inherited listener and same PID prove an exec on Unix.
    collab::platform::proc::own_ui_children()?;
    collab::platform::proc::raise_file_limit();
    let browser = app::BrowserOptions { headless: browser_only, attended, expected_restart: expected, allowed, port };
    let app::Outcome { restart, web, reopen } = tui::run(app::Instance::prepare(paths, names, opts, setup), resume, browser)?;
    if reopen {
        eprintln!("collab: The repository is ready. Collab Desktop opens the project again in a new container.");
        std::process::exit(app::Outcome::REOPEN);
    }
    if restart {
        // the same command again, from the file a new build may have replaced
        #[cfg(unix)]
        {
            let mut cmd = std::process::Command::new(collab::platform::paths::exe()?);
            cmd.args(std::env::args_os().skip(1));
            if let Some(token) = resume {
                token.for_restart(&mut cmd);
            }
            _start_lock.for_exec(&mut cmd);
            if let Some(web) = &web {
                web.arm()?;
            }
            let err = collab::platform::proc::exec(&mut cmd);
            return Err(bad(format!("restart: {err}")));
        }
        // Windows has no exec: this one ends, freeing the database and the
        // pipe, and the one waiting on it (windows_restarts) starts it again
        #[cfg(windows)]
        {
            if let Some(web) = &web {
                web.arm()?;
            }
            std::process::exit(RESTART);
        }
    }
    Ok(())
}

/// The exit code that asks windows_restarts for the group again.
#[cfg(windows)]
const RESTART: i32 = 75;

/// On Windows the group runs in a child of this process, which starts it
/// again, from the file a new build may have replaced, each time it ends
/// asking for that; it ends as the child ends otherwise. The child goes on.
#[cfg(windows)]
fn windows_restarts(resume: Option<&app::ResumeToken>, browser_only: bool) -> std::io::Result<bool> {
    const CHILD: &str = "COLLAB_GROUP_CHILD";
    if let Some(mode) = std::env::var_os(CHILD) {
        return Ok(mode == "restart");
    }
    // Keep the supervisor alive while the child handles Ctrl+C. Windows
    // delivers it to both processes, and the child does not inherit handlers.
    let _interrupt = browser_only.then(collab::platform::proc::Interrupt::try_catch).transpose()?;
    let mut mode = "start";
    loop {
        let mut cmd = std::process::Command::new(collab::platform::paths::exe()?);
        cmd.args(std::env::args_os().skip(1)).env(CHILD, mode);
        if let Some(token) = resume {
            token.for_restart(&mut cmd);
        }
        let status = cmd.status()?;
        if status.code() != Some(RESTART) {
            std::process::exit(status.code().unwrap_or(1));
        }
        mode = "restart";
    }
}

fn screen(args: &[String]) -> std::io::Result<()> {
    use std::io::IsTerminal;
    let (mut scene, mut width, mut height, mut live) = ("group", 120, 30, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut num = || it.next().and_then(|v| v.parse::<u16>().ok()).filter(|&n| n >= 10).ok_or_else(|| usage("screen"));
        match a.as_str() {
            "--width" => width = num()?,
            "--height" => height = num()?,
            "--live" => live = true,
            s if !s.starts_with('-') => scene = s,
            _ => return Err(usage("screen")),
        }
    }
    if live {
        return tui::try_screen(scene);
    }
    print!("{}", tui::screen(scene, width, height, std::io::stdout().is_terminal())?);
    Ok(())
}

/// `collab say`, `read`, `tasks`, `stack`: one command to the group running for this
/// directory, as the person; prints its answer.
fn group(cmd: &str, args: &[String]) -> std::io::Result<()> {
    // before or after `-n N`
    let (json, args) = match args {
        [flag, rest @ ..] | [rest @ .., flag] if cmd == "read" && flag == "--json" => (true, rest),
        _ => (false, args),
    };
    let (arg, body) = match (cmd, args) {
        ("say", [_, ..]) => (String::new(), args.join(" ")),
        ("read" | "tasks" | "stack", []) => (String::new(), String::new()),
        ("read", [n, count]) if n == "-n" => (count.clone(), String::new()),
        _ => return Err(usage(cmd)),
    };
    let cmd = if json { server::READ_JSON } else { cmd };
    // a say speaks as the person: a member posts with its own tool
    if cmd == "say" && std::env::var_os("COLLAB_MEMBER").is_some() {
        return Err(std::io::Error::other(server::MEMBER_SAY));
    }
    let paths = Paths::near(Path::new("."))?;
    // a group above here: say whose, so a say never lands there unseen
    if paths.root != collab::platform::paths::canonical(Path::new("."))? {
        eprintln!("collab: the group of {}", paths.root.display());
    }
    let out = shim::ask(&paths, &person(), cmd, &arg, &body).map_err(|e| match e.to_string() {
        why if json && why == format!("no command {cmd:?}") => {
            std::io::Error::other("The running Collab is too old for --json. Restart the group, then try again.")
        }
        _ => e,
    })?;
    let out = out.trim_end();
    // no message is no JSON line, not an empty one
    if !(json && out.is_empty()) {
        println!("{out}");
    }
    Ok(())
}

fn scratch(args: &[String]) -> std::io::Result<()> {
    let mut dir = None;
    let mut clean = false;
    for arg in args {
        match arg.as_str() {
            "--clean" if !clean => clean = true,
            arg if !arg.starts_with('-') && dir.is_none() => dir = Some(arg),
            _ => return Err(usage("scratch")),
        }
    }
    collab::cli::scratch::run(Path::new(dir.unwrap_or(".")), clean)
}

fn main_flow(args: &[String]) -> std::io::Result<()> {
    let mode = match args {
        [] => None,
        [mode] => Some(MainFlow::named(mode).ok_or_else(|| usage("main-flow"))?),
        _ => return Err(usage("main-flow")),
    };
    if mode.is_some() && std::env::var_os("COLLAB_MEMBER").is_some() {
        return Err(std::io::Error::other("Only the user can change the main flow. Ask them to run `collab main-flow` in their terminal."));
    }
    let paths = Paths::near(&std::env::current_dir()?)?;
    println!("Main flow: {}", server::main_flow(&paths, mode)?.name());
    Ok(())
}

fn retention(args: &[String]) -> std::io::Result<()> {
    use std::io::{self, IsTerminal};

    let mut dir = None;
    let mut apply = false;
    let mut sessions = false;
    for arg in args {
        match arg.as_str() {
            "--apply" if !apply => apply = true,
            "--sessions" if !sessions => sessions = true,
            arg if !arg.starts_with('-') && dir.is_none() => dir = Some(arg),
            _ => return Err(usage("retention")),
        }
    }
    let (input, output) = (io::stdin(), io::stdout());
    if apply && (!input.is_terminal() || !output.is_terminal()) {
        return Err(bad("retention --apply requires an interactive terminal for the preview and typed confirmation".into()));
    }
    let paths = Paths::near(Path::new(dir.unwrap_or(".")))?;
    let (db, _lock) = server::open_for_retention(&paths)?;
    let word = if sessions { "DELETE SESSIONS" } else { "DELETE" };
    let confirm = |out: &mut dyn io::Write| {
        writeln!(out, "Type {word} to confirm, or press Enter to keep all data.")?;
        out.flush()?;
        let mut line = String::new();
        input.read_line(&mut line)?;
        Ok(line.trim_end_matches(['\n', '\r']) == word)
    };
    let mut out = output.lock();
    let result = if sessions {
        collab::store::openai_retention::sessions::run(&db, &paths, apply, &mut out, confirm)
    } else {
        collab::store::openai_retention::run(&db, &paths, apply, &mut out, confirm)
    };
    let closed = db.close().map_err(|e| bad(e.to_string()));
    drop(db);
    result.and(closed).map_err(|e| {
        if matches!(
            e.get_ref().and_then(|source| source.downcast_ref::<stoolap::Error>()),
            Some(stoolap::Error::TableNotFound(_) | stoolap::Error::TableOrViewNotFound(_) | stoolap::Error::ColumnNotFound(_))
        ) {
            collab::platform::log::in_group(&paths.data, format_args!("collab: reading retention data: {e}"));
            bad("Retention needs a newer data format. Start `collab` here once to update it.".into())
        } else {
            e
        }
    })
}

/// `collab status [DIR]`: from the running collab, else from its database.
fn status(args: &[String]) -> std::io::Result<()> {
    let paths = Paths::near(Path::new(args.first().map_or(".", String::as_str)))?;
    let out = match shim::ask(&paths, &person(), "status", "", "") {
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => server::status_offline(&paths)?,
        r => r?,
    };
    println!("{}", out.trim_end());
    Ok(())
}

fn serve(dir: Option<&str>) -> std::io::Result<()> {
    warn_renamed_openai_env();
    let paths = match dir {
        Some(dir) => Paths::for_dir(Path::new(dir))?,
        None => Paths::near(Path::new("."))?,
    };
    collab::platform::proc::raise_file_limit();
    let (hub, accept) = server::start_standalone(&paths)?;
    // No screen to ask on. This command prints one line:
    // a reader of the first line may close the pipe after it.
    let shared = if app::nocommit::needed(&paths).is_some() { " (no git commit: the members all work in this directory)" } else { "" };
    eprintln!("collab: serving {} on {}{shared}", paths.root.display(), paths.sock.display());
    // no screen merges what is marked ready: this does
    server::merge_on_ready(hub, paths)?;
    let _ = accept.join();
    Ok(())
}

fn mcp(args: &[String]) -> std::io::Result<()> {
    let (name, rest) = match args {
        [flag, name, rest @ ..] if flag == "--as" => (name.as_str(), rest),
        _ => return Err(usage("mcp")),
    };
    let (mode, rest) = match rest {
        [m, rest @ ..] if matches!(m.as_str(), "--managed" | "--acp" | "--btw") => match rest {
            [flag, rest @ ..] if flag.strip_prefix("--").is_some_and(|set| Query::named(set).is_some()) => (Some(format!("{} {}", &m[2..], &flag[2..])), rest),
            _ => (Some(m[2..].to_owned()), rest),
        },
        _ => (None, rest),
    };
    let dir = match rest {
        [] => ".",
        [d] => d.as_str(),
        _ => return Err(usage("mcp")),
    };
    if !valid_name(name) {
        return Err(bad(format!("{name:?} is not a member name: use 1 to 32 of a-z 0-9 _ -")));
    }
    shim::run(&Paths::for_dir(Path::new(dir))?, name, mode.as_deref())
}
