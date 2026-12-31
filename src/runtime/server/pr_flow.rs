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

use super::*;
use crate::store::{PrObservation, WaitTarget};
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Instant;

const LIMIT: Duration = Duration::from_secs(30);
const ORIGIN_MAIN: &str = "refs/remotes/origin/main";
const FETCH_EVERY: Duration = Duration::from_secs(300);
const STATUS_EVERY: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub(crate) struct Poll {
    send: OnceLock<mpsc::SyncSender<()>>,
    refresh: AtomicBool,
    era: AtomicU64,
}

impl Poll {
    pub(crate) fn stop(&self) {
        self.refresh.store(false, Ordering::Release);
        self.era.fetch_add(1, Ordering::AcqRel);
        self.wake(false);
    }

    pub(super) fn wake(&self, refresh: bool) {
        if let Some(send) = self.send.get() {
            if refresh {
                self.refresh.store(true, Ordering::Release);
            }
            let _ = send.try_send(());
        }
    }
}

pub(super) fn start(hub: Arc<Hub>, paths: Paths) -> io::Result<thread::JoinHandle<()>> {
    let (send, recv) = mpsc::sync_channel(1);
    let _ = hub.pr_poll.send.set(send);
    hub.pr_poll.wake(true);
    crate::platform::log::spawn(thread::Builder::new().name("pr-poll".into()), move || poll(&hub, &paths, &recv))
}

/// `numbers`: the pull requests read last, or the ids of the stack's branches.
#[derive(Default)]
pub(super) struct Schedule {
    pub(super) fetch_at: Option<Instant>,
    pub(super) status_at: Option<Instant>,
    pub(super) tip: Option<String>,
    pub(super) numbers: BTreeSet<i64>,
}

impl Schedule {
    pub(super) fn fetch(&self, now: Instant, refresh: bool, has_waits: bool) -> bool {
        refresh || has_waits && self.fetch_at.is_none_or(|at| now.duration_since(at) >= FETCH_EVERY)
    }

    pub(super) fn status(&self, now: Instant, numbers: &BTreeSet<i64>, tip: Option<&str>) -> bool {
        !numbers.is_empty()
            && (!numbers.is_subset(&self.numbers)
                || tip.is_some_and(|tip| Some(tip) != self.tip.as_deref())
                || self.status_at.is_none_or(|at| now.duration_since(at) >= STATUS_EVERY))
    }
}

