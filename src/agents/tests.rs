use std::path::Path;
use std::process::Stdio;

use serde_json::json;

use super::*;
use crate::harness::claude::{self, NO_CONNECTORS, TOOLS, btw_result, events, resume_args, set_effort, set_model, stop_task, tools};
use crate::harness::read;
use crate::platform::paths::MainFlow;
use crate::runtime::member::{AgentEvent, Limit, Preview, permissions::allow_rules};
use crate::runtime::wake::*;
use crate::runtime::worktree::*;

impl Agent {
    /// Claude Code's command for this member, before what `start` or
    /// /btw adds; `server` is its collab server's mode.
    fn claude(&self, paths: &Paths, opts: &Options, server: &str) -> io::Result<(Command, String)> {
        let place = self.place(paths, &opts.human);
        claude::command(&self.launch(paths, opts, &place, None), server).map(|(cmd, prompt, ..)| (cmd, prompt))
    }
}

#[test]
fn repository_trust_changes_project_settings_without_dropping_the_session() {
    use crate::trust::{Blocked, Records};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    let mut paths = Paths::new(root.clone(), tmp.path().join("sock"));
    paths.data = tmp.path().join("data");
    let tree = paths.data.join("worktrees/ann");
    let other = paths.data.join("worktrees/bob");
    for dir in [&root, &tree, &other] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let opts = Options { model: Some("opus".into()), permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let ann = Agent::new("ann", tree.clone(), None, Some("session-a".into()));
    let bob = Agent::new("bob", other.clone(), None, Some("session-b".into()));
    let config = tree.join(".mcp.json");
    let launch = ann.launch(&paths, &opts, "Place", None);
    let args = |c: &Command| c.get_args().map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<_>>();
    let has = |args: &[String], needle: &[&str]| args.windows(needle.len()).any(|part| part == needle);
    let (original, original_id, ..) = claude::member(&launch).unwrap();
    std::fs::write(&config, "{}").unwrap();
    let (closed, closed_id, blocked, _) = claude::member(&launch).unwrap();
    assert_eq!(blocked, Some(Blocked::NotReviewed));
    assert_ne!(closed_id, original_id);
    assert!(has(&args(&closed), &["--setting-sources", "user"]));
    assert!(has(&args(&closed), &["--resume", "session-a"]));
    let side = ann.btw(&paths, &opts, "why?").unwrap().unwrap();
    assert!(has(&args(&side), &["--setting-sources", "user"]));
    assert!(has(&args(&side), &["--resume", "session-a"]));
    let approve = || Records::approve(&paths, claude::trust_sources(&root, &tree, None).unwrap().into_iter().map(|s| s.key)).unwrap();
    approve();
    let (open, open_id, blocked, _) = claude::member(&launch).unwrap();
    assert_eq!(blocked, None);
    assert_eq!(args(&open), args(&original));
    assert_ne!(open_id, original_id);
    std::fs::write(&config, "{ } ").unwrap();
    let (_, stale_id, blocked, _) = claude::member(&launch).unwrap();
    assert_eq!(blocked, Some(Blocked::Changed));
    assert_eq!(stale_id, closed_id);
    assert!(claude::member(&bob.launch(&paths, &opts, "Place", None)).unwrap().2.is_none());
    approve();
    let (reopened, reopened_id, blocked, _) = claude::member(&launch).unwrap();
    assert_eq!(blocked, None);
    assert_ne!(reopened_id, open_id);
    assert_eq!(args(&reopened), args(&original));

    // An imported session runs from the root and adds its worktree. An OK
    // decision for either directory is not permission for the other one.
    let imported = Agent::new("ann", root.clone(), Some("original".into()), None);
    std::fs::write(root.join(".mcp.json"), "[ ]").unwrap();
    let (cmd, _, blocked, _) = claude::member(&imported.launch(&paths, &opts, "Place", None)).unwrap();
    assert!(args(&cmd).iter().any(|arg| arg == "--add-dir"));
    assert_eq!(blocked, Some(Blocked::Changed));
}

#[test]
fn a_models_company_names_its_harness() {
    assert_eq!(Kind::of(Some("openai/gpt-6.2-astra")), Kind::OpenAi);
    // the old prefix, still typed
    assert_eq!(Kind::of(Some("native/gpt-6.2-astra")), Kind::OpenAi);
    assert_eq!(Kind::of(Some("codex/gpt-6.2-astra")), Kind::Wrapper);
    assert_eq!(Kind::of(Some("anthropic/claude-opus-5-5")), Kind::Claude);
    assert_eq!(Kind::of(Some("opus")), Kind::Claude);
    assert_eq!(Kind::of(None), Kind::Claude);
    // the wrapper's name and the old one, as collab runs them
    assert_eq!(crate::harness::openai_of("codex/gpt-6.2-astra"), "openai/gpt-6.2-astra");
    assert_eq!(crate::harness::openai_of("native/gpt-6.2-astra"), "openai/gpt-6.2-astra");
    assert_eq!(crate::harness::openai_of("anthropic/openai/x"), "anthropic/openai/x");
    // the old picks file's: its openai/ was the wrapper's
    assert_eq!(crate::harness::of_old_picks("openai/gpt-6.2-astra"), "codex/gpt-6.2-astra");
    assert_eq!(crate::harness::of_old_picks("native/gpt-6.2-astra"), "openai/gpt-6.2-astra");
    assert_eq!(crate::harness::of_old_picks("opus"), "opus");
}

/// A member left on the codex wrapper starts no codex
/// program: no process, not even its stderr file.
#[test]
fn the_codex_wrapper_starts_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("sock"));
    paths.make_data().unwrap();
    let mut a = Agent::new("ann", dir.path().to_owned(), None, None);
    a.model = Some("openai/gpt-6.2-astra".into());
    let opts = Options { model: None, permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let (tx, _rx) = std::sync::mpsc::channel();
    let Err(e) = Kind::Wrapper.start(&a.launch(&paths, &opts, "", None), 0, &tx) else { panic!("the wrapper started") };
    assert!(e.to_string().contains("collab no longer starts"), "{e}");
    assert!(!paths.data.join("ann.stderr").exists());
}

#[test]
fn a_heredoc_argument_reads_as_its_first_line() {
    let dir = Path::new("/w");
    let cmd = "git commit -q -m \"$(cat <<'EOF'\nIndex: read each key once\n\nThe why.\nEOF\n)\" && git log --oneline -1";
    assert_eq!(summary("Bash", &json!({"command": cmd}), dir), "Bash git commit -q -m \"Index: read each key once\" && git log --oneline -1");
    // a heredoc into a file, or one cut short, stays as it is
    for cmd in ["cat > a.txt <<'EOF'\nhi\nEOF", "git commit -m \"$(cat <<EOF\nFix"] {
        assert_eq!(summary("Bash", &json!({"command": cmd}), dir), format!("Bash {}", cmd.lines().next().unwrap_or_default()));
    }
}

#[test]
#[cfg(unix)]
fn the_hook_command_gives_its_words_as_they_are() {
    // printf stands in for collab: sh hands it the words it was given
    let cmd = crate::harness::hook_command(Path::new("/usr/bin/printf"), Path::new("/h/.collab/it's a b/1"), "bob");
    let cmd = cmd.replacen(" hook ", " '%s|' hook ", 1);
    let out = Command::new("sh").args(["-c", &cmd]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "hook|/h/.collab/it's a b/1|bob|");
}

#[test]
fn the_main_tree_is_made_at_head_and_moved_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let git = |at: &Path, args: &[&str]| {
        let o = Command::new("git").arg("-C").arg(at).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8_lossy(&o.stdout).trim().to_owned()
    };
    // none outside a repository
    main_tree(&paths);
    let main = paths.data.join("main");
    assert!(!main.exists());
    git(tmp.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(tmp.path().join(".gitignore"), ".collab\n").unwrap();
    std::fs::write(tmp.path().join("f"), "1\n").unwrap();
    git(tmp.path(), &["add", "-A"]);
    git(tmp.path(), &["commit", "-q", "-m", "one"]);
    main_tree(&paths);
    assert_eq!(git(&main, &["rev-parse", "HEAD"]), git(tmp.path(), &["rev-parse", "HEAD"]));
    // a build there stays as it moves
    std::fs::write(main.join("built"), "").unwrap();
    std::fs::write(tmp.path().join("f"), "2\n").unwrap();
    git(tmp.path(), &["commit", "-q", "-am", "two"]);
    main_tree(&paths);
    assert_eq!(git(&main, &["rev-parse", "HEAD"]), git(tmp.path(), &["rev-parse", "HEAD"]));
    // trimmed: Git for Windows checks it out with \r\n by default
    assert_eq!(std::fs::read_to_string(main.join("f")).unwrap().trim_end(), "2");
    assert!(main.join("built").exists());
}

