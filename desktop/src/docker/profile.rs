//! Which system calls the container has. In a new user namespace a program can
//! take away the mounts that protect the repository. Docker's own profile lets
//! no program without capabilities make one, and podman's does.

use std::fs;
use std::path::PathBuf;

use collab::platform::paths::{collab_home, write_secret};
use collab::text::plain;
use serde_json::{Value, json};

use super::container::Stopped;
use super::engine::{self, DETAIL, Engine};
use super::{Reason, Trouble};

/// The calls that make, enter or change a namespace.
const CLOSED: [&str; 16] = [
    "clone",
    "clone3",
    "fsconfig",
    "fsmount",
    "fsopen",
    "fspick",
    "mount",
    "mount_setattr",
    "move_mount",
    "open_tree",
    "open_tree_attr",
    "pivot_root",
    "setns",
    "umount",
    "umount2",
    "unshare",
];
/// Each flag of `clone` that asks for a namespace.
const NEW_NAMESPACES: u32 = 0x7e02_0000;

/// The value of `--security-opt`. Podman reads its file only while it makes the container.
pub(super) struct Profile {
    pub(super) option: String,
    file: Option<PathBuf>,
}

impl Profile {
    pub(super) fn of(engine: &Engine, stopped: Stopped) -> Result<Self, Trouble> {
        if !engine.podman {
            // By name: the daemon can have another default, or none.
            return Ok(Self { option: "seccomp=builtin".into(), file: None });
        }
        let format = "{{.Host.Security.SECCOMPEnabled}} {{.Host.Security.SECCOMPProfilePath}}";
        let answer = engine.ask(Reason::Unprotected, &["info", "--format", format], stopped)?;
        let path =
            answer.strip_prefix("true ").filter(|path| path.starts_with('/')).ok_or_else(|| Reason::Unprotected.with("podman has no seccomp profile"))?;
        let failed = |error: String| Reason::Unprotected.with(plain(&format!("{path} · {error}"), DETAIL));
        let strict = fs::read(path).map_err(|error| error.to_string()).and_then(|text| strict(&text)).map_err(failed)?;
        let made = || {
            let (home, name) = (collab_home()?, format!("desktop-seccomp-{}.json", crate::ssh::random_name()?));
            write_secret(&home, &name, &strict).map(|()| home.join(name))
        };
        let file = made().map_err(|error| Reason::Unprotected.with(error.to_string()))?;
        Ok(Self { option: format!("seccomp={}", file.display()), file: Some(file) })
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        if let Some(file) = &self.file
            && let Err(error) = fs::remove_file(file)
        {
            eprintln!("Could not remove {}: {error}", file.display());
        }
    }
}

/// Whether the new container refuses a user namespace, before its group gets a
/// person. The paths are full: the project's volume can have other programs.
pub(super) fn check(engine: &Engine, id: &str, stopped: Stopped) -> Result<(), Trouble> {
    match engine.exec(id, &["/usr/bin/unshare", "-U", "/usr/bin/true"], stopped)? {
        // `exec` ends with 1 too when the container does not run.
        (Some(1), errors) if errors.contains("unshare:") => Ok(()),
        (Some(0), _) => Err(Reason::Unprotected.with("user namespaces are open")),
        (code, errors) => {
            let how = code.map_or_else(|| "ended by a signal".to_owned(), |code| format!("exit {code}"));
            Err(Reason::Unprotected.with(engine::parts(&["not checked", &how, &engine::first_error(&errors)])))
        }
    }
}

/// The profile without the closed calls. `clone` stays for a process or a
/// thread, with the rule of Docker's profile. The C library goes back to it
/// when `clone3`, whose flags no profile can read, is not there.
fn strict(profile: &[u8]) -> Result<Value, String> {
    let mut profile: Value = serde_json::from_slice(profile).map_err(|error| error.to_string())?;
    if !matches!(profile["defaultAction"].as_str(), Some("SCMP_ACT_ERRNO" | "SCMP_ACT_KILL" | "SCMP_ACT_KILL_PROCESS")) {
        return Err("podman’s profile allows calls that it does not name".into());
    }
    let rules = profile["syscalls"].as_array_mut().ok_or("podman’s profile has no rules")?;
    for rule in rules.iter_mut() {
        // An old profile has one name in each rule.
        let single = rule["name"].as_str().is_some_and(|name| CLOSED.contains(&name));
        match rule["names"].as_array_mut() {
            Some(names) => names.retain(|name| !name.as_str().is_some_and(|name| CLOSED.contains(&name))),
            None if single => *rule = Value::Null,
            None => {}
        }
    }
    rules.retain(|rule| !rule.is_null() && rule["names"].as_array().is_none_or(|names| !names.is_empty()));
    rules.push(json!({
        "names": ["clone"],
        "action": "SCMP_ACT_ALLOW",
        "args": [{ "index": 0, "value": NEW_NAMESPACES, "valueTwo": 0, "op": "SCMP_CMP_MASKED_EQ" }],
    }));
    rules.push(json!({ "names": ["clone3"], "action": "SCMP_ACT_ERRNO", "errnoRet": 38 }));
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_call_that_makes_a_namespace_stays_in_the_profile() {
        let profile = json!({
            "defaultAction": "SCMP_ACT_ERRNO",
            "defaultErrnoRet": 38,
            "syscalls": [
                { "names": ["read", "clone", "clone3", "unshare", "mount", "umount2", "pivot_root", "write"], "action": "SCMP_ACT_ALLOW", "args": [] },
                { "names": ["setns"], "action": "SCMP_ACT_ALLOW", "includes": { "caps": ["CAP_SYS_ADMIN"] } },
                { "name": "open_tree", "action": "SCMP_ACT_ALLOW" },
                { "name": "close", "action": "SCMP_ACT_ALLOW" },
            ],
        });
        let strict = |profile: &Value| strict(profile.to_string().as_bytes());
        let made = strict(&profile).unwrap();
        assert_eq!((&made["defaultAction"], &made["defaultErrnoRet"]), (&profile["defaultAction"], &profile["defaultErrnoRet"]));
        let rules = made["syscalls"].as_array().unwrap();
        assert_eq!(rules[0]["names"], json!(["read", "write"]));
        assert_eq!(rules[1]["name"], "close");
        assert_eq!(rules[2]["args"][0]["value"], 2_114_060_288_u32);
        assert_eq!((&rules[3]["names"][0], &rules[3]["errnoRet"], rules.len()), (&json!("clone3"), &json!(38), 4));

        assert!(strict(&json!({ "defaultAction": "SCMP_ACT_ALLOW", "syscalls": [] })).is_err());
        assert!(strict(&json!({ "defaultAction": "SCMP_ACT_ERRNO" })).is_err());
    }
}
