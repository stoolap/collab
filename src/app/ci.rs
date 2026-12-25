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

//! A CI run read from gh's output: `gh pr checks`, `gh run view` (as text
//! or `--json jobs`) or `gh run watch`. The screen shows each job's state
//! above the output itself.

use crate::rules::{Word, shell_words, starts_shell_command, substitutions};
use crate::runtime::runs::{Ci, gh_job_flag};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    Pass,
    Fail,
    Running,
    /// Waiting for a runner; gh's text shows it as running, its JSON apart.
    Queued,
    Skipped,
}

/// A job of the run, as gh lists it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Job {
    pub(crate) name: String,
    pub(crate) state: State,
    /// How long it took, as gh words it: "1m5s"; empty while it waits.
    pub(crate) took: String,
    /// Its page, when gh gives one.
    pub(super) link: String,
    /// For a failed job, the step that failed, when gh names it.
    pub(crate) why: String,
}

/// The jobs in `out`, if it is the output of one of gh's CI commands.
pub(super) fn read(out: &str) -> Option<Vec<Job>> {
    checks(out).or_else(|| run(out)).or_else(|| json(out))
}

/// A file can end inside a refresh. Use a block only after gh wrote its
/// next refresh marker or a blank line after the jobs.
pub(super) fn read_watch_tail(out: &str) -> Option<Vec<Job>> {
    let mut blocks = out.rsplit("\nJOBS\n").peekable();
    while let Some(block) = blocks.next().filter(|_| blocks.peek().is_some()) {
        let end = ["\n\n", "\nRefreshing run status every "].into_iter().filter_map(|mark| block.find(mark)).min();
        if let Some(jobs) = end.and_then(|end| run_jobs(&block[..end])) {
            return Some(jobs);
        }
    }
    None
}

/// How many jobs are in each state, failures first; no zeros.
pub(crate) fn counts(jobs: &[Job]) -> Vec<(usize, State, &'static str)> {
    [(State::Fail, "failed"), (State::Running, "running"), (State::Queued, "queued"), (State::Pass, "passed"), (State::Skipped, "skipped")]
        .into_iter()
        .map(|(s, w)| (jobs.iter().filter(|j| j.state == s).count(), s, w))
        .filter(|c| c.0 > 0)
        .collect()
}

/// The counts on one line: "1 failed · 12 passed".
pub(crate) fn summary(jobs: &[Job]) -> String {
    counts(jobs).iter().map(|(n, _, w)| format!("{n} {w}")).collect::<Vec<_>>().join(" · ")
}

/// `gh pr checks` off a terminal: "name\tbucket\telapsed\tlink\tdescription"
/// a line. With --watch the table comes again on each refresh: a job's
/// last line is its state.
fn checks(out: &str) -> Option<Vec<Job>> {
    let mut jobs: Vec<Job> = Vec::new();
    for l in out.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        let &[name, bucket, took, link, ..] = &f[..] else { continue };
        let state = match bucket {
            "pass" => State::Pass,
            "fail" => State::Fail,
            "pending" => State::Running,
            "skipping" | "cancel" => State::Skipped,
            _ => continue,
        };
        if !link.starts_with("http") {
            continue;
        }
        let took = if took == "0" { "" } else { took };
        let job = Job { name: name.to_owned(), state, took: took.to_owned(), link: link.to_owned(), why: String::new() };
        match jobs.iter_mut().find(|j| j.name == name) {
            Some(j) => *j = job,
            None => jobs.push(job),
        }
    }
    (!jobs.is_empty()).then_some(jobs)
}

/// `gh run view` and `gh run watch`: a JOBS block, "✓ name in 1m5s (ID
/// 123)" a job, a failed job's steps indented under it. watch draws the
/// run again on each refresh: the last block is its state.
fn run(out: &str) -> Option<Vec<Job>> {
    let (_, block) = out.rsplit_once("\nJOBS\n")?;
    run_jobs(block)
}