#[test]
fn a_joined_member_runs_in_the_root_and_changes_its_worktree_unasked() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let opts = Options { model: None, permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let a = Agent::new("ann", tmp.path().to_owned(), Some("o1".into()), None);
    let add_dir = |a: &Agent| {
        let (cmd, _) = a.claude(&paths, &opts, "--managed").unwrap();
        let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(cmd.get_current_dir(), Some(tmp.path()));
        args.iter().position(|x| x == "--add-dir").map(|i| args[i + 1].clone())
    };
    // no repository: it works in the root, as told
    assert_eq!(add_dir(&a), None);
    assert!(a.place(&paths, "robin").contains("You work in the main checkout"));
    let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(tmp.path()).args(args).status().unwrap().success());
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(tmp.path().join(".gitignore"), ".collab\n").unwrap();
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
    // a repository: its own worktree, on collab/ann, added to what it may change
    let w = paths.data.join("worktrees").join("ann");
    assert_eq!(add_dir(&a), Some(w.to_string_lossy().into_owned()));
    let place = a.place(&paths, "robin");
    assert!(place.contains(&format!("your worktree is {}", w.display())) && place.contains("on the branch collab/ann"), "{place}");
    let inside = crate::platform::run::in_container(|| a.place(&paths, "robin"));
    assert_eq!(inside, place.replace("on the branch collab/ann.", "on the branch collab-docker/ann."));
    assert!(place.contains("Before asking for review, rebase your branch on main and resolve any conflicts yourself"));
    assert!(place.contains("After approval, skip `ready` for a PR or a task with no commit. Skip it if collab announces a merge now or after checks."));
    assert!(place.contains("Otherwise rebase on main and call `ready`."));
    assert!(place.contains("Read their work in their worktree.") && !place.contains("Commit finished work"));
    // a member of its own is not given one
    assert_eq!(add_dir(&Agent::new("bob", tmp.path().to_owned(), None, None)), None);

    let set = |flow| crate::runtime::server::main_flow(&paths, Some(flow)).unwrap();
    // the stack flow: the local text, and six sentences after it
    set(MainFlow::Stack);
    let stack = a.place(&paths, "robin");
    let added = " This project uses the stack flow: approved work collects on local main. `collab stack` lists the commits that origin/main \
                 does not have. Do not push main: the work goes to GitHub in pull request branches. Build one with `collab stack pr`: \
                 `collab help stack` shows how. When a pull request merges, main moves. If the notice of that move has a command for your \
                 branch, run it in place of `git rebase main`.";
    assert_eq!(stack, place.replace("Otherwise rebase on main and call `ready`.", &format!("Otherwise rebase on main and call `ready`.{added}")));
    set(MainFlow::Pr);
    let pr = a.place(&paths, "robin");
    assert!(pr.contains("Open a PR into main and call `done` with its number."), "{pr}");
    assert!(!pr.contains("`ready`"), "{pr}");
    let size = |s: &str| (s.len(), s.len() / 4);
    println!("Local instructions: {:?}; PR: {:?}; stack: {:?} (bytes, estimated tokens)", size(&place), size(&pr), size(&stack));
    set(MainFlow::Local);
    assert_eq!(a.place(&paths, "robin"), place);
}

#[test]
fn a_new_session_is_told_its_scratch_and_one_that_continues_keeps_its_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    std::fs::create_dir_all(&paths.data).unwrap();
    let own = crate::platform::scratch::root(&paths.data).unwrap().join("ann");
    let told = format!("in your scratch directory {}, or in {} with no task.", own.join("<task id>").display(), own.display());
    // a new session in the one shared directory: told, its directory made
    let mut a = Agent::new("ann", tmp.path().to_owned(), None, None);
    let place = a.place(&paths, "robin");
    assert!(place.contains("Every member works in this same directory") && place.ends_with(&told), "{place}");
    assert!(own.is_dir());
    // one that continues a session begun without it is not told: its
    // system prompt stays as it began
    a.session = Some("s1".into());
    let file = paths.data.join("prompt/ann");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "the prompt it began with").unwrap();
    assert!(!a.place(&paths, "robin").contains("scratch"));
    // one begun with it is told it again
    std::fs::write(&file, &place).unwrap();
    assert_eq!(a.place(&paths, "robin"), place);
    // one that continues an outside session in the main checkout: the same
    let mut b = Agent::new("ann", tmp.path().to_owned(), Some("o1".into()), None);
    assert!(b.place(&paths, "robin").contains(&told));
    std::fs::write(&file, "the prompt it began with").unwrap();
    b.session = Some("s2".into());
    assert!(!b.place(&paths, "robin").contains("scratch"));
}

#[test]
fn a_new_session_is_told_where_to_build_main_once_build_dir_is_set() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    std::fs::create_dir_all(&paths.data).unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(tmp.path()).args(args).status().unwrap().success());
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(tmp.path().join(".gitignore"), ".collab\n").unwrap();
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
    let mut a = Agent::new("ann", paths.data.join("worktrees/ann"), None, None);
    const MAIN_BUILD: &str = "Build it with CARGO_TARGET_DIR=";
    // no build-dir: main builds in its own target, and nothing is said
    assert!(!a.place(&paths, "robin").contains(MAIN_BUILD));
    let base = tempfile::tempdir().unwrap();
    std::fs::write(paths.data.join(crate::platform::scratch::BUILD_FILE), base.path().to_str().unwrap()).unwrap();
    let target = crate::platform::scratch::build_root(&paths.data).unwrap().unwrap().join("ann").join("main-target");
    let place = a.place(&paths, "robin");
    assert!(place.contains(&format!("never change it. {} Each merge", crate::rules::main_build_text(&target))), "{place}");
    // each path with the platform's separator alone
    let copy = paths.data.join("main");
    assert!(place.contains(&format!(" {} is the main checkout's last commit", copy.display())), "{place}");
    assert!(place.contains(&format!("`git -C {} log -1`", copy.display())), "{place}");
    // one that continues a session begun without it keeps its prompt
    a.session = Some("s1".into());
    let file = paths.data.join("prompt/ann");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "the prompt it began with").unwrap();
    assert!(!a.place(&paths, "robin").contains(MAIN_BUILD));
    std::fs::write(&file, &place).unwrap();
    assert_eq!(a.place(&paths, "robin"), place);
}

#[test]
fn a_renamed_member_s_branch_worktree_and_env_move_with_its_files() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let git = |at: &Path, args: &[&str]| {
        let o = Command::new("git").arg("-C").arg(at).args(args).output().unwrap();
        assert!(o.status.success(), "git {args:?}");
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    // no repository, or one with no commit: it works in the root,
    // nothing to move
    assert_eq!(rename_tree(&paths, "ann", "bea").unwrap(), tmp.path());
    git(tmp.path(), &["init", "-q", "-b", "main"]);
    assert_eq!(workdir(&paths, "ann"), tmp.path());
    assert_eq!(rename_tree(&paths, "ann", "bea").unwrap(), tmp.path());
    std::fs::write(tmp.path().join(".gitignore"), ".collab\n").unwrap();
    git(tmp.path(), &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "one"]);
    let from = workdir(&paths, "ann");
    workdir(&paths, "bob");
    std::fs::write(from.join("wip.rs"), "not committed").unwrap();
    std::fs::create_dir_all(paths.data.join("env")).unwrap();
    std::fs::write(paths.data.join("env/ann"), "X=1\n").unwrap();
    // a name whose worktree is there is refused, and nothing moves
    assert!(rename_tree(&paths, "ann", "bob").is_err());
    assert!(from.exists() && paths.data.join("env/ann").exists());
    // so is one whose env file is there, which stays as it was
    std::fs::write(paths.data.join("env/cy"), "Y=2\n").unwrap();
    assert!(rename_tree(&paths, "ann", "cy").is_err());
    // and one whose branch is there
    git(tmp.path(), &["branch", "collab/zed"]);
    assert!(rename_free(&paths, "zed").unwrap_err().contains("branch collab/zed"));
    assert_eq!(std::fs::read_to_string(paths.data.join("env/cy")).unwrap(), "Y=2\n");
    assert!(from.exists() && git(&from, &["branch", "--show-current"]).trim() == "collab/ann");
    let to = rename_tree(&paths, "ann", "bea").unwrap();
    assert_eq!(to, paths.data.join("worktrees/bea"));
    assert!(!from.exists());
    assert_eq!(std::fs::read_to_string(to.join("wip.rs")).unwrap(), "not committed");
    assert_eq!(git(&to, &["branch", "--show-current"]).trim(), "collab/bea");
    // git on Windows lists it with /, maybe under a short 8.3 temp name
    assert!(git(tmp.path(), &["worktree", "list"]).replace('\\', "/").contains("/worktrees/bea "));
    assert!(git(tmp.path(), &["branch", "--list", "collab/ann"]).trim().is_empty());
    assert_eq!(std::fs::read_to_string(paths.data.join("env/bea")).unwrap(), "X=1\n");
    // workdir finds it by its new name
    assert_eq!(workdir(&paths, "bea"), to);
    // its conversation goes on, told its new name once
    let mut a = Agent::new("bea", to, None, Some("s-1".into()));
    assert_eq!(a.first_note(None), None);
    a.renamed_from = Some("ann".into());
    assert_eq!(
        a.first_note(None).as_deref(),
        Some(
            "[collab] The user renamed you: you were @ann, from now on you are @bea. Your branch, worktree, tasks and reviews go with you under your new name; what you posted before stays as @ann."
        )
    );
}

#[test]
fn a_build_grown_past_the_limit_goes_at_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let build = |at: PathBuf, bytes: usize| {
        std::fs::create_dir_all(at.join("debug")).unwrap();
        std::fs::write(at.join("debug").join("lib"), vec![0u8; bytes]).unwrap();
    };
    let (big, small, check) = (paths.data.join("worktrees/ann/target"), paths.data.join("worktrees/bob/target"), paths.data.join("check-target"));
    build(big.clone(), 200);
    build(small.clone(), 50);
    build(check.clone(), 300);
    std::fs::write(paths.data.join("worktrees/ann/src.rs"), "kept").unwrap();
    clean_builds(&paths, 100);
    assert!(!big.exists() && !check.exists() && small.exists());
    // the member's code stays
    assert!(paths.data.join("worktrees/ann/src.rs").exists());
}

