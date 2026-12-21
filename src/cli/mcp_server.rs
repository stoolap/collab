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

//! The person approves personal MCP tools before Collab saves their settings.

use std::borrow::Cow;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::mcp::stdio::{self, quoted};
use crate::mcp::{self, Discovery, Tool};
use crate::mcp_config;
use crate::platform::paths::{Paths, project_id};

pub const HELP: &str = "\
usage: collab mcp-server add NAME URL
       collab mcp-server add NAME [--env VAR]... -- COMMAND [ARG]...
       collab mcp-server list
       collab mcp-server disable NAME
       collab mcp-server enable NAME
       collab mcp-server remove NAME
       collab mcp-server revoke NAME TOOL

Add discovers tools at URL and asks before saving. Enter a bearer token at
the hidden prompt, or leave it blank for a server that needs no token. Use
HTTPS, or plain HTTP with a loopback IP. The server and tools appear in new
sessions. Removing a server blocks its calls at once; a local server's
process can live until the next MCP step.

Run disable or enable in the project directory to change its setting.
List shows the project setting, not the tools in a running session.
New sessions use the setting.
Running OpenAI sessions use it after their next successful compaction.
For Claude Code and ACP, use /clear @member to start a new session.

With --, add shows the command, its program resolved to an absolute path,
and asks before it starts it, with no shell, to list its tools. Enter each
--env variable's value at a hidden prompt.";

pub fn configure(args: &[String], usage: impl FnOnce() -> io::Error, hidden_input: impl Fn(&str, &str) -> io::Result<Option<String>>) -> io::Result<()> {
    let dir = crate::settings_paths::mcp_directory()?;
    let person = || require_person(io::stdin().is_terminal() && io::stderr().is_terminal(), std::env::var_os("COLLAB_MEMBER").is_some());
    let [subcommand, args @ ..] = args else { return Err(usage()) };
    match (subcommand.as_str(), args) {
        ("list", []) => list(&dir, project_id(&Paths::near(Path::new("."))?.root), io::stdout().lock()),
        ("disable" | "enable", [name]) => {
            person()?;
            let paths = Paths::near(Path::new("."))?;
            let disabled = subcommand == "disable";
            mcp_config::set_project_disabled(&dir, name, project_id(&paths.root), disabled)?;
            let state = if disabled { "off" } else { "on" };
            println!("MCP server {name} is {state} for {}.", paths.root.display());
            println!("New sessions use the setting.");
            println!("Running OpenAI sessions use it after their next successful compaction.");
            println!("For Claude Code and ACP, use /clear @member to start a new session.");
            Ok(())
        }
        ("add", [name, rest @ ..]) if !rest.is_empty() => {
            person()?;
            if !mcp_config::valid_name(name) {
                return Err(io::Error::other("Use a valid MCP server name (a-z, 0-9, _, -; not collab)."));
            }
            let not_terminal = "Add MCP servers in an interactive terminal.";
            let saved = match target(rest).map_err(io::Error::other)? {
                Target::Address(address) => {
                    mcp_config::endpoint(&address).map_err(|reason| io::Error::other(format!("Invalid MCP address: {reason}.")))?;
                    let Some(token) = hidden_input("MCP token (leave blank if none)", not_terminal)? else { return Ok(()) };
                    let stop = AtomicBool::new(false);
                    add(
                        &dir,
                        name,
                        &address,
                        (!token.is_empty()).then_some(token.as_str()),
                        io::stdin().lock(),
                        io::stderr().lock(),
                        |name, address, token| mcp::discover(name, address, token, &stop).map_err(|error| io::Error::other(error.to_string())),
                    )?
                }
                Target::Command { env, command } => {
                    let command = Command::new(&command, env, std::env::var_os("PATH").as_deref()).map_err(io::Error::other)?;
                    add_command(
                        &dir,
                        name,
                        &command,
                        |k| hidden_input(&format!("Value of {k}"), not_terminal),
                        io::stdin().lock(),
                        io::stderr().lock(),
                        |name, launch| {
                            let interrupt = stdio::Interrupt::catch();
                            mcp::discover_stdio(name, launch, interrupt.flag()).map_err(|error| io::Error::other(error.to_string()))
                        },
                    )?
                }
            };
            if saved {
                added(name, io::stdout().lock())?;
            }
            Ok(())
        }
        ("revoke", [name, tool]) => {
            person()?;
            if mcp_config::revoke_always(&dir, name, tool)? {
                println!("Revoked Always Allow for {}.", crate::mcp_tools::title(name, tool));
            } else {
                println!("No Always Allow approval for {}.", crate::mcp_tools::title(name, tool));
            }
            Ok(())
        }
        ("remove", [name]) => {
            person()?;
            if mcp_config::remove(&dir, name)? {
                println!("Removed {name}. Its tools can no longer be called.");
            } else {
                println!("No MCP server named {name} is configured.");
            }
            let work = mcp_config::work_dir(&dir, name);
            if work.exists() {
                println!("{} keeps the server's files. Delete it when you no longer need them.", work.display());
            }
            Ok(())
        }
        _ => Err(usage()),
    }
}

