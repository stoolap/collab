use std::fs;

use super::*;
use crate::platform::run::in_container;

#[test]
fn advance_member_branch_preserves_local_work() {
    let cases =
        ["clean", "ahead", "tracked overlap", "tracked separate", "staged", "untracked", "ignored", "other branch", "detached", "other worktree", "stopped"];
    // no stack moved: each flow does the same
    for (case, flow) in cases.into_iter().flat_map(|case| [(case, MainFlow::Local), (case, MainFlow::Stack)]) {
        let r = Repository::new();
        let root = &r.paths.root;
        for file in ["changed", "separate"] {
            fs::write(root.join(file), "base\n").unwrap();
            r.git(&["add", file]);
        }
        fs::write(root.join(".gitignore"), "ignored\n").unwrap();
        r.git(&["add", ".gitignore"]);
        let base = r.commit(root, "initial files");
        let tree = workdir(&r.paths, "ann");
        assert_eq!(r.at(&tree, &["branch", "--show-current"]), "collab/ann");
        fs::write(root.join("changed"), "main\n").unwrap();
        for file in ["added", "ignored"] {
            fs::write(root.join(file), "main\n").unwrap();
        }
        r.git(&["add", "-f", "changed", "added", "ignored"]);
        let main = r.commit(root, "advance main");
        let file = match case {
            "ahead" => {
                r.commit(&tree, "member commit");
                None
            }
            "tracked overlap" => Some("changed"),
            "tracked separate" | "staged" => Some("separate"),
            "untracked" => Some("added"),
            "ignored" => Some("ignored"),
            "other branch" | "other worktree" => {
                r.at(&tree, &["switch", "-qc", "other"]);
                if case == "other worktree" {
                    r.git(&["worktree", "add", r.temp.path().join("foreign").to_str().unwrap(), "collab/ann"]);
                }
                None
            }
            "detached" => {
                r.at(&tree, &["switch", "-q", "--detach"]);
                None
            }
            _ => None,
        };
        if let Some(file) = file {
            fs::write(tree.join(file), "member\n").unwrap();
            if case == "staged" {
                r.at(&tree, &["add", file]);
            }
        }
        let before = r.git(&["rev-parse", "refs/heads/collab/ann"]);
        let outcome = advance_member_branch(root, &tree, "ann", flow, &|| case == "stopped");
        let after = r.git(&["rev-parse", "refs/heads/collab/ann"]);
        let head = r.at(&tree, &["rev-parse", "HEAD"]);
        match case {
            "clean" => assert_eq!((outcome, after, head), (Ok(Some((base, main.clone()))), main.clone(), main)),
            "other branch" | "detached" => assert_eq!((outcome, after, head), (Ok(None), main, base)),
            "ahead" => assert_eq!((outcome, after, head), (Ok(None), before.clone(), before)),
            _ => {
                assert!(outcome.is_err(), "{case}");
                assert_eq!(after, before, "{case}");
                assert_eq!(head, base, "{case}");
            }
        }
        if let Some(file) = file {
            assert_eq!(fs::read_to_string(tree.join(file)).unwrap(), "member\n", "{case}");
        }
    }
}

#[test]
fn advance_member_branch_handles_a_large_merge_summary() {
    let r = Repository::new();
    let root = &r.paths.root;
    let tree = workdir(&r.paths, "ann");
    let old = r.git(&["rev-parse", "HEAD"]);
    r.git(&["config", "merge.stat", "true"]);
    for i in 0..1_500 {
        fs::write(root.join(format!("file-{i:04}-with-a-long-name-for-the-merge-summary.txt")), "new\n").unwrap();
    }
    r.git(&["add", "--all"]);
    let main = r.commit(root, "wide change");
    assert!(r.git(&["diff", "--stat", &old, &main]).len() > 65_536);
    assert_eq!(advance_member_branch(root, &tree, "ann", MainFlow::Local, &|| false), Ok(Some((old, main.clone()))));
    assert_eq!(r.at(&tree, &["rev-parse", "HEAD"]), main);
}