#[cfg(unix)]
#[test]
fn a_build_under_build_dir_goes_when_idle_for_a_day_and_old_disk_builds_stay() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    std::fs::create_dir_all(&paths.data).unwrap();
    std::fs::write(paths.data.join(crate::platform::scratch::BUILD_FILE), base.path().to_str().unwrap()).unwrap();
    let root = crate::platform::scratch::build_root(&paths.data).unwrap().unwrap();
    let build = |at: &Path, age: std::time::Duration| {
        let deps = at.join("debug").join("deps");
        std::fs::create_dir_all(&deps).unwrap();
        std::fs::write(deps.join("lib"), b"x").unwrap();
        let then = std::time::SystemTime::now() - age;
        for d in [at.to_owned(), at.join("debug"), deps] {
            std::fs::File::open(&d).unwrap().set_modified(then).unwrap();
        }
    };
    let day = IDLE_BUILD + std::time::Duration::from_secs(60);
    let (idle, busy, check) = (root.join("ann/target"), root.join("bob/target"), root.join("check-target"));
    let disk = paths.data.join("worktrees/cid/target");
    build(&idle, day);
    build(&busy, std::time::Duration::from_secs(60));
    build(&check, day);
    build(&disk, day);
    // the member's scratch beside its build stays
    std::fs::create_dir_all(root.join("ann/1767")).unwrap();
    clean_builds(&paths, BUILD_LIMIT);
    assert!(!idle.exists() && !check.exists());
    assert!(busy.exists() && disk.exists() && root.join("ann/1767").exists());
    // past the limit, a build in the data stays too: it is the person's to remove
    clean_builds(&paths, 0);
    assert!(!busy.exists() && disk.exists());
}