fn poll(hub: &Arc<Hub>, paths: &Paths, recv: &mpsc::Receiver<()>) {
    let mut schedule = Schedule::default();
    // the stack's move waits for something that can end at any time
    let mut waits = false;
    let mut tip = None;
    let mut why = None;
    let current_era = || hub.pr_poll.era.load(Ordering::Acquire);
    let mut era = current_era();
    loop {
        if hub.is_stopping() {
            break;
        }
        let refresh = hub.pr_poll.refresh.swap(false, Ordering::AcqRel);
        let now = Instant::now();
        if current_era() != era {
            era = current_era();
            schedule.fetch_at = Some(now);
            schedule.status_at = Some(now);
            // A stop skips work already queued. A new wait or claim can
            // wake the worker before its next scheduled check.
            if !refresh {
                let _ = recv.recv_timeout(FETCH_EVERY);
                continue;
            }
        }
        let stop = || hub.is_stopping() || current_era() != era;
        {
            let Some(_work) = hub.admit() else { break };
            let root = &paths.root;
            let result = if hub.main_flow == MainFlow::Stack {
                stack::prs::update(hub, root, now, refresh, &mut schedule, &mut tip, &stop, |branches| stack::prs::read(root, branches, &stop))
            } else {
                update(hub, paths, now, refresh, &mut schedule, &mut tip, &mut why, &stop, |numbers| read_prs(root, numbers, &stop))
            };
            if let Err(e) = result {
                crate::log!("collab: pull requests: {e}");
            }
            if hub.main_flow == MainFlow::Stack && !stop() {
                waits = stack::moves::round(hub, paths, &stop).unwrap_or_else(|e| {
                    if !stop() {
                        crate::log!("collab: the stack's move: {e}");
                    }
                    true
                });
            }
        }
        if schedule.numbers.is_empty() && !waits {
            let _ = recv.recv();
        } else if schedule.numbers.is_empty() {
            let _ = recv.recv_timeout(FETCH_EVERY);
        } else {
            let timeout = schedule.fetch_at.map_or(FETCH_EVERY, |at| (at + FETCH_EVERY).saturating_duration_since(Instant::now()));
            let _ = recv.recv_timeout(timeout);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn update(
    hub: &Hub,
    paths: &Paths,
    now: Instant,
    refresh: bool,
    schedule: &mut Schedule,
    tip: &mut Option<String>,
    why: &mut Option<String>,
    stop: &dyn Fn() -> bool,
    read: impl FnOnce(&BTreeSet<i64>) -> Result<BTreeMap<String, Option<Pr>>, String>,
) -> stoolap::Result<()> {
    let Some(waited) = hub.read_until(stop, Session::waited_tasks).transpose()? else { return Ok(()) };
    let targets: Vec<_> = waited.into_iter().filter(|t| t.status == "done" && !t.checking && t.pr.is_some() && t.sha.is_some()).collect();
    let numbers: BTreeSet<_> = targets.iter().filter_map(|t| t.pr).collect();
    if schedule.fetch(now, refresh, !numbers.is_empty()) && !stop() {
        schedule.fetch_at = Some(now);
        match follow_main(paths, stop) {
            Ok(head) => {
                *tip = Some(head);
                *why = None;
            }
            Err(e) if !stop() => {
                *tip = None;
                if why.as_deref() != Some(&e) {
                    hub.notice_pr_follow_error(&e, stop)?;
                    *why = Some(e);
                }
            }
            _ => return Ok(()),
        }
    }
    if !stop() && schedule.status(now, &numbers, tip.as_deref()) {
        schedule.status_at = Some(now);
        schedule.numbers = numbers.clone();
        match read(&numbers) {
            Ok(prs) if !stop() => update_waits(hub, &paths.root, &targets, &prs, tip, stop)?,
            Err(why) if !stop() => {
                for target in targets.iter().take_while(|_| !stop()) {
                    hub.observe_pr_wait(target, PrObservation::Error(&why), stop)?;
                }
            }
            _ => (),
        }
        schedule.tip.clone_from(tip);
    } else if numbers.is_empty() {
        schedule.numbers.clear();
    }
    Ok(())
}

fn output(cmd: &mut Command, label: &str, limit: Duration, stop: &dyn Fn() -> bool) -> Result<String, String> {
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("GH_PROMPT_DISABLED", "1");
    match run_limited(cmd, limit, stop) {
        Ok((End::Exit(s), out)) if s.success() => Ok(out),
        Ok((End::Stopped, _)) => Err(format!("{label} stopped.")),
        Ok((End::Late, _)) => Err(format!("{label} timed out.")),
        Ok(_) => Err(format!("{label} failed.")),
        Err(e) => Err(format!("{label} failed: {e}")),
    }
}

fn git_pr(root: &Path, args: &[&str], stop: &dyn Fn() -> bool) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(root).args(args);
    output(&mut cmd, &format!("git {}", args[0]), LIMIT, stop)
}

/// Fetches only the tracked base, and gives its commit.
pub(super) fn fetch_main(root: &Path, stop: &dyn Fn() -> bool) -> Result<String, String> {
    git_pr(root, &["fetch", "--quiet", "--no-tags", "origin", "+refs/heads/main:refs/remotes/origin/main"], stop)?;
    Ok(git_pr(root, &["rev-parse", "--verify", ORIGIN_MAIN], stop)?.trim().to_owned())
}

/// Do not move the checkout or its kept copy when it has any local commits
/// (including a force-pushed upstream).
fn follow_main(paths: &Paths, stop: &dyn Fn() -> bool) -> Result<String, String> {
    let git = |args: &[&str]| git_pr(&paths.root, args, stop);
    let tip = fetch_main(&paths.root, stop)?;
    if git(&["symbolic-ref", "--quiet", "HEAD"])?.trim() != "refs/heads/main" {
        return Err("The main checkout is not on main. Check out main to resume following origin/main.".into());
    }
    let head = git(&["rev-parse", "--verify", "HEAD"])?;
    if head.trim() != tip {
        let ahead = git(&["rev-list", "--count", &format!("{tip}..HEAD")])?;
        let ahead = ahead.trim();
        if ahead != "0" {
            return Err(format!("main has {ahead} local commit(s) not in origin/main. Save them on another branch and reconcile main to resume following."));
        }
        if !git(&["status", "--porcelain", "--untracked-files=normal"])?.is_empty() {
            return Err("The main checkout has local changes. Save them before following origin/main.".into());
        }
        git(&["merge", "--ff-only", "--quiet", &tip])?;
    }
    let copy = paths.data.join("main");
    if !copy.join(".git").is_file() || !git_pr(&copy, &["rev-parse", "--verify", "HEAD"], stop).is_ok_and(|head| head.trim() == tip) {
        let (mut cmd, _) = crate::runtime::worktree::main_tree_at(paths, &tip);
        output(&mut cmd, "Updating the kept main worktree", LIMIT, stop)?;
    }
    if git_pr(&copy, &["rev-parse", "--verify", "HEAD"], stop)?.trim() != tip {
        return Err("The kept main worktree did not reach origin/main.".into());
    }
    Ok(tip)
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(Clone))]
#[serde(rename_all = "camelCase")]
struct Pr {
    state: String,
    base_ref_name: String,
    base_ref_oid: Option<String>,
    head_ref_oid: String,
    merge_commit: Option<PrCommit>,
}

#[derive(Clone, Deserialize)]
pub(super) struct PrCommit {
    pub(super) oid: String,
}

#[derive(Deserialize)]
struct PrResponse<T> {
    data: PrData<T>,
}

#[derive(Deserialize)]
struct PrData<T> {
    repository: BTreeMap<String, T>,
}

fn github_repo(remote: &str) -> Option<(&str, &str)> {
    let remote = remote
        .strip_prefix("https://github.com/")
        .or_else(|| remote.strip_prefix("git@github.com:"))
        .or_else(|| remote.strip_prefix("ssh://git@github.com/"))?;
    let (owner, repo) = remote.trim_end_matches('/').strip_suffix(".git").unwrap_or_else(|| remote.trim_end_matches('/')).split_once('/')?;
    let valid = |s: &str| !s.is_empty() && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    (valid(owner) && valid(repo)).then_some((owner, repo))
}

/// The owner and the name of origin's repository on GitHub.
pub(super) fn github_origin(root: &Path, stop: &dyn Fn() -> bool) -> Result<(String, String), String> {
    let unsupported = "Pull requests need a GitHub origin.";
    let remote = git_pr(root, &["remote", "get-url", "origin"], stop).map_err(|_| unsupported)?;
    let (owner, repo) = github_repo(remote.trim()).ok_or(unsupported)?;
    Ok((owner.to_owned(), repo.to_owned()))
}

fn read_prs(root: &Path, numbers: &BTreeSet<i64>, stop: &dyn Fn() -> bool) -> Result<BTreeMap<String, Option<Pr>>, String> {
    let (owner, repo) = github_origin(root, stop)?;
    request_prs(Command::new("gh").current_dir(root), &owner, &repo, numbers, stop)
}

pub(super) fn delivery_target(root: &Path, n: i64, stop: &dyn Fn() -> bool) -> Result<store::PrDelivery, String> {
    let target_error = |why: &str| format!("Cannot verify the target of PR #{n}: {why}. Check access to its target commit, then call done again.");
    let stopped = "Done was stopped before it was accepted. Call done again.";
    let read = || -> Result<Pr, String> {
        #[cfg(test)]
        if let Some(pr) = DELIVERY_PR.with(|fake| fake.borrow().clone()) {
            return Ok(pr);
        }
        read_prs(root, &[n].into_iter().collect(), stop)?.remove(&format!("p{n}")).flatten().ok_or_else(|| "GitHub did not return the requested PR".into())
    };
    let target = || {
        let pr = read().map_err(|why| target_error(why.trim_end_matches('.')))?;
        let branch = pr.base_ref_name;
        let target_ref = format!("refs/heads/{branch}");
        let base = pr.base_ref_oid.filter(|sha| oid(sha)).ok_or_else(|| target_error("GitHub did not return a valid target commit"))?;
        let head = pr.head_ref_oid;
        if !oid(&head) {
            return Err(target_error("GitHub did not return a valid head commit"));
        }
        let git = |args: &[&str]| git_pr(root, args, stop);
        git(&["check-ref-format", &target_ref]).map_err(|_| target_error("GitHub did not return a valid target branch"))?;
        let head_ref = format!("refs/collab/pr/{n}");
        match fetch_delivery_ref(root, &format!("+refs/pull/{n}/head:{head_ref}"), stop) {
            Ran::Ok => (),
            ran => return Err(format!("PR #{n}: could not fetch its head: {}. Call done again.", fetch_problem(ran))),
        }
        let fetched = git(&["rev-parse", "--verify", &head_ref])?;
        if head != fetched.trim() {
            return Err(format!(
                "PR #{n} head changed while collab read it (expected {head}, fetched {}). Check the new head, then call done again.",
                fetched.trim()
            ));
        }
        ensure_delivery_base(root, n, &target_ref, &base, stop).map_err(|why| target_error(&why))?;
        let range = format!("{base}...{head}");
        let stat = git(&["diff", "--shortstat", "--no-ext-diff", &range, "--"]).map_err(|_| target_error("Git cannot compare the target and head commits"))?;
        let mut stat = if stat.trim().is_empty() { "0 files changed".to_owned() } else { stat.trim().to_owned() };
        for (mark, zero) in [("(+)", ", 0 insertions(+)"), ("(-)", ", 0 deletions(-)")] {
            if !stat.contains(mark) {
                stat.push_str(zero);
            }
        }
        Ok(store::PrDelivery { base, head, branch, stat })
    };
    if stop() {
        return Err(stopped.into());
    }
    target()
}

fn ensure_delivery_base(root: &Path, n: i64, target_ref: &str, base: &str, stop: &dyn Fn() -> bool) -> Result<(), String> {
    let git = |args: &[&str]| git_pr(root, args, stop);
    if git(&["cat-file", "-e", &format!("{base}^{{commit}}")]).is_err() {
        match fetch_delivery_ref(root, base, stop) {
            Ran::Ok => return Ok(()),
            Ran::Failed => (),
            ran => return Err(fetch_problem(ran)),
        }
        let fetched = format!("refs/collab/pr-target/{n}");
        match fetch_delivery_ref(root, &format!("+{target_ref}:{fetched}"), stop) {
            Ran::Ok => (),
            Ran::Failed => return Err("Git could not fetch the target commit or branch".into()),
            ran => return Err(fetch_problem(ran)),
        }
        git(&["merge-base", "--is-ancestor", base, &fetched]).map_err(|_| "the fetched branch does not contain the target commit".to_owned())?;
    }
    Ok(())
}

fn fetch_delivery_ref(root: &Path, spec: &str, stop: &dyn Fn() -> bool) -> Ran {
    git_within(root, &["fetch", "--quiet", "--no-tags", "origin", spec], FETCH_TIME, stop)
}

fn fetch_problem(ran: Ran) -> String {
    match ran {
        Ran::Ok | Ran::Failed => "git fetch failed".into(),
        Ran::Late => format!("git fetch timed out after {} s", FETCH_TIME.as_secs()),
        Ran::Stopped => "git fetch was stopped by /stop".into(),
        Ran::Left(pid) => format!("git fetch could not stop process group {pid}. Stop that group before you continue"),
    }
}

#[cfg(test)]
thread_local! {
    static DELIVERY_PR: std::cell::RefCell<Option<Pr>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn fake_delivery_pr(branch: &str, base: &str, head: &str) {
    let (branch, base, head) = (branch.to_owned(), base.to_owned(), head.to_owned());
    DELIVERY_PR.with(|fake| {
        *fake.borrow_mut() = Some(Pr { state: "OPEN".into(), base_ref_name: branch, base_ref_oid: Some(base), head_ref_oid: head, merge_commit: None })
    });
}

fn request_prs(cmd: &mut Command, owner: &str, repo: &str, numbers: &BTreeSet<i64>, stop: &dyn Fn() -> bool) -> Result<BTreeMap<String, Option<Pr>>, String> {
    let mut query = String::from("query($owner:String!,$repo:String!){repository(owner:$owner,name:$repo){");
    for &n in numbers.iter().filter(|&&n| n > 0) {
        let _ = write!(query, "p{n}:pullRequest(number:{n}){{state baseRefName baseRefOid headRefOid mergeCommit{{oid}}}}");
    }
    query.push_str("}}");
    graphql(cmd, &query, owner, repo, &[], stop)
}

/// Runs `query`, whose variables are owner, repo and `more`, with gh in
/// `cmd`: the fields of its repository by their names.
pub(super) fn graphql<T: serde::de::DeserializeOwned>(
    cmd: &mut Command,
    query: &str,
    owner: &str,
    repo: &str,
    more: &[(String, &str)],
    stop: &dyn Fn() -> bool,
) -> Result<BTreeMap<String, T>, String> {
    cmd.args(["api", "graphql", "--hostname", "github.com"]);
    cmd.args(["-f", &format!("query={query}"), "-f", &format!("owner={owner}"), "-f", &format!("repo={repo}")]);
    for (name, value) in more {
        cmd.args(["-f", &format!("{name}={value}")]);
    }
    let json = output(cmd, "Reading GitHub pull requests", LIMIT, stop)
        .map_err(|why| format!("{why} Check `gh auth status` and the network. Run `gh auth login` if GitHub is signed out."))?;
    let got: PrResponse<T> = serde_json::from_str(&json).map_err(|e| format!("Could not read GitHub pull request status: {e}"))?;
    Ok(got.data.repository)
}

#[cfg(test)]
mod tests;

fn oid(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit())
}

fn update_waits(
    hub: &Hub,
    root: &Path,
    targets: &[WaitTarget],
    prs: &BTreeMap<String, Option<Pr>>,
    tip: &mut Option<String>,
    stop: &dyn Fn() -> bool,
) -> stoolap::Result<()> {
    for t in targets.iter().take_while(|_| !stop()) {
        let (Some(n), Some(approved)) = (t.pr, t.sha.as_deref()) else { continue };
        let Some(Some(pr)) = prs.get(&format!("p{n}")) else {
            hub.observe_pr_wait(t, PrObservation::Error("GitHub did not return the requested PR. Check the PR number and repository access."), stop)?;
            continue;
        };
        if pr.base_ref_name != "main" || !oid(&pr.head_ref_oid) {
            hub.observe_pr_wait(t, PrObservation::Error("The delivered PR does not have a verifiable head into main."), stop)?;
            continue;
        }
        match pr.state.as_str() {
            "OPEN" => hub.observe_pr_wait(t, PrObservation::Open, stop)?,
            "CLOSED" => hub.observe_pr_wait(t, PrObservation::Closed, stop)?,
            "MERGED" if approved != pr.head_ref_oid => hub.observe_pr_wait(t, PrObservation::Different(&pr.head_ref_oid), stop)?,
            "MERGED" => {
                if let (Some(observed), Some(merge)) = (tip.as_deref(), pr.merge_commit.as_ref().filter(|c| oid(&c.oid)))
                    && git_pr(root, &["merge-base", "--is-ancestor", &merge.oid, observed], stop).is_ok()
                    && !stop()
                {
                    // A new wait can use a recent fetch. Check the refs before release.
                    if git_pr(root, &["rev-parse", "HEAD", "refs/heads/main", ORIGIN_MAIN], stop).is_ok_and(|refs| refs.lines().eq([observed; 3])) {
                        super::task_waits::finish(hub, t, &format!("PR #{n} merged after approval of {approved}."), true, stop)?;
                    } else {
                        // Retry after a fetch succeeds, even if the remote tip did not move.
                        *tip = None;
                    }
                }
            }
            _ => (),
        }
    }
    Ok(())
}