#[cfg(unix)]
#[test]
fn advance_member_branch_stops_during_git_status() {
    use std::os::unix::fs::PermissionsExt;
    let r = Repository::new();
    let root = &r.paths.root;
    let tree = workdir(&r.paths, "ann");
    let old = r.git(&["rev-parse", "HEAD"]);
    r.commit(root, "advance main");
    let hook = r.temp.path().join("monitor");
    fs::write(&hook, "#!/bin/sh\ntouch marker\nsleep 30\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
    r.git(&["config", "core.fsmonitor", hook.to_str().unwrap()]);
    let marker = tree.join("marker");
    let start = std::time::Instant::now();
    let result = advance_member_branch(root, &tree, "ann", MainFlow::Local, &|| marker.exists());
    assert_eq!(result, Err("cannot check the member worktree"));
    assert!(marker.exists());
    assert!(start.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(r.git(&["rev-parse", "refs/heads/collab/ann"]), old);
}

/// A repository with a commit, whose group's data is in `data`.
struct Repository {
    paths: Paths,
    temp: tempfile::TempDir,
}

impl Repository {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = crate::platform::paths::canonical(temp.path()).unwrap();
        let root = dir.join("kite");
        fs::create_dir(&root).unwrap();
        let repository = Self { paths: Self::group(&root, "data"), temp };
        repository.git(&["init", "-q", "-b", "main"]);
        repository.commit(&repository.paths.root, "base");
        repository
    }

    /// A group at `root` with its data in `name` beside it.
    fn group(root: &Path, name: &str) -> Paths {
        let data = root.with_file_name(name);
        fs::create_dir_all(&data).unwrap();
        let dsn = format!("file://{}", data.join("db").display());
        Paths { dsn, ..Paths { data, ..Paths::new(root.to_owned(), root.with_file_name(format!("{name}.sock"))) } }
    }

    fn at(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn git(&self, args: &[&str]) -> String {
        self.at(&self.paths.root, args)
    }

    fn commit(&self, dir: &Path, message: &str) -> String {
        self.at(dir, &["commit", "--no-gpg-sign", "--allow-empty", "-qm", message]);
        self.at(dir, &["rev-parse", "HEAD"])
    }

    /// The other side's group on the same repository: other data, and its
    /// worktree folders are not in sight.
    fn other_side(&self) -> Paths {
        Self::group(&self.paths.root, "other")
    }

    /// git's record of the worktree at `path`.
    fn record(&self, path: &Path) -> Option<String> {
        let list = self.git(&["worktree", "list", "--porcelain"]);
        let name = path.file_name().unwrap().to_str().unwrap();
        let folder = path.parent().unwrap().parent().unwrap().file_name().unwrap().to_str().unwrap();
        list.split("\n\n").find(|record| record.lines().next().unwrap().ends_with(&format!("{folder}/worktrees/{name}"))).map(str::to_owned)
    }
}

const LOCK_LINE: &str = "\nlocked Collab in Docker";

#[test]
fn a_side_gets_its_own_branch_while_the_other_side_s_is_checked_out_out_of_sight() {
    let from_host = || {
        let r = Repository::new();
        let host = workdir(&r.other_side(), "opus");
        assert_eq!(r.at(&host, &["branch", "--show-current"]), "collab/opus");
        fs::rename(&host, r.temp.path().join("away")).unwrap();
        let dir = in_container(|| workdir(&r.paths, "opus"));
        assert_eq!((dir.clone(), r.at(&dir, &["branch", "--show-current"])), (r.paths.data.join("worktrees/opus"), "collab-docker/opus".into()));
        assert!(r.record(&host).is_some(), "the computer's record stays");
        assert!(r.record(&dir).unwrap().ends_with(LOCK_LINE));
    };
    let from_container = || {
        let r = Repository::new();
        let inside = in_container(|| workdir(&r.other_side(), "opus"));
        fs::rename(&inside, r.temp.path().join("away")).unwrap();
        // a person's `git worktree prune` leaves the container's
        r.git(&["worktree", "prune"]);
        let dir = workdir(&r.paths, "opus");
        assert_eq!((dir.clone(), r.at(&dir, &["branch", "--show-current"])), (r.paths.data.join("worktrees/opus"), "collab/opus".into()));
        assert!(r.record(&inside).unwrap().ends_with(LOCK_LINE));
        assert!(!r.record(&dir).unwrap().contains("locked"));
    };
    from_host();
    from_container();
}

#[test]
fn a_member_whose_folder_is_gone_gets_its_worktree_and_its_commits_again() {
    let check = || {
        let r = Repository::new();
        let foreign = workdir(&r.other_side(), "zed");
        fs::rename(&foreign, r.temp.path().join("away")).unwrap();
        let dir = workdir(&r.paths, "opus");
        let work = r.commit(&dir, "not merged");
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(workdir(&r.paths, "opus"), dir);
        assert_eq!(r.at(&dir, &["rev-parse", "HEAD"]), work);
        assert!(r.record(&foreign).is_some(), "only its own record goes");

        main_tree(&r.paths);
        let main = r.paths.data.join("main");
        assert!(main.join(".git").exists());
        fs::remove_dir_all(&main).unwrap();
        main_tree(&r.paths);
        assert!(main.join(".git").exists());
    };
    check();
    in_container(check);
}

/// `git config` cannot write the repository's file, as it cannot in the
/// container, where the file is read-only.
fn no_config_writes(r: &Repository) {
    fs::write(r.paths.root.join(".git/config.lock"), "").unwrap();
    let write = Command::new("git").arg("-C").arg(&r.paths.root).args(["config", "a.b", "c"]).output().unwrap();
    assert!(!write.status.success());
}

#[test]
fn a_rename_in_a_container_writes_no_config_and_keeps_the_lock() {
    let r = Repository::new();
    in_container(|| {
        let from = workdir(&r.paths, "ann");
        let work = r.commit(&from, "ann's");
        fs::write(from.join("wip.rs"), "not committed").unwrap();
        no_config_writes(&r);
        let to = rename_tree(&r.paths, "ann", "bea").unwrap();
        assert_eq!((r.at(&to, &["branch", "--show-current"]), r.at(&to, &["rev-parse", "HEAD"])), ("collab-docker/bea".into(), work));
        assert_eq!(r.git(&["branch", "--list", "collab-docker/*", "--format=%(refname:short)"]), "collab-docker/bea");
        assert_eq!(r.at(&to, &["status", "--porcelain"]), "?? wip.rs");
        assert!(r.record(&to).unwrap().ends_with(LOCK_LINE) && r.record(&from).is_none());
    });
}

/// What `git branch -m` does on the computer, and the container's form of it.
#[test]
fn a_rename_moves_only_the_heads_that_are_on_the_branch() {
    let check = || {
        let r = Repository::new();
        let head = |dir: &Path| (r.at(dir, &["branch", "--show-current"]), r.at(dir, &["rev-parse", "HEAD"]));
        let tip = |member| r.git(&["rev-parse", branch(member).to_string().as_str()]);
        // a commit on no branch
        let ann = workdir(&r.paths, "ann");
        let old = tip("ann");
        r.at(&ann, &["checkout", "-q", "--detach"]);
        let loose = r.commit(&ann, "on no branch");
        let bea = rename_tree(&r.paths, "ann", "bea").unwrap();
        assert_eq!((head(&bea), tip("bea")), ((String::new(), loose.clone()), old.clone()));
        // and the finish of a stopped rename
        finish_tree(&r.paths, "bea", "cy").unwrap();
        let cy = r.paths.data.join("worktrees/cy");
        assert_eq!((head(&cy), tip("cy")), ((String::new(), loose), old.clone()));
        // on a branch of its own making, its member branch in another
        // worktree whose folder is not there
        r.at(&cy, &["checkout", "-q", "-b", "topic"]);
        let topic = r.commit(&cy, "on topic");
        let aside = r.temp.path().join("aside");
        r.git(&["worktree", "add", "-q", &aside.to_string_lossy(), &branch("cy").to_string()]);
        let away = r.temp.path().join("away");
        fs::rename(&aside, &away).unwrap();
        let dan = rename_tree(&r.paths, "cy", "dan").unwrap();
        fs::rename(&away, &aside).unwrap();
        assert_eq!(head(&dan), ("topic".into(), topic));
        assert_eq!(head(&aside), (branch("dan").to_string(), old));
    };
    check();
    in_container(check);
}

#[test]
fn a_branch_in_a_rebase_or_bisect_is_not_renamed() {
    let check = || {
        let r = Repository::new();
        let ann = workdir(&r.paths, "ann");
        let work = r.commit(&ann, "ann's");
        let main = r.commit(&r.paths.root, "main's");
        let refused = |what: &str| {
            let before = (r.git(&["for-each-ref"]), r.record(&ann), r.at(&ann, &["rev-parse", "HEAD"]));
            let error = rename_tree(&r.paths, "ann", "bea").unwrap_err();
            assert!(error.contains(what), "{error}");
            assert_eq!((r.git(&["for-each-ref"]), r.record(&ann), r.at(&ann, &["rev-parse", "HEAD"])), before);
        };
        let stopped = Command::new("git")
            .arg("-C")
            .arg(&ann)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "rebase", "-q", "--exec", "false", &main])
            .output()
            .unwrap();
        assert!(!stopped.status.success());
        refused("rebase");
        r.at(&ann, &["rebase", "--abort"]);
        r.at(&ann, &["bisect", "start"]);
        r.at(&ann, &["checkout", "-q", "--detach"]);
        refused("bisect");
        r.at(&ann, &["bisect", "reset"]);
        let bea = rename_tree(&r.paths, "ann", "bea").unwrap();
        assert_eq!((r.at(&bea, &["branch", "--show-current"]), r.at(&bea, &["rev-parse", "HEAD"])), (branch("bea").to_string(), work));
    };
    check();
    in_container(check);
}