/// Why a check failed, and what became of each Always Allow approval
/// whose tool the server changed.
pub(super) type Failed = (&'static str, Vec<String>);

/// Checks a saved server for doctor without calling a tool or starting a
/// local process.
pub(super) fn check<'a>(
    dir: &Path,
    name: &str,
    server: &'a mcp_config::Server,
    stop: &AtomicBool,
    limit: Duration,
) -> Result<(&'static str, Cow<'a, [Tool]>), Failed> {
    if let Some((program, _)) = server.command() {
        return if stdio::runnable(Path::new(program)) {
            Ok(("program present", Cow::Borrowed(server.definitions())))
        } else {
            Err(("program gone or cannot run; remove the server and add it again", Vec::new()))
        };
    }
    let token = mcp_config::token(dir, name, server).map_err(|_| ("cannot read credential", Vec::new()))?;
    match mcp::discover_within(name, &server.address, token.as_deref(), stop, limit) {
        Ok(list) if server.same_tools(&list.tools) => Ok(("tools unchanged", Cow::Owned(list.tools))),
        Ok(list) => Err(("tools changed; reapproval required", withdraw_changed(dir, name, server, &list.tools))),
        Err(_) => Err(("could not check tools", Vec::new())),
    }
}

/// Removes the Always Allow approval of each tool of server `name` that
/// `offered` does not have as approved, as a call would on the change:
/// what became of each.
fn withdraw_changed(dir: &Path, name: &str, server: &mcp_config::Server, offered: &[Tool]) -> Vec<String> {
    let offered: Vec<String> = offered.iter().map(mcp_config::fingerprint).collect();
    server
        .always_allowed_tools()
        .filter_map(|tool| {
            let hash = server.always_allowed_fingerprint(tool).filter(|hash| !offered.iter().any(|o| o == hash))?;
            let shown = tool.escape_debug();
            match mcp_config::revoke_matching(dir, name, tool, Some((server.registration(), hash))) {
                Ok(false) => None,
                Ok(true) => Some(format!("removed the Always Allow approval for tool {shown}")),
                Err(_) => Some(format!("could not remove the Always Allow approval for tool {shown}; run: collab mcp-server revoke {name} {shown}")),
            }
        })
        .collect()
}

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
    let found = discover(name, address, token)?;
    let Some(tools) = approve(name, &address.escape_debug().to_string(), found, &mut input, &mut output)? else {
        return Ok(false);
    };
    mcp_config::save(dir, name, address, token, &tools)?;
    Ok(true)
}

/// Shows what the server offers and asks; the tools the person took.
fn approve(name: &str, source: &str, found: Discovery, input: &mut impl BufRead, output: &mut impl Write) -> io::Result<Option<Vec<Tool>>> {
    let Discovery { tools, refused } = found;
    writeln!(output, "Tools from {source}:")?;
    for tool in &tools {
        writeln!(output, "  {}: {}", tool.name.escape_debug(), tool.description.escape_debug())?;
    }
    if tools.is_empty() {
        writeln!(output, "  No usable tools.")?;
    }
    for tool in refused {
        writeln!(output, "  Skipped {}: {}", tool.name.escape_debug(), tool.why)?;
    }
    Ok(confirm(&format!("Add {name} with these tools?"), input, output)?.then_some(tools))
}

fn confirm(question: &str, input: &mut impl BufRead, output: &mut impl Write) -> io::Result<bool> {
    write!(output, "{question} Type yes: ")?;
    output.flush()?;
    let mut answer = String::new();
    Ok(input.read_line(&mut answer)? != 0 && answer.trim() == "yes")
}

/// What `add` was given after the name.
#[derive(Debug, PartialEq)]
pub enum Target {
    Address(String),
    /// `--env` names, then the command and its arguments after `--`.
    Command {
        env: Vec<String>,
        command: Vec<String>,
    },
}