#[test]
fn a_side_question_forks_the_members_session_with_no_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let opts = Options { model: Some("opus".into()), permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let mut a = Agent::new("ann", tmp.path().to_owned(), None, None);
    // no session yet: nothing to ask
    assert!(a.btw(&paths, &opts, "why?").unwrap().is_none());
    a.session = Some("s1".into());
    a.effort = Some("low".into());
    let cmd = a.btw(&paths, &opts, "why so slow?").unwrap().unwrap();
    let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
    let has = |w: &[&str]| args.windows(w.len()).any(|x| x == w);
    for w in [
        &["--resume", "s1", "--fork-session", "--no-session-persistence", "--max-turns", "1"][..],
        &["--permission-mode", "dontAsk"],
        &["--model", "opus"],
        &["--effort", "low"],
        &["--output-format", "json"],
    ] {
        assert!(has(w), "{w:?} missing: {args:?}");
    }
    // its cache's key as the member's: the same system prompt and server
    assert!(args.iter().any(|x| x == "--append-system-prompt") && args.iter().any(|x| x == "--mcp-config"));
    // the brief whole in the system prompt, not cut at 4096 as the
    // server's instructions are
    let system = &args[args.iter().position(|x| x == "--append-system-prompt").unwrap() + 1];
    assert!(system.starts_with(&claude::brief("ann", false, false)) && system.contains("collab: the user is @robin"), "{system}");
    // whose server joins nothing: the member's slot, tasks and reviews stay
    let mcp = &args[args.iter().position(|x| x == "--mcp-config").unwrap() + 1];
    assert!(mcp.contains(r#""--btw""#) && !mcp.contains("--managed"), "{mcp}");
    // its tools never deferred behind tool search
    assert!(mcp.contains(r#""alwaysLoad":true"#), "{mcp}");
    // no claude.ai connector, unless this environment set the switch (GitHub #2)
    let env = cmd.get_envs().find(|(k, _)| *k == NO_CONNECTORS.0).and_then(|(_, v)| v);
    assert_eq!(env.is_some(), std::env::var_os(NO_CONNECTORS.0).is_none(), "{env:?}");
    assert!(env.is_none_or(|v| v == NO_CONNECTORS.1));
    // the short built-in tool list and skill descriptions, as the member's;
    // COLLAB_TOOLS changes the list, `default` drops it
    if std::env::var_os("COLLAB_TOOLS").is_none() {
        assert!(has(&["--tools", TOOLS]), "{args:?}");
    }
    assert!(TOOLS.split(',').any(|t| t == "Skill"));
    assert_eq!(tools(Some("Bash,Read")), Some("Bash,Read"));
    assert_eq!(tools(Some("default")), None);
    let settings = &args[args.iter().position(|x| x == "--settings").unwrap() + 1];
    assert!(settings.contains(r#""skillListingMaxDescChars":500"#) && settings.contains("PreToolUse"), "{settings}");
    // its hook is the side question's, which refuses every tool, not the
    // member's, which runs a tool the group's rules allow
    let hook = serde_json::from_str::<serde_json::Value>(settings).unwrap()["hooks"]["PreToolUse"][0]["hooks"][0]["command"].clone();
    assert!(hook.as_str().unwrap().ends_with(" --btw"), "{hook}");
    // nothing allowed: no tool runs, collab's own neither
    assert!(!args.iter().any(|x| x == "--allowedTools"));
    assert!(args.last().unwrap().ends_with("why so slow?"));
    // its own environment from env/<name>, not another's
    std::fs::create_dir_all(paths.data.join("env")).unwrap();
    std::fs::write(paths.data.join("env/ann"), "# trial\nCLAUDE_CODE_PROMPT_CACHE_TTL=5m\n").unwrap();
    let ttl = |cmd: &Command| cmd.get_envs().find(|(k, _)| *k == "CLAUDE_CODE_PROMPT_CACHE_TTL").and_then(|(_, v)| v).map(|v| v.to_owned());
    assert_eq!(ttl(&a.btw(&paths, &opts, "q").unwrap().unwrap()).as_deref(), Some("5m".as_ref()));
    let mut b = Agent::new("bob", tmp.path().to_owned(), None, None);
    b.session = Some("s2".into());
    assert_eq!(ttl(&b.btw(&paths, &opts, "q").unwrap().unwrap()), None);
    // a shell's export and spaces around = read the same
    for line in ["export CLAUDE_CODE_PROMPT_CACHE_TTL=5m", "CLAUDE_CODE_PROMPT_CACHE_TTL = 5m"] {
        std::fs::write(paths.data.join("env/ann"), line).unwrap();
        assert_eq!(ttl(&a.btw(&paths, &opts, "q").unwrap().unwrap()).as_deref(), Some("5m".as_ref()), "{line}");
    }
    assert!(!args.last().unwrap().contains("Earlier side questions"));
    assert_eq!(cmd.get_current_dir(), Some(tmp.path()));
}

#[test]
fn a_resumed_session_that_began_with_another_prompt_is_stale_until_compacted() {
    // A resumed session keeps its first
    // system prompt and tool list; a compaction takes the process's
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let mut a = Agent::new("ann", tmp.path().to_owned(), None, None);
    // a new session begins with this one's
    a.prompt = "brief 1".into();
    a.prompt_check(&paths);
    assert!(!a.prompt_stale);
    // continued under the same, it is not stale
    a.session = Some("s1".into());
    a.prompt_check(&paths);
    assert!(!a.prompt_stale);
    // under another brief or tool list it is, until a compaction
    a.prompt = "brief 2".into();
    a.prompt_check(&paths);
    assert!(a.prompt_stale);
    a.prompt_taken(&paths);
    assert!(!a.prompt_stale);
    a.prompt_check(&paths);
    assert!(!a.prompt_stale);
    // another model or effort is the same prompt
    let opts = |m: &str| Options { model: Some(m.into()), permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let (cmd, first) = a.claude(&paths, &opts("opus"), "--managed").unwrap();
    a.effort = Some("low".into());
    assert_eq!(a.claude(&paths, &opts("sonnet"), "--managed").unwrap().1, first);
    // the brief and settings are in it, the flags not; the model not, as
    // the assert above shows: "opus" is in a worktree path of a member so named
    assert!(first.contains("@ann") && first.contains("PreToolUse") && !first.contains("--append-system-prompt"), "{first}");
    // thinking summaries are only shown: Claude Code is told, the prompt
    // is as before they were (its settings, system prompt and tool list,
    // in that order), so no session kept before turns stale
    let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
    let after = |flag: &str| args.iter().position(|x| x == flag).map(|i| args[i + 1].clone());
    let mut settings: serde_json::Value = serde_json::from_str(&after("--settings").unwrap()).unwrap();
    assert_eq!(settings["showThinkingSummaries"], true);
    settings.as_object_mut().unwrap().remove("showThinkingSummaries");
    let before = [Some(settings.to_string()), after("--append-system-prompt"), after("--tools")].into_iter().flatten().collect::<Vec<_>>().join("\n");
    assert_eq!(first, before);
    // a session from before collab kept any, or an outside one, is stale
    let mut b = Agent::new("bo", tmp.path().to_owned(), Some("outside".into()), None);
    b.prompt = "brief 2".into();
    b.prompt_check(&paths);
    assert!(b.prompt_stale);
}

#[test]
fn a_session_of_the_removed_search_trial_gets_the_normal_launch_and_is_stale() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let opts = Options { model: Some("opus".into()), permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let mut a = Agent::new("ann", tmp.path().to_owned(), None, None);
    let args = |cmd: &Command| cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect::<Vec<_>>();
    let (_, normal) = a.claude(&paths, &opts, "--managed").unwrap();
    let file = prompt_file(&paths, "ann");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &normal).unwrap();
    a.session = Some("s1".into());
    let want = args(&a.claude(&paths, &opts, "--managed").unwrap().0);
    let hook = crate::harness::hook_command(crate::platform::run::get().cli().unwrap(), &paths.data, "ann");
    let settings: serde_json::Value = serde_json::from_str(&want[want.iter().position(|a| a == "--settings").unwrap() + 1]).unwrap();
    assert_eq!(settings["hooks"]["PreToolUse"][0]["hooks"], json!([{"type": "command", "command": hook}]));
    assert!(!want.iter().any(|a| a == "--agents"));
    let (before, set) = normal.rsplit_once("\ncollab tool set: ").unwrap();
    for version in ["v1", "v2"] {
        std::fs::write(&file, format!("{before}\ncollab search agent: {version}\ncollab tool set: {set}")).unwrap();
        let (cmd, prompt) = a.claude(&paths, &opts, "--managed").unwrap();
        assert_eq!((args(&cmd), &prompt), (want.clone(), &normal), "{version}");
        a.prompt = prompt;
        a.prompt_check(&paths);
        assert!(a.prompt_stale, "{version}");
        // the compaction at a turn's end takes the normal prompt
        a.prompt_taken(&paths);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), normal);
    }
}

#[test]
fn a_side_answer_is_the_result_alone_or_last_of_the_events() {
    let r = json!({"type": "result", "result": "PONG"});
    assert_eq!(btw_result(r.to_string().as_bytes()), Some(r.clone()));
    // verbose on: every event, the result last
    let events = json!([{"type": "system", "subtype": "init"}, {"type": "assistant"}, r]);
    assert_eq!(btw_result(events.to_string().as_bytes()), Some(r));
    assert_eq!(btw_result(b"[{\"type\": \"system\"}]"), None);
    assert_eq!(btw_result(b"not json"), None);
}

/// What each program is started with, every argument as collab gave it
/// before the harness split: a new Claude Code member, one
/// rewound, a side question, and a Codex member. The test binary's path
/// reads <exe> and a new conversation's tool set flag <newest tool set>;
/// `--tools` follows COLLAB_TOOLS and the connectors switch
/// the person's env, so they are left out. A change meant to be:
/// `COLLAB_FIXTURES=1 cargo test members_start` writes it anew. Unix
/// only: its paths are Unix ones, and Windows escapes its own in JSON.
#[cfg(unix)]
#[test]
fn members_start_with_the_commands_they_did_before_the_split() {
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::platform::paths::canonical(tmp.path()).unwrap();
    let paths = Paths::new(root.clone(), root.join("sock"));
    let opts = Options { model: Some("opus".into()), permission_mode: None, human: "robin".into(), resume: Vec::new(), name: Some("g".into()), hub: None };
    let mut a = Agent::new("ann", root.clone(), None, None);
    a.effort = Some("high".into());
    let exe = crate::platform::paths::exe().unwrap().to_string_lossy().into_owned();
    // Check the exact brief in each command without storing it three times.
    // claude::tests pins its bytes for this member.
    let new_brief = claude::brief("ann", true, false);
    let old_brief = claude::brief("ann", false, false);
    // A new conversation's tool set follows the browser this computer has.
    let newest = format!(r#""--{}""#, crate::runtime::mcp::Query::newest().name());
    let shown = |cmd: &Command| {
        let mut args: Vec<String> = cmd
            .get_args()
            .map(|s| {
                let s = s.to_string_lossy().replace(&exe, "<exe>").replace(&new_brief, "<brief>").replace(&old_brief, "<brief>");
                s.replace(&newest, r#""<newest tool set>""#)
            })
            .collect();
        if let Some(i) = args.iter().position(|s| s == "--tools") {
            args.drain(i..i + 2);
        }
        let env: Vec<_> = cmd
            .get_envs()
            .filter(|(k, _)| *k != NO_CONNECTORS.0)
            .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.unwrap_or_default().to_string_lossy()))
            .collect();
        json!({"args": args, "dir": cmd.get_current_dir(), "env": env})
    };
    let place = a.place(&paths, "robin");
    let new = claude::member(&a.launch(&paths, &opts, &place, None)).unwrap().0;
    a.session = Some("s1".into());
    let rewound = claude::member(&a.launch(&paths, &opts, &place, Some("u1"))).unwrap().0;
    let btw = a.btw(&paths, &opts, "why?").unwrap().unwrap();
    let got = json!({"claude": shown(&new), "claude_rewound": shown(&rewound), "btw": shown(&btw)});
    let got = serde_json::to_string_pretty(&got).unwrap().replace(root.to_str().unwrap(), "/w") + "\n";
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/commands.json");
    if std::env::var_os("COLLAB_FIXTURES").is_some() {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, &got).unwrap();
    }
    assert_eq!(got, std::fs::read_to_string(&file).unwrap());
}

#[test]
fn a_side_question_carries_the_members_last_three() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let opts = Options { model: None, permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let mut a = Agent::new("ann", tmp.path().to_owned(), None, None);
    a.session = Some("s1".into());
    for n in 1..=4 {
        a.side_answer(format!("q{n}"), format!("a{n}"));
    }
    let cmd = a.btw(&paths, &opts, "and now?").unwrap().unwrap();
    let prompt = cmd.get_args().last().unwrap().to_string_lossy().into_owned();
    // the last three, oldest first, then the question
    assert!(!prompt.contains("q1"), "{prompt}");
    assert!(
        prompt.contains(
            "Earlier side questions and your answers, oldest first:\n\nQ: q2\nA: a2\n\nQ: q3\nA: a3\n\nQ: q4\nA: a4\n\nThe question now:\n\nand now?"
        ),
        "{prompt}"
    );
    // a fork still, of the member's latest, and none kept
    let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
    assert!(args.iter().any(|x| x == "--no-session-persistence") && args.iter().any(|x| x == "--fork-session"));
    // another member's carries none of them
    let mut b = Agent::new("bob", tmp.path().to_owned(), None, None);
    b.session = Some("s2".into());
    let cmd = b.btw(&paths, &opts, "and now?").unwrap().unwrap();
    assert!(!cmd.get_args().last().unwrap().to_string_lossy().contains("Earlier"));
}

#[test]
fn a_member_whose_plan_waits_starts_in_plan_mode() {
    let opts = Options { model: None, permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let mut a = Agent::new("alice", PathBuf::from("/x"), None, None);
    assert_eq!(a.mode(&opts), "auto");
    a.planning = true;
    assert_eq!(a.mode(&opts), "plan");
    // approved: out of it, to the mode collab was started with
    let edits = Options { permission_mode: Some("acceptEdits".into()), ..opts };
    a.leave_plan(&edits).unwrap();
    assert!(!a.planning);
    assert_eq!(a.mode(&edits), "acceptEdits");
}

#[test]
fn a_plan_says_how_far_and_the_item_at_work() {
    let todo = |s: &str, c: &str, a: &str| serde_json::json!({ "content": c, "activeForm": a, "status": s });
    let input = |t: Vec<Value>| serde_json::json!({ "todos": t });
    let some = input(vec![todo("completed", "Read", "Reading"), todo("in_progress", "Test", "Testing"), todo("pending", "Commit", "Committing")]);
    assert_eq!(plan(&some).as_deref(), Some("1/3 · Testing"));
    // none at work: the count; all done or none: no plan
    assert_eq!(plan(&input(vec![todo("completed", "Read", "Reading"), todo("pending", "Test", "Testing")])).as_deref(), Some("1/2"));
    assert_eq!(plan(&input(vec![todo("completed", "Read", "Reading")])), None);
    assert_eq!(plan(&input(vec![])), None);
}

#[test]
fn flush_skips_what_the_member_already_read() {
    let mut a = Agent::new("alice", PathBuf::from("/"), None, None);
    a.status = Status::Idle;
    a.queue = vec![(4, "old".into()), (5, "also old".into())];
    // nothing fresh: nothing is sent (sending would fail: no process),
    // and nothing is read for the member
    let read = std::cell::Cell::new(0);
    let reader = || {
        read.set(read.get() + 1);
        Some(("Online: bob".to_owned(), crate::runtime::hub::ReadMark::test()))
    };
    assert!(a.flush(5, reader).is_ok());
    assert!(a.queue.is_empty());
    a.queue = vec![(5, "old".into()), (6, "new".into())];
    assert_eq!(a.flush(5, reader).unwrap_err().to_string(), "not running");
    assert_eq!(read.get(), 1);
    // collab's own word (about 0, as Retry's) is never already read,
    // and alone it brings no read
    a.queue = vec![(0, "[collab] go on".into())];
    assert_eq!(a.flush(5, reader).unwrap_err().to_string(), "not running");
    assert_eq!(read.get(), 1);
}

#[test]
fn a_wake_with_its_read_keeps_only_its_first_line() {
    let items = [
        (7, "[collab] #7 @ann wrote to you:\nlook at it\n\nCall `read` first: it has everything new in the group and the task board.".to_owned()),
        (0, "[collab] go on".to_owned()),
    ];
    assert_eq!(
        woken(&items, "Online: ann\n\nNew messages:\n#7 ann [say] @bob look at it\n"),
        "[collab] #7 @ann wrote to you.\n\n[collab] go on\n\nYour read, done for you (no need to call read now):\nOnline: ann\n\nNew messages:\n#7 ann [say] @bob look at it\n"
    );
}

#[test]
fn a_question_wake_keeps_the_whole_answer_when_catch_up_omits_it() {
    let raw = format!("The user answered question #3.\nOther:\n {} tail  ", "words ".repeat(20_000));
    let items = [(7, format!("[collab] #7 @ann{QUESTION_REPLY}:\n{raw}{READ_FIRST}"))];
    let cut = "#7 ann [ask] The user answered question #3…";
    assert!(woken(&items, cut).contains(&raw));
    let whole = format!("#7 ann [ask] {raw}\n");
    assert_eq!(woken(&items, &whole).matches(&raw).count(), 1);
}

#[test]
fn a_skill_hint_does_not_hide_advisor_or_question_delivery_suffixes() {
    let skill = format!("{SKILL_HINT_START}dataviz{SKILL_HINT_END}");
    let head = format!("[collab] #7 @ann{skill} wrote to {FOR_ADVISOR}");
    let asked = "/dataviz sales";
    let read = format!("#7 ann [say] {asked}");
    let text = woken(&[(7, format!("{head}:\n{asked}{ADVISOR_ACTION}{READ_FIRST}"))], &read);
    assert!(text.starts_with(&format!("{head}.{ADVISOR_ACTION}")));
    assert_eq!(text.matches(asked).count(), 1);
    for suffix in [QUESTION_REPLY, TASK_WAIT_ENDED] {
        let raw = format!("[collab] #7 @ann{skill}{suffix}:\n{asked}");
        assert!(is_question_reply(7, &raw));
        assert!(woken(&[(7, format!("{raw}{READ_FIRST}"))], "#7 ann [ask] …").starts_with(&raw));
    }
}

#[test]
fn always_has_a_rule_to_keep_when_claude_code_suggests_none() {
    let ask = |tool: &str, input: Value, suggestions: Value| {
        let m = json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool", "tool_name": tool, "input": input, "permission_suggestions": suggestions}});
        match &events(m)[..] {
            [AgentEvent::Ask { suggestions, .. }] => allow_rules(suggestions),
            _ => panic!("not one ask"),
        }
    };
    // an edit's suggestion is only a mode: the tool is kept
    let mode = json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]);
    assert_eq!(ask("Edit", json!({"file_path": "/a"}), mode), ["Edit"]);
    // a command with none: that command, exactly
    assert_eq!(ask("Bash", json!({"command": "rm -rf target"}), Value::Null), ["Bash(rm -rf target)"]);
    // one of several lines none: its lines would read back as rules
    assert!(ask("Bash", json!({"command": "cat <<EOF\nWrite\nEOF"}), Value::Null).is_empty());
    // Claude Code's own rule stays the only one
    let own = json!([{"type": "addRules", "behavior": "allow", "destination": "session", "rules": [{"toolName": "Bash", "ruleContent": "cargo test:*"}]}]);
    assert_eq!(ask("Bash", json!({"command": "cargo test -q"}), own), ["Bash(cargo test:*)"]);
}

#[test]
fn reads_text_and_thought_deltas_only_for_the_main_member() {
    let delta = json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Riv"}}, "parent_tool_use_id": null});
    assert!(matches!(&events(delta)[..], [AgentEvent::Delta(t)] if t == "Riv"));
    let mut thinking =
        json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hm"}}});
    assert!(matches!(events(thinking.clone()).as_slice(), [AgentEvent::Preview(Preview::ThoughtDelta(t))] if t == "hm"));
    thinking["parent_tool_use_id"] = "t1".into();
    assert!(events(thinking).is_empty());
    let restart = json!({"type": "stream_event", "event": {"type": "message_start"}});
    assert!(matches!(events(restart).as_slice(), [AgentEvent::Preview(Preview::Reset)]));
    // the finished block is one thought; an empty (redacted) one none
    let block =
        json!({"type": "assistant", "message": {"content": [{"type": "thinking", "thinking": "Checking the guard."}, {"type": "thinking", "thinking": ""}]}});
    assert!(matches!(&events(block)[..], [AgentEvent::Thinking(t)] if t == "Checking the guard."));
    let sub = json!({"type": "stream_event", "event": {"delta": {"type": "text_delta", "text": "x"}}, "parent_tool_use_id": "t1"});
    assert!(events(sub).is_empty());
}

#[test]
fn a_subagents_steps_come_under_its_agent_call() {
    // as Claude Code 2.1 writes a foreground Explore's, shortened
    let call = json!({"type": "assistant", "parent_tool_use_id": "t1", "message": {"usage": {"input_tokens": 9000}, "content": [{"type": "tool_use", "id": "r1", "name": "Read", "input": {"file_path": "/tmp/a.txt"}}]}});
    let ev = events(call);
    // its call, not its context: that is the subagent's, not the member's
    assert!(
        matches!(&ev[..], [AgentEvent::Step { parent, event }] if parent == "t1" && matches!(&**event, AgentEvent::ToolUse { id, name, .. } if id == "r1" && name == "Read"))
    );
    let result =
        json!({"type": "user", "parent_tool_use_id": "t1", "message": {"content": [{"tool_use_id": "r1", "type": "tool_result", "content": "1\thello"}]}});
    assert!(matches!(&events(result)[..], [AgentEvent::Step { event, .. }] if matches!(&**event, AgentEvent::ToolResult { id, .. } if id == "r1")));
    let text = json!({"type": "assistant", "parent_tool_use_id": "t1", "message": {"content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": "It holds hello."}]}});
    assert!(matches!(&events(text)[..], [AgentEvent::Step { event, .. }] if matches!(&**event, AgentEvent::Text(t) if t == "It holds hello.")));
}

