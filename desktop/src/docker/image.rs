//! The image of this version, built on the person's computer from the app's
//! own Dockerfile and the release's Linux `collab`, whose signature the app checks.

use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::DirBuilderExt;
#[cfg(feature = "trial-docker-cli")]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

use collab::platform::proc;
use collab::text::plain;
use collab::update;

use super::engine::{Engine, ended, is_error};
use super::{Reason, Trouble};

const DOCKERFILE: &str = include_str!("../../../docker/Dockerfile");
const NAME: &str = "collab-desktop";
const LINE_BYTES: u64 = 64 << 10;
const LINE_CHARS: usize = 200;
/// How long podman has to clean up after a cancel.
const CLEAN_UP: Duration = Duration::from_secs(30);
/// How long a cancel waits for the line of podman's first step.
const STEP_LINE: Duration = Duration::from_secs(1);
/// How long podman has to say which containers are there after it was killed.
const LOOK_AFTER: Duration = Duration::from_secs(3);

/// Puts the Linux collab of this version for an architecture into a folder.
#[cfg(any(test, not(feature = "trial-docker-cli")))]
pub(super) type Fetch = fn(&str, &Path, &dyn Fn() -> bool) -> Result<PathBuf, String>;

#[cfg(not(feature = "trial-docker-cli"))]
pub(super) fn release(arch: &str, folder: &Path, stopped: &dyn Fn() -> bool) -> Result<PathBuf, String> {
    update::linux_binary(update::current(), arch, folder, stopped)
}

/// Another user of the same engine has another image: the ids in it are this user's.
#[cfg(any(test, not(feature = "trial-docker-cli")))]
pub(super) fn tag(engine: &Engine) -> String {
    format!("{NAME}:{}{}", update::shown(update::current()), user_part(engine))
}

fn user_part(engine: &Engine) -> String {
    format!("-{}-{}", engine.user, engine.group)
}

/// Podman writes its own name before the one of a local image.
pub(super) fn plain_tag(image: &str) -> &str {
    image.strip_prefix("localhost/").unwrap_or(image)
}

pub(super) struct Image {
    pub(super) tag: String,
    binary: Binary,
}

enum Binary {
    #[cfg(any(test, not(feature = "trial-docker-cli")))]
    Release(Fetch),
    #[cfg(feature = "trial-docker-cli")]
    Trial { bytes: Vec<u8>, hash: String },
}

impl Image {
    #[cfg(any(test, not(feature = "trial-docker-cli")))]
    pub(super) fn release(engine: &Engine, fetch: Fetch) -> Self {
        Self { tag: tag(engine), binary: Binary::Release(fetch) }
    }

    #[cfg(feature = "trial-docker-cli")]
    pub(super) fn bundled(engine: &Engine) -> Result<Self, Trouble> {
        let exe = std::env::current_exe().and_then(fs::canonicalize).map_err(|error| Reason::Build.with(error.to_string()))?;
        let bin = exe.parent().ok_or(Reason::Build)?;
        #[cfg(target_os = "macos")]
        let resources = bin.parent().ok_or(Reason::Build)?.join("Resources");
        #[cfg(not(target_os = "macos"))]
        let resources = bin.join("resources");
        Self::trial(engine, &resources)
    }

    #[cfg(feature = "trial-docker-cli")]
    pub(super) fn trial(engine: &Engine, resources: &Path) -> Result<Self, Trouble> {
        use sha2::{Digest, Sha256};
        let arch = engine.arch;
        let path = resources.join("docker-cli").join(format!("collab-{arch}"));
        let unavailable = || Reason::Build.with(format!("This trial package has no readable Linux collab for {arch}."));
        if !path.canonicalize().is_ok_and(|actual| actual == path) || !path.is_file() {
            return Err(unavailable());
        }
        let bytes = fs::read(path).map_err(|_| unavailable())?;
        let hash = format!("{:x}", Sha256::digest(&bytes))[..8].to_owned();
        let tag = format!("{NAME}:{}-trial-{arch}-{hash}{}", update::shown(update::current()), user_part(engine));
        Ok(Self { tag, binary: Binary::Trial { bytes, hash } })
    }

