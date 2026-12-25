//! What the engine has for one project: a container, a network and a volume,
//! each with the project's id as its label. Nothing without that label is touched.

use std::collections::HashMap;
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::engine::Engine;
use super::folder::{Folder, Mount};
use super::profile::Profile;
use super::saved::is_project;
use super::{Reason, Trouble, image};

const LABEL: &str = "collab.project";
/// The read-only parts as they were when the container got them.
const PARTS: &str = "collab.parts";
/// The relay listens here. It is below the ports that a system gives out by itself.
pub(super) const PORT: u16 = 18377;
const HOME: &str = "/home/collab";

pub(super) type Stopped<'a> = &'a dyn Fn() -> bool;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Found {
    pub(super) id: String,
    pub(super) running: bool,
    /// How it ended.
    pub(super) exit: i32,
    /// Its image is the one of this version.
    pub(super) current: bool,
    pub(super) parts: Vec<Part>,
}

/// One read-only part of the repository. A program that puts another file in
/// its place takes the mount away in a running container, without a word.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Part {
    path: String,
    device: u64,
    inode: u64,
    /// A new file can get the number of the old one.
    born: Option<u128>,
}

impl Part {
    fn of(folder: &Folder, path: &str) -> Option<Self> {
        let found = Path::new(folder.path()).join(path).symlink_metadata().ok()?;
        let born = found.created().ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map(|time| time.as_nanos());
        Some(Self { path: path.to_owned(), device: found.dev(), inode: found.ino(), born })
    }
}

/// The first part that is not the one that the container got.
pub(super) fn replaced(folder: &Folder, parts: &[Part]) -> Option<String> {
    parts.iter().find(|part| Part::of(folder, &part.path).as_ref() != Some(*part)).map(|part| part.path.clone())
}

fn label(project: &str) -> String {
    format!("{LABEL}={project}")
}

fn filter(project: &str) -> String {
    format!("label={}", label(project))
}

/// Whether this engine has the project. Its volume is there from its first start to its removal.
pub(super) fn is_here(engine: &Engine, project: &str, stopped: Stopped) -> Result<bool, Trouble> {
    Ok(!engine.ask(Reason::NotRunning, &["volume", "ls", "--quiet", "--filter", &filter(project)], stopped)?.is_empty())
}

/// The project of a volume that was kept for this folder.
pub(super) fn kept(engine: &Engine, folder: &Folder, stopped: Stopped) -> Result<Option<String>, Trouble> {
    let name = folder.docker_name();
    let volumes = engine.ask(Reason::NotRunning, &["volume", "ls", "--quiet", "--filter", &format!("label={LABEL}")], stopped)?;
    if !volumes.lines().any(|volume| volume.trim() == name) {
        return Ok(None);
    }
    let format = format!("{{{{index .Labels \"{LABEL}\"}}}}");
    let project = engine.ask(Reason::NotRunning, &["volume", "inspect", "--format", &format, &name], stopped)?;
    Ok(Some(project).filter(|project| is_project(project)))
}

/// Makes the volume of a new project.
pub(super) fn begin(engine: &Engine, project: &str, folder: &Folder, stopped: Stopped) -> Result<(), Trouble> {
    engine.ask(Reason::Run, &["volume", "create", "--label", &label(project), &folder.docker_name()], stopped).map(|_| ())
}

/// The projects that have a container here, and whether it runs.
pub(super) fn states(engine: &Engine, stopped: Stopped) -> Result<HashMap<String, bool>, Trouble> {
    let format = format!("{{{{.Label \"{LABEL}\"}}}} {{{{.State}}}}");
    let rows = engine.ask(Reason::NotRunning, &["ps", "--all", "--filter", &format!("label={LABEL}"), "--format", &format], stopped)?;
    Ok(rows.lines().filter_map(|row| row.trim().split_once(' ')).map(|(project, state)| (project.to_owned(), state == "running")).collect())
}

pub(super) fn find(engine: &Engine, project: &str, stopped: Stopped) -> Result<Option<Found>, Trouble> {
    let ids = engine.ask(Reason::NotRunning, &["ps", "--all", "--quiet", "--no-trunc", "--filter", &filter(project)], stopped)?;
    let Some(id) = ids.lines().next().map(str::trim) else { return Ok(None) };
    let format = format!("{{{{.State.Status}}}} {{{{.State.ExitCode}}}} {{{{.Config.Image}}}} {{{{index .Config.Labels \"{PARTS}\"}}}}");
    let state = engine.ask(Reason::NotRunning, &["inspect", "--type", "container", "--format", &format, id], stopped)?;
    let mut words = state.splitn(4, ' ');
    let (Some(status), Some(Ok(exit)), Some(name)) = (words.next(), words.next().map(str::parse), words.next()) else {
        return Err(Reason::NotRunning.with("inspect gave another answer"));
    };
    // A paused one holds its port and its work too.
    let running = matches!(status, "running" | "paused" | "restarting");
    let parts = words.next().and_then(|parts| serde_json::from_str(parts).ok()).unwrap_or_default();
    Ok(Some(Found { id: id.to_owned(), running, exit, current: image::plain_tag(name) == image::tag(engine), parts }))
}