#[test]
fn reads_a_background_subagents_progress_and_report() {
    // as Claude Code 2.x writes them, shortened
    let progress = json!({"type": "system", "subtype": "task_progress", "task_id": "a1", "tool_use_id": "t1", "description": "Reading a.txt", "subagent_type": "general-purpose", "usage": {"total_tokens": 15823, "tool_uses": 1, "duration_ms": 1310}, "last_tool_name": "Read"});
    assert!(matches!(&events(progress)[..], [AgentEvent::SubAgent { id, doing, last, calls: 1 }] if id == "t1" && doing == "Reading a.txt" && last == "Read"));
    let done = json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "tool_use_id": "t1", "status": "completed", "summary": "It holds hello.", "summary_is_report": true});
    assert!(matches!(&events(done)[..], [AgentEvent::SubAgentDone { id, is_error: false, report }] if id == "t1" && report == "It holds hello."));
    let failed = json!({"type": "system", "subtype": "task_notification", "tool_use_id": "t1", "status": "failed", "summary": "stopped"});
    assert!(matches!(&events(failed)[..], [AgentEvent::SubAgentDone { is_error: true, .. }]));
}

#[test]
fn a_new_member_is_told_to_understand_the_group_before_it_acts() {
    let tmp = tempfile::tempdir().unwrap();
    let new = Agent::new("carol", tmp.path().to_owned(), None, None);
    assert_eq!(new.first_note(None).as_deref(), Some(NEWCOMER));
    assert!(NEWCOMER.contains(crate::runtime::mcp::QUERY_RULE.trim_start_matches("- ")));
    // one that resumes its conversation knows the group already
    let back = Agent::new("carol", tmp.path().to_owned(), None, Some("s1".into()));
    assert_eq!(back.first_note(None), None);
    // one continuing an outside session is told it goes on in the group
    let joined = Agent::new("carol", tmp.path().to_owned(), Some("o1".into()), None);
    assert!(joined.first_note(None).is_some_and(|n| n.contains("now goes on inside collab")));
}

#[test]
fn an_outside_claude_session_gets_the_exact_appended_system_prompt_in_its_first_note() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("sock"));
    let opts = Options { model: Some("opus".into()), permission_mode: None, human: "robin".into(), resume: Vec::new(), name: None, hub: None };
    let agent = |origin: Option<&str>, session: Option<&str>| Agent::new("carol", paths.root.clone(), origin.map(str::to_owned), session.map(str::to_owned));
    let outside = agent(Some("outside"), None);
    let launch = outside.launch(&paths, &opts, "Work in the fixture.", None);
    let (cmd, prompt_key, _, brief) = claude::member(&launch).unwrap();
    let system = cmd.get_args().skip_while(|arg| *arg != "--append-system-prompt").nth(1).unwrap().to_str().unwrap();
    let note = outside.first_note(brief.as_deref()).unwrap();
    let (heading, body) = note.split_once("\n\n").unwrap();
    assert_eq!(
        heading,
        "[collab] You are now @carol, a member of this collab group. Follow the group instructions below. Use your earlier conversation where it helps the group."
    );
    assert_eq!(body.as_bytes(), system.as_bytes());
    assert!(prompt_key.contains("\"hooks\":"));
    assert!(!note.contains("\"hooks\":"));
    assert!(claude::command(&launch, "--btw").unwrap().3.is_none());
    for kept in [agent(None, None), agent(None, Some("own")), agent(Some("outside"), Some("fork"))] {
        assert!(claude::member(&kept.launch(&paths, &opts, "Work in the fixture.", None)).unwrap().3.is_none());
    }
}