    /// Builds the image when the engine has none of this version. `line` gets what the build says.
    pub(super) fn ready(&self, engine: &Engine, line: &dyn Fn(String), stopped: &dyn Fn() -> bool) -> Result<(), Trouble> {
        if !engine.ask(Reason::Build, &["images", "--quiet", &self.tag], stopped)?.is_empty() {
            return Ok(());
        }
        line(match &self.binary {
            #[cfg(any(test, not(feature = "trial-docker-cli")))]
            Binary::Release(_) => String::new(),
            #[cfg(feature = "trial-docker-cli")]
            Binary::Trial { hash, .. } => format!("Trial build with local collab ({hash})."),
        });
        let failed = |error: io::Error| Reason::Build.with(error.to_string());
        let folder = Context::new().map_err(failed)?;
        fs::write(folder.0.join("Dockerfile"), DOCKERFILE).map_err(failed)?;
        let fetched = match &self.binary {
            #[cfg(any(test, not(feature = "trial-docker-cli")))]
            Binary::Release(fetch) => fetch(engine.arch, &folder.0, stopped).map(|_| ()),
            #[cfg(feature = "trial-docker-cli")]
            Binary::Trial { bytes, .. } => {
                let cli = folder.0.join("collab");
                fs::write(&cli, bytes).and_then(|()| fs::set_permissions(cli, fs::Permissions::from_mode(0o755))).map_err(|error| error.to_string())
            }
        };
        if stopped() {
            return Err(Reason::Cancelled.into());
        }
        fetched.map_err(|error| Reason::Build.with(format!("collab · {}", plain(&error, LINE_CHARS))))?;
        build(engine, &self.tag, &folder.0, line, stopped)?;
        remove_older(engine, &self.tag, stopped);
        Ok(())
    }
}

/// The build's folder: the engine gets no other file.
struct Context(PathBuf);

impl Context {
    fn new() -> io::Result<Self> {
        let folder = std::env::temp_dir().join(format!("collab-image-{}", crate::ssh::random_name()?));
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("Could not remove {}: {error}", self.0.display());
        }
    }
}

