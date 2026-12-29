//! The API address a member's Claude Code uses. Claude Code prices every
//! answer as Claude's, so at another address its dollars mean nothing.

use std::ffi::{OsStr, OsString};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use super::launch;
use crate::harness::Launch;
use crate::platform::run::env_key;
use crate::platform::{files, paths};

const VAR: &str = "ANTHROPIC_BASE_URL";
/// With it, Claude Code takes no address from a settings file.
const HOST: &str = "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST";
/// The bytes of the largest settings file that is read.
const FILE_MAX: u64 = 1024 * 1024;
/// The folder of the managed settings in a unit test, which reads neither
/// the machine's nor what the test process inherits.
#[cfg(test)]
const TEST_POLICY: &str = "TEST_CLAUDE_POLICY";

/// Whether member `l`'s next process uses an address that is not
/// Anthropic's, before there is a command for it.
pub(crate) fn member_other(l: &Launch) -> bool {
    let mut cmd = Command::new("claude");
    launch::place(&mut cmd, l);
    let all = command_other(&cmd);
    cmd.args(launch::USER_SETTINGS);
    let user = command_other(&cmd);
    // the project's files are hashed only where they make a difference
    if all != user && launch::project_settings(l, launch::added_dir(l).as_deref()).is_err() { user } else { all }
}

/// The same for `cmd`, a process collab is to start: the first address of
/// Claude Code's managed, local, project and user settings, else the one
/// in its environment. The settings collab passes have none. The order:
/// <https://code.claude.com/docs/en/settings#settings-precedence> and
/// <https://code.claude.com/docs/en/settings-reference#env>.
pub(super) fn command_other(cmd: &Command) -> bool {
    let env = var(cmd, VAR).is_some_and(|address| other_os(&address));
    let host = var(cmd, HOST).filter(|v| !v.is_empty());
    if host.as_deref().is_some_and(|v| v == "1" || v == "true") {
        return env;
    }
    let dir = cmd.get_current_dir().unwrap_or(Path::new("."));
    let sources = cmd.get_args().skip_while(|a| *a != launch::USER_SETTINGS[0]).nth(1).and_then(OsStr::to_str);
    let read = |source: &str, file: PathBuf| sources.is_none_or(|s| s.split(',').any(|s| s == source)).then(|| address_in(&file)).flatten();
    let managed = managed(&policy(cmd));
    let local = |dir: &Path| read("local", dir.join(".claude/settings.local.json"));
    let here = local(dir);
    let checkout = crate::trust::checkout(dir).ok().flatten().and_then(|root| local(&root));
    let project = read("project", dir.join(".claude/settings.json"));
    let user = config(cmd).and_then(|config| read("user", dir.join(config).join("settings.json")));
    // what another value of it does is not documented
    if host.is_some() {
        return env || [&managed, &here, &checkout, &project, &user].into_iter().flatten().any(|address| other(address));
    }
    // by its version and the system, Claude Code reads the local file of
    // the working directory alone, or that of the main checkout before it
    [here.as_ref(), checkout.as_ref().or(here.as_ref())]
        .into_iter()
        .any(|local| managed.as_ref().or(local).or(project.as_ref()).or(user.as_ref()).map_or(env, |address| other(address)))
}

/// `key` in the environment of `cmd`: its own, else the one it inherits.
fn var(cmd: &Command, key: &str) -> Option<OsString> {
    match cmd.get_envs().filter(|(k, _)| k.to_str().is_some_and(|k| env_key(k, key))).last() {
        Some((_, value)) => value.map(OsStr::to_owned),
        None if cfg!(test) => None,
        None => std::env::var_os(key),
    }
}

