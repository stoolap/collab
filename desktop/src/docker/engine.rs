//! The person's own `docker` or `podman`. It gets fixed arguments and no shell,
//! and only when its engine is on this computer.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use collab::platform::proc::{self, Ran};
use collab::text::plain;

use super::{Reason, Trouble};

/// Docker Desktop's own folders: its command is not always on PATH.
/// A test looks in none of them: it must not find the person's engine.
#[cfg(all(target_os = "macos", not(test)))]
const PLACES: [&str; 2] = ["/Applications/Docker.app/Contents/Resources/bin", "/opt/podman/bin"];
#[cfg(any(test, not(target_os = "macos")))]
const PLACES: [&str; 0] = [];
/// An engine that does not run can still wait for its own answer.
const LOOK: Duration = Duration::from_secs(20);
/// `stop` waits 10 s for the container before it kills it.
const ANSWER: Duration = Duration::from_secs(60);
const OUTPUT: usize = 256 << 10;
pub(super) const DETAIL: usize = 200;

/// Reads a variable of the app's environment.
pub(super) type Var = fn(&str) -> Option<OsString>;

#[derive(Clone, Debug)]
pub(super) struct Engine {
    program: PathBuf,
    /// Docker finds its own helpers there, as the one for a registry's sign-in.
    path: OsString,
    /// Docker's checked endpoint. Each command names it, so a context that changes later does not count.
    endpoint: Option<String>,
    pub(super) podman: bool,
    /// As collab's releases call it.
    pub(super) arch: &'static str,
    /// Whose files the container's user writes, as the container numbers them.
    pub(super) user: String,
    pub(super) group: String,
}

/// Finds the tool on `path` and asks it where its engine is. Each operation does this again.
pub(super) fn find(path: &OsStr, var: Var, stopped: &dyn Fn() -> bool) -> Result<Engine, Trouble> {
    let folders: Vec<_> = std::env::split_paths(path).chain(PLACES.into_iter().map(PathBuf::from)).collect();
    let tool = |name: &str| folders.iter().map(|folder| folder.join(name)).find(|file| file.is_file());
    let program = tool("docker").or_else(|| tool("podman")).ok_or(Reason::NoEngine)?;
    let path = std::env::join_paths(&folders).unwrap_or_else(|_| path.to_owned());
    let mut engine = Engine { program, path, endpoint: None, podman: false, arch: "", user: id("-u")?, group: id("-g")? };
    // `docker` can be podman under that name.
    engine.podman = engine.look(["--version"], stopped)?.to_ascii_lowercase().contains("podman");
    if engine.podman {
        engine.local_podman(var, stopped)?
    } else {
        engine.local_docker(var, stopped)?
    }
    Ok(engine)
}

fn id(which: &str) -> Result<String, Trouble> {
    let output = Command::new("id").arg(which).output().map_err(|error| Reason::NotRunning.with(format!("id: {error}")))?;
    let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) { Err(Reason::NotRunning.with("id gave no number")) } else { Ok(id) }
}

fn arch(name: &str) -> Result<&'static str, Trouble> {
    match name {
        "x86_64" | "amd64" => Ok("x86_64"),
        "aarch64" | "arm64" => Ok("aarch64"),
        other => Err(Reason::Build.with(format!("collab has no Linux build for {}", plain(other, 40)))),
    }
}

impl Engine {
    #[cfg(test)]
    pub(super) fn trial(podman: bool, user: &str) -> Self {
        Self { program: PathBuf::new(), path: OsString::new(), endpoint: None, podman, arch: "x86_64", user: user.into(), group: user.into() }
    }

    fn local_podman(&mut self, var: Var, stopped: &dyn Fn() -> bool) -> Result<(), Trouble> {
        if let Some(name) = ["CONTAINER_HOST", "CONTAINER_CONNECTION"].into_iter().find(|name| var(name).is_some_and(|value| !value.is_empty())) {
            return Err(Reason::Remote.with(name));
        }
        let info = self.look(["info", "--format", "{{.Host.ServiceIsRemote}} {{.Host.Arch}}"], stopped)?;
        match info.split_once(' ') {
            Some(("false", name)) => self.arch = arch(name)?,
            Some(("true", _)) => return Err(Reason::Remote.with("podman remote")),
            _ => return Err(Reason::NotRunning.with(first_error(&info))),
        }
        Ok(())
    }

    fn local_docker(&mut self, var: Var, stopped: &dyn Fn() -> bool) -> Result<(), Trouble> {
        const HERE: &str = "unix://";
        let host = var("DOCKER_HOST").filter(|value| !value.is_empty());
        let endpoint = match host {
            Some(host) => host.into_string().ok().filter(|host| host.starts_with(HERE)).ok_or_else(|| Reason::Remote.with("DOCKER_HOST"))?,
            None => {
                let context = self.look(["context", "inspect", "--format", "{{.Name}} {{.Endpoints.docker.Host}}"], stopped)?;
                let (name, endpoint) = context.split_once(' ').ok_or_else(|| Reason::NotRunning.with(first_error(&context)))?;
                if !endpoint.starts_with(HERE) {
                    return Err(Reason::Remote.with(plain(name, DETAIL)));
                }
                endpoint.to_owned()
            }
        };
        self.endpoint = Some(endpoint);
        let info = self.look(["info", "--format", "{{.OSType}} {{.Architecture}} {{json .SecurityOptions}}"], stopped)?;
        let mut words = info.splitn(3, ' ');
        let (Some("linux"), Some(name), Some(options)) = (words.next(), words.next(), words.next()) else {
            return Err(Reason::NotRunning.with(first_error(&info)));
        };
        self.arch = arch(name)?;
        // There the container's own root is this user, and its other users are nobody here.
        if serde_json::from_str::<Vec<String>>(options).is_ok_and(|options| options.iter().any(|option| option == "name=rootless")) {
            (self.user, self.group) = ("0".into(), "0".into());
        }
        Ok(())
    }