fn run_jobs(block: &str) -> Option<Vec<Job>> {
    let mut jobs: Vec<Job> = Vec::new();
    for l in block.lines().take_while(|l| !l.trim().is_empty()) {
        let step = l.starts_with(' ');
        let (mark, rest) = l.trim_start().split_once(' ')?;
        let state = match mark {
            "✓" => State::Pass,
            "X" => State::Fail,
            "*" => State::Running,
            "-" => State::Skipped,
            _ => return None,
        };
        if step {
            if let Some(j) = jobs.last_mut().filter(|j| j.state == State::Fail && j.why.is_empty() && state == State::Fail) {
                j.why = rest.to_owned();
            }
            continue;
        }
        let rest = rest.rsplit_once(" (ID ").map_or(rest, |(r, _)| r);
        let (name, took) = match rest.rsplit_once(" in ") {
            Some((n, t)) if t.starts_with(|c: char| c.is_ascii_digit()) && t.ends_with(['s', 'm', 'h']) => (n, t),
            _ => (rest, ""),
        };
        jobs.push(Job { name: name.to_owned(), state, took: took.to_owned(), link: String::new(), why: String::new() });
    }
    (!jobs.is_empty()).then_some(jobs)
}

/// `gh run view --json jobs`: each job's status and conclusion, which tell
/// a queued job from a running one, its times, page and steps. Also
/// `gh pr checks --json`: a list whose `bucket` is the state.
fn json(out: &str) -> Option<Vec<Job>> {
    let v: serde_json::Value = serde_json::from_str(out.trim()).ok()?;
    // `gh run list` gives a list too, of runs.
    let (jobs, state) = v.as_array().map(|checks| (checks, "bucket")).or_else(|| Some((v["jobs"].as_array()?, "status")))?;
    let jobs: Vec<Job> = jobs
        .iter()
        .filter_map(|j| {
            let state = match (j[state].as_str()?, j["conclusion"].as_str().unwrap_or_default()) {
                ("pass", _) | ("completed", "success") => State::Pass,
                ("fail", _) | ("completed", "failure" | "timed_out" | "startup_failure") => State::Fail,
                ("skipping" | "cancel", _) | ("completed", _) => State::Skipped,
                ("in_progress" | "pending", _) => State::Running,
                _ => State::Queued,
            };
            let at = |k: &str| j[k].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok());
            let took = match (state, at("startedAt"), at("completedAt")) {
                (State::Pass | State::Fail, Some(s), Some(e)) if e >= s => took((e - s).num_seconds()),
                _ => String::new(),
            };
            let failed = j["steps"].as_array().into_iter().flatten().find(|s| s["conclusion"] == "failure");
            Some(Job {
                name: j["name"].as_str()?.to_owned(),
                state,
                took,
                link: j["url"].as_str().or(j["link"].as_str()).unwrap_or_default().to_owned(),
                why: failed.and_then(|s| s["name"].as_str()).unwrap_or_default().to_owned(),
            })
        })
        .collect();
    (!jobs.is_empty()).then_some(jobs)
}

/// Seconds as gh words a job's time: "45s", "2m57s", "1h3m".
fn took(s: i64) -> String {
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m{}s", s / 60, s % 60),
        _ => format!("{}h{}m", s / 3600, s % 3600 / 60),
    }
}

/// The run `command` waits on and its repository, for a shell a member
/// leaves in the background, which often writes nothing until the run ends:
/// `gh run view|watch ID` or `gh pr checks N`, with that call's own -R. None
/// for a call without -R after a `cd`: its folder is not known. A view's
/// arguments must not select a job or expand to an unknown selector.
pub(super) fn watched(command: &str) -> Option<(Ci, Option<String>)> {
    let mut moved = false;
    watched_calls(command, &mut moved).or_else(|| substitutions(command).into_iter().find_map(|body| watched_calls(body, &mut moved)))
}

