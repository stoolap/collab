use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::Sender;

use super::{Agent, Options, Status, base_mode};
use crate::harness::claude::{BeforeFirstWrite, FirstDelivery, FirstTurn};
use crate::harness::{self, Kind};
use crate::platform::paths::{MainFlow, Paths};
use crate::runtime::hub::Hub;
use crate::runtime::member::AgentEvent;
use crate::runtime::wake::NEWCOMER;
use crate::runtime::worktree::{branch, prompt_file, workdir_for};

impl Agent {
    /// What its program starts with; `place` is its place's text, as
    /// `place` gives it.
    pub(crate) fn launch<'a>(&'a self, paths: &'a Paths, opts: &'a Options, place: &'a str, rewind_at: Option<&'a str>) -> harness::Launch<'a> {
        harness::Launch {
            name: &self.name,
            dir: &self.dir,
            paths,
            model: self.model.as_deref().or(opts.model.as_deref()),
            effort: self.effort.as_deref(),
            speed: self.speed,
            session: self.session.as_deref(),
            origin: self.origin.as_deref(),
            rewind_at,
            place,
            mode: self.mode(opts),
            edits: matches!(base_mode(opts), "auto" | "acceptEdits" | "accept-edits"),
            group: opts.name.as_deref(),
            hub: opts.hub.as_ref(),
        }
    }

    /// A new session begins with this process's system prompt and tool
    /// list; one it continues began with those kept in the data, else with
    /// an outside session's.
    pub(super) fn prompt_check(&mut self, paths: &Paths) {
        if self.session.is_none() && self.origin.is_none() {
            self.prompt_taken(paths);
        } else {
            self.prompt_stale = std::fs::read_to_string(prompt_file(paths, &self.name)).ok().as_deref() != Some(self.prompt.as_str());
        }
    }

    pub(crate) fn can_summarize_for_tools(&self) -> bool {
        self.harness == Kind::Claude
            && self.session.is_some()
            && !self.prompt.is_empty()
            && !self.compact_due
            && crate::harness::claude::has_older_tools(&self.prompt)
    }

    /// Its session has this process's system prompt and tool list now: a
    /// new session began with them, or a compaction took them.
    pub fn prompt_taken(&mut self, paths: &Paths) {
        self.prompt_stale = false;
        if self.prompt.is_empty() {
            return;
        }
        let file = prompt_file(paths, &self.name);
        let kept = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, &self.prompt));
        if let Err(e) = kept {
            crate::log!("collab: keeping @{}'s prompt: {e}", self.name);
        }
    }

    pub(super) fn start(&mut self, paths: &Paths, opts: &Options, ix: usize, tx: &Sender<(usize, AgentEvent)>) -> io::Result<()> {
        self.start_inner(paths, opts, ix, tx, None)
    }

    /// Starts the saved Claude session after the app clears the old process.
    /// The app starts the join wait. Its normal flush supplies the first wake.
    pub fn start_task_conversation(
        &mut self,
        paths: &Paths,
        opts: &Options,
        ix: usize,
        tx: &Sender<(usize, AgentEvent)>,
        first: &FirstTurn,
        before_write: BeforeFirstWrite,
    ) -> io::Result<()> {
        if self.proc.is_some() || self.ending || self.session.is_some() || self.origin.is_some() || self.rewind_at.is_some() {
            return Err(io::Error::other("clear the old conversation before starting a task conversation"));
        }
        if Kind::of(self.model.as_deref().or(opts.model.as_deref())) != Kind::Claude {
            return Err(io::Error::other("only Claude Code can start a task conversation"));
        }
        match self.task_conversation_delivery(paths, first)? {
            FirstDelivery::Missing => (),
            FirstDelivery::Present => return Err(io::Error::other("Claude Code already received the task conversation's first message")),
            FirstDelivery::Uncertain => return Err(io::Error::other("could not determine whether Claude Code received the first task message")),
        }
        self.start_inner(paths, opts, ix, tx, Some((first, before_write)))?;
        self.joining = Some(std::time::Instant::now());
        Ok(())
    }

    /// An I/O error means delivery is uncertain, never safe to repeat.
    pub fn task_conversation_delivery(&self, paths: &Paths, first: &FirstTurn) -> io::Result<FirstDelivery> {
        first.delivery(paths, &self.name, &self.dir)
    }

    fn start_inner(
        &mut self,
        paths: &Paths,
        opts: &Options,
        ix: usize,
        tx: &Sender<(usize, AgentEvent)>,
        first: Option<(&FirstTurn, BeforeFirstWrite)>,
    ) -> io::Result<()> {
        self.harness = Kind::of(self.model.as_deref().or(opts.model.as_deref()));
        if self.project_blocked.is_some_and(|(provider, _)| provider != self.harness) {
            self.project_blocked = None;
        }
        self.remember_antigravity_plan(paths);
        // a unit test starts no real member: each was a paid Opus session
        // in /tmp, thousands a day
        #[cfg(test)]
        if !match self.harness {
            Kind::Claude => harness::claude::FAKE_EXECUTABLE.with(|cell| cell.get().is_some()),
            Kind::OpenAi => FAKE_OPENAI.get().is_some(),
            _ => false,
        } {
            return Err(test_start(self.harness, &self.launch(paths, opts, "", self.rewind_at.as_deref())));
        }
        // a new session counts from nothing: its spend so far is left behind
        if self.session.is_none() {
            self.cost_before += self.cost_now;
            self.cost_now = 0.0;
        }
        if self.harness.features().plan_marker.is_some() && self.planning {
            let file = crate::platform::paths::planning_file(&paths.data, &self.name);
            // A restart between removing the marker and recording approval
            // finds the plan still waiting. Restore its hook protection.
            if !file.is_file() {
                file.parent().map_or(Ok(()), std::fs::create_dir_all)?;
                std::fs::write(file, "")?;
            }
        }
        let place = self.place_for(paths, &opts.human, opts.hub.as_deref());
        let l = self.launch(paths, opts, &place, self.rewind_at.as_deref());
        let task_start = first.is_some();
        let started = match first {
            Some((first, before_write)) => harness::claude::start_task(&l, ix, tx, first, before_write)?,
            None => self.harness.start(&l, ix, tx)?,
        };
        if std::mem::replace(&mut self.other_address, started.other_address) != started.other_address {
            // the sum of the other provider's turns
            self.tokens = [0; 4];
        }
        if task_start {
            // The task record, not the generic new member note, starts this wake.
            self.brief_due = false;
        } else if let Some(note) = self.first_note(started.first_note_brief.as_deref()) {
            self.brief_note = note;
            self.brief_due = true;
        }
        if self.renamed_from.take().is_some() {
            let _ = std::fs::remove_file(renamed_file(paths, &self.name));
        }
        if self.harness.features().trust_blocks_start {
            self.project_blocked = None;
        }
        self.rewind_at = None;
        self.resuming = started.resuming;
        match started.prompt {
            // a new session begins with this system prompt and tool list;
            // one it continues began with those kept in the data
            Some(p) => {
                self.prompt = p;
                self.prompt_check(paths);
            }
            None => {
                self.prompt.clear();
                self.prompt_stale = false;
            }
        }
        self.proc = Some(started.proc);
        self.status = Status::Idle;
        self.crashed = false;
        // a new process says anew how it started: a collab server failing
        // again after a restart is said again
        self.init = None;
        self.login = crate::store::Paid::Unknown;
        self.paid_from = None;
        // its events, read after this, say it anew
        self.turn_provider = None;
        Ok(())
    }

    /// What a member starting a conversation is told with its first message:
    /// one continuing an outside session joins the group and gets its brief
    /// here if it cannot get it in its system prompt yet. A new one must
    /// understand the group before it acts. A resumed Antigravity session gets the new tool.
    pub(super) fn first_note(&self, brief: Option<&str>) -> Option<String> {
        let note = match (&self.session, &self.origin) {
            (Some(_), _) => self.renamed_from.as_ref().map(|old| {
                format!(
                    "[collab] The user renamed you: you were @{old}, from now on you are @{name}. Your branch, \
                     worktree, tasks and reviews go with you under your new name; what you posted before stays \
                     as @{old}.",
                    name = self.name
                )
            }),
            (None, Some(_)) if let Some(brief) = brief => Some(format!(
                "[collab] You are now @{name}, a member of this collab group. Follow the group instructions below. \
                 Use your earlier conversation where it helps the group.\n\n{brief}",
                name = self.name
            )),
            (None, Some(_)) => Some(format!(
                "[collab] This conversation now goes on inside collab: from here on you are @{name}, a member of \
                 the group your system prompt describes, with collab's tools (read, post, task, claim, done). \
                 What came before stays yours: bring it to the group where it helps.",
                name = self.name
            )),
            // one cleared with its plan waiting knows no plan of its own
            (None, None) if self.planning => Some(format!(
                "{NEWCOMER} A plan you posted before this conversation waits for its approval, and you are in plan \
                 mode until it is approved: `query` the group's messages of kind plan for it."
            )),
            (None, None) => Some(NEWCOMER.to_owned()),
        };
        if let (Some(plan), Some(_)) = (self.harness.features().plan_marker, &self.session) {
            return Some(note.map_or_else(|| plan.to_owned(), |note| format!("{note}\n\n{plan}")));
        }
        note
    }

    /// Where this member works, for its system prompt.
    #[cfg(test)]
    pub(super) fn place(&self, paths: &Paths, human: &str) -> String {
        self.place_for(paths, human, None)
    }

    pub(super) fn place_for(&self, paths: &Paths, human: &str, hub: Option<&Hub>) -> String {
        let who = format!(
            "collab: the user is @{human} in the group; messages from collab start with [collab]. \
             The user watches your conversation and the group's messages in one stream: end a turn with \
             at most a short line, and never repeat what you posted to the group. "
        );
        let scratch = self.scratch_place(paths);
        // a member that continues an outside session runs where it began, the
        // root, and works in a worktree of its own like the others
        let joined = self.origin.as_ref().map(|_| workdir_for(paths, &self.name, hub)).filter(|w| *w != paths.root);
        if self.origin.is_some() && joined.is_none() {
            return who
                + &format!(
                    "You work in the main checkout, {root}, where your conversation began. The other members \
                     work in git worktrees under {data}/worktrees/<name>, each on the branch \
                     {branch}: review their work there.{scratch}",
                    branch = branch("<name>"),
                    root = paths.root.display(),
                    data = paths.data.display()
                );
        }
        let who = match &joined {
            Some(w) => who + &format!("Your conversation began in the main checkout, so your shell starts there: your worktree is {}. ", w.display()),
            None => who,
        };
        if self.dir == paths.root && joined.is_none() {
            return who
                + "Every member works in this same directory, so coordinate before editing a file \
                   another member may be editing."
                + &scratch;
        }
        let flow = paths.main_flow().unwrap_or(MainFlow::Local);
        let pr = flow == MainFlow::Pr;
        let base = Command::new("git")
            .arg("-C")
            .arg(&paths.root)
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|b| !b.is_empty() && b != "HEAD")
            .map_or_else(String::new, |b| {
                if pr {
                    return format!(
                        " Compare with {b}. This project merges through GitHub pull requests. Push only your task branch without force. \
                         Open a PR into main and call `done` with its number. Deliver work without a commit with `no_commit`."
                    );
                }
                let stack = if flow == MainFlow::Stack {
                    format!(
                        " This project uses the stack flow: approved work collects on local {b}. `collab stack` lists the commits \
                         that origin/main does not have. Do not push {b}: the work goes to GitHub in pull request branches. \
                         Build one with `collab stack pr`: `collab help stack` shows how. When a pull request merges, {b} moves. \
                         If the notice of that move has a command for your branch, run it in place of `git rebase {b}`."
                    )
                } else {
                    String::new()
                };
                format!(
                    " It was made from {b}, the main checkout's branch: compare with {b}. Before asking for \
                     review, rebase your branch on {b} and resolve any conflicts yourself. After approval, \
                     skip `ready` for a PR or a task with no commit. Skip it if collab announces a merge \
                     now or after checks. Otherwise rebase on {b} and call `ready`.{stack}"
                )
            });
        let main_updates = if pr {
            format!(" `git -C {} log -1` shows the last main commit Collab copied.", paths.data.join("main").display())
        } else {
            format!(
                " Each merge moves it, even mid-build, and a pull made outside collab reaches it only at collab's next merge or start: `git -C {} log -1` shows where it is.",
                paths.data.join("main").display()
            )
        };
        who + &format!(
            "You work in your own git worktree, on the branch {branch}.{base} Every member has one \
             next to yours: ../<name> is theirs. Read their work in their worktree. The main checkout \
             is {root}: do not change it unless the user asks. {copy} is the main checkout's last commit, kept by collab: \
             build, measure or try the main branch there (a before, a review's compare), never change it.{main}{main_updates}{scratch}",
            main = self.main_place(paths),
            branch = branch(&self.name),
            root = paths.root.display(),
            copy = paths.data.join("main").display()
        )
    }

    /// The place's scratch sentence, its own directory made. A literal path:
    /// the rules let a shell write under /tmp by one, not by a variable. A
    /// session that continues gets it only if it began with it, so its
    /// system prompt stays as it was: its claims give it the path.
    fn scratch_place(&self, paths: &Paths) -> String {
        let continues = self.session.is_some() || self.origin.is_some();
        if continues && !std::fs::read_to_string(prompt_file(paths, &self.name)).is_ok_and(|p| p.contains(SCRATCH)) {
            return String::new();
        }
        let scratch = crate::platform::scratch::root(&paths.data).and_then(|r| crate::platform::scratch::member_dir(&r, &self.name).map_err(|e| e.to_string()));
        scratch.map_or_else(|_| String::new(), |dir| format!(" {SCRATCH} {}, or in {} with no task.", dir.join("<task id>").display(), dir.display()))
    }

    /// Where it builds collab's main copy, with the person's build-dir set:
    /// a target of its own for main. A session that continues one begun
    /// without it is not told, as its system prompt stays as it began; the
    /// shell rule tells it at its first such build.
    fn main_place(&self, paths: &Paths) -> String {
        let continues = self.session.is_some() || self.origin.is_some();
        if continues && !std::fs::read_to_string(prompt_file(paths, &self.name)).is_ok_and(|p| p.contains(MAIN_BUILD)) {
            return String::new();
        }
        let own = paths.data.join("worktrees").join(&self.name);
        crate::rules::main_target(&paths.data, Some(&own)).map_or_else(String::new, |t| format!(" {}", crate::rules::main_build_text(&t)))
    }
}