/// The arguments of `run`. Tests hold them to the sandbox's rules.
fn arguments(engine: &Engine, project: &str, folder: &Folder, (mounts, parts): (&[Mount], &str), profile: &str, port: Option<u16>) -> Vec<String> {
    let name = folder.docker_name();
    let mut args: Vec<String> = ["run", "--detach", "--init", "--cap-drop", "ALL", "--security-opt", "no-new-privileges"].map(String::from).into();
    let mut add = |option: &str, value: String| args.extend([option.to_owned(), value]);
    add("--security-opt", profile.to_owned());
    add("--name", name.clone());
    add("--label", label(project));
    add("--label", format!("{PARTS}={parts}"));
    add("--network", name.clone());
    if engine.podman {
        // Without it the folder belongs to nobody in the container.
        add("--userns", "keep-id".into());
    }
    add("--user", format!("{}:{}", engine.user, engine.group));
    add("--env", format!("HOME={HOME}"));
    for mount in mounts {
        add("--mount", folder.argument(mount));
    }
    add("--mount", format!("type=volume,source={name},target={HOME}"));
    add("--workdir", folder.target());
    // Only this computer reaches it. Without a port of its own the engine picks one.
    add("--publish", format!("127.0.0.1:{}:{PORT}", port.map(|port| port.to_string()).unwrap_or_default()));
    args.push(image::tag(engine));
    args
}

