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

//! `collab verify -- COMMAND`: a member runs a test once in its own shell,
//! and collab keeps the result as a receipt row. The command runs in the
//! member's process (`cli::verify`). collab itself reads the worktree
//! before and after it: a result counts only for a clean commit.
//!
//! The first line is `HELLO` and a `Request`. After it each side sends one
//! JSON value a line, `Said` or `Answer`. The connection stays open for the
//! run, and its close with no end said means that the run is lost. The row
//! is written before the command starts, so a run that collab loses never
//! reads as one that did not run.

use super::checks::tree_of;
use super::*;
use crate::platform::proc::Ward;
use crate::platform::scratch;
use crate::store::receipts::took;
use crate::store::{Receipt, ReceiptResult};
use serde::Serialize;

pub(crate) const HELLO: &str = "collab-verify ";
const LINE_BYTES: u64 = 4096;
/// The most bytes of a command that a row keeps, as a check's record.
const COMMAND_BYTES: usize = 64 * 1024;
const GIT_TIME: Duration = Duration::from_secs(15);
const STATUS_BYTES: u64 = 4 << 20;

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    pub member: String,
    pub task: Option<i64>,
    pub argv: Vec<String>,
    /// Where the command is to run.
    pub dir: PathBuf,
}

/// What the member's process says.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Said {
    Started {
        pid: u32,
    },
    Ended {
        exit: Option<i32>,
        signal: Option<i32>,
        ms: i64,
    },
    /// The command did not start.
    Failed {
        why: String,
    },
}

/// What collab says.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Answer {
    /// Start the command, with its output in `log`.
    Run {
        log: PathBuf,
    },
    Stop,
    /// Nothing runs.
    Refused {
        why: String,
    },
    Saved {
        text: String,
    },
}

pub(crate) fn write_line(to: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    to.write_all(&line)?;
    to.flush()
}

/// The runs that go on now, for `/stop`: those here, and the builds of
/// `collab stack` (`super::stack::build`), which run no command of a member.
#[derive(Default)]
pub(crate) struct Runs(Mutex<Vec<Arc<Live>>>);

struct Live {
    member: String,
    to: Mutex<To>,
}

struct To {
    stream: Stream,
    running: bool,
    stopped: bool,
}

impl Runs {
    fn live(&self) -> MutexGuard<'_, Vec<Arc<Live>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A place for the call that `member` made on `stream`.
    pub(super) fn open(&self, member: &str, stream: &Stream) -> io::Result<Open<'_>> {
        let live = Arc::new(Live { member: member.to_owned(), to: Mutex::new(To { stream: ipc::clone(stream)?, running: false, stopped: false }) });
        self.live().push(live.clone());
        Ok(Open(self, live))
    }

    /// The person's /stop of the members `names`, or of all.
    pub(crate) fn stop(&self, names: &[String]) {
        let all = names.iter().any(|n| n == "all");
        let named: Vec<Arc<Live>> = self.live().iter().filter(|run| all || names.contains(&run.member)).cloned().collect();
        for run in named {
            let mut to = run.to();
            to.stopped = true;
            if to.running {
                let _ = write_line(&mut to.stream, &Answer::Stop);
            }
        }
    }
}

impl Live {
    fn to(&self) -> MutexGuard<'_, To> {
        self.to.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stopped(&self) -> bool {
        self.to().stopped
    }

    fn say(&self, answer: &Answer) -> io::Result<()> {
        write_line(&mut self.to().stream, answer)
    }

    /// Lets the command start, unless a /stop came first.
    fn start(&self, log: PathBuf) -> io::Result<bool> {
        let mut to = self.to();
        if to.stopped {
            return Ok(false);
        }
        to.running = true;
        write_line(&mut to.stream, &Answer::Run { log }).map(|()| true)
    }
}

/// A place in `Runs` while its connection is served.
pub(super) struct Open<'a>(&'a Runs, Arc<Live>);

impl Open<'_> {
    /// Whether a /stop of its member came.
    pub(super) fn stopped(&self) -> bool {
        self.1.stopped()
    }
}

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.live().retain(|run| !Arc::ptr_eq(run, &self.1));
    }
}

