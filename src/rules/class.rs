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

//! What kind of work a native member's tool call is, for the usage record
//! (`openai_tool_calls`). It gives no permission and refuses nothing.

use super::*;

/// A call's class. A shell command with more than one takes the last of
/// them in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Class {
    Other,
    Collab,
    Read,
    Search,
    /// `collab code`, the code map.
    Map,
    BuildTest,
    Edit,
}

impl Class {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Class::Other => "other",
            Class::Collab => "collab",
            Class::Read => "read",
            Class::Search => "search",
            Class::Map => "map",
            Class::BuildTest => "build_test",
            Class::Edit => "edit",
        }
    }
}

/// The class of a native member's call of `tool` with `args`, its JSON text.
pub(crate) fn class(tool: &str, args: &str) -> Class {
    match tool {
        "shell" => serde_json::from_str::<serde_json::Value>(args).ok().and_then(|a| a["command"].as_str().map(shell_class)).unwrap_or(Class::Other),
        "apply_patch" | "move_lines" => Class::Edit,
        "view_image" => Class::Read,
        "browser" | "compare_shots" | "job_status" | "stop_job" => Class::Other,
        _ if tool.starts_with("mcp__") => Class::Other,
        _ => Class::Collab,
    }
}

/// The class of a shell `command`. A script file it runs is not read: what
/// that writes is not seen here.
pub(crate) fn shell_class(command: &str) -> Class {
    Scan::default().command(command, 0)
}

/// What the command set so far.
#[derive(Default)]
struct Scan {
    vars: Vec<(String, Option<String>)>,
    /// A `cd` went to a temporary directory: a relative path is there too.
    scratch: bool,
}

impl Scan {
    fn command(&mut self, command: &str, depth: u32) -> Class {
        let mut class = Class::Other;
        if depth < 3 {
            for body in substitutions(command) {
                class = class.max(self.command(body, depth + 1));
            }
        }
        for cmd in shell_words(command).split(|w| matches!(w, Word::Op(op) if starts(op))) {
            let written = cmd.windows(2).any(|pair| match pair {
                [Word::Op(op), Word::Text(to, _)] => matches!(op.as_str(), ">" | ">>" | ">|" | "&>" | "&>>" | ">&") && self.in_tree(to),
                _ => false,
            });
            let args = texts(cmd);
            class = class.max(if written { Class::Edit } else { self.words(past_keywords(&args), command, depth) });
        }
        class
    }

    /// The class of one command's words `args`; `source` holds the text of
    /// its heredocs.
    fn words(&mut self, args: &[&str], source: &str, depth: u32) -> Class {
        if depth > 3 {
            return Class::Other;
        }
        if let Some(inner) = split_env(args) {
            return self.command(&inner, depth + 1);
        }
        let start = command_at(args);
        if start == args.len() {
            for (name, value) in args.iter().filter_map(|a| a.split_once('=')) {
                let value = expand(value, &self.vars, None, None, None);
                self.vars.push((name.to_owned(), value));
            }
            return Class::Other;
        }
        let at = lock_command_at(args, start).unwrap_or(start);
        // the command after `collab verify --` is a check, whatever it runs
        let floor = if args[start..at].contains(&"verify") { Class::BuildTest } else { Class::Other };
        let (name, rest) = (program(args[at]), &args[at + 1..]);
        floor.max(self.program(name, rest, source, depth))
    }