/// `URL`, or `[--env NAME]... -- COMMAND [ARG]...`.
pub fn target(args: &[String]) -> Result<Target, String> {
    if let [address] = args
        && address != "--"
    {
        return Ok(Target::Address(address.clone()));
    }
    let mut env = Vec::new();
    let mut rest = args;
    loop {
        match rest {
            [flag, name, more @ ..] if flag == "--env" => {
                if !mcp_config::valid_env_name(name) {
                    return Err(format!("Use a variable name of letters, digits and _: {}.", quoted(name)));
                }
                if env.contains(name) {
                    return Err(format!("Give --env {name} once."));
                }
                env.push(name.clone());
                rest = more;
            }
            [dash, command @ ..] if dash == "--" && !command.is_empty() => break Ok(Target::Command { env, command: command.to_vec() }),
            _ => break Err("Give a URL, or -- and the server's command.".into()),
        }
    }
}

/// A local server's command, resolved, before it runs.
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<String>,
}

impl Command {
    /// `command` with its program resolved from `path` to an absolute path,
    /// within the limits.
    pub fn new(command: &[String], env: Vec<String>, path: Option<&std::ffi::OsStr>) -> Result<Self, String> {
        let [program, args @ ..] = command else { return Err("Name the server's command after --.".into()) };
        if args.len() > stdio::ARGS_MAX {
            return Err(format!("Give the command {} arguments at most.", stdio::ARGS_MAX));
        }
        if env.len() > mcp_config::ENV_MAX {
            return Err(format!("Give {} variables at most.", mcp_config::ENV_MAX));
        }
        let program = stdio::resolve(program, path)?;
        if mcp_config::command_len(&program, args) > stdio::COMMAND_MAX {
            return Err(format!("The command has more than {} bytes; collab shows each byte before it runs.", stdio::COMMAND_MAX));
        }
        Ok(Self { program, args: args.to_vec(), env })
    }

    /// The command as the person approves it: each part on a line of its
    /// own, quoted, every byte visible.
    fn show(&self, name: &str, output: &mut impl Write) -> io::Result<()> {
        writeln!(output, "Command for MCP server {name}:")?;
        writeln!(output, "  program {}", quoted(&self.program))?;
        for (i, arg) in self.args.iter().enumerate() {
            writeln!(output, "  arg {:<4}{}", i + 1, quoted(arg))?;
        }
        for k in &self.env {
            let replaces = if stdio::INHERITED.contains(&k.as_str()) { "; it replaces the inherited one" } else { "" };
            writeln!(output, "  env     {k} (value hidden{replaces})")?;
        }
        writeln!(
            output,
            "It runs on this machine with your permissions and no sandbox. Approval fixes this path, not the file's contents: the file or what it starts can change later."
        )
    }
}

/// `add` of a local server: the command is shown and approved before it
/// runs; `ask` gets each variable's value, hidden, after that.
pub fn add_command(
    dir: &Path,
    name: &str,
    command: &Command,
    mut ask: impl FnMut(&str) -> io::Result<Option<String>>,
    mut input: impl BufRead,
    mut output: impl Write,
    discover: impl FnOnce(&str, &stdio::Launch) -> io::Result<Discovery>,
) -> io::Result<bool> {
    if mcp_config::read(dir, name)?.is_some() {
        return Err(io::Error::other(format!("Remove MCP server {name} before adding it again.")));
    }
    let work = mcp_config::work_dir(dir, name);
    if mcp_config::work_dir_used(&work)? {
        return Err(io::Error::other(format!(
            "{} holds the files of an earlier server {name}. Delete it, or add the server under another name.",
            work.display()
        )));
    }
    command.show(name, &mut output)?;
    if !confirm("Start it to list its tools?", &mut input, &mut output)? {
        return Ok(false);
    }
    let mut env = Vec::new();
    for k in &command.env {
        let Some(value) = ask(k)? else { return Ok(false) };
        if !mcp_config::valid_env_value(&value) {
            return Err(io::Error::other(format!("Enter a value of {k} with no NUL, 16 KiB at most.")));
        }
        env.push((k.clone(), value));
    }
    mcp_config::private_dir(dir)?;
    let launch = stdio::Launch { program: &command.program, args: &command.args, env: &env, dir: &work, stderr: true };
    let found = discover(name, &launch)?;
    let Some(tools) = approve(name, &quoted(&command.program), found, &mut input, &mut output)? else {
        return Ok(false);
    };
    mcp_config::save_stdio(dir, name, &command.program, &command.args, &env, &tools)?;
    Ok(true)
}