fn watched_calls(command: &str, moved: &mut bool) -> Option<(Ci, Option<String>)> {
    let words = shell_words(command);
    words.split(|w| matches!(w, Word::Op(op) if starts_shell_command(op))).find_map(|call| {
        let words: Vec<_> = call.iter().filter_map(|w| if let Word::Text(text, _) = w { Some(text.as_str()) } else { None }).collect();
        *moved |= matches!(words.first(), Some(&("cd" | "pushd")));
        let (pull_request, number) = match words.get(..4)? {
            ["gh", "run", "view", id] if !words[4..].iter().any(|arg| gh_job_flag(arg) || arg.contains(['$', '`'])) => (false, id),
            ["gh", "run", "watch", id] => (false, id),
            ["gh", "pr", "checks", n] => (true, n),
            _ => return None,
        };
        let repo = words.windows(2).find_map(|w| matches!(w[0], "-R" | "--repo").then(|| w[1].to_owned()));
        let number = number.parse().ok().filter(|_| repo.is_some() || !*moved)?;
        Some((Ci::new(pull_request, number, repo.clone(), None), repo))
    })
}

/// The gh arguments that read `ci`. As text, `gh pr checks` ends with an
/// error while a check waits or failed.
pub(super) fn query(ci: &Ci, repo: Option<&str>) -> Vec<String> {
    let number = &ci.number.to_string();
    let call = if ci.pull_request {
        ["pr", "checks", number, "--json", "name,bucket,link,startedAt,completedAt"]
    } else {
        ["run", "view", number, "--json", "status,jobs"]
    };
    call.into_iter().chain(repo.into_iter().flat_map(|repo| ["-R", repo])).map(str::to_owned).collect()
}

