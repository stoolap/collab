//! A fake `docker` keeps its containers, networks, volumes and images as files
//! and writes down each command. No real engine is used.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use tauri::Manager;

use super::engine::Engine;
use super::folder::Folder;
use super::{Reason, Trouble, container, engine, image, profile};

/// `KIND/NAME` is a thing that the engine has: its first line is its label.
/// A file under `say` changes an answer.
const FAKE: &str = r#"#!/bin/sh
P=$PATH; PATH=/usr/bin:/bin
D=$(dirname "$0")/state
mkdir -p "$D/container" "$D/network" "$D/volume" "$D/image" "$D/say"
[ "$1" = --host ] && { echo "host $2" >> "$D/hosts"; shift 2; }
echo "$*" >> "$D/log"; echo "$P" > "$D/path"
fail(){ echo "$1" >&2; exit "${2:-1}"; }
say() { [ -f "$D/say/$1" ]; }
[ -f "$D/say/fail-$1" ] && { cat "$D/say/fail-$1" >&2; exit 125; }
[ -f "$D/say/fail-$1-$2" ] && { cat "$D/say/fail-$1-$2" >&2; exit 125; }
[ -f "$D/say/warn-$1" ] && cat "$D/say/warn-$1" >&2
podman() { [ -f "$D/say/podman" ]; }
option() { want=$1; shift; while [ $# -gt 0 ]; do [ "$1" = "$want" ] && { echo "$2"; return; }; shift; done; }
labelled() { for f in "$D/$1"/*; do [ -f "$f" ] || continue; case $2 in "") ;; label=collab.project) [ -s "$f" ] || continue;; *) [ "label=collab.project=$(head -1 "$f")" = "$2" ] || continue;; esac; basename "$f"; done; }
cut_off() { [ -f "$D/exec" ] && kill -9 "-$(cat "$D/exec")" 2>/dev/null; rm -f "$D/exec"; }
case $1 in
--version) podman && echo "podman version 5.7.0" || echo "Docker version 28.0.1, build 1";;
context) cat "$D/say/context" 2>/dev/null || echo "default unix:///var/run/docker.sock";;
info) case "$*" in *SECCOMP*) cat "$D/say/profile" 2>/dev/null || echo "true $D/seccomp"; exit;; esac
  cat "$D/say/info" 2>/dev/null || { podman && echo "false amd64" || echo 'linux x86_64 ["name=seccomp,profile=builtin","name=cgroupns"]'; };;
images) if [ "$2" = --quiet ]; then [ -f "$D/image/$3" ] && echo abcdef; else ls "$D/image" | sed "s|^|$(podman && echo localhost/)|"; fi; exit 0;;
rmi) name=${2#localhost/}; say "used-$name" && fail "Error: image is in use"; rm "$D/image/$name";;
build) for last; do :; done
  tag=$(option --tag "$@"); ls -1A "$last" > "$D/context"; cp -p "$last/collab" "$D/copied"
  echo "STEP 1/3: FROM debian"
  say build-pulls && { echo $$ > "$D/build"; sleep 60; }
  say build-waits && { echo $$ > "$D/build"; sleep 0.2; }
  echo "STEP 2/3: RUN apt-get"
  say build-error && { cat "$D/say/build-error" >&2; say build-later && { sleep 0.2; cat "$D/say/build-later"; }; exit 100; }
  if say build-waits; then
    if podman; then setsid sleep 60 & else sleep 60 & fi
    wait $!; echo "Error: exit status 137" >&2; rm "$D/build"; exit 137
  fi
  touch "$D/image/$tag";;
volume) case $2 in
  ls) labelled volume "$(option --filter "$@")";;
  create) [ -e "$D/volume/$5" ] || option --label "$@" | cut -d= -f2 > "$D/volume/$5"; echo "$5";;
  inspect) head -1 "$D/volume/$5";;
  rm) rm "$D/volume/$3";;
  esac;;
network) case $2 in
  ls) labelled network "$(option --filter "$@")";;
  create) option --label "$@" | cut -d= -f2 > "$D/network/$5"; echo "$5";;
  rm) say stuck-network || rm "$D/network/$3"; echo "$3";;
  esac;;
ps) case "$*" in
  *--quiet*) labelled container "$(option --filter "$@")";;
  *) for f in "$D/container"/*; do [ -f "$f" ] && echo "$(head -1 "$f") $(sed -n 2p "$f")"; done; exit 0;;
  esac;;
inspect) for last; do :; done; f="$D/container/$last"; echo "$(sed -n 2p "$f") $(sed -n 3p "$f") $(sed -n 4p "$f") $(sed -n 5p "$f")";;
run) name=$(option --name "$@"); for last; do :; done
  case "$(option --publish "$@")" in 127.0.0.1::*) port=$(cat "$D/say/port" 2>/dev/null || echo 45678);; *) port=$(option --publish "$@" | cut -d: -f2); say port-taken && { echo "$name" >> "$D/half"; fail "Error: bind: address already in use" 126; };; esac
  for word; do case $word in seccomp=/*) cp "${word#seccomp=}" "$D/strict"; ls -l "${word#seccomp=}" | cut -c1-10 > "$D/mode";; esac; done
  { echo "$(option --label "$@" | cut -d= -f2)"; echo running; echo 0; echo "$(podman && echo localhost/)$last"; for word; do case $word in collab.parts=*) echo "${word#collab.parts=}";; esac; done; } > "$D/container/$name"
  while say wait-run; do sleep .05; done
  echo "$port" > "$D/port"; echo "$name";;
port) echo "127.0.0.1:$(cat "$D/port")";;
exec) [ "$2" = -i ] || { say probe && . "$D/say/probe"; fail "unshare: unshare failed: Operation not permitted"; }
  [ "$(sed -n 2p "$D/container/$3")" = running ] || fail "Error: container $3 is not running"; echo $$ > "$D/exec"; . "$D/say/exec";;
stop) say stop-hangs && sleep 60; while say wait-stop; do sleep .05; done
  sed '2s/.*/exited/;3s/.*/143/' "$D/container/$2" > "$D/next" && mv "$D/next" "$D/container/$2"; cut_off;;
rm) say stuck-container && fail "Error: cannot remove container" 2; for last; do :; done; rm "$D/container/$last"; cut_off; echo "$last";;
logs) echo "Pairing code 123456"; cat "$D/say/logs" >&2 2>/dev/null; exit 0;;
*) fail "unknown $1";;
esac
"#;