/// Serves one connection whose first line had `request` after `HELLO`.
pub(super) fn serve(group: &door::Group, request: &[u8], mut reader: impl BufRead, stream: &Stream) -> io::Result<()> {
    let hub = &*group.hub;
    let Ok(request) = serde_json::from_slice::<Request>(request) else { return Err(io::Error::other("refused an invalid collab verify")) };
    let open = hub.verifies.open(&request.member, stream)?;
    let live = &open.1;
    let run = match Run::open(group, live, &request) {
        Ok(run) => run,
        Err(why) => return live.say(&Answer::Refused { why }),
    };
    match live.start(run.log.clone()) {
        Ok(true) => {}
        Ok(false) => {
            run.save(hub, ReceiptResult::NotRun, Some("/stop"), None);
            return live.say(&Answer::Refused { why: "The person stopped it with /stop before the command started.".into() });
        }
        Err(_) => {
            run.save(hub, ReceiptResult::NotRun, Some("its `collab verify` ended first"), None);
            return Ok(());
        }
    }
    let peer = ipc::peer_pid(stream);
    let mut ward = None;
    let end = loop {
        match read_said(&mut reader) {
            Some(Said::Started { pid }) => ward = peer.and_then(|peer| Ward::of(pid, peer)),
            end => break end,
        }
    };
    if end.is_none() {
        // collab closes: the command goes on, and the next start says so
        if hub.is_stopping() {
            return Ok(());
        }
        if let Some(ward) = ward {
            ward.kill();
        }
    }
    let Some(_work) = hub.admit() else { return Ok(()) };
    let (result, reason, ms) = run.judge(hub, live, end.as_ref());
    let text = run.save(hub, result, reason.as_deref(), ms);
    if end.is_some() { live.say(&Answer::Saved { text }) } else { Ok(()) }
}

fn read_said(reader: &mut impl BufRead) -> Option<Said> {
    let mut line = Vec::new();
    reader.by_ref().take(LINE_BYTES).read_until(b'\n', &mut line).ok()?;
    serde_json::from_slice(&line).ok()
}

/// A run whose row is written.
struct Run {
    member: String,
    task: i64,
    tree: PathBuf,
    sha: String,
    /// Its row and what it is of.
    row: i64,
    receipt: Receipt,
    log: PathBuf,
}

impl Run {
    /// Writes the row of the run that `request` asks for, or says why it
    /// cannot run.
    fn open(group: &door::Group, live: &Live, request: &Request) -> Result<Self, String> {
        let door::Group { hub, root, data, .. } = group;
        let Request { member, argv, .. } = request;
        let _work = hub.admit().ok_or("Collab is closing.")?;
        if !hub::valid_name(member) || !hub.may_join(member) {
            return Err(format!("{member:?} is not a member of this group."));
        }
        if argv.first().is_none_or(String::is_empty) {
            return Err(crate::names::VERIFY_USAGE.into());
        }
        if argv.iter().map(String::len).sum::<usize>() > COMMAND_BYTES {
            return Err("The command exceeds 64 KiB. Put it in a script, then run the script.".into());
        }
        let tree = data.join("worktrees").join(member);
        if !same_dir(&tree, &request.dir) {
            return Err(format!("Run it in your worktree's root: {}", tree.display()));
        }
        let task = hub.read(|s| task_of(s, member, request.task))?;
        let sha = git(&tree, &["rev-parse", "--verify", "--quiet", "HEAD"]).ok_or("Your branch has no commit. Commit your change first.")?;
        match changed_paths(&tree, &|| live.stopped() || hub.is_stopping()) {
            Some(paths) if paths.is_empty() => {}
            Some(paths) => {
                return Err(format!(
                    "Your worktree has changes that are not in a commit: {} ({}). Commit them, then run the command again.",
                    counted(paths.len()),
                    paths[0]
                ));
            }
            // `start` finds the stop and ends the row
            None if live.stopped() => {}
            None => return Err("Git could not read your worktree. Run the command again.".into()),
        }
        let log = scratch::root(data).and_then(|root| scratch::task_dir(&root, member, task).map_err(|e| e.to_string()))?;
        let accept = hub.read(|s| s.accept(task)).map_err(|e| e.to_string())?;
        let criterion = accept.lines().find(|l| l.strip_prefix("$ ").is_some_and(|line| meets(argv, line)));
        // as the line has it, by which `done` finds it
        let (criterion, what) = match criterion {
            Some(line) => (Some(line.to_owned()), line["$ ".len()..].to_owned()),
            None => match evidence::command_of(data, argv) {
                Some((rule, cmd)) => (Some(rule), cmd),
                None => (None, crate::rules::refusals::mask(&shown(argv))),
            },
        };
        let receipt = Receipt::started(what, member, criterion);
        let row = hub.write(|s| s.start_run(task, &sha, tree_of(root, &sha).as_deref(), &receipt)).map_err(|e| e.to_string())?;
        Ok(Self { member: member.clone(), task, tree, sha, row, receipt, log: log.join(format!("verify-{row}.log")) })
    }