/// Starts a new container for the folder, in the place of an old one, on
/// `port` when it is free. The group of an old one that still runs stops by
/// itself. A failure leaves neither a container nor a network.
pub(super) fn run(engine: &Engine, project: &str, folder: &Folder, port: Option<u16>, stopped: Stopped) -> Result<(), Trouble> {
    let profile = Profile::of(engine, stopped)?;
    stop(engine, project, stopped)?;
    let (name, label) = (folder.docker_name(), label(project));
    let mounts = folder.mounts()?;
    let parts: Vec<_> = mounts.iter().filter(|mount| mount.read_only).filter_map(|mount| Part::of(folder, &mount.part)).collect();
    let parts = serde_json::to_string(&parts).map_err(|error| Reason::Run.with(error.to_string()))?;
    let port = port.filter(|&port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
    let start = |port: Option<u16>| {
        engine.ask(Reason::Run, &["network", "create", "--label", &label, &name], stopped)?;
        engine.ask(Reason::Run, &arguments(engine, project, folder, (&mounts, &parts), &profile.option, port), stopped)
    };
    let mut result = start(port);
    if result.as_ref().is_err_and(|trouble| trouble.reason != Reason::Cancelled) && port.is_some() {
        // Another program can have taken the port since.
        remove(engine, project, &|| false)?;
        result = start(None);
    }
    result.map(|_| ()).inspect_err(|_| {
        if let Err(trouble) = remove(engine, project, &|| false) {
            eprintln!("Could not remove what a failed start left: {}", trouble.detail);
        }
    })
}

/// The port of this computer that leads to the container.
pub(super) fn port(engine: &Engine, id: &str, stopped: Stopped) -> Result<u16, Trouble> {
    let ports = engine.ask(Reason::Run, &["port", id, &format!("{PORT}/tcp")], stopped)?;
    let port = ports.lines().find_map(|line| line.trim().strip_prefix("127.0.0.1:")?.parse().ok());
    port.ok_or_else(|| Reason::Run.with("port · the container has no port on 127.0.0.1"))
}

/// Lets the group stop by itself. The engine ends one that does not.
pub(super) fn stop(engine: &Engine, project: &str, stopped: Stopped) -> Result<(), Trouble> {
    if let Some(found) = find(engine, project, stopped)?
        && found.running
    {
        // Its state says below whether it ended.
        let _ = engine.ask(Reason::Stop, &["stop", &found.id], stopped);
    }
    remove(engine, project, stopped)
}

/// Removes the container, also a running one, and the network. What the engine
/// still has counts, not what a command said: one can warn and still do its work.
pub(super) fn remove(engine: &Engine, project: &str, stopped: Stopped) -> Result<(), Trouble> {
    let filter = filter(project);
    let containers = ["ps", "--all", "--quiet", "--no-trunc", "--filter", &filter];
    let networks = ["network", "ls", "--quiet", "--filter", &filter];
    let mut said = String::new();
    // Docker kills it at once. Podman would give it the time of a stop again.
    let delete: &[&str] = if engine.podman { &["rm", "--force", "--time", "0"] } else { &["rm", "--force"] };
    for (list, delete) in [(&containers[..], delete), (&networks, &["network", "rm"])] {
        for id in engine.ask(Reason::Stop, list, stopped)?.lines().map(str::trim) {
            if let Err(trouble) = engine.ask(Reason::Stop, &[delete, &[id]].concat(), stopped) {
                if trouble.reason == Reason::Cancelled {
                    return Err(trouble);
                }
                said = trouble.detail;
            }
        }
    }
    for (list, kind) in [(&containers[..], "container"), (&networks, "network")] {
        if !engine.ask(Reason::Stop, list, stopped)?.is_empty() {
            return Err(Reason::Stop.with(if said.is_empty() { format!("the {kind} is still there") } else { said }));
        }
    }
    Ok(())
}

/// Deletes the volume with the project's sign-ins and history.
pub(super) fn delete_volume(engine: &Engine, project: &str, stopped: Stopped) -> Result<(), Trouble> {
    let list = ["volume", "ls", "--quiet", "--filter", &filter(project)];
    for name in engine.ask(Reason::Stop, &list, stopped)?.lines().map(str::trim) {
        engine.ask(Reason::Stop, &["volume", "rm", name], stopped)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(podman: bool, user: &str) -> Engine {
        Engine::trial(podman, user)
    }

    fn after<'a>(args: &'a [String], option: &str) -> Vec<&'a str> {
        args.windows(2).filter(|pair| pair[0] == option).map(|pair| pair[1].as_str()).collect()
    }

    /// Each run, whatever its folder and engine, keeps the sandbox's rules.
    #[test]
    fn a_container_gets_its_folder_its_volume_and_nothing_else() {
        let folder = Folder::saved("/home/robin/My Kite:1").unwrap();
        let (name, project) = (folder.docker_name(), "a".repeat(32));
        let mounts = [("", false), (".git/config", true)].map(|(part, read_only)| Mount { part: part.into(), read_only });
        let bound = "type=bind,source=/home/robin/My Kite:1,target=/work/My Kite:1";
        let config = "type=bind,source=/home/robin/My Kite:1/.git/config,target=/work/My Kite:1/.git/config,readonly";
        for (podman, user, port) in [(true, "1000", None), (false, "1000", Some(40001)), (false, "0", None)] {
            let engine = engine(podman, user);
            let args = arguments(&engine, &project, &folder, (&mounts, "[]"), "seccomp=x", port);
            assert_eq!(args[0], "run");
            assert_eq!(after(&args, "--cap-drop"), ["ALL"]);
            assert_eq!(after(&args, "--security-opt"), ["no-new-privileges", "seccomp=x"]);
            assert_eq!(args.iter().filter(|arg| *arg == "--init").count(), 1);
            assert_eq!(after(&args, "--publish"), [port.map_or("127.0.0.1::18377".to_owned(), |port| format!("127.0.0.1:{port}:18377"))]);
            assert_eq!(after(&args, "--mount"), [bound, config, &format!("type=volume,source={name},target=/home/collab")]);
            assert_eq!(after(&args, "--network"), [name.as_str()]);
            assert_eq!(after(&args, "--name"), [name.as_str()]);
            assert_eq!(after(&args, "--label"), [format!("collab.project={project}"), "collab.parts=[]".into()]);
            assert_eq!(after(&args, "--workdir"), ["/work/My Kite:1"]);
            assert_eq!(after(&args, "--user"), [format!("{user}:{user}")]);
            assert_eq!(after(&args, "--userns"), if podman { vec!["keep-id"] } else { vec![] });
            for option in args.iter().filter(|arg| arg.starts_with('-')) {
                let known = [
                    "--detach",
                    "--init",
                    "--cap-drop",
                    "--security-opt",
                    "--name",
                    "--label",
                    "--network",
                    "--userns",
                    "--user",
                    "--env",
                    "--mount",
                    "--workdir",
                    "--publish",
                ];
                assert!(known.contains(&option.as_str()), "{option} is not in the sandbox's rules");
            }
            // The image is the last word: the container runs its own command.
            assert_eq!(args.last(), Some(&image::tag(&engine)));
        }
    }

    #[test]
    fn a_part_that_a_program_replaced_is_not_the_one_that_the_container_got() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::saved(dir.path().to_str().unwrap()).unwrap();
        let config = dir.path().join("config");
        std::fs::write(&config, "one").unwrap();
        let parts = [Part::of(&folder, "config").unwrap()];
        std::fs::write(&config, "two").unwrap();
        assert_eq!(replaced(&folder, &parts), None, "the same file has another text");
        // As git writes it. The second time a file system can give the first number again.
        for _ in 0..2 {
            std::fs::write(dir.path().join("config.lock"), "three").unwrap();
            std::fs::rename(dir.path().join("config.lock"), &config).unwrap();
            assert_eq!(replaced(&folder, &parts), Some("config".into()));
        }
        std::fs::remove_file(&config).unwrap();
        assert_eq!(replaced(&folder, &parts), Some("config".into()));
    }
}