const PROJECT: &str = "0123456789abcdef0123456789abcdef";

pub(crate) struct Trial {
    dir: tempfile::TempDir,
}

fn nothing(_: &str) -> Option<OsString> {
    None
}

fn never() -> bool {
    false
}

fn fetch(arch: &str, folder: &Path, _: &dyn Fn() -> bool) -> Result<PathBuf, String> {
    fs::write(folder.join("collab"), arch).unwrap();
    Ok(folder.join("collab"))
}

/// What a test of the app's windows needs of the fake.
#[cfg(target_os = "linux")]
impl Trial {
    /// In the window test's own folder: a command that the app started as it ended can make the trial's folder again.
    pub(crate) fn within(case_dir: &Path) -> Self {
        Self::at("docker", tempfile::tempdir_in(case_dir).unwrap())
    }

    /// The app finds this engine and no other. `relay` is what an `exec` runs, and `port` the container's own.
    pub(crate) fn serve(&self, app: &tauri::AppHandle, relay: &str, port: u16) {
        self.says("exec", relay);
        self.says("port", &port.to_string());
        app.state::<super::Docker>().use_trial(self.dir.path().into(), fetch);
    }

    /// The container ends by itself, and its group's last words are `errors`.
    pub(crate) fn ends(&self, exit: i32, errors: &str) {
        self.says("logs", errors);
        let name = self.has("container").remove(0);
        let file = self.path("state/container").join(name);
        let text = fs::read_to_string(&file).unwrap();
        let mut lines: Vec<_> = text.lines().map(str::to_owned).collect();
        (lines[1], lines[2]) = ("exited".into(), exit.to_string());
        fs::write(file, lines.join("\n")).unwrap();
        self.cut_off();
    }

    /// The connection ends, and its container goes on.
    pub(crate) fn cut_off(&self) {
        let pid: u32 = fs::read_to_string(self.path("state/exec")).unwrap().trim().parse().unwrap();
        fs::remove_file(self.path("state/exec")).unwrap();
        collab::platform::proc::kill_group(pid).unwrap();
    }