/// Says how a member gets the tools of a server that `add` saved.
pub fn added(name: &str, mut output: impl Write) -> io::Result<()> {
    writeln!(output, "Added {name}. Members get its tools in a new conversation. To start one, type /clear @member in collab.")
}

fn list(dir: &Path, project: u64, mut output: impl Write) -> io::Result<()> {
    for (name, server) in mcp_config::list(dir)? {
        let state = if mcp_config::project_disabled(dir, &name, project)? { "off" } else { "on" };
        match server.command() {
            Some((program, _)) => writeln!(output, "{name}\t{}\t{state}", quoted(program))?,
            None => writeln!(output, "{name}\t{}\t{state}", mcp_config::endpoint(&server.address).map_err(io::Error::other)?.escape_debug())?,
        }
        for tool in server.always_allowed_tools() {
            writeln!(output, "  Always Allow: {}", tool.escape_debug())?;
        }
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
        let mut said = Vec::new();
        added("one", &mut said).unwrap();
        assert_eq!(said, b"Added one. Members get its tools in a new conversation. To start one, type /clear @member in collab.\n");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(r"peek: Look\n\u{1b}[31m"));
        assert!(text.contains("Skipped long: the name is too long"));
        assert!(!text.contains('\x1b'));
        let mut out = Vec::new();
        list(&dir, 1, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "one\texample.invalid\ton\n");
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn add_takes_a_url_or_a_command_after_its_variables() {
        assert_eq!(target(&strings(&["https://example.invalid"])), Ok(Target::Address("https://example.invalid".into())));
        assert_eq!(
            target(&strings(&["--env", "FAKE_KEY", "--", "fake-server", "--env", "X"])),
            Ok(Target::Command { env: strings(&["FAKE_KEY"]), command: strings(&["fake-server", "--env", "X"]) })
        );
        for bad in [&["--"][..], &["--env", "1X", "--", "s"], &["--env", "A", "--env", "A", "--", "s"], &["a", "b"], &["--env", "A"]] {
            assert!(target(&strings(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_command_shows_every_hidden_character() {
        for (raw, shown) in [
            ("a\u{202e}b", r#""a\u{202e}b""#),
            ("a\u{200b}b", r#""a\u{200b}b""#),
            ("a\u{a0}b", r#""a\u{a0}b""#),
            ("a\nb", r#""a\nb""#),
            ("a\x1bb", r#""a\u{1b}b""#),
            ("a b\"", r#""a b\"""#),
        ] {
            assert_eq!(quoted(raw), shown);
        }
    }

    #[test]
    fn a_command_past_its_limits_is_refused_not_cut() {
        // a program each platform has, so only the limits refuse it
        let program = std::env::current_exe().unwrap().into_os_string().into_string().unwrap();
        let long = Command::new(&[program.clone(), "a".repeat(stdio::COMMAND_MAX)], Vec::new(), None).err().unwrap();
        assert!(long.contains("shows each byte"));
        let many: Vec<String> = std::iter::once(program).chain((0..=stdio::ARGS_MAX).map(|i| i.to_string())).collect();
        assert!(Command::new(&many, Vec::new(), None).is_err());
    }

    #[test]
    fn a_command_runs_only_after_the_person_approves_it() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        // absolute on each platform; the command never runs
        let program = std::env::temp_dir().join("fake server").into_os_string().into_string().unwrap();
        let shown = quoted(&program);
        let command = Command { program: program.clone(), args: strings(&["--path", "a\u{200b}"]), env: strings(&["FAKE_KEY", "PATH"]) };
        let mut out = Vec::new();
        let never = |_: &str, _: &stdio::Launch| -> io::Result<Discovery> { panic!("the command ran") };
        let asked = |_: &str| -> io::Result<Option<String>> { panic!("a value was asked") };
        assert!(!add_command(&dir, "local", &command, asked, &b"no\n"[..], &mut out, never).unwrap());
        assert!(!dir.exists());
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with(&format!(
            "Command for MCP server local:\n  program {shown}\n  arg 1   \"--path\"\n  arg 2   \"a\\u{{200b}}\"\n  env     FAKE_KEY (value hidden)\n  env     PATH (value hidden; it replaces the inherited one)\nIt runs on this machine with your permissions and no sandbox."
        )));

        let mut out = Vec::new();
        let ask = |k: &str| Ok(Some(format!("fake-{k}")));
        let discover = |name: &str, launch: &stdio::Launch| {
            assert_eq!((name, launch.program, launch.stderr), ("local", program.as_str(), true));
            assert_eq!(launch.env, [("FAKE_KEY".to_owned(), "fake-FAKE_KEY".to_owned()), ("PATH".to_owned(), "fake-PATH".to_owned())]);
            Ok(Discovery { tools: vec![Tool { name: "peek".into(), description: "Look".into(), input_schema: serde_json::json!({}) }], refused: vec![] })
        };
        assert!(add_command(&dir, "local", &command, ask, &b"yes\nyes\n"[..], &mut out, discover).unwrap());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(&format!("Tools from {shown}:\n  peek: Look\nAdd local with these tools? Type yes: ")));
        let mut out = Vec::new();
        list(&dir, 1, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), format!("local\t{shown}\ton\n"));

        // files an earlier server left: kept at remove, and no new add takes them
        let work = mcp_config::work_dir(&dir, "local");
        crate::platform::files::work_dir_ready(&work).unwrap();
        std::fs::write(work.join("data"), "kept").unwrap();
        assert!(mcp_config::remove(&dir, "local").unwrap());
        assert_eq!(std::fs::read_to_string(work.join("data")).unwrap(), "kept");
        let asked = |_: &str| -> io::Result<Option<String>> { panic!("a value was asked") };
        let error = add_command(&dir, "local", &command, asked, &b"yes\n"[..], Vec::new(), never).unwrap_err();
        assert!(error.to_string().contains("holds the files of an earlier server local"), "{error}");
    }

    #[test]
    fn mcp_mutations_require_the_persons_terminal() {
        assert!(require_person(true, false).is_ok());
        assert!(require_person(false, false).is_err());
        assert!(require_person(true, true).is_err());
    }

    #[test]
    fn list_shows_the_grant_until_the_person_revokes_it() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let tool = Tool { name: "read".into(), description: "Read".into(), input_schema: serde_json::json!({"type":"object"}) };
        mcp_config::save(&dir, "test", "https://example.invalid/mcp", None, std::slice::from_ref(&tool)).unwrap();
        let id = mcp_config::read(&dir, "test").unwrap().unwrap().registration().to_owned();
        mcp_config::allow_always(&dir, "test", &id, &tool.name, &mcp_config::fingerprint(&tool), || Ok(())).unwrap();
        let a = project_id(&home.path().join("a"));
        let b = project_id(&home.path().join("b"));
        let listed = |project| {
            let mut out = Vec::new();
            list(&dir, project, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };
        let on = "test\texample.invalid\ton\n  Always Allow: read\n";
        let off = "test\texample.invalid\toff\n  Always Allow: read\n";
        assert_eq!(listed(a), on);
        mcp_config::set_project_disabled(&dir, "test", a, true).unwrap();
        assert_eq!(listed(a), off);
        assert_eq!(listed(b), on);
        mcp_config::set_project_disabled(&dir, "test", a, false).unwrap();
        assert_eq!(listed(a), on);
        mcp_config::set_project_disabled(&dir, "test", a, true).unwrap();
        assert!(mcp_config::revoke_always(&dir, "test", "read").unwrap());
        assert!(!mcp_config::revoke_always(&dir, "test", "read").unwrap());
        assert_eq!(listed(a), "test\texample.invalid\toff\n");
        assert_eq!(listed(b), "test\texample.invalid\ton\n");
    }

    #[test]
    fn mcp_project_switch_requires_a_registered_name_and_remove_clears_every_project() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let add = || mcp_config::save(&dir, "test", "https://example.invalid/mcp", None, &[]).unwrap();
        add();
        for name in ["../test", "test/other", "..", "test.off", "unknown"] {
            assert!(mcp_config::set_project_disabled(&dir, name, 1, true).is_err(), "{name}");
        }
        for project in [1, 2] {
            mcp_config::set_project_disabled(&dir, "test", project, true).unwrap();
            mcp_config::set_project_disabled(&dir, "test", project, true).unwrap();
            assert!(mcp_config::project_disabled(&dir, "test", project).unwrap());
        }
        assert!(mcp_config::remove(&dir, "test").unwrap());
        assert!(!dir.join("test.off").exists());
        add();
        for project in [1, 2] {
            assert!(!mcp_config::project_disabled(&dir, "test", project).unwrap());
        }
    }
}