    /// A command that reads the tool's own state. Its failure means that no engine answers.
    fn look<const N: usize>(&self, args: [&str; N], stopped: &dyn Fn() -> bool) -> Result<String, Trouble> {
        match self.run(self.command().args(args), LOOK, stopped)? {
            Ok(ran) if ran.status.success() => Ok(text(&ran.out)),
            Ok(ran) => Err(Reason::NotRunning.with(first_error(&String::from_utf8_lossy(&ran.errors)))),
            Err(error) => Err(Reason::NotRunning.with(error)),
        }
    }

    pub(super) fn path(&self) -> &OsStr {
        &self.path
    }

    pub(super) fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        // A folder that Docker would read settings from is never the current one.
        command.current_dir("/").env("PATH", &self.path);
        if let Some(endpoint) = &self.endpoint {
            command.args(["--host", endpoint]).env_remove("DOCKER_HOST").env_remove("DOCKER_CONTEXT");
        }
        command
    }

    /// Runs one command to its end. A cancel is the outer error.
    fn run(&self, command: &mut Command, limit: Duration, stopped: &dyn Fn() -> bool) -> Result<Result<Ran, String>, Trouble> {
        let end = Instant::now() + limit;
        let ran = proc::run_with_errors(command, &|| stopped() || Instant::now() >= end, OUTPUT);
        if stopped() {
            return Err(Reason::Cancelled.into());
        }
        Ok(match ran {
            Ok(Some(ran)) => Ok(ran),
            Ok(None) => Err(format!("no answer in {} s", limit.as_secs())),
            Err(error) => Err(error.to_string()),
        })
    }

    /// Runs `args`, whose first word names the step in the text of a failure, and returns the output.
    pub(super) fn ask<S: AsRef<OsStr>>(&self, reason: Reason, args: &[S], stopped: &dyn Fn() -> bool) -> Result<String, Trouble> {
        let step = args.first().map(|step| step.as_ref().to_string_lossy()).unwrap_or_default();
        match self.run(self.command().args(args), ANSWER, stopped)? {
            Ok(ran) if ran.status.success() => Ok(text(&ran.out)),
            Ok(ran) => Err(reason.with(ended(&step, ran.status, &first_error(&String::from_utf8_lossy(&ran.errors))))),
            Err(error) => Err(reason.with(format!("{step} · {error}"))),
        }
    }

    /// Runs a program in a container, and returns its exit code and what it said is wrong.
    pub(super) fn exec(&self, container: &str, program: &[&str], stopped: &dyn Fn() -> bool) -> Result<(Option<i32>, String), Trouble> {
        match self.run(self.command().args(["exec", container]).args(program), LOOK, stopped)? {
            Ok(ran) => Ok((ran.status.code(), String::from_utf8_lossy(&ran.errors).into_owned())),
            Err(error) => Ok((None, error)),
        }
    }

    /// What a container wrote to stderr. Its stdout has the pairing code: it is not read.
    pub(super) fn last_error(&self, container: &str) -> io::Result<String> {
        let end = Instant::now() + ANSWER;
        let mut command = self.command();
        // Both tools write the container's stderr to their own stderr.
        command.args(["logs", "--tail", "100", container]);
        let ran = proc::run_only_errors(&mut command, &|| Instant::now() >= end, OUTPUT)?;
        let errors = ran.map(|ran| ran.errors).unwrap_or_default();
        Ok(last_line(&String::from_utf8_lossy(&errors), 300))
    }
}

/// `build · exit 1 · curl: (6) Could not resolve host`
pub(super) fn ended(step: &str, status: std::process::ExitStatus, line: &str) -> String {
    let how = status.code().map_or_else(|| "ended by a signal".to_owned(), |code| format!("exit {code}"));
    parts(&[step, &how, line])
}

pub(super) fn parts(all: &[&str]) -> String {
    all.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" · ")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

pub(super) fn is_error(line: &str) -> bool {
    line.to_ascii_lowercase().contains("error:")
}

fn last_line(text: &str, limit: usize) -> String {
    text.lines().map(|line| plain(line, limit)).rfind(|line| !line.is_empty()).unwrap_or_default()
}

/// The line that says what went wrong, or the last one.
pub(super) fn first_error(text: &str) -> String {
    text.lines().find(|line| is_error(line)).map_or_else(|| last_line(text, DETAIL), |line| plain(line, DETAIL))
}