/// The folder of the user settings that `cmd` reads.
fn config(cmd: &Command) -> Option<PathBuf> {
    let account = || if cfg!(test) { None } else { paths::account_home() };
    let home = || paths::home_of(|key| var(cmd, key), account);
    var(cmd, "CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| Some(home()?.join(".claude")))
}

#[cfg(not(test))]
fn policy(_: &Command) -> PathBuf {
    paths::claude_policy(std::env::consts::OS).to_owned()
}

#[cfg(test)]
fn policy(cmd: &Command) -> PathBuf {
    var(cmd, TEST_POLICY).unwrap_or_default().into()
}

/// The address in the managed settings files of `dir`: the last one that
/// has it, by name, before the main file.
fn managed(dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(dir.join("managed-settings.d")).into_iter().flatten().flatten();
    let mut parts: Vec<OsString> = entries.map(|entry| entry.file_name()).collect();
    parts.retain(|name| name.to_str().is_some_and(|name| name.ends_with(".json") && !name.starts_with('.')));
    parts.sort_unstable();
    let part = parts.iter().rev().find_map(|name| address_in(&dir.join("managed-settings.d").join(name)));
    part.or_else(|| address_in(&dir.join("managed-settings.json")))
}

/// The address in the `env` of a settings file, which can be a link. None
/// without one, and for a file that cannot be read, is not JSON or is
/// larger than `FILE_MAX`.
fn address_in(file: &Path) -> Option<String> {
    let mut text = Vec::new();
    files::open_file(file).ok()?.take(FILE_MAX + 1).read_to_end(&mut text).ok()?;
    if text.len() as u64 > FILE_MAX {
        return None;
    }
    let settings: Value = serde_json::from_slice(&text).ok()?;
    settings["env"].as_object()?.iter().rfind(|(k, _)| env_key(k, VAR))?.1.as_str().map(str::to_owned)
}

fn other_os(address: &OsStr) -> bool {
    address.to_str().is_none_or(other)
}

/// Whether `address` is not Anthropic's own. An empty one is no address.
/// One that cannot be read is another's.
fn other(address: &str) -> bool {
    let address = address.trim().to_ascii_lowercase();
    let own = |host: &str| host == "anthropic.com" || host.ends_with(".anthropic.com");
    // The host ends at a query, a fragment or a `\` too, as in a browser;
    // `http::split` ends it only at a `/`.
    let host = address.find("://").map_or(0, |i| i + 3);
    let end = address[host..].find(['/', '?', '#', '\\']).map_or(address.len(), |i| host + i);
    !address.is_empty() && !crate::http::split(&address[..end]).is_ok_and(|(_, _, host, ..)| own(host))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::paths::Paths;

    #[test]
    fn only_anthropics_own_host_has_a_known_price() {
        for own in [
            "",
            "  ",
            "https://api.anthropic.com",
            "https://api.anthropic.com:443/",
            "https://anthropic.com/v1",
            "HTTPS://API.Anthropic.COM",
            "https://api.anthropic.com?next=api.site.test",
            "https://api.anthropic.com:443#api.site.test",
            "https://api.anthropic.com/v1?next=https://api.site.test",
        ] {
            assert!(!other(own), "{own}");
        }
        for not in [
            "https://api.site.test?next=.anthropic.com",
            "https://api.site.test#x.anthropic.com",
            "https://api.site.test\\.anthropic.com",
            "https://api.site.test/x.anthropic.com",
            "https:///api.anthropic.com",
            "https://api.site.test",
            "https://anthropicxcom.site.test",
            "https://anthropic.com.site.test",
            "https://notanthropic.com",
            "https://api.anthropic.com@api.site.test/",
            "http://127.0.0.1:9",
            "api.anthropic.com",
            "https://[",
        ] {
            assert!(other(not), "{not}");
        }
    }

    /// The last line of the member's own file wins, an empty one too.
    #[test]
    fn a_members_own_address_is_the_one_its_process_gets() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = Paths::new(tmp.path().to_owned(), tmp.path().join("unused.sock"));
        std::fs::create_dir_all(paths.data.join("env")).unwrap();
        let l = launch_of(&paths, tmp.path());
        for (text, want) in [
            ("ANTHROPIC_BASE_URL=https://api.site.test\n", true),
            ("export ANTHROPIC_BASE_URL = https://api.site.test\n", true),
            ("ANTHROPIC_BASE_URL=https://api.site.test\nANTHROPIC_BASE_URL=https://api.anthropic.com\n", false),
            ("ANTHROPIC_BASE_URL=\n", false),
            ("ANTHROPIC_BASE_URL_NOTE=https://api.site.test\nANTHROPIC_BASE_URL=\n", false),
        ] {
            std::fs::write(paths.data.join("env/kite"), text).unwrap();
            assert_eq!(member_other(&l), want, "{text}");
            assert_eq!(command_other(&launch::member(&l).unwrap().0), want, "{text}");
        }
    }

    fn launch_of<'a>(paths: &'a Paths, dir: &'a Path) -> Launch<'a> {
        Launch {
            name: "kite",
            dir,
            paths,
            model: None,
            effort: None,
            speed: None,
            session: None,
            origin: None,
            rewind_at: None,
            place: "",
            mode: "auto",
            edits: false,
            group: None,
            hub: None,
        }
    }

    const OTHER: &str = "https://api.site.test";
    const OWN: &str = "https://api.anthropic.com";

    /// A home, a repository with a linked worktree and a managed folder.
    struct Files(tempfile::TempDir);

    impl Files {
        fn new() -> Self {
            let files = Self(tempfile::tempdir().unwrap());
            let git = files.at("repo/.git/worktrees/tree");
            std::fs::create_dir_all(&git).unwrap();
            std::fs::create_dir_all(files.at("tree")).unwrap();
            std::fs::write(git.join("commondir"), "../..\n").unwrap();
            std::fs::write(files.at("tree/.git"), format!("gitdir: {}\n", git.display())).unwrap();
            files
        }

        fn at(&self, name: &str) -> PathBuf {
            self.0.path().join(name)
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::create_dir_all(self.at(name).parent().unwrap()).unwrap();
            std::fs::write(self.at(name), text).unwrap();
        }

        fn address(&self, name: &str, address: &str) {
            self.write(name, &serde_json::json!({"model": "opus", "env": {"NOTE": OTHER, VAR: address}}).to_string());
        }

        /// A process in the worktree, `env` the address in its environment.
        fn command(&self, env: &str) -> Command {
            let mut cmd = Command::new("true");
            cmd.current_dir(self.at("tree")).env("HOME", self.at("home")).env(TEST_POLICY, self.at("policy")).env(VAR, env);
            cmd
        }
    }

    /// Each file wins over those before it and the environment, also with
    /// an empty address.
    #[test]
    fn a_settings_files_address_wins_in_claude_codes_order() {
        let files = Files::new();
        assert!(!command_other(&files.command(OWN)) && command_other(&files.command(OTHER)));
        for file in [
            "home/.claude/settings.json",
            "tree/.claude/settings.json",
            "tree/.claude/settings.local.json",
            "policy/managed-settings.json",
            "policy/managed-settings.d/10-a.json",
            "policy/managed-settings.d/20-b.json",
        ] {
            files.address(file, OTHER);
            assert!(command_other(&files.command(OWN)), "{file}");
            for own in [OWN, ""] {
                files.address(file, own);
                assert!(!command_other(&files.command(OTHER)), "{file}");
            }
        }
        for not_read in ["policy/managed-settings.d/.30-c.json", "policy/managed-settings.d/30-c.txt"] {
            files.address(not_read, OTHER);
            assert!(!command_other(&files.command(OWN)), "{not_read}");
        }
    }

    /// Claude Code's version and the system say which local file it reads:
    /// another address in either is enough, under the managed settings.
    #[test]
    fn another_address_in_either_local_file_is_enough() {
        let files = Files::new();
        let (here, root) = ("tree/.claude/settings.local.json", "repo/.claude/settings.local.json");
        for (a, b) in [(here, root), (root, here)] {
            files.address(a, OTHER);
            files.address(b, OWN);
            assert!(command_other(&files.command(OWN)), "{a}");
        }
        files.address(root, OWN);
        assert!(!command_other(&files.command(OTHER)));
        // with the file of the main checkout alone, one that reads only the
        // working directory's goes on to the project's
        std::fs::remove_file(files.at(here)).unwrap();
        files.address("tree/.claude/settings.json", OTHER);
        assert!(command_other(&files.command(OWN)));
        files.address("policy/managed-settings.json", OWN);
        assert!(!command_other(&files.command(OWN)));
    }

    /// Only the files that the command names count: a member without its
    /// project's settings, and the recap, which has the managed ones alone.
    #[test]
    fn only_the_settings_a_process_loads_count() {
        let files = Files::new();
        let with = |sources: &str| {
            let mut cmd = files.command(OWN);
            cmd.args(["--setting-sources", sources]);
            command_other(&cmd)
        };
        files.address("tree/.claude/settings.json", OTHER);
        files.address("repo/.claude/settings.local.json", OTHER);
        assert!(!with("user") && !with("") && with("user,project") && with("local"));
        files.address("home/.claude/settings.json", OTHER);
        assert!(with("user") && !with(""));
        files.address("policy/managed-settings.json", OTHER);
        assert!(with(""));
    }

    #[test]
    fn the_config_folder_is_the_one_of_the_process() {
        let files = Files::new();
        files.address("home/.claude/settings.json", OTHER);
        files.address("tree/config/settings.json", OWN);
        for config in [files.at("tree/config"), "config".into()] {
            let mut cmd = files.command(OTHER);
            assert!(!command_other(cmd.env("CLAUDE_CONFIG_DIR", config)));
        }
    }

    /// A host that routes the requests itself: no file sets the address.
    #[test]
    fn a_hosts_own_routing_leaves_the_files_out() {
        let files = Files::new();
        let with = |env: &str, host: &str| command_other(files.command(env).env(HOST, host));
        files.address("home/.claude/settings.json", OTHER);
        assert!(!with(OWN, "1") && !with(OWN, "true") && with(OWN, "0") && with(OWN, ""));
        files.address("home/.claude/settings.json", OWN);
        assert!(with(OTHER, "1") && with(OTHER, "0") && !with(OTHER, ""));
    }

    #[test]
    fn a_file_without_a_readable_address_changes_nothing() {
        let files = Files::new();
        let file = "home/.claude/settings.json";
        for text in ["", "{", "[]", "null", r#"{"env":[]}"#, r#"{"env":{"ANTHROPIC_BASE_URL":5}}"#, r#"{"ANTHROPIC_BASE_URL":"https://api.site.test"}"#] {
            files.write(file, text);
            assert!(!command_other(&files.command(OWN)) && command_other(&files.command(OTHER)), "{text}");
        }
        // the largest file that is read, then one byte more
        files.address(file, OTHER);
        let text = std::fs::read_to_string(files.at(file)).unwrap();
        for (size, want) in [(FILE_MAX as usize, true), (FILE_MAX as usize + 1, false)] {
            files.write(file, &(text.clone() + &" ".repeat(size - text.len())));
            assert_eq!(command_other(&files.command(OWN)), want, "{size}");
        }
        std::fs::remove_file(files.at(file)).unwrap();
        std::fs::create_dir(files.at(file)).unwrap();
        assert!(!command_other(&files.command(OWN)));
    }

    /// A test that names no folder reads none of the machine's: not the
    /// inherited home or address, and not the managed settings.
    #[test]
    fn a_test_reads_no_real_settings() {
        assert!(std::env::var_os("PATH").is_some());
        let cmd = Command::new("true");
        assert_eq!((var(&cmd, "PATH"), config(&cmd)), (None, None));
        assert_eq!(policy(&cmd), Path::new(""));
    }

    /// A pipe has no writer to wait for; a link is followed.
    #[cfg(unix)]
    #[test]
    fn a_pipe_is_not_waited_for_and_a_link_is_followed() {
        let files = Files::new();
        files.address("shared.json", OTHER);
        let file = files.at("home/.claude/settings.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        assert!(Command::new("mkfifo").arg(&file).status().unwrap().success());
        assert!(!command_other(&files.command(OWN)));
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(files.at("shared.json"), &file).unwrap();
        assert!(command_other(&files.command(OWN)));
    }

    /// They are above every file but the managed ones: an address in them
    /// would need its place in the order.
    #[test]
    fn the_settings_collab_passes_have_no_environment() {
        let files = Files::new();
        let paths = Paths::new(files.at("tree"), files.at("unused.sock"));
        let dir = files.at("tree");
        let l = launch_of(&paths, &dir);
        for server in ["--managed", "--btw"] {
            let (cmd, ..) = launch::command(&l, server).unwrap();
            let settings = cmd.get_args().skip_while(|a| *a != "--settings").nth(1).unwrap().to_str().unwrap();
            assert!(serde_json::from_str::<Value>(settings).unwrap().get("env").is_none(), "{settings}");
        }
    }
}