/// What a `query` read: the jobs, and whether the run has ended. A run can
/// get more jobs after all it has are done; a pull request does not say.
pub(super) fn answer(out: &str) -> Option<(Vec<Job>, bool)> {
    let jobs = read(out)?;
    let status = serde_json::from_str::<serde_json::Value>(out).ok().and_then(|v| v["status"].as_str().map(|status| status == "completed"));
    let ended = status.unwrap_or_else(|| jobs.iter().all(|job| !matches!(job.state, State::Running | State::Queued)));
    Some((jobs, ended))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states(jobs: &[Job]) -> Vec<(&str, State, &str, &str)> {
        jobs.iter().map(|j| (j.name.as_str(), j.state, j.took.as_str(), j.why.as_str())).collect()
    }

    #[test]
    fn reads_pr_checks() {
        let out = "Test (macos-latest)\tpending\t0\thttps://github.com/o/r/actions/runs/1/job/2\t\n\
                   Lint\tpass\t45s\thttps://github.com/o/r/actions/runs/1/job/3\t\n\
                   Docs\tskipping\t0\thttps://github.com/o/r/actions/runs/1/job/4\t\n\
                   Test (macos-latest)\tfail\t7m24s\thttps://github.com/o/r/actions/runs/1/job/2\t\n";
        let jobs = read(out).unwrap();
        // the later line of a job, as --watch prints it again, is its state
        assert_eq!(states(&jobs), [("Test (macos-latest)", State::Fail, "7m24s", ""), ("Lint", State::Pass, "45s", ""), ("Docs", State::Skipped, "", "")]);
        assert_eq!(jobs[1].link, "https://github.com/o/r/actions/runs/1/job/3");
        assert_eq!(summary(&jobs), "1 failed · 1 passed · 1 skipped");
    }

    #[test]
    fn reads_run_view() {
        let out = "\nX main CI · 47354437414\nTriggered via push about 24 minutes ago\n\nJOBS\n\
                   ✓ Lint in 1m5s (ID 145115094531)\n\
                   X Feature-Gated Tests in 13m30s (ID 145115095310)\n  ✓ Set up job\n  X Allocation counts (system allocator)\n  X Post Cache\n\
                   * Test (macos-latest) (ID 145115095218)\n\
                   \nANNOTATIONS\n! Node.js 20 is deprecated.\n";
        let jobs = read(out).unwrap();
        assert_eq!(
            states(&jobs),
            [
                ("Lint", State::Pass, "1m5s", ""),
                ("Feature-Gated Tests", State::Fail, "13m30s", "Allocation counts (system allocator)"),
                ("Test (macos-latest)", State::Running, "", ""),
            ]
        );
    }

    #[test]
    fn reads_run_view_json_with_queued_apart() {
        // as gh gives it, shortened: a job done, one failed at a step, one
        // running, one waiting for a runner, one skipped
        let out = r#"{"jobs":[
            {"name":"build (linux)","status":"completed","conclusion":"success","startedAt":"2026-12-04T16:45:55Z","completedAt":"2026-12-04T16:48:52Z","url":"https://github.com/o/r/actions/runs/1/job/2","steps":[]},
            {"name":"test","status":"completed","conclusion":"failure","startedAt":"2026-12-04T16:45:00Z","completedAt":"2026-12-04T16:45:45Z","url":"","steps":[{"name":"Set up job","conclusion":"success"},{"name":"Run cargo test","conclusion":"failure"}]},
            {"name":"build (arm)","status":"in_progress","conclusion":"","startedAt":"2026-12-04T16:46:07Z","completedAt":"0001-01-01T00:00:00Z"},
            {"name":"build (macos)","status":"queued","conclusion":"","startedAt":"2026-12-04T16:44:27Z","completedAt":"0001-01-01T00:00:00Z"},
            {"name":"release","status":"completed","conclusion":"skipped"}]}"#;
        let jobs = read(out).unwrap();
        assert_eq!(
            states(&jobs),
            [
                ("build (linux)", State::Pass, "2m57s", ""),
                ("test", State::Fail, "45s", "Run cargo test"),
                ("build (arm)", State::Running, "", ""),
                ("build (macos)", State::Queued, "", ""),
                ("release", State::Skipped, "", ""),
            ]
        );
        assert_eq!(jobs[0].link, "https://github.com/o/r/actions/runs/1/job/2");
        assert_eq!(summary(&jobs), "1 failed · 1 running · 1 queued · 1 passed · 1 skipped");
        assert_eq!(read(r#"{"jobs":[]}"#), None);
    }

    #[test]
    fn other_output_is_none() {
        assert_eq!(read("Compiling collab v0.1.0\n\tFinished in 3s\n"), None);
        assert_eq!(read("JOBS\nthe word, then prose\n"), None);
        // a tab-separated table that is not checks
        assert_eq!(read("a\tpass\t1\tnot-a-link\n"), None);
    }

    #[test]
    fn a_watch_tail_ignores_the_incomplete_refresh() {
        let first = "\nJOBS\n✓ Build in 21s (ID 1)\nX Lint in 9s (ID 2)\n* Test (ID 3)\n";
        let next = "Refreshing run status every 30 seconds. Press Ctrl+C to quit.\n\n* main CI · 123\n\nJOBS\n✓ Build in 21s (ID 1)\n";
        assert_eq!(read_watch_tail(first), None);
        let jobs = read_watch_tail(&format!("{first}{next}")).unwrap();
        assert_eq!(states(&jobs), [("Build", State::Pass, "21s", ""), ("Lint", State::Fail, "9s", ""), ("Test", State::Running, "", "")]);
    }

    #[test]
    fn reads_the_run_a_shell_waits_on() {
        let args = |c| watched(c).map(|(ci, repo)| query(&ci, repo.as_deref()).join(" "));
        // a member's wait: a loop asking gh for the run's status
        let wait = r#"until s=$(gh run view 47365825305 -R stoolap/collab --json status,conclusion -q '.status') && [ "$s" = completed ]; do sleep 30; done"#;
        assert_eq!(args(wait).as_deref(), Some("run view 47365825305 --json status,jobs -R stoolap/collab"));
        assert_eq!(args("sleep 5 && gh run watch 12 --exit-status").as_deref(), Some("run view 12 --json status,jobs"));
        // another folder can be another repository's
        assert_eq!(args("cd x && gh pr checks 7 --watch"), None);
        assert_eq!(args("cd x && gh run watch 12 -R o/r").as_deref(), Some("run view 12 --json status,jobs -R o/r"));
        assert_eq!(args("gh pr checks 7 --watch --repo o/r").as_deref(), Some("pr checks 7 --json name,bucket,link,startedAt,completedAt -R o/r"));
        // another call's -R is not this one's
        assert_eq!(args("gh pr list -R a/b; gh run watch 9").as_deref(), Some("run view 9 --json status,jobs"));
        // no number names the run, and the latest one could be another
        for call in ["gh run list --limit 1", "gh run view", "gh run view --job 9", "gh pr checks --watch"] {
            assert!(watched(&format!("while sleep 30; do {call} | grep o | head -n 2; done")).is_none(), "{call}");
        }
        assert_eq!(args("cargo test"), None);
    }

    #[test]
    fn a_job_selector_overrides_the_run_number() {
        for selector in ["--job 700", "--job=700", "-j 700", "-j700", "-j=700", "-vj700"] {
            let call = format!("gh run view 99 {selector} | head");
            assert_eq!(watched(&call), None, "{call}");
        }
        for call in [
            r#"gh run view 99 -R "$repo" --job 700"#,
            "gh run view 99 --json jobs --jq '.jobs[] | .name' -j 700",
            "gh run view 99 -R $(repo_name) -j 700",
            r#"until [ "$(gh run view 99 --json jobs --jq '.jobs[] | .name' -j 700)" = done ]; do sleep 30; done"#,
            r#"gh run view 99 --jo"b" 700"#,
            r#"gh run view 99 "$selector" 700"#,
        ] {
            assert_eq!(watched(call), None, "{call}");
        }
        for call in ["gh run view 99", "gh run view 99 | head", "gh run view 99 --json jobs --jq '.jobs[] | .name' | head"] {
            assert_eq!(watched(call).map(|(ci, _)| ci.number), Some(99), "{call}");
        }
    }

    #[test]
    fn an_answer_tells_whether_the_run_has_ended() {
        let run = |status: &str| format!(r#"{{"status":"{status}","jobs":[{{"name":"Build","status":"completed","conclusion":"success"}}]}}"#);
        // The run gets its next jobs after the ones before them.
        assert_eq!(answer(&run("in_progress")).map(|(jobs, ended)| (jobs[0].state, ended)), Some((State::Pass, false)));
        assert_eq!(answer(&run("completed")).map(|(jobs, ended)| (jobs[0].state, ended)), Some((State::Pass, true)));
        let checks = |bucket: &str| {
            format!(
                r#"[{{"bucket":"pass","name":"Lint","link":"https://github.com/o/r/1","startedAt":"2026-01-01T00:00:00Z","completedAt":"2026-01-01T00:01:05Z"}},{{"bucket":"{bucket}","name":"Test","link":"","startedAt":"2026-01-01T00:00:00Z","completedAt":"0001-01-01T00:00:00Z"}}]"#
            )
        };
        let (jobs, ended) = answer(&checks("pending")).unwrap();
        assert_eq!((states(&jobs), ended), (vec![("Lint", State::Pass, "1m5s", ""), ("Test", State::Running, "", "")], false));
        assert_eq!(jobs[0].link, "https://github.com/o/r/1");
        let (jobs, ended) = answer(&checks("cancel")).unwrap();
        assert_eq!((jobs[1].state, ended), (State::Skipped, true));
        assert_eq!(answer("no checks reported"), None);
        assert_eq!(read(r#"[{"name":"CI","status":"in_progress","conclusion":""}]"#), None);
    }
}