fn build(engine: &Engine, tag: &str, folder: &Path, line: &dyn Fn(String), stopped: &dyn Fn() -> bool) -> Result<(), Trouble> {
    let failed = |error: io::Error| Reason::Build.with(error.to_string());
    let before = if engine.podman { containers(engine, stopped)? } else { HashSet::new() };
    let mut command = engine.command();
    command.args(["build", "--tag", tag, "--label", "collab.image=1"]);
    command.args(["--build-arg", &format!("UID={}", engine.user), "--build-arg", &format!("GID={}", engine.group)]).arg(folder);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = proc::spawn_group(&mut command).map_err(failed)?;
    let lines = lines(&mut child);
    let mut works = false;
    // The outputs are read side by side: which line comes last says nothing.
    let (mut error, mut last_error, mut last_output) = (None, None, None);
    let status = loop {
        if stopped() {
            let forced = cancel(engine, &mut child, &lines, works, STEP_LINE);
            let end = Instant::now() + LOOK_AFTER;
            // No answer counts as a container that is left.
            if forced && !containers(engine, &|| Instant::now() >= end).is_ok_and(|now| now.is_subset(&before)) {
                return Err(Reason::Build.with("The build was ended by force. `podman ps --all --external` shows a container if one is left."));
            }
            return Err(Reason::Cancelled.into());
        }
        match lines.recv_timeout(Duration::from_millis(50)) {
            Ok((from, text)) => {
                works |= first_step(&text);
                if error.is_none() && is_error(&text) {
                    error = Some(text.clone());
                }
                let last = match from {
                    Source::Output => &mut last_output,
                    Source::Errors => &mut last_error,
                };
                *last = Some(text.clone());
                line(text);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break child.wait(),
        }
    };
    if proc::group_left(child.id()) {
        let _ = proc::kill_group(child.id());
    }
    proc::ended(child.id());
    let status = status.map_err(failed)?;
    if status.success() {
        return Ok(());
    }
    let why = error.or(last_error).or(last_output).unwrap_or_default();
    Err(Reason::Build.with(ended("build", status, &why)))
}

/// After the base image podman has a container for its steps.
fn first_step(line: &str) -> bool {
    line.starts_with("STEP 2")
}

/// Docker's engine stops a build whose client ended. Podman is the builder
/// itself: killed, it leaves a container that nothing names. So only the step
/// that runs is killed, and podman removes its container. Before the first step
/// it can be killed, but that step's line can still be on its way: `step_line`
/// is how long it has. Returns whether podman was killed.
pub(super) fn cancel(engine: &Engine, child: &mut Child, lines: &Receiver<(Source, String)>, mut works: bool, step_line: Duration) -> bool {
    let asked = Instant::now();
    let mut forced = false;
    while engine.podman && child.try_wait().is_ok_and(|status| status.is_none()) {
        // The limit counts only after the lines that are here.
        while let Ok((_, text)) = lines.try_recv() {
            works |= first_step(&text);
        }
        if asked.elapsed() >= if works { CLEAN_UP } else { step_line } {
            forced = true;
            break;
        }
        // A step can end by itself, and then the next one starts.
        #[cfg(target_os = "linux")]
        if works {
            proc::kill_sessions_below(child.id());
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = proc::kill_group(child.id());
    let _ = child.wait();
    proc::ended(child.id());
    forced
}

/// The ids of podman's containers, also of those that its builds made.
fn containers(engine: &Engine, stopped: &dyn Fn() -> bool) -> Result<HashSet<String>, Trouble> {
    let ids = engine.ask(Reason::Build, &["ps", "--all", "--external", "--quiet"], stopped)?;
    Ok(ids.lines().map(str::to_owned).collect())
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Output,
    Errors,
}

/// The lines of both outputs as they come. The channel closes when both ended.
fn lines(child: &mut Child) -> Receiver<(Source, String)> {
    let (send, lines) = channel();
    let output = child.stdout.take().map(|output| (Source::Output, Box::new(output) as Box<dyn Read + Send>));
    let errors = child.stderr.take().map(|errors| (Source::Errors, Box::new(errors) as Box<dyn Read + Send>));
    for (from, output) in [output, errors].into_iter().flatten() {
        let send = send.clone();
        thread::spawn(move || {
            let (mut output, mut line) = (BufReader::new(output), Vec::new());
            while let Ok(1..) = output.by_ref().take(LINE_BYTES).read_until(b'\n', &mut line) {
                // A progress bar draws over itself.
                let text = String::from_utf8_lossy(&line);
                let text = plain(text.trim_end().rsplit('\r').next().unwrap_or_default(), LINE_CHARS);
                line.clear();
                if !text.is_empty() && send.send((from, text)).is_err() {
                    return;
                }
            }
        });
    }
    lines
}

/// This user's images of other versions. One that a container uses stays: the engine refuses it.
fn remove_older(engine: &Engine, tag: &str, stopped: &dyn Fn() -> bool) {
    let args = ["images", "--filter", "label=collab.image=1", "--format", "{{.Repository}}:{{.Tag}}"];
    let Ok(images) = engine.ask(Reason::Build, &args, stopped) else { return };
    for image in images.lines().map(str::trim) {
        let own = plain_tag(image);
        if own != tag && own.starts_with(&format!("{NAME}:")) && own.ends_with(&user_part(engine)) {
            let _ = engine.ask(Reason::Build, &["rmi", image], stopped);
        }
    }
}