    /// The project runs, as after a crash of the app.
    pub(crate) fn left(&self) {
        self.runs();
        let home = collab::platform::paths::collab_home().unwrap();
        super::saved::opened(&home, PROJECT, &self.folder(), None, None).unwrap();
    }

    pub(crate) fn changes(&self) -> Vec<String> {
        changes(&self.log())
    }
}

impl Trial {
    fn new() -> Self {
        Self::named("docker")
    }

    fn named(name: &str) -> Self {
        Self::at(name, tempfile::tempdir().unwrap())
    }

    fn at(name: &str, dir: tempfile::TempDir) -> Self {
        let trial = Self { dir };
        fs::create_dir_all(trial.path("state/say")).unwrap();
        fs::create_dir(trial.path("kite")).unwrap();
        trial.tool(name);
        trial
    }

    fn tool(&self, name: &str) {
        fs::write(self.path(name), FAKE).unwrap();
        fs::set_permissions(self.path(name), fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn podman() -> Self {
        let trial = Self::named("podman");
        trial.says("podman", "");
        let profile = r#"{"defaultAction":"SCMP_ACT_ERRNO","syscalls":[{"names":["read","unshare"],"action":"SCMP_ACT_ALLOW"}]}"#;
        fs::write(trial.path("state/seccomp"), profile).unwrap();
        // SAFETY: nextest runs each test in its own process, and this one has no other thread yet.
        unsafe { std::env::set_var("COLLAB_HOME", trial.path("home")) };
        trial
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub(crate) fn says(&self, name: &str, text: &str) {
        fs::write(self.path("state/say").join(name), text).unwrap();
    }

    pub(crate) fn quiet(&self, name: &str) {
        fs::remove_file(self.path("state/say").join(name)).unwrap();
    }

    fn find(&self) -> Result<Engine, Trouble> {
        engine::find(self.dir.path().as_os_str(), nothing, &never)
    }

    fn engine(&self) -> Engine {
        self.find().unwrap()
    }

    fn folder(&self) -> Folder {
        Folder::picked(&self.path("kite")).unwrap()
    }

    /// The commands since the last look, each by its first words.
    pub(crate) fn log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.path("state/log")).unwrap_or_default();
        let _ = fs::remove_file(self.path("state/log"));
        log.lines().map(str::to_owned).collect()
    }

    pub(crate) fn has(&self, kind: &str) -> Vec<String> {
        let entries = fs::read_dir(self.path("state").join(kind)).into_iter().flatten();
        let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn runs(&self) -> Engine {
        let engine = self.engine();
        container::begin(&engine, PROJECT, &self.folder(), &never).unwrap();
        container::run(&engine, PROJECT, &self.folder(), None, &image::tag(&engine), &never).unwrap();
        engine
    }
}

/// The commands that change something.
fn changes(log: &[String]) -> Vec<String> {
    let first = |line: &String| line.split(' ').take(2).collect::<Vec<_>>().join(" ");
    let words = log.iter().map(first);
    words
        .filter(|words| {
            ["build", "run", "stop", "rm", "rmi", "volume create", "volume rm", "network create", "network rm"].iter().any(|word| words.starts_with(word))
        })
        .collect()
}

#[test]
fn the_engine_is_docker_else_podman_and_answers() {
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(engine::find(empty.path().as_os_str(), nothing, &never).unwrap_err(), Reason::NoEngine.into());

    let trial = Trial::new();
    let found = trial.engine();
    assert!(!found.podman && found.arch == "x86_64" && found.user != "0");
    // Each command after the check names the endpoint that was checked.
    assert_eq!(fs::read_to_string(trial.path("state/hosts")).unwrap(), "host unix:///var/run/docker.sock\n");
    // Docker looks there for its own helpers.
    let path = fs::read_to_string(trial.path("state/path")).unwrap();
    assert!(path.starts_with(trial.dir.path().to_str().unwrap()), "{path}");

    // `docker` can be podman.
    trial.says("podman", "");
    assert!(trial.engine().podman);
    let trial = Trial::podman();
    assert!(trial.engine().podman);
    trial.says("info", "false riscv64\n");
    assert_eq!(trial.find().unwrap_err(), Reason::Build.with("collab has no Linux build for riscv64"));
    trial.says("fail-info", "Error: cannot connect to Podman\n");
    assert_eq!(trial.find().unwrap_err(), Reason::NotRunning.with("Error: cannot connect to Podman"));

    let trial = Trial::new();
    trial.says("info", "  \nerror during connect: x\n");
    assert_eq!(trial.find().unwrap_err().reason, Reason::NotRunning);
    trial.says("fail-info", "Cannot connect to the Docker daemon at unix:///x. Is the docker daemon running?\n");
    assert_eq!(trial.find().unwrap_err(), Reason::NotRunning.with("Cannot connect to the Docker daemon at unix:///x. Is the docker daemon running?"));
}

#[test]
fn rootless_docker_gives_the_folders_user_as_its_root() {
    let trial = Trial::new();
    trial.says("info", r#"linux aarch64 ["name=seccomp,profile=builtin","name=rootless","name=cgroupns"]"#);
    let engine = trial.engine();
    assert_eq!((engine.user.as_str(), engine.group.as_str(), engine.arch), ("0", "0", "aarch64"));
    assert!(image::tag(&engine).ends_with("-0-0"));
}

#[test]
fn an_engine_on_another_computer_gets_no_command() {
    let refused = |trial: &Trial, var: engine::Var| {
        let trouble = engine::find(trial.dir.path().as_os_str(), var, &never).unwrap_err();
        assert_eq!(trouble.reason, Reason::Remote);
        assert_eq!(changes(&trial.log()), Vec::<String>::new());
        trouble.detail
    };
    let host: engine::Var = |name| (name == "DOCKER_HOST").then(|| "ssh://robin@ultra".into());
    assert_eq!(refused(&Trial::new(), host), "DOCKER_HOST");
    let trial = Trial::new();
    let here: engine::Var = |name| (name == "DOCKER_HOST").then(|| "unix:///run/user/1000/docker.sock".into());
    engine::find(trial.dir.path().as_os_str(), here, &never).unwrap();
    assert!(!trial.log().iter().any(|line| line.starts_with("context")));
    assert_eq!(fs::read_to_string(trial.path("state/hosts")).unwrap(), "host unix:///run/user/1000/docker.sock\n");
    let trial = Trial::new();
    for endpoint in ["ssh://robin@ultra", "tcp://127.0.0.1:2375", "npipe:////./pipe/docker_engine"] {
        trial.says("context", &format!("far {endpoint}\n"));
        assert_eq!(refused(&trial, nothing), "far");
    }
    let trial = Trial::podman();
    assert_eq!(refused(&trial, |name| (name == "CONTAINER_HOST").then(|| "unix:///run/podman.sock".into())), "CONTAINER_HOST");
    assert_eq!(refused(&trial, |name| (name == "CONTAINER_CONNECTION").then(|| "far".into())), "CONTAINER_CONNECTION");
    trial.says("info", "true amd64\n");
    assert_eq!(refused(&trial, nothing), "podman remote");
}

#[test]
fn the_image_is_built_once_from_two_files() {
    for trial in [Trial::new(), Trial::podman()] {
        let engine = trial.engine();
        let old = format!("collab-desktop:0.8.0-{}-{}", engine.user, engine.group);
        let old_trial = format!("collab-desktop:0.9.0-trial-x86_64-ba7816bf-{}-{}", engine.user, engine.group);
        fs::create_dir_all(trial.path("state/image")).unwrap();
        for name in [&old, &old_trial, "collab-desktop:0.8.0-77-77", "kite:latest"] {
            fs::write(trial.path("state/image").join(name), "").unwrap();
        }
        trial.log();
        let lines = Mutex::new(Vec::new());
        image::Image::release(&engine, fetch).ready(&engine, &|line| lines.lock().unwrap().push(line), &never).unwrap();
        assert_eq!(*lines.lock().unwrap(), ["", "STEP 1/3: FROM debian", "STEP 2/3: RUN apt-get"]);
        let context = fs::read_to_string(trial.path("state/context")).unwrap();
        let mut files: Vec<_> = context.lines().collect();
        files.sort_unstable();
        assert_eq!(files, ["Dockerfile", "collab"]);
        assert_eq!(fs::read_to_string(trial.path("state/copied")).unwrap(), "x86_64");
        let log = trial.log();
        let build = log.iter().find(|line| line.starts_with("build")).unwrap();
        let expected = format!("build --tag {} --label collab.image=1 --build-arg UID={} --build-arg GID={} ", image::tag(&engine), engine.user, engine.group);
        let folder = PathBuf::from(build.strip_prefix(&expected).unwrap());
        assert!(!folder.exists(), "the build's folder stayed");
        let mut left = vec![image::tag(&engine), "collab-desktop:0.8.0-77-77".into(), "kite:latest".into()];
        left.sort();
        assert_eq!(trial.has("image"), left);

        image::Image::release(&engine, |_, _, _| panic!("no binary is needed")).ready(&engine, &|_| panic!("nothing is built"), &never).unwrap();
        assert_eq!(changes(&trial.log()), Vec::<String>::new());
    }
}

#[cfg(feature = "trial-docker-cli")]
#[test]
fn a_trial_image_uses_the_packaged_cli_for_the_engine_and_names_its_bytes() {
    let trial = Trial::new();
    let resources = trial.path("Resources");
    let binaries = resources.join("docker-cli");
    fs::create_dir_all(&binaries).unwrap();
    let resources = resources.canonicalize().unwrap();
    for (arch, hash) in [("x86_64", "ba7816bf"), ("aarch64", "cb8379ac")] {
        trial.says("info", &format!(r#"linux {arch} ["name=seccomp,profile=builtin","name=cgroupns"]"#));
        let engine = trial.engine();
        let missing = image::Image::trial(&engine, &resources).err().unwrap();
        assert_eq!(missing, Reason::Build.with(format!("This trial package has no readable Linux collab for {arch}.")));
        assert!(changes(&trial.log()).is_empty());

        let cli = binaries.join(format!("collab-{arch}"));
        let payload = if arch == "x86_64" { b"abc" } else { b"def" };
        let outside = trial.path("outside");
        fs::write(&outside, payload).unwrap();
        std::os::unix::fs::symlink(outside, &cli).unwrap();
        assert_eq!(image::Image::trial(&engine, &resources).err(), Some(missing));
        fs::remove_file(&cli).unwrap();
        fs::write(&cli, payload).unwrap();
        let image = image::Image::trial(&engine, &resources).unwrap();
        assert!(image.tag.ends_with(&format!("-trial-{arch}-{hash}-{}-{}", engine.user, engine.group)));
        assert_ne!(image.tag, image::tag(&engine));
        fs::write(&cli, b"new").unwrap();
        assert_ne!(image.tag, image::Image::trial(&engine, &resources).unwrap().tag);
        let lines = Mutex::new(Vec::new());
        fs::create_dir_all(trial.path("state/image")).unwrap();
        fs::write(trial.path("state/image").join(image::tag(&engine)), "").unwrap();
        image.ready(&engine, &|line| lines.lock().unwrap().push(line), &never).unwrap();
        assert_eq!(lines.lock().unwrap()[0], format!("Trial build with local collab ({hash})."));
        assert_eq!(fs::read(trial.path("state/copied")).unwrap(), payload);
        assert_eq!(fs::metadata(trial.path("state/copied")).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(trial.has("image"), [image.tag]);
        trial.log();
    }
}

#[test]
fn a_failed_build_says_where_and_why() {
    let trial = Trial::new();
    let engine = trial.engine();
    trial.log();
    let failed: image::Fetch = |_, _, _| Err("the signature of SHA256SUMS is wrong".into());
    assert_eq!(
        image::Image::release(&engine, failed).ready(&engine, &|_| (), &never),
        Err(Reason::Build.with("collab · the signature of SHA256SUMS is wrong"))
    );
    assert_eq!(changes(&trial.log()), Vec::<String>::new(), "a build started without a checked binary");
    let image = image::Image::release(&engine, fetch);
    trial.says("build-error", "curl: (6) Could not resolve host\n");
    assert_eq!(image.ready(&engine, &|_| (), &never), Err(Reason::Build.with("build · exit 100 · curl: (6) Could not resolve host")));
    trial.says("build-error", "Get:4 libgpg-error0\nError: building at STEP 2\nlater\n");
    assert_eq!(image.ready(&engine, &|_| (), &never), Err(Reason::Build.with("build · exit 100 · Error: building at STEP 2")));

    // No line names an error: the last one of stderr, also when stdout is read after it.
    trial.says("build-later", "STEP 3/3: COPY collab\n");
    trial.says("build-error", "Get:4 libgpg-error0\ncurl: (6) Could not resolve host\n");
    assert_eq!(image.ready(&engine, &|_| (), &never), Err(Reason::Build.with("build · exit 100 · curl: (6) Could not resolve host")));
    trial.says("build-error", "");
    assert_eq!(image.ready(&engine, &|_| (), &never), Err(Reason::Build.with("build · exit 100 · STEP 3/3: COPY collab")));
}

#[test]
fn a_cancel_ends_the_build() {
    // Podman ends by itself after its step was killed, also when the step's line
    // comes after the cancel. While it pulls, it is killed, as Docker's client is.
    // Then the person hears of a container that came with the build, or that podman does not answer.
    let nothing: fn(&Trial) = |_| ();
    let leaves: fn(&Trial) = |trial| fs::write(trial.path("state/container/left"), "").unwrap();
    let silent: fn(&Trial) = |trial| trial.says("fail-ps", "Error: no answer\n");
    for (trial, phase, before_the_kill, cleans, warns) in [
        (Trial::podman(), "build-waits", nothing, true, false),
        (Trial::podman(), "build-pulls", nothing, false, false),
        (Trial::podman(), "build-pulls", leaves, false, true),
        (Trial::podman(), "build-pulls", silent, false, true),
        (Trial::new(), "build-waits", leaves, false, false),
    ] {
        let engine = trial.engine();
        fs::write(trial.path("state/container/other"), "").unwrap();
        if engine.podman && cfg!(not(target_os = "linux")) {
            continue; // There podman is a remote client, which is refused.
        }
        trial.says(phase, "");
        let stop = AtomicBool::new(false);
        let mark = trial.path("state/build");
        let built = std::thread::scope(|scope| {
            scope.spawn(|| {
                let end = Instant::now() + Duration::from_secs(10);
                while !mark.exists() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(10));
                }
                before_the_kill(&trial);
                stop.store(true, Ordering::Release);
            });
            image::Image::release(&engine, fetch).ready(&engine, &|_| (), &|| stop.load(Ordering::Acquire))
        });
        let left = Reason::Build.with("The build was ended by force. `podman ps --all --external` shows a container if one is left.");
        assert_eq!(built, Err(if warns { left } else { Reason::Cancelled.into() }));
        assert_eq!(!mark.exists(), cleans);
        assert_eq!(trial.has("image"), Vec::<String>::new());
    }
}

/// The wait for the step's line is over at once here, so no timing decides.
#[cfg(target_os = "linux")]
#[test]
fn a_cancel_at_its_limit_still_sees_podmans_first_step() {
    let trial = Trial::podman();
    let engine = trial.engine();
    let (send, lines) = std::sync::mpsc::channel();
    send.send((image::Source::Output, "STEP 2/3: RUN apt-get".to_owned())).unwrap();
    let mut command = std::process::Command::new("sh");
    command.args(["-c", "setsid sleep 60 & wait; touch cleaned"]).current_dir(trial.dir.path());
    let mut build = collab::platform::proc::spawn_group(&mut command).unwrap();
    assert!(!image::cancel(&engine, &mut build, &lines, false, Duration::ZERO));
    assert!(trial.path("cleaned").exists(), "podman was killed");
}

#[test]
fn a_container_starts_with_its_network_and_leaves_both_at_its_stop() {
    let trial = Trial::podman();
    let engine = trial.runs();
    let (folder, name) = (trial.folder(), trial.folder().docker_name());
    assert_eq!(changes(&trial.log()), ["volume create", "network create", "run --detach"]);
    let found = container::find(&engine, PROJECT, &never).unwrap().unwrap();
    assert!(found.running && found.image == image::tag(&engine) && found.id == name);
    assert_eq!(container::port(&engine, &found.id, &never), Ok(45678));
    assert_eq!(container::states(&engine, &never).unwrap(), [(PROJECT.to_owned(), true)].into());
    assert_eq!(container::kept(&engine, &folder, &never), Ok(Some(PROJECT.into())));

    trial.says("warn-network", "WARN: netavark: permission denied\n");
    container::stop(&engine, PROJECT, &never).unwrap();
    assert_eq!((trial.has("container").len(), trial.has("network").len(), trial.has("volume")), (0, 0, vec![name.clone()]));
    // A repeated one finds nothing to do.
    trial.log();
    container::stop(&engine, PROJECT, &never).unwrap();
    assert_eq!(changes(&trial.log()), Vec::<String>::new());
    assert_eq!(container::find(&engine, PROJECT, &never), Ok(None));
    container::delete_volume(&engine, PROJECT, &never).unwrap();
    assert_eq!(container::is_here(&engine, PROJECT, &never), Ok(false));
}

/// `volume create` says yes to a name that is there, and changes nothing.
#[test]
fn no_container_gets_a_volume_that_is_not_the_projects() {
    let trial = Trial::new();
    let (engine, folder) = (trial.engine(), trial.folder());
    let name = folder.docker_name();
    let refused = Reason::Run.with(format!("volume · {name} is not this project’s"));
    let other = format!("{}\n", "f".repeat(32));
    for label in ["", "another tool\n", &other] {
        fs::create_dir_all(trial.path("state/volume")).unwrap();
        fs::write(trial.path("state/volume").join(&name), label).unwrap();
        trial.log();
        assert_eq!(container::begin(&engine, PROJECT, &folder, &never), Err(refused.clone()));
        assert_eq!(container::run(&engine, PROJECT, &folder, None, &image::tag(&engine), &never), Err(refused.clone()));
        let kept = if label == other { Ok(Some("f".repeat(32))) } else { Err(refused.clone()) };
        assert_eq!(container::kept(&engine, &folder, &never), kept);
        container::delete_volume(&engine, PROJECT, &never).unwrap();
        assert_eq!(changes(&trial.log()), ["volume create"]);
        assert_eq!(fs::read_to_string(trial.path("state/volume").join(&name)).unwrap(), label);
    }
}

/// In a new namespace a program takes the repository's protection away.
#[test]
fn no_container_starts_without_a_profile_that_closes_namespaces() {
    let run = |trial: &Trial| trial.log().into_iter().find(|line| line.starts_with("run"));
    let trial = Trial::new();
    trial.runs();
    assert!(run(&trial).unwrap().contains(" --security-opt seccomp=builtin "));

    let trial = Trial::podman();
    let engine = trial.runs();
    let line = run(&trial).unwrap();
    assert!(line.contains(&format!(" --security-opt seccomp={}/desktop-seccomp-", trial.path("home").display())), "{line}");
    assert_eq!(fs::read_dir(trial.path("home")).unwrap().count(), 0, "its file stayed");
    assert_eq!(fs::read_to_string(trial.path("state/mode")).unwrap(), "-rw-------\n");
    let strict = fs::read_to_string(trial.path("state/strict")).unwrap();
    assert!(strict.contains("\"read\"") && !strict.contains("unshare"), "{strict}");
    let other = trial.path("state/other");
    fs::write(&other, "{}").unwrap();
    for (answer, detail) in [
        ("false /etc/seccomp.json", "podman has no seccomp profile"),
        ("true ", "podman has no seccomp profile"),
        ("true /nowhere/seccomp.json", "/nowhere/seccomp.json · No such file"),
        (&format!("true {}", other.display()), "allows calls that it does not name"),
    ] {
        trial.says("profile", answer);
        let refused = container::run(&engine, PROJECT, &trial.folder(), None, &image::tag(&engine), &never).unwrap_err();
        assert!(refused.reason == Reason::Unprotected && refused.detail.contains(detail), "{refused:?}");
        assert_eq!((changes(&trial.log()), trial.has("container").len()), (Vec::<String>::new(), 1), "the old container was touched");
    }
}

#[test]
fn only_a_container_that_refuses_a_namespace_is_protected() {
    let trial = Trial::new();
    let engine = trial.runs();
    trial.log();
    let check = || profile::check(&engine, "kite", &never);
    assert_eq!(check(), Ok(()));
    assert_eq!(trial.log(), ["exec kite /usr/bin/unshare -U /usr/bin/true"]);
    for (answer, detail) in [
        ("exit 0", "user namespaces are open"),
        ("fail 'Error: container kite is not running'", "not checked · exit 1 · Error: container kite is not running"),
        ("fail 'exec: unshare: not found' 127", "not checked · exit 127 · exec: unshare: not found"),
        ("kill -9 $$", "not checked · ended by a signal"),
    ] {
        trial.says("probe", answer);
        assert_eq!(check(), Err(Reason::Unprotected.with(detail)));
    }
}

#[test]
fn what_a_stop_leaves_shows_with_its_reason() {
    let trial = Trial::new();
    let engine = trial.runs();
    trial.says("stuck-container", "");
    assert_eq!(container::stop(&engine, PROJECT, &never), Err(Reason::Stop.with("rm · exit 2 · Error: cannot remove container")));
    let trial = Trial::new();
    let engine = trial.runs();
    trial.says("stuck-network", "");
    assert_eq!(container::stop(&engine, PROJECT, &never), Err(Reason::Stop.with("the network is still there")));
    assert_eq!(trial.has("container").len(), 0);
}

#[test]
fn a_failed_start_leaves_no_container_and_no_network() {
    let trial = Trial::new();
    let (engine, folder) = (trial.engine(), trial.folder());
    container::begin(&engine, PROJECT, &folder, &never).unwrap();
    trial.says("fail-network-create", "Error: no address is free\n");
    let refused = container::run(&engine, PROJECT, &folder, None, &image::tag(&engine), &never);
    assert_eq!(refused, Err(Reason::Run.with("network · exit 125 · Error: no address is free")));
    assert!(!trial.log().iter().any(|line| line.starts_with("run")));
    trial.quiet("fail-network-create");
    trial.says("fail-run", "Error: no space left\n");
    assert_eq!(container::run(&engine, PROJECT, &folder, None, &image::tag(&engine), &never), Err(Reason::Run.with("run · exit 125 · Error: no space left")));
    assert_eq!((trial.has("container").len(), trial.has("network").len()), (0, 0));
}

#[test]
fn a_saved_port_that_another_program_has_gives_way() {
    let trial = Trial::new();
    let (engine, folder) = (trial.engine(), trial.folder());
    container::begin(&engine, PROJECT, &folder, &never).unwrap();
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let published = |trial: &Trial| {
        let log = trial.log();
        let ports =
            log.iter().filter(|line| line.starts_with("run")).map(|line| line.split_once("--publish ").unwrap().1.split(' ').next().unwrap().to_owned());
        ports.collect::<Vec<_>>()
    };
    container::run(&engine, PROJECT, &folder, Some(port), &image::tag(&engine), &never).unwrap();
    assert_eq!(published(&trial), ["127.0.0.1::18377"]);
    drop(taken);
    container::run(&engine, PROJECT, &folder, Some(port), &image::tag(&engine), &never).unwrap();
    assert_eq!(published(&trial), [format!("127.0.0.1:{port}:18377")]);
    // The engine can still refuse it.
    trial.says("port-taken", "");
    container::run(&engine, PROJECT, &folder, Some(port), &image::tag(&engine), &never).unwrap();
    assert_eq!(published(&trial), [format!("127.0.0.1:{port}:18377"), "127.0.0.1::18377".into()]);
    assert_eq!((trial.has("container").len(), trial.has("network").len()), (1, 1));
}

#[test]
fn only_the_last_line_of_a_groups_errors_is_read() {
    let trial = Trial::new();
    let engine = trial.runs();
    trial.says("logs", &format!("one\n\u{1b}[31m{}\n\n", "x".repeat(400)));
    let line = engine.last_error(&trial.folder().docker_name()).unwrap();
    assert_eq!(line, format!("[31m{}", "x".repeat(296)));
    trial.quiet("logs");
    assert_eq!(engine.last_error(&trial.folder().docker_name()).unwrap(), "", "the pairing code was read");
}