/// git moves no worktree onto a link, and `rename_free` sees none that
/// leads nowhere.
#[cfg(unix)]
#[test]
fn a_rename_in_a_container_that_fails_leaves_everything_as_it_was() {
    let r = Repository::new();
    in_container(|| {
        let from = workdir(&r.paths, "ann");
        let work = r.commit(&from, "ann's");
        std::os::unix::fs::symlink("nowhere", r.paths.data.join("worktrees/bea")).unwrap();
        assert!(rename_tree(&r.paths, "ann", "bea").unwrap_err().contains("worktree move"));
        assert_eq!((r.at(&from, &["branch", "--show-current"]), r.at(&from, &["rev-parse", "HEAD"])), ("collab-docker/ann".into(), work));
        assert_eq!(r.git(&["branch", "--list", "collab-docker/*", "--format=%(refname:short)"]), "collab-docker/ann");
        assert!(r.record(&from).unwrap().ends_with(LOCK_LINE));
    });
}

#[test]
fn a_container_finishes_a_rename_cut_between_its_two_branches() {
    for head_moved in [false, true] {
        let r = Repository::new();
        in_container(|| {
            let from = workdir(&r.paths, "ann");
            let work = r.commit(&from, "ann's");
            r.git(&["branch", "collab-docker/bea", "collab-docker/ann"]);
            if head_moved {
                r.at(&from, &["symbolic-ref", "HEAD", "refs/heads/collab-docker/bea"]);
            }
            finish_tree(&r.paths, "ann", "bea").unwrap();
            let to = r.paths.data.join("worktrees/bea");
            assert_eq!((r.at(&to, &["branch", "--show-current"]), r.at(&to, &["rev-parse", "HEAD"])), ("collab-docker/bea".into(), work));
            assert_eq!(r.git(&["branch", "--list", "collab-docker/ann"]), "");
            // two branches at two commits are not one rename's
            let bea = r.at(&to, &["rev-parse", "HEAD"]);
            r.git(&["branch", "collab-docker/cy", "main"]);
            let refused = finish_tree(&r.paths, "bea", "cy").unwrap_err();
            assert!(refused.contains("under both"), "{refused}");
            assert_eq!(r.git(&["rev-parse", "collab-docker/bea"]), bea);
        });
        // on the computer `git branch -m` leaves no such state
        workdir(&r.paths, "dan");
        r.git(&["branch", "collab/eve", "collab/dan"]);
        assert!(finish_tree(&r.paths, "dan", "eve").unwrap_err().contains("under both"));
    }
}