/// The main build sentence's start, as a kept system prompt is searched for it.
const MAIN_BUILD: &str = "Build it with CARGO_TARGET_DIR=";

/// The scratch sentence's start, as a kept system prompt is searched for it.
const SCRATCH: &str = "Put files you can make again (builds, logs) in your scratch directory";

/// Where the name member `name` had until /rename is kept until it is
/// told: a restart before its next start does not lose it.
fn renamed_file(paths: &Paths, name: &str) -> PathBuf {
    paths.data.join("renamed").join(name)
}

/// Keeps that member `new` was `old`, for its next start to tell it.
pub fn keep_renamed(paths: &Paths, old: &str, new: &str) {
    let file = renamed_file(paths, new);
    let kept = file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, old));
    if let Err(e) = kept {
        crate::log!("collab: keeping @{new}'s old name: {e}");
    }
    // renamed again before it was told: only its last name is told
    let _ = std::fs::remove_file(renamed_file(paths, old));
}

/// The name member `name` had, if it was renamed and not told yet.
pub fn kept_renamed(paths: &Paths, name: &str) -> Option<String> {
    std::fs::read_to_string(renamed_file(paths, name)).ok().map(|n| n.trim().to_owned()).filter(|n| !n.is_empty())
}

/// A start a unit test asked for: (program, model, session).
#[cfg(test)]
pub(crate) type TestStart = (Kind, Option<String>, Option<String>);

#[cfg(test)]
thread_local! {
    /// Each start a unit test asked for.
    pub(crate) static STARTS: std::cell::RefCell<Vec<TestStart>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A unit test's start: kept in `STARTS`, and refused.
#[cfg(test)]
fn test_start(kind: Kind, l: &harness::Launch) -> io::Error {
    STARTS.with_borrow_mut(|s| s.push((kind, l.model.map(str::to_owned), l.session.map(str::to_owned))));
    io::Error::other(format!("a unit test starts no {kind:?} member"))
}

/// Set by a test whose OpenAI members ask a fake provider on this machine:
/// only they start.
#[cfg(test)]
pub(crate) static FAKE_OPENAI: std::sync::OnceLock<()> = std::sync::OnceLock::new();