#[test]
fn only_a_resumed_antigravity_member_gets_the_plan_tool_note() {
    for kind in [Kind::Claude, Kind::OpenAi, Kind::Antigravity] {
        let mut a = Agent::new("gem", std::env::temp_dir(), None, Some("resumed-session".into()));
        a.harness = kind;
        let want = (kind == Kind::Antigravity).then_some(crate::harness::antigravity::PLAN_NOTE);
        assert_eq!(a.first_note(None).as_deref(), want);
        if let Some(note) = want {
            assert!(note.contains("`plan_mode`") && note.contains("`post` kind `plan`") && !note.contains('\n'));
        }
    }
}

#[test]
fn a_clear_forgets_the_conversation_after_the_turn() {
    let mut a = Agent::new("bob", std::env::temp_dir(), None, Some("s1".into()));
    a.status = Status::Working;
    a.compact_due = true;
    a.context = 120_000;
    // mid-turn: it waits for the turn's end, the session stays
    assert!(!a.clear());
    assert!(a.clear_due && a.session.as_deref() == Some("s1"));
    a.status = Status::Idle;
    assert!(a.clear());
    // a new conversation: nothing of the old one's, nor a compaction of it
    assert!(!a.clear_due && !a.compact_due && a.session.is_none() && a.context == 0 && a.status == Status::Exited);
    assert_eq!(a.first_note(None).as_deref(), Some(NEWCOMER));
    // its plan still waits: the new conversation is told of it
    a.planning = true;
    assert!(a.first_note(None).is_some_and(|n| n.starts_with(NEWCOMER) && n.contains("waits for its approval")));
}

#[test]
fn a_compaction_asked_mid_turn_waits_for_its_end() {
    let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
    // not running: nothing to compact
    assert!(a.compact().is_ok() && !a.compact_due);
    a.status = Status::Working;
    a.compact().unwrap();
    a.queue.push((5, "[collab] review task 3".into()));
    assert!(a.compact_due);
    // the turn ends: the compaction goes first (here no process takes
    // it), what was queued stays for the turn after
    a.on_turn_end(None, 0);
    assert!(a.flush(0, || None).is_err());
    assert!(!a.compact_due && a.queue.len() == 1);
    // a /compact running: a merge or its own turn's end asks none more
    // (a summary of the summary)
    a.status = Status::Working;
    a.compacting = true;
    a.compact().unwrap();
    assert!(!a.compact_due);
    // its end: the next one may come
    a.on_turn_end(None, 0);
    a.status = Status::Working;
    a.compact().unwrap();
    assert!(a.compact_due);
    // a process that died in its /compact or /context: the next start
    // compacts again, and reads its reply into the stream
    a.compacting = true;
    a.context_asked = true;
    a.on_exit();
    assert!(!a.compacting && !a.context_asked);
    // a /compact of an idle member, of any program: it says it compacts
    // until its turn ends
    a.proc = Some(Box::new(Still));
    a.status = Status::Idle;
    a.compact().unwrap();
    assert_eq!((a.doing.as_deref(), a.doing_since.is_some()), (Some(COMPACTING), true));
    a.on_turn_end(None, 0);
    assert_eq!((a.doing.as_deref(), a.doing_since), (None, None));
}

/// A process that does nothing: one running, for a test.
struct Still;

/// A running process says the model of its next turn as that turn begins:
/// until then the last turn's is not shown as the picked one's.
#[test]
fn a_new_model_forgets_the_one_the_last_turn_ran_on() {
    let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
    a.proc = Some(Box::new(Still));
    a.model = Some("claude-opus-5-5".into());
    a.init = Some(crate::runtime::member::Init { model: "claude-opus-5-5".into(), ..Default::default() });
    let said = |a: &Agent| a.init.as_ref().unwrap().model.clone();
    // the same one, picked again or as collab's own
    let _ = a.set_model(Some("claude-opus-5-5".into()), None);
    let _ = a.set_model(None, Some("claude-opus-5-5"));
    assert_eq!(said(&a), "claude-opus-5-5");
    let _ = a.set_model(Some("opus".into()), None);
    assert!(a.proc.is_some());
    assert_eq!(said(&a), "");
}

#[test]
fn an_antigravity_compaction_waits_for_the_turn_and_stop_clears_it() {
    let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
    a.harness = Kind::Antigravity;
    a.proc = Some(Box::new(Still));
    a.status = Status::Working;
    // collab's own waits for the turn's end too, and /stop drops it
    a.compact_automatically().unwrap();
    assert!(a.compact_due && a.compact_auto);
    a.interrupt().unwrap();
    a.on_turn_end(None, 0);
    a.flush(0, || None).unwrap();
    assert!(!a.compacting && !a.compact_due);
    a.status = Status::Working;
    // the person's /compact meanwhile is theirs
    a.compact_automatically().unwrap();
    a.compact().unwrap();
    assert!(a.compact_due && !a.compacting && !a.compact_auto);
    a.on_turn_end(None, 0);
    a.flush(0, || None).unwrap();
    assert!(a.compacting && !a.compact_due);
    a.on_turn_end(None, 0);
    a.status = Status::Working;
    a.compact().unwrap();
    a.interrupt().unwrap();
    a.on_turn_end(None, 0);
    a.flush(0, || None).unwrap();
    assert!(!a.compacting && !a.compact_due);
}