#[test]
fn groups_of_two_sides_do_not_run_in_one_repository() {
    let r = Repository::new();
    let refused = |paths: &Paths| server::start(paths).err().unwrap().to_string();
    let (_hub, inside) = in_container(|| server::start(&r.paths)).unwrap();
    let root = r.paths.root.display();
    assert_eq!(refused(&r.other_side()), format!("A group in Docker works in this repository: {root}. Stop it in Collab Desktop, then start again."));
    let text = "A group outside this container works in this repository. Stop it, then open the project again.";
    assert_eq!(in_container(|| refused(&r.other_side())), text, "nor two containers");
    inside.close().unwrap();

    // two groups on the computer run together, as before
    let (_hub, one) = server::start(&r.paths).unwrap();
    let (_hub, two) = server::start(&r.other_side()).unwrap();
    let third = Repository::group(&r.paths.root, "third");
    assert_eq!(in_container(|| refused(&third)), text);
    one.close().unwrap();
    assert_eq!(in_container(|| refused(&third)), text, "one is still there");
    two.close().unwrap();
    let (_hub, inside) = in_container(|| server::start(&third)).unwrap();
    inside.close().unwrap();
}

#[test]
fn a_group_runs_without_a_lock_file_and_without_a_repository() {
    let r = Repository::new();
    fs::create_dir(r.paths.root.join(".git/collab.lock")).unwrap();
    for side in [false, true] {
        let start = || server::start(&r.paths).unwrap().1.close().unwrap();
        if side { in_container(start) } else { start() }
    }
    fs::remove_dir_all(r.paths.root.join(".git")).unwrap();
    assert!(in_container(|| RepositorySide::acquire(&r.paths.root)).unwrap().is_none());
}

