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

#[test]
fn a_merge_notice_names_its_base() {
    for (body, base) in [
        ("merged collab/ann into main (b305559..d24c33f): 4 files changed", Some("b305559")),
        ("merged collab/ann into main; quick task 7 (b305559..d24c33f): 1 file changed", Some("b305559")),
        ("merged collab/ann into main", None),
        ("merged collab/ann into main (..d24c33f): ", None),
        ("merged collab/ann into main (--all..d24c33f): ", None),
    ] {
        assert_eq!(merge_base(body), base, "{body}");
    }
}

#[test]
fn a_log_with_a_line_that_is_no_commit_is_not_read() {
    let (sha1, sha256) = ("a1".repeat(20), "b2".repeat(32));
    let read = titled(&format!("{sha1} a title\n{sha256} \n")).unwrap();
    assert_eq!(read, [(sha1.clone(), "a title".to_owned()), (sha256, String::new())]);
    assert_eq!(titled(""), Some(Vec::new()));
    for line in ["gpg: Signature made today", "", &sha1, "a1a1a1a a short id", &format!("{}' x", &sha1[1..])] {
        assert_eq!(titled(&format!("{line}\n{sha1} a title\n")), None, "{line}");
    }
}

#[cfg(unix)]
mod flow {
    use super::super::super::tests::merge_repo;
    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        paths: Paths,
    }

    impl Fixture {
        /// `merge_repo`'s branches: ann one commit past main, bob one past ann.
        fn new() -> Self {
            let (tmp, _, paths) = merge_repo();
            Self { _tmp: tmp, paths }
        }

        fn git(&self, args: &[&str]) -> String {
            let args = [&["-c", "user.name=t", "-c", "user.email=t@t"][..], args].concat();
            git(&self.paths.root, &args).unwrap_or_else(|| panic!("git {args:?}"))
        }

        /// A commit of `title` on `branch`, or on main as the user makes one.
        fn commit(&self, branch: &str, title: &str) -> String {
            self.git(&["checkout", "-q", branch]);
            self.git(&["commit", "-q", "--allow-empty", "-m", title]);
            let sha = self.git(&["rev-parse", "HEAD"]);
            self.git(&["checkout", "-q", "main"]);
            sha
        }

        /// The group in `flow` for as long as `f` runs.
        fn run<T>(&self, flow: MainFlow, f: impl FnOnce(&Arc<Hub>, &Database) -> T) -> T {
            main_flow(&self.paths, Some(flow)).unwrap();
            let (hub, server) = start(&self.paths).unwrap();
            let out = f(&hub, &server.db);
            server.close().unwrap();
            out
        }

        /// Task `id` done at `who`'s branch, and the branch merged.
        fn merge(&self, hub: &Hub, id: i64, who: &str) {
            let sha = self.git(&["rev-parse", &format!("collab/{who}")]);
            hub.write(|s| {
                let mut title = String::new();
                if s.wait_target(id)?.is_none() {
                    s.add_task(id, &format!("Title {id}"), who, None, None)?;
                }
                s.claim(id, who, &mut title)?;
                s.done_as(id, who, None, None, false, Some(&sha), &mut title).map(drop)
            })
            .unwrap();
            assert!(matches!(merge(hub, &self.paths, who, None), Merged::Done { .. }));
        }

        fn list(&self, hub: &Hub) -> Result<String, String> {
            let mut out = String::new();
            list(hub, &self.paths.root, &mut out).map(|()| out)
        }
    }

    /// Each record: the commit, its task and its notice, oldest first.
    fn records(db: &Database) -> Vec<(String, Option<i64>, i64)> {
        let rows = db.query("SELECT sha, task, notice FROM stack_commits ORDER BY notice, id", ()).unwrap();
        rows.map(|r| r.unwrap()).map(|r| (r.get(0).unwrap(), r.get(1).unwrap(), r.get(2).unwrap())).collect()
    }

    fn by_task(db: &Database) -> Vec<(String, Option<i64>)> {
        let mut found: Vec<_> = records(db).into_iter().map(|(sha, task, _)| (sha, task)).collect();
        found.sort();
        found
    }

    fn sorted(mut commits: Vec<(String, Option<i64>)>) -> Vec<(String, Option<i64>)> {
        commits.sort();
        commits
    }

    #[test]
    fn the_first_start_takes_the_merges_of_the_local_flow_and_each_later_merge_adds_its_own() {
        let f = Fixture::new();
        let base = f.git(&["rev-parse", "main"]);
        let ann = f.git(&["rev-parse", "collab/ann"]);
        let bob = f.git(&["rev-parse", "collab/bob"]);
        let bob2 = f.commit("collab/bob", "second of bob");
        // merges of the local flow leave only their notices
        f.run(MainFlow::Local, |hub, db| {
            f.merge(hub, 1, "ann");
            f.merge(hub, 2, "bob");
            assert_eq!(records(db), []);
            assert_eq!(f.list(hub).unwrap_err(), "This project does not use the stack flow. The user can set it with `collab main-flow stack`.");
        });
        // ann's commit is on origin/main already: only bob's are in the stack
        f.git(&["update-ref", ORIGIN, &ann]);
        let own = f.commit("main", "by hand");
        let old = vec![(bob.clone(), Some(2)), (bob2.clone(), Some(2))];
        f.run(MainFlow::Stack, |hub, db| {
            assert_eq!(by_task(db), sorted(old.clone()));
            let short = |sha: &str| sha[..7].to_owned();
            assert_eq!(
                f.list(hub).unwrap(),
                format!(
                    "Stack: 3 commits on main that origin/main ({}) does not have\ntask 2: 2 commits, no PR branch · Title 2\nno task: {} by hand\n",
                    short(&ann),
                    short(&own)
                )
            );
            // a second merge of task 2 after one of task 3
            f.git(&["branch", "-f", "collab/ann", "main"]);
            let third = f.commit("collab/ann", "third");
            f.merge(hub, 3, "ann");
            f.git(&["branch", "-f", "collab/bob", "main"]);
            let again = f.commit("collab/bob", "again");
            f.merge(hub, 2, "bob");
            let all = sorted([old.clone(), vec![(third, Some(3)), (again, Some(2))]].concat());
            assert_eq!(by_task(db), all);
            assert!(records(db).iter().all(|(sha, ..)| sha.len() == 40));
            // a commit on origin/main only: it diverged
            let tree = f.git(&["rev-parse", "main^{tree}"]);
            let other = f.git(&["commit-tree", "-p", &ann, "-m", "squashed", &tree]);
            f.git(&["update-ref", ORIGIN, &other]);
            assert_eq!(
                f.list(hub).unwrap(),
                format!(
                    "Stack: 5 commits on main that origin/main ({}) does not have\norigin/main has 1 commit that main does not have\n\
                     task 2: 3 commits, no PR branch · Title 2\nno task: {} by hand\ntask 3: 1 commit, no PR branch · Title 3\n",
                    short(&other),
                    short(&own)
                )
            );
        });
        // a merge cut before its record, and a start that repeats no record
        let before = f.run(MainFlow::Stack, |_, db| {
            let kept = records(db);
            db.execute("DELETE FROM stack_commits WHERE task = 3", ()).unwrap();
            kept
        });
        f.run(MainFlow::Stack, |hub, db| {
            assert_eq!(records(db).len(), before.len());
            assert_eq!(by_task(db).iter().filter(|(_, task)| *task == Some(3)).count(), 1);
            f.git(&["update-ref", ORIGIN, "main"]);
            let at = &f.git(&["rev-parse", "main"])[..7];
            assert_eq!(f.list(hub).unwrap(), format!("Stack: empty. origin/main ({at}) has every commit on main.\n"));
            f.git(&["update-ref", "-d", ORIGIN]);
            assert!(f.list(hub).unwrap_err().starts_with("There is no origin/main to compare main with."));
        });
        // no push: the repository has the branches it had, and no remote
        assert_eq!(f.git(&["remote"]), "");
        assert_eq!(f.git(&["for-each-ref", "--format=%(refname:short)", "refs/heads"]), "collab/ann\ncollab/bob\nmain");
        assert_eq!(f.git(&["merge-base", &base, "main"]), base);
    }

    #[test]
    fn signed_commits_are_recorded_and_listed_when_git_shows_signatures() {
        let f = Fixture::new();
        f.git(&["update-ref", ORIGIN, "main"]);
        // stands for gpg: it signs anything, and has a line to say on each check
        let gpg = f.paths.root.join(".git/gpg.sh");
        let script = "#!/bin/sh\ncat >/dev/null\necho '-----BEGIN PGP SIGNATURE-----'\nprintf 'gpg: a line\\n[GNUPG:] SIG_CREATED \\n' >&2\n";
        std::fs::write(&gpg, script).unwrap();
        std::fs::set_permissions(&gpg, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        for (key, value) in [("gpg.format", "openpgp"), ("gpg.program", gpg.to_str().unwrap()), ("commit.gpgSign", "true"), ("log.showSignature", "true")] {
            f.git(&["config", key, value]);
        }
        let signed = f.commit("collab/ann", "signed");
        assert!(f.git(&["log", "-1", "--format=%H", &signed]).starts_with("gpg: a line\n"), "git shows the signature");
        f.run(MainFlow::Stack, |hub, db| {
            f.merge(hub, 1, "ann");
            assert_eq!(by_task(db).len(), 2);
            assert!(by_task(db).contains(&(signed, Some(1))));
            assert!(f.list(hub).unwrap().ends_with("does not have\ntask 1: 2 commits, no PR branch · Title 1\n"));
        });
    }

    #[test]
    fn a_merge_whose_base_git_does_not_know_and_a_stop_leave_no_record() {
        let f = Fixture::new();
        f.git(&["update-ref", ORIGIN, "main"]);
        f.run(MainFlow::Local, |hub, db| {
            f.merge(hub, 1, "ann");
            f.merge(hub, 2, "bob");
            db.execute("UPDATE messages SET body = 'merged collab/ann into main (deadbeef..x): ' WHERE step = 'merge.ok' AND task = 1", ()).unwrap();
        });
        let ann = f.git(&["rev-parse", "collab/ann"]);
        let bob = f.git(&["rev-parse", "collab/bob"]);
        f.run(MainFlow::Stack, |hub, db| {
            assert_eq!(by_task(db), [(bob, Some(2))]);
            assert!(f.list(hub).unwrap().contains(&format!("\nno task: {} collab/ann\n", &ann[..7])));
            db.execute("DELETE FROM stack_commits", ()).unwrap();
            // stopped before it starts, and between its git calls
            for calls in [0, 3] {
                let asked = std::cell::Cell::new(0);
                record(hub, &f.paths.root, &|| asked.replace(asked.get() + 1) >= calls).unwrap();
                assert_eq!(records(db), []);
            }
            record(hub, &f.paths.root, &|| false).unwrap();
            assert_eq!(records(db).len(), 1);
        });
    }
}