impl harness::Harness for Still {
    fn send(&mut self, _: &str, _: &harness::Turn) -> io::Result<()> {
        Ok(())
    }
    fn compact(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn set_model(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }
    fn set_effort(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }
    fn set_mode(&mut self, _: &str) -> io::Result<()> {
        Ok(())
    }
    fn answer(&mut self, _: &str, _: Answer) -> io::Result<()> {
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

/// A process that counts its hushes.
struct Hushed(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl harness::Harness for Hushed {
    fn send(&mut self, _: &str, _: &harness::Turn) -> io::Result<()> {
        Ok(())
    }
    fn compact(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn interrupt(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn hush(&mut self) {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    fn set_model(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }
    fn set_effort(&mut self, _: Option<&str>) -> io::Result<()> {
        Ok(())
    }
    fn set_mode(&mut self, _: &str) -> io::Result<()> {
        Ok(())
    }
    fn answer(&mut self, _: &str, _: Answer) -> io::Result<()> {
        Ok(())
    }
    fn kill(&mut self) {}
    fn wait(&mut self) -> bool {
        true
    }
}

/// /stop on a member whose turn ended reaches the guess
/// it still makes; it stops no turn.
#[test]
fn a_stop_after_the_turn_hushes_its_guess() {
    let hushes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut a = Agent::new("ann", std::env::temp_dir(), None, None);
    a.proc = Some(Box::new(Hushed(hushes.clone())));
    a.status = Status::Idle;
    a.interrupt().unwrap();
    assert_eq!(hushes.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(!a.stopped);
}

/// What `flush` costs a call with collab's notices queued and no post
/// of the person's. FLUSHES=0 and FLUSHES=n
/// under `perf stat -e instructions:u` give a call's instructions.
/// Run alone:
/// cargo test --release flush_cost -- --ignored --nocapture
#[test]
#[ignore]
fn flush_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut a = Agent::new("ann", std::env::temp_dir(), None, None);
    a.proc = Some(Box::new(Hushed(Default::default())));
    let n: i64 = std::env::var("FLUSHES").ok().and_then(|n| n.parse().ok()).unwrap_or(100_000);
    let (mut allocs, mut bytes, mut took) = (0, 0, Duration::ZERO);
    for i in 0..n {
        a.status = Status::Idle;
        a.queue = vec![(0, "collab: the check passed".into()), (i * 3 + 1, "review".into()), (i * 3 + 2, "merge".into())];
        let (c, b, t) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
        a.flush(i * 3, || None).unwrap();
        took += t.elapsed();
        (allocs, bytes) = (allocs + crate::ALLOCS.load(Relaxed) - c, bytes + crate::ALLOC_BYTES.load(Relaxed) - b);
    }
    let n = n.max(1);
    println!("flush: {} allocations, {} bytes, {:?} per call", allocs / n as u64, bytes / n as u64, took / n as u32);
}

/// What a tool call's stream line costs: `is_quiet_tool` and
/// `summary` for a Move Lines call, a post, an Edit and a Bash call.
/// CALLS=0 and CALLS=n under `perf stat -e instructions:u` give a
/// call's instructions. Run alone:
/// cargo test --release tool_line_cost -- --ignored --nocapture
#[test]
#[ignore]
fn tool_line_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let dir = Path::new("/w/ann");
    let calls = [
        (
            "mcp__collab__move_lines",
            serde_json::json!({"source": "src/tui.rs", "target": "src/tui/stream.rs", "first": 120, "last": 480, "first_text": "fn draw(&self) {", "last_text": "}", "at": "end"}),
        ),
        ("mcp__collab__post", serde_json::json!({"kind": "finding", "body": "the parser drops a trailing comma"})),
        ("Edit", serde_json::json!({"file_path": "/w/ann/src/tui.rs", "old_string": "a", "new_string": "b"})),
        ("Bash", serde_json::json!({"command": "cargo test -q --lib move_lines"})),
    ];
    let n: u32 = std::env::var("CALLS").ok().and_then(|n| n.parse().ok()).unwrap_or(100_000);
    for (name, input) in &calls {
        let (mut allocs, mut bytes, mut took) = (0, 0, Duration::ZERO);
        for _ in 0..n {
            let (c, b, t) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed), Instant::now());
            let line = (!is_quiet_tool(std::hint::black_box(name))).then(|| summary(name, std::hint::black_box(input), dir));
            std::hint::black_box(line);
            took += t.elapsed();
            (allocs, bytes) = (allocs + crate::ALLOCS.load(Relaxed) - c, bytes + crate::ALLOC_BYTES.load(Relaxed) - b);
        }
        let n = n.max(1);
        println!("{name}: {} allocations, {} bytes, {:?} per call", allocs / u64::from(n), bytes / u64::from(n), took / n);
    }
}

#[test]
fn a_process_that_ends_on_its_own_crashed_and_one_stopped_did_not() {
    let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
    // it ends with no stop from collab: a crash, or a kill from outside
    a.proc = Some(Box::new(Still));
    a.status = Status::Idle;
    a.on_exit();
    assert!(a.status == Status::Exited && a.crashed);
    // collab stops it (a move to another model, /clear, its removal):
    // its end then is no crash
    for stop in [|a: &mut Agent| a.kill(), |a: &mut Agent| a.remove()] {
        a.proc = Some(Box::new(Still));
        a.crashed = false;
        stop(&mut a);
        a.on_exit();
        assert!(a.status == Status::Exited && !a.crashed);
    }
}

#[test]
fn a_context_asked_mid_turn_waits_for_its_end() {
    let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
    // not running: no context to ask about
    assert!(a.ask_context(ContextFor::Person).is_ok() && !a.context_waits());
    a.status = Status::Working;
    a.ask_context(ContextFor::Collab).unwrap();
    assert!(a.context_due == Some(ContextFor::Collab) && !a.context_asked);
    // the person asks too: it is theirs, and collab's next ask leaves it so
    a.ask_context(ContextFor::Person).unwrap();
    a.ask_context(ContextFor::Collab).unwrap();
    assert_eq!(a.context_due, Some(ContextFor::Person));
    // the turn ends: it goes then (here no process takes it)
    a.on_turn_end(None, 0);
    assert!(a.flush(0, || None).is_err());
    assert!(!a.context_waits() && a.context_replies.is_empty());
    // sent for collab: the person asking before its reply makes it theirs
    a.status = Status::Working;
    a.context_asked = true;
    a.context_replies.push_back(ContextFor::Collab);
    a.ask_context(ContextFor::Person).unwrap();
    assert!(a.context_due.is_none() && a.context_replies == [ContextFor::Person]);
    // a process that ended answers none
    a.on_exit();
    assert!(a.context_replies.is_empty());
}

#[test]
fn reads_a_compaction() {
    let auto = json!({"type": "system", "subtype": "compact_boundary", "session_id": "s", "compact_metadata": {"trigger": "auto", "pre_tokens": 370_110}});
    assert!(matches!(events(auto)[..], [AgentEvent::Compacted { auto: true, before: 370_110, after: 0, summary: None }]));
    // as Claude Code 2.x writes a /compact's
    let asked = json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"trigger": "manual", "pre_tokens": 24283, "post_tokens": 7382}});
    assert!(matches!(events(asked)[..], [AgentEvent::Compacted { auto: false, before: 24283, after: 7382, summary: None }]));
}

#[test]
fn reads_the_session_info_of_init() {
    // as Claude Code 2.x writes it
    let m = json!({"type": "system", "subtype": "init", "session_id": "s", "model": "claude-opus-5-5",
            "claude_code_version": "2.1.3", "permissionMode": "acceptEdits",
            "mcp_servers": [{"name": "collab", "status": "failed"}]});
    let ev = events(m);
    assert!(matches!(&ev[..], [AgentEvent::Session(s), AgentEvent::Init(i)] if s == "s"
            && (i.model.as_str(), i.version.as_str(), i.mode.as_str()) == ("claude-opus-5-5", "2.1.3", "acceptEdits")
            && i.servers == [("collab".to_owned(), "failed".to_owned())]));
}

#[test]
fn reads_how_claude_code_pays_from_its_recorded_init() {
    // Claude Code 2.1.340's init, recorded with a local /cost (no model
    // request): on the subscription, and with a fake ANTHROPIC_API_KEY
    // and every request sent to a closed loopback port; lists and paths
    // cut
    let read = |name: &str| -> serde_json::Value {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    };
    let init = |m: &serde_json::Value| match &events(m.clone())[..] {
        [AgentEvent::Session(_), AgentEvent::Init(i)] => i.clone(),
        _ => panic!("no init"),
    };
    use crate::store::Paid;
    // "none" is an OAuth login: how it pays is its `claude auth status`'s
    let i = init(&read("claude_init.json"));
    assert_eq!(i.key_source, "none");
    for login in [Paid::Plan, Paid::Api, Paid::Unknown] {
        assert_eq!(i.paid(login), login);
    }
    let mut m = read("claude_init_api_key.json");
    let i = init(&m);
    assert_eq!((i.key_source.as_str(), i.paid(Paid::Plan)), ("ANTHROPIC_API_KEY", Paid::Api));
    // the other key sources its CLI names; a legacy, an unknown or no
    // source is Unknown, not a plan
    for (source, paid) in [("apiKeyHelper", Paid::Api), ("/login managed key", Paid::Api), ("user", Paid::Unknown), ("later", Paid::Unknown)] {
        m["apiKeySource"] = json!(source);
        assert_eq!(init(&m).paid(Paid::Plan), paid, "{source}");
    }
    m.as_object_mut().unwrap().remove("apiKeySource");
    assert_eq!(init(&m).paid(Paid::Plan), Paid::Unknown);
    // an init comes at each turn's start: the parser asks no login
    for _ in 0..2 {
        assert!(!events(read("claude_init.json")).iter().any(|e| matches!(e, AgentEvent::Login(..))));
    }
}

#[test]
fn reads_how_an_oauth_login_pays_from_claude_auth_status() {
    use crate::harness::claude::login;
    use crate::store::Paid;
    // `claude auth status --json` of Claude Code 2.1.340, its fields as
    // recorded, the account's values fake: a Console (API) OAuth login
    // names no subscriptionType; a subscription's names its plan
    let console = json!({"loggedIn": true, "authMethod": "oauth_token", "apiProvider": "firstParty",
        "email": "someone@example.com", "orgId": "00000000-0000-0000-0000-000000000000", "orgName": "Example",
        "analyticsDisabled": false, "loginExpiresAt": null, "consoleProfileSignInOffered": false});
    let mut plan = console.clone();
    plan["subscriptionType"] = json!("max");
    let paid = |v: &serde_json::Value| login(v.to_string().as_bytes());
    assert_eq!(paid(&console), Paid::Api);
    assert_eq!(paid(&plan), Paid::Plan);
    let mut null = console.clone();
    null["subscriptionType"] = serde_json::Value::Null;
    assert_eq!(paid(&null), Paid::Api);
    // a subscription's own login (`claude auth login`, claude.ai), as
    // recorded on 2.1.340, only the fields read: the plan, not
    // "not known yet"
    let mut subscription = json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "subscriptionType": "max"});
    assert_eq!(paid(&subscription), Paid::Plan);
    // claude.ai with no plan was never seen: not known, not guessed
    subscription.as_object_mut().unwrap().remove("subscriptionType");
    assert_eq!(paid(&subscription), Paid::Unknown);
    // a Console login by /login, as recorded, only the fields
    // read: its status says no plan, and its init's key source pays the API
    let managed = json!({"loggedIn": true, "authMethod": "api_key", "apiProvider": "firstParty"});
    assert_eq!(paid(&managed), Paid::Unknown);
    let init = |source: &str| Init { key_source: source.into(), ..Init::default() };
    assert_eq!(init("/login managed key").paid(paid(&managed)), Paid::Api);
    assert_eq!(
        init("none").paid(paid(&json!({"loggedIn": true, "authMethod": "claude.ai", "apiProvider": "firstParty", "subscriptionType": "max"}))),
        Paid::Plan
    );
    // anything else is not known: signed out, another method or provider,
    // an odd plan, no JSON
    for (field, value) in [("loggedIn", json!(false)), ("authMethod", json!("api_key")), ("apiProvider", json!("bedrock")), ("subscriptionType", json!(""))] {
        let mut v = plan.clone();
        v[field] = value;
        assert_eq!(paid(&v), Paid::Unknown, "{field}");
    }
    let mut v = console.clone();
    v.as_object_mut().unwrap().remove("authMethod");
    assert_eq!(paid(&v), Paid::Unknown);
    assert_eq!(login(b""), Paid::Unknown);
    assert_eq!(login(b"Not logged in"), Paid::Unknown);
}

#[test]
fn a_members_model_switches_live_and_stays_for_its_next_process() {
    let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
    // not running: kept for its next start's --model; its cache and
    // its last process's model go
    a.cache = Some((Instant::now(), Duration::from_secs(3600)));
    a.init = Some(Init { model: "claude-opus-5-5".into(), ..Init::default() });
    a.set_model(Some("haiku".into()), Some("opus")).unwrap();
    assert_eq!(a.model.as_deref(), Some("haiku"));
    assert!(a.cache.is_none() && a.init.as_ref().unwrap().model.is_empty());
    // running: the request, its own model or collab's or Claude Code's
    assert_eq!(set_model(Some("haiku"))["request"], json!({"subtype": "set_model", "model": "haiku"}));
    assert_eq!(set_model(None)["request"]["model"], "default");
    // its answer names the model it runs on now
    let m = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "model", "response": {"model": "claude-haiku-5-5"}}});
    assert!(matches!(&events(m)[..], [AgentEvent::Model(m)] if m == "claude-haiku-5-5"));
}