/// The desktop writes this file into the repository of a project in Docker,
/// and a crash leaves it there.
#[test]
fn a_group_works_in_a_repository_whose_commondir_names_itself() {
    let r = Repository::new();
    fs::write(r.paths.root.join(".git/commondir"), ".\n").unwrap();
    let (hub, server) = server::start(&r.paths).unwrap();
    assert!(r.paths.root.join(".git/collab.lock").is_file());
    let alice = workdir(&r.paths, "alice");
    assert_eq!((r.at(&alice, &["branch", "--show-current"]), alice.join(".git").is_file()), ("collab/alice".into(), true));
    let commit = r.commit(&alice, "parser");
    hub.set_ready("alice", &commit);
    assert!(matches!(server::merge(&hub, &r.paths, "alice", None), server::Merged::Done { .. }));
    assert_eq!(r.git(&["rev-parse", "main"]), commit);
    server.close().unwrap();
}

/// The other side can write in the git folder: a link there must not make a
/// file elsewhere.
#[cfg(unix)]
#[test]
fn the_lock_follows_no_link() {
    let r = Repository::new();
    let elsewhere = r.temp.path().join("elsewhere");
    std::os::unix::fs::symlink(&elsewhere, r.paths.root.join(".git/collab.lock")).unwrap();
    assert!(RepositorySide::acquire(&r.paths.root).unwrap().is_none());
    assert!(!elsewhere.exists());
}

#[test]
fn a_group_that_starts_and_ends_keeps_a_record_whose_folder_is_not_there() {
    let check = || {
        let r = Repository::new();
        let foreign = workdir(&r.other_side(), "zed");
        fs::rename(&foreign, r.temp.path().join("away")).unwrap();
        let (_hub, server) = server::start(&r.paths).unwrap();
        workdir(&r.paths, "opus");
        main_tree(&r.paths);
        server.close().unwrap();
        assert!(r.record(&foreign).is_some());
    };
    check();
    in_container(check);
}