    /// The result of the run that ended as `end`, its reason and its time.
    fn judge(&self, hub: &Hub, live: &Live, end: Option<&Said>) -> (ReceiptResult, Option<String>, Option<i64>) {
        use ReceiptResult as R;
        let (exit, signal, ms) = match end {
            Some(Said::Failed { why }) => return (R::NotRun, Some(format!("it could not start: {why}")), None),
            _ if live.stopped() => return (R::Stopped, Some("/stop".into()), None),
            Some(Said::Ended { exit, signal, ms }) => (exit, signal, Some(*ms)),
            _ => return (R::Unknown, Some("its `collab verify` ended first".into()), None),
        };
        let status = match (exit, signal) {
            (Some(code), _) => format!("exit status: {code}"),
            (None, Some(signal)) => format!("signal {signal}"),
            (None, None) => "no exit status".into(),
        };
        let moved = git(&self.tree, &["rev-parse", "--verify", "--quiet", "HEAD"]).as_deref() != Some(self.sha.as_str());
        let paths = changed_paths(&self.tree, &|| live.stopped() || hub.is_stopping());
        match paths {
            // a /stop during this look
            _ if live.stopped() => (R::Stopped, Some("/stop".into()), None),
            _ if moved => (R::Changed, Some(format!("HEAD moved; {status}")), ms),
            None => (R::Unknown, Some(format!("collab could not read the worktree after it; {status}")), ms),
            Some(paths) if !paths.is_empty() => (R::Changed, Some(format!("tree changed: {}; {status}", counted(paths.len()))), ms),
            _ if *exit == Some(0) => (R::Pass, None, ms),
            _ if exit.is_none() => (R::Killed, Some(status), ms),
            _ => (R::Fail, Some(status), ms),
        }
    }

    /// Ends the row, and says what it is now.
    fn save(&self, hub: &Hub, result: ReceiptResult, reason: Option<&str>, ms: Option<i64>) -> String {
        if let Err(e) = hub.write(|s| s.set_receipt(self.row, result, reason, ms)) {
            crate::log!("collab: could not store the result of @{}'s collab verify: {e}", self.member);
            return format!("Collab could not store the result: {e}");
        }
        let mut out = format!("Saved for task {} at {}: {}", self.task, &self.sha[..self.sha.len().min(7)], result.name());
        if let Some(ms) = ms {
            let _ = write!(out, " {}", took(ms));
        }
        if let Some(reason) = reason {
            let _ = write!(out, " ({reason})");
        }
        out.push('.');
        if result == ReceiptResult::Changed {
            out.push_str(" This result does not count. Commit or restore the change, then run the command again.");
        }
        let left_out = |s: &Session| left_out(s, self.task, &self.sha, &s.accept(self.task)?);
        if let Some(line) = &self.receipt.criterion
            && hub.read(left_out).is_ok_and(|lines| lines.contains(line))
        {
            out.push_str(" `done` does not run this $ line again at this commit.");
        }
        out
    }
}

/// The `$` lines of `accept` that a `done` at commit `sha` does not run: they
/// passed there each time in the member's worktree. A reviewer's line always
/// runs in a worktree of the commit.
pub(super) fn left_out(s: &Session, task: i64, sha: &str, accept: &str) -> stoolap::Result<Vec<String>> {
    let review = s.review_accept(task, accept)?;
    let mut lines = s.passed_lines(task, sha, accept, crate::rules::command_words)?;
    lines.retain(|line| !review.lines().any(|l| l == line));
    Ok(lines)
}