    fn program(&mut self, name: &str, rest: &[&str], source: &str, depth: u32) -> Class {
        let edit = |yes: bool, or: Class| if yes { Class::Edit } else { or };
        let files = || rest.iter().copied().filter(|a| !a.starts_with('-'));
        match name {
            "cd" => {
                if let Some(to) = rest.first().and_then(|to| self.expanded(to)) {
                    self.scratch = temporary(&to) || self.scratch && !absolute(&to);
                }
                Class::Other
            }
            "bash" | "sh" | "zsh" | "dash" | "eval" => inner(name, rest).map_or(Class::Other, |c| self.command(&c, depth + 1)),
            "xvfb-run" => {
                let mut at = 0;
                while let Some(flag) = rest.get(at).filter(|a| a.starts_with('-')) {
                    at += 1 + usize::from(matches!(*flag, "-e" | "-f" | "-n" | "-p" | "-s" | "-w"));
                }
                self.words(rest.get(at..).unwrap_or_default(), source, depth + 1)
            }
            "apply_patch" | "patch" => Class::Edit,
            "tee" | "rm" | "mv" | "ln" | "touch" | "truncate" => edit(files().any(|f| self.in_tree(f)), Class::Other),
            "cp" | "install" => edit(copied_to(rest).is_some_and(|f| self.in_tree(f)), Class::Other),
            "sed" | "gsed" | "perl" | "ruby" if let Some(files) = edited(name, rest) => {
                edit(files.is_empty() || files.iter().any(|f| self.in_tree(f)), Class::Other)
            }
            "awk" | "gawk" if rest.windows(2).any(|w| w == ["-i", "inplace"]) => Class::Edit,
            "python" | "python3" if matches!(rest, ["-m", "pytest" | "unittest", ..]) => Class::BuildTest,
            "python" | "python3" | "node" | "perl" | "ruby" => edit(script_writes(source), Class::Other),
            "find" => {
                let delete = rest.contains(&"-delete") && rest.first().is_none_or(|root| self.in_tree(root));
                let ran = found_runs(rest).into_iter().map(|cmd| self.words(cmd, source, depth + 1)).max();
                edit(delete, Class::Search).max(ran.unwrap_or(Class::Search))
            }
            "git" => self.git(rest),
            "collab" => {
                if rest.first() == Some(&"code") {
                    Class::Map
                } else {
                    Class::Collab
                }
            }
            "cargo" => edit(matches!(cargo_sub(rest), Some("add" | "remove" | "rm" | "fix")) || rest.contains(&"--fix"), Class::BuildTest),
            "cargo-nextest" | "rustc" | "rustfmt" | "npm" | "npx" | "pnpm" | "yarn" | "bun" | "go" | "gofmt" | "make" | "cmake" | "ctest" | "ninja"
            | "pytest" | "tox" | "gradle" | "gradlew" | "mvn" | "dotnet" | "tsc" | "vitest" | "jest" | "eslint" | "prettier" | "ruff" | "black" => {
                Class::BuildTest
            }
            "rg" | "grep" | "egrep" | "fgrep" | "zgrep" | "ag" | "ack" | "fd" | "fdfind" | "ls" | "tree" | "locate" => Class::Search,
            "cat" | "sed" | "gsed" | "head" | "tail" | "less" | "more" | "nl" | "bat" | "batcat" | "tac" | "awk" | "gawk" | "mawk" | "jq" | "wc" | "cut"
            | "xxd" | "od" | "strings" | "diff" | "cmp" => Class::Read,
            _ if ps_writer(name) => edit(ps_written(rest).is_some_and(|f| self.in_tree(f)), Class::Other),
            _ if ["select-string", "get-childitem"].iter().any(|n| name.eq_ignore_ascii_case(n)) => Class::Search,
            _ if name.eq_ignore_ascii_case("get-content") => Class::Read,
            _ => Class::Other,
        }
    }

    fn git(&self, args: &[&str]) -> Class {
        let (mut words, mut elsewhere) = (args.iter().copied(), self.scratch);
        let sub = loop {
            match words.next() {
                Some("-C") => elsewhere = words.next().is_some_and(|dir| !self.in_tree(dir)),
                Some("-c") => drop(words.next()),
                Some(a) if a.starts_with('-') => {}
                sub => break sub.unwrap_or_default(),
            }
        };
        let rest: Vec<&str> = words.collect();
        match sub {
            "apply" if rest.iter().any(|a| matches!(*a, "--check" | "--stat" | "--numstat" | "--summary")) => Class::Read,
            "checkout" if !rest.contains(&"--") => Class::Other,
            "apply" | "mv" | "rm" | "restore" | "checkout" => {
                if elsewhere {
                    Class::Other
                } else {
                    Class::Edit
                }
            }
            "grep" | "ls-files" | "ls-tree" | "status" => Class::Search,
            "show" | "diff" | "log" | "blame" | "cat-file" | "range-diff" => Class::Read,
            _ => Class::Other,
        }
    }

    fn expanded(&self, path: &str) -> Option<String> {
        expand(path, &self.vars, None, None, None).filter(|p| !p.contains(['$', '`']))
    }

    /// Whether `path` is a file of the member's work: not a device, not a
    /// temporary file, and not one this cannot tell (a variable's).
    fn in_tree(&self, path: &str) -> bool {
        self.expanded(path).is_some_and(|p| if absolute(&p) { !p.starts_with("/dev/") && !temporary(&p) } else { !self.scratch && !p.starts_with('~') })
    }
}