#[test]
fn a_members_effort_switches_live_and_keeps_its_cache() {
    let mut a = Agent::new("bob", std::env::temp_dir(), None, None);
    a.cache = Some((Instant::now(), Duration::from_secs(3600)));
    // not running: kept for its next start's --effort
    a.set_effort(Some("low".into())).unwrap();
    assert_eq!(a.effort.as_deref(), Some("low"));
    assert!(a.cache.is_some());
    // running: the request; none goes back to Claude Code's default
    assert_eq!(set_effort(Some("max"))["request"], json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": "max"}}));
    assert_eq!(set_effort(None)["request"]["settings"]["effortLevel"], Value::Null);
}

#[test]
fn a_background_shell_stops_by_its_task_id() {
    assert_eq!(stop_task("bim00vk1q")["request"], json!({"subtype": "stop_task", "task_id": "bim00vk1q"}));
    // a refusal, as Claude Code words one
    let m = json!({"type": "control_response", "response": {"subtype": "error", "request_id": "stop_task", "error": "No task found with ID: b9"}});
    assert!(matches!(&events(m)[..], [AgentEvent::StopRefused(e)] if e == "No task found with ID: b9"));
    let ok = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "stop_task", "response": {}}});
    assert!(events(ok).is_empty());
}

#[test]
fn a_rewind_forks_the_session_at_its_reply() {
    assert_eq!(resume_args("s", None), ["--resume", "s"]);
    assert_eq!(resume_args("s", Some("u")), ["--resume", "s", "--resume-session-at", "u", "--fork-session"]);
    // each reply of its own is a point to rewind to
    let m = json!({"type": "assistant", "uuid": "u1", "message": {"content": [{"type": "text", "text": "hi"}]}});
    assert!(matches!(&events(m)[..], [AgentEvent::Text(_), AgentEvent::Reply(u)] if u == "u1"));
    // a call's is not: its result would be missing
    let m = json!({"type": "assistant", "uuid": "u2", "message": {"content": [{"type": "tool_use", "id": "t", "name": "Bash", "input": {}}]}});
    assert!(!events(m).iter().any(|e| matches!(e, AgentEvent::Reply(_))));
}

#[test]
fn reads_the_usage_limits() {
    // as Claude Code 2.x writes it after a call
    let m = json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed", "resetsAt": 1796482800,
            "rateLimitType": "seven_day", "unifiedWindows": {"seven_day": {"utilization": 0.75, "resetsAt": 1796482800, "status": "allowed"}}},
            "uuid": "u", "session_id": "s"});
    let seven = Limit { name: "seven_day".into(), used: 0.75, resets: 1796482800, status: "allowed".into() };
    assert!(matches!(&events(m)[..], [AgentEvent::Limits(l)] if l[..] == [seven]));
}

#[test]
fn reads_a_prompt_suggestion() {
    let m = json!({"type": "prompt_suggestion", "suggestion": "run the tests", "uuid": "u", "session_id": "s"});
    assert!(matches!(&events(m)[..], [AgentEvent::Suggestion(s)] if s == "run the tests"));
}

#[test]
fn reads_the_background_shells() {
    // as Claude Code 2.x writes it: a subagent is no shell
    let some = json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
            {"task_id": "bim00vk1q", "run_id": "r", "task_type": "local_bash", "description": "Watch the tests"},
            {"task_id": "a9", "task_type": "local_agent", "description": "Review"}]});
    let [AgentEvent::Jobs(jobs)] = &events(some)[..] else { panic!("no jobs") };
    assert_eq!(jobs, &[("bim00vk1q".to_owned(), "Watch the tests".to_owned())]);
    let none = json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []});
    assert!(matches!(&events(none)[..], [AgentEvent::Jobs(j)] if j.is_empty()));
}

#[test]
fn reads_context_and_window() {
    let reply = json!({"type": "assistant", "message": {"content": [], "usage": {
            "input_tokens": 2, "cache_read_input_tokens": 140_000, "cache_creation_input_tokens": 998, "output_tokens": 50}}});
    assert!(matches!(events(reply)[..], [AgentEvent::Context(141_000, None)]));
    // the cache it wrote, and for how long
    let wrote = |k: &str| {
        json!({"type": "assistant", "message": {"content": [], "usage": {
                "input_tokens": 2, "cache_creation_input_tokens": 998, "cache_creation": {k: 998}}}})
    };
    assert!(matches!(events(wrote("ephemeral_1h_input_tokens"))[..], [AgentEvent::Context(1000, Some(d))] if d.as_secs() == 3600));
    assert!(matches!(events(wrote("ephemeral_5m_input_tokens"))[..], [AgentEvent::Context(1000, Some(d))] if d.as_secs() == 300));
    let end = json!({"type": "result", "total_cost_usd": 0.5, "modelUsage": {
            "claude-haiku": {"contextWindow": 200_000}, "claude-opus": {"contextWindow": 1_000_000}}});
    assert!(matches!(events(end)[..], [AgentEvent::TurnEnd { window: 1_000_000, .. }]));
    // A result alone supplies no request count. Input includes cache reads and writes.
    let used = json!({"type": "result", "num_turns": 3, "usage": {
            "input_tokens": 2, "cache_read_input_tokens": 14_603, "cache_creation_input_tokens": 9_796, "output_tokens": 3}});
    assert!(matches!(events(used)[..], [AgentEvent::Used([0, 24_401, 14_603, 3]), AgentEvent::TurnEnd { .. }]));
    let bare = json!({"type": "result"});
    assert!(matches!(events(bare)[..], [AgentEvent::TurnEnd { cost: None, window: 0, .. }]));
    assert!(matches!(events(json!({"type":"result", "total_cost_usd":0}))[..], [AgentEvent::TurnEnd { cost: Some(0.0), .. }]));
    // a failed turn says what it ended on, its first line; a good one nothing
    let failed = json!({"type": "result", "subtype": "success", "is_error": true, "result": "\nAPI Error: 529 Overloaded\n{\"type\":\"error\"}"});
    assert!(matches!(&events(failed)[..], [AgentEvent::TurnEnd { is_error: true, error, .. }] if error == "API Error: 529 Overloaded"));
    // its JSON body, on the same line, read as its message
    let body = json!({"type": "result", "is_error": true, "result": "API Error: 529 {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}"});
    assert!(matches!(&events(body)[..], [AgentEvent::TurnEnd { error, .. }] if error == "API Error: 529 Overloaded"));
    // Claude Code's own text of it is not the member's: the card says it
    let said = json!({"type": "assistant", "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "API Error: 529 {}"}]}});
    assert!(events(said).is_empty());
    let good = json!({"type": "result", "is_error": false, "result": "Done."});
    assert!(matches!(&events(good)[..], [AgentEvent::TurnEnd { error, .. }] if error.is_empty()));
}

/// Each harness's stream read into events, as a member's reader thread
/// does: the time and heap a line costs, before and after a change to
/// the read path. `cargo test -q --release --lib
/// parse_speed -- --ignored --nocapture`; under valgrind with
/// PARSE_ROUNDS=100 for the allocations.
#[test]
#[ignore]
fn parse_speed() {
    let rounds: usize = std::env::var("PARSE_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(10_000);
    let claude = [
            json!({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Riv"}}, "parent_tool_use_id": null}),
            json!({"type": "assistant", "uuid": "u2", "message": {"usage": {"input_tokens": 9000}, "content": [{"type": "tool_use", "id": "r1", "name": "Read", "input": {"file_path": "/tmp/a.txt"}}]}}),
            json!({"type": "user", "message": {"content": [{"tool_use_id": "r1", "type": "tool_result", "content": "1\thello"}]}}),
            json!({"type": "assistant", "uuid": "u1", "message": {"content": [{"type": "text", "text": "It holds hello."}]}}),
            json!({"type": "result", "is_error": false, "result": "Done.", "total_cost_usd": 0.5}),
        ]
        .map(|l| l.to_string() + "\n")
        .concat();
    let input = claude.repeat(rounds);
    let n = input.lines().count();
    let (tx, rx) = std::sync::mpsc::channel();
    let at = Instant::now();
    read(input.as_bytes(), 0, tx, events, || {}).unwrap();
    let took = at.elapsed();
    let got = rx.try_iter().count();
    println!("claude: {n} lines, {got} events, {:.0} ns/line", took.as_nanos() as f64 / n as f64);
}

/// The send path's cost, each harness's turn written to a real pipe
/// (`cat`): `cargo test --release --lib send_speed -- --ignored
/// --nocapture`; under valgrind, two SEND_ROUNDS give the allocations
/// per turn.
#[test]
#[ignore]
fn send_speed() {
    let rounds: usize = std::env::var("SEND_ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(10_000);
    let text = "[collab] #7541 @collab wrote to you.\n\nCall `read` first: it has everything new in the group and the task board.";
    let cat = || Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let mut a = Agent::new("ann", PathBuf::from("/w"), None, None);
    let mut child = cat();
    let stdin = child.stdin.take().unwrap();
    a.proc = Some(Box::new(claude::Claude::new(child, stdin, "ann").unwrap()));
    let at = Instant::now();
    for _ in 0..rounds {
        a.send_user(text, None).unwrap();
    }
    let took = at.elapsed();
    a.kill();
    println!("claude: {rounds} turns, {:.0} ns/turn", took.as_nanos() as f64 / rounds as f64);
}