/// The task that `member`'s run is for: `asked`, or the one it works on.
pub(super) fn task_of(s: &Session, member: &str, asked: Option<i64>) -> Result<i64, String> {
    let error = |e: stoolap::Error| e.to_string();
    if let Some(id) = asked {
        let mine = s.task(id).map_err(error)?.is_some_and(|(status, owner, ..)| owner.as_deref() == Some(member) && status != "open" && status != "dropped");
        return if mine { Ok(id) } else { Err(format!("Task {id} is not yours.")) };
    }
    let mut held = Vec::new();
    s.held(&mut held).map_err(error)?;
    let ids: Vec<i64> = held.iter().filter(|h| h.owner == member && !h.review).map(|h| h.id).collect();
    match ids[..] {
        [id] => Ok(id),
        [] => Err("You hold no claimed task. Claim one, or name yours with --task ID.".into()),
        _ => {
            let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
            Err(format!("You hold tasks {}. Name one with --task ID.", ids.join(", ")))
        }
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// The paths in `tree` that differ from its commit, untracked ones too;
/// None when git does not say or `stop` does.
fn changed_paths(tree: &Path, stop: &dyn Fn() -> bool) -> Option<Vec<String>> {
    let args = ["--no-optional-locks", "status", "--porcelain", "--untracked-files=normal"];
    let out = hub::git_text_within(tree, &args, STATUS_BYTES, GIT_TIME, stop)?;
    Some(out.lines().map(|l| l.get(3..).unwrap_or(l).to_owned()).collect())
}

fn counted(paths: usize) -> String {
    format!("{paths} path{}", if paths == 1 { "" } else { "s" })
}

/// Whether running `argv` is running the accept line `line`: its own words,
/// or the line as one script of `sh`.
pub(super) fn meets(argv: &[String], line: &str) -> bool {
    crate::rules::argv_words(argv) == crate::rules::command_words(line)
}

/// `argv` as a line for a shell.
fn shown(argv: &[String]) -> String {
    if let [sh, c, script] = argv
        && sh == "sh"
        && c == "-c"
    {
        return script.clone();
    }
    let plain = |word: &str| !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-:=+,@%".contains(&b));
    argv.iter().map(|word| if plain(word) { word.clone() } else { quoted(word) }).collect::<Vec<_>>().join(" ")
}

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// What a member writes after `collab verify --` to run the shell line
/// `line`: a run that `meets` it.
pub(super) fn call(line: &str) -> String {
    if crate::rules::literal_argv(line).is_some() { line.to_owned() } else { format!("sh -c {}", quoted(line)) }
}

#[test]
fn a_run_is_of_the_accept_line_with_the_same_words() {
    let argv = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    for (words, line, same) in [
        (&["cargo", "nextest", "run", "lexer"][..], "cargo nextest run lexer", true),
        (&["cargo", "nextest", "run", "-E", "test(lexer)"], "cargo  nextest run -E 'test(lexer)'", true),
        (&["sh", "-c", "cargo fmt --check && cargo test"], "cargo fmt --check && cargo test", true),
        (&["sh", "-c", "cargo nextest run lexer"], "cargo nextest run lexer", true),
        (&["sh", "-c", "cargo  nextest run 'lexer'"], "cargo nextest run lexer", true),
        (&["cargo", "test"], "sh -c 'cargo test'", true),
        (&["sh", "-c", "a  && b"], "a && b", false),
        (&["cargo", "nextest", "run"], "cargo nextest run lexer", false),
        (&["cargo", "nextest", "run", "lexer", "--no-run"], "cargo nextest run lexer", false),
        (&["cargo", "test", "$NAME"], "cargo test $NAME", false),
        (&["bash", "-c", "a && b"], "a && b", false),
    ] {
        assert_eq!(meets(&argv(words), line), same, "{words:?}: {line}");
    }
    assert_eq!(shown(&argv(&["cargo", "test", "a b", "it's", ""])), r"cargo test 'a b' 'it'\''s' ''");
    assert_eq!(shown(&argv(&["sh", "-c", "a && b"])), "a && b");
}