fn absolute(path: &str) -> bool {
    path.starts_with('/') || Path::new(path).is_absolute()
}

fn temporary(path: &str) -> bool {
    path == "/tmp" || path.starts_with("/tmp/") || absolute(path) && Path::new(path).starts_with(std::env::temp_dir())
}

/// Whether an interpreter's script in the command's own text writes a file
/// that is not named under /tmp on the same line.
fn script_writes(source: &str) -> bool {
    const WRITES: [&str; 9] = ["write_text(", "write_bytes(", "writeFile", "appendFile", "File.write", "'w')", "\"w\")", "'a')", "\"a\")"];
    source.lines().any(|line| !line.contains("/tmp/") && WRITES.iter().any(|w| line.contains(w)))
}

#[test]
fn a_shell_command_takes_the_class_of_its_strongest_part() {
    for (class, commands) in [
        (
            Class::Edit,
            &[
                "echo x > src/a.rs",
                "cat a | tee -a b.txt",
                "sed -i s/a/b/ a.rs",
                "rg -l old | xargs sed -i s/old/new/",
                "find . -name '*.rs' -exec sed -i s/a/b/ {} +",
                "cargo test; cp /tmp/x src/x",
                "mv a b",
                "rm src/a.rs",
                "git apply fix.patch",
                "git -c core.x=y restore src",
                "git checkout -- src/a.rs",
                "cd src && echo x > a.rs",
                "bash -c 'echo x > a'",
                "python3 - <<'EOF'\nPath('a').write_text('x')\nEOF",
                "D=src; echo x > $D/a.rs",
                "cargo add serde",
                "collab verify -- rm src/a.rs",
                "cat <<'EOF' | apply_patch\n*** Begin Patch\nEOF",
            ][..],
        ),
        (
            Class::BuildTest,
            &[
                "cargo test > /tmp/log 2>&1; tail /tmp/log",
                "CARGO_TARGET_DIR=/tmp/t cargo nextest run a::b | grep FAIL",
                "collab lock cpu6 -- cargo build",
                "collab verify -- tests/run.sh",
                "collab verify --task 7 -- grep -c x a",
                "xvfb-run -a -s '-screen 0' npm test",
                "timeout 60 sh -c 'cd web && npm run check'",
                "env -S 'cargo test'",
                "python3 -m pytest",
                "cargo fmt",
            ],
        ),
        (Class::Map, &["collab code quick_ahead", "collab code pick; rg pick src | head"]),
        (
            Class::Search,
            &[
                "rg foo src | head",
                "cat a | grep x",
                "ls",
                "git ls-files src",
                "git status --short",
                "find . -name x",
                "git --no-pager grep x",
                "x=\"$(rg -l y)\"",
            ],
        ),
        (
            Class::Read,
            &["cat a.rs", "cd /srv/x && sed -n 1,20p a.rs", "git show HEAD:a", "git -C ../b diff", "head -3 a; echo done", "git apply --stat a.patch"],
        ),
        (Class::Collab, &["collab status"]),
        (
            Class::Other,
            &[
                "echo hi",
                "true 2>/dev/null",
                "echo x > /tmp/a",
                "OUT=/tmp/x; echo x > $OUT/a",
                "echo x > \"$UNKNOWN\"",
                "cd /tmp/x && rm -r a",
                "git -C /tmp/x restore .",
                "git commit -m 'rm a > b'",
                "python3 - <<EOF\nopen('/tmp/a', 'w').write('x')\nEOF",
                "tests/writes-by-itself.sh",
                "",
            ],
        ),
    ] {
        for command in commands {
            assert_eq!(shell_class(command), class, "{command}");
        }
    }
}

#[test]
fn each_tool_has_a_class() {
    for (tool, args, class) in [
        ("apply_patch", "{}", Class::Edit),
        ("move_lines", "{}", Class::Edit),
        ("view_image", "{}", Class::Read),
        ("shell", r#"{"command":"rg x"}"#, Class::Search),
        ("shell", "not JSON", Class::Other),
        ("claim", "{}", Class::Collab),
        ("browser", "{}", Class::Other),
        ("mcp__docs__find", "{}", Class::Other),
    ] {
        assert_eq!(super::class::class(tool, args), class, "{tool}");
    }
}
