//! A fake `ssh` says and asks what the real one does. A private `sshd` on
//! loopback with throwaway keys carries the real one. No real password and
//! no file of the person is used.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::sync::mpsc::{Receiver, Sender, channel};

use collab::platform::paths::Paths;

use super::*;
use crate::lifecycle::unit_tests::build_cli;

const WAIT: Duration = Duration::from_secs(20);

#[track_caller]
fn until(mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + WAIT;
    while !ready() {
        assert!(Instant::now() < end, "the expected state did not come");
        thread::sleep(Duration::from_millis(20));
    }
}

fn script(path: &Path, text: &str) {
    fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// The command lines of all processes.
fn processes() -> String {
    String::from_utf8_lossy(&Command::new("ps").args(["-axww", "-o", "args="]).output().unwrap().stdout).into_owned()
}

fn files(dir: &Path, found: &mut Vec<u8>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let kind = fs::symlink_metadata(&path).unwrap();
        if kind.is_dir() {
            files(&path, found);
        } else if kind.is_file() {
            found.extend(fs::read(&path).unwrap());
        }
    }
}

fn holds(dir: &Path, secret: &str) -> bool {
    let mut all = Vec::new();
    files(dir, &mut all);
    all.windows(secret.len()).any(|part| part == secret.as_bytes())
}

struct Trial {
    dir: tempfile::TempDir,
}

impl Trial {
    fn new() -> Self {
        let trial = Self { dir: tempfile::tempdir().unwrap() };
        fs::create_dir(trial.path("app")).unwrap();
        fs::set_permissions(trial.path("app"), fs::Permissions::from_mode(0o700)).unwrap();
        trial
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn hosts(&self) -> Hosts {
        // The CLI has the same helper as the app, and the test's program has none.
        Hosts::with(self.path("ssh"), self.path("app"), self.path("cli"))
    }
}

/// A fake `ssh` that goes by its host.
fn fake() -> Trial {
    let trial = Trial::new();
    let dir = trial.dir.path().display();
    script(
        &trial.path("ssh"),
        &format!(
            r#"for word; do host=$last; last=$word; done
echo "$@" >> "{dir}/args"; env >> "{dir}/env"
end() {{ echo "$2" >&2; exit "$1"; }}
case $host in
unknown) end 255 "ssh: Could not resolve hostname unknown: Name or service not known";;
refused) end 255 "ssh: connect to host refused port 22: Connection refused";;
slow) end 255 "ssh: connect to host slow port 22: Operation timed out";;
away) end 255 "ssh: connect to host away port 22: No route to host";;
denied) end 255 "robin@denied: Permission denied (publickey,password).";;
changed) end 255 "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @
Host key verification failed.";;
untrusted) end 255 "Host key verification failed.";;
other) end 255 "kex_exchange_identification: Connection closed by remote host";;
none) echo "Welcome"; exit 127;;
old) end 1 "usage: collab web";;
newer) echo '{{"v":2,"collab":"3.0.0"}}'; read -r _;;
noise) while echo "a line that is not collab's"; do :; done;;
long) head -c 200000 /dev/zero | tr '\0' x; read -r _;;
says) echo '{{"v":1,"collab":"0.9.0"}}'; read -r _; echo '{{"error":"listen","text":"No room."}}'; read -r _;;
ends) echo '{{"v":1,"collab":"0.9.0"}}'; read -r _; exit 255;;
asks) echo $$ > "{dir}/pid"
  for _ in 1 2 3; do
    answer=$("$SSH_ASKPASS" "robin@asks's password: ")
    [ "$(printf %s "$answer" | cksum)" = "$(cat "{dir}/right")" ] && {{ echo '{{"v":1,"collab":"0.9.0"}}'; read -r _; exit 255; }}
    echo "Permission denied, please try again." >&2
  done
  end 255 "robin@asks: Permission denied (publickey,password).";;
esac"#
        ),
    );
    trial
}

fn connect(hosts: &Hosts, host: &str) -> Result<Connection, Failure> {
    hosts.connect(&Host::parse(host).unwrap(), &Ports::default(), &hosts.attempt(), |_| panic!("no question was expected"))
}

fn failure(hosts: &Hosts, host: &str) -> Failure {
    connect(hosts, host).err().expect("no connection was expected")
}

#[test]
fn each_end_of_ssh_has_its_own_text() {
    let trial = fake();
    let hosts = trial.hosts();
    let mut texts = Vec::new();
    for (host, expected) in [
        ("unknown", Failure::Unknown),
        ("refused", Failure::ConnectionRefused),
        ("slow", Failure::TimedOut),
        ("away", Failure::Unreachable),
        ("denied", Failure::PermissionDenied),
        ("changed", Failure::HostKeyChanged),
        ("untrusted", Failure::NotTrusted),
        ("other", Failure::Ssh("kex_exchange_identification: Connection closed by remote host".into())),
        ("none", Failure::NotFound),
        ("old", Failure::TooOld),
        ("newer", Failure::OtherVersion("3.0.0".into())),
        ("noise", Failure::Answer),
        ("long", Failure::Answer),
        ("says", Failure::Refused("No room.".into())),
        ("ends", Failure::Lost),
    ] {
        let got = failure(&hosts, host);
        assert_eq!(got, expected, "{host}");
        let (text, detail) = got.text(host).unwrap();
        assert!(text.contains(host), "{text}");
        let foreign = match got {
            Failure::Ssh(foreign) | Failure::Refused(foreign) => foreign,
            _ => String::new(),
        };
        assert_eq!(detail, foreign);
        assert!(foreign.is_empty() || !text.contains(&foreign), "{text}");
        texts.push((text, detail));
    }
    texts.extend([Failure::ForwardRefused, Failure::NoGroup].map(|failure| failure.text("ultra").unwrap()));
    texts.sort_unstable();
    let all = texts.len();
    texts.dedup();
    // `noise` and `long` differ by the host's name.
    assert_eq!(texts.len(), all);
    assert!(Failure::Cancelled.text("ultra").is_none());

    let args = fs::read_to_string(trial.path("args")).unwrap();
    assert!(!args.contains("StrictHostKeyChecking"));
    for line in args.lines() {
        let (options, command) = line.split_once(" -- ").unwrap();
        assert!(options.starts_with("-T -a -x -L 127.0.0.1:") && command.ends_with(REMOTE), "{line}");
        assert!(OPTIONS.iter().all(|option| options.contains(&format!(" -o {option}"))), "{line}");
    }
    assert!(!REMOTE[7..REMOTE.len() - 1].contains(['\'', '\\']), "fish reads the text in another way");
    until(|| !processes().contains(&trial.path("ssh").display().to_string()));
}

#[test]
fn a_refused_host_starts_nothing() {
    let trial = fake();
    for host in ["-oProxyCommand=touch /tmp/x", "ul tra", "ul\ntra", "ultra;id"] {
        assert!(Host::parse(host).is_err());
    }
    assert!(!trial.path("args").exists());
}

/// Sends each question to the test, which answers it.
fn asked() -> (impl Fn(Prompt) + Send + Sync + 'static, Receiver<Prompt>) {
    let (send, prompts) = channel();
    (move |prompt| _ = send.send(prompt), prompts)
}

fn secret(prompts: &Receiver<Prompt>, text: &str) -> SecretAnswer {
    match prompts.recv_timeout(WAIT).unwrap() {
        Prompt::Secret { text: got, answer } => {
            assert!(got.contains(text), "{got}");
            answer
        }
        Prompt::YesNo { text, .. } => panic!("{text}"),
    }
}

fn yes_no(prompts: &Receiver<Prompt>, text: &str) -> YesNoAnswer {
    match prompts.recv_timeout(WAIT).unwrap() {
        Prompt::YesNo { text: got, answer } => {
            assert!(got.contains(text), "{got}");
            answer
        }
        Prompt::Secret { text, .. } => panic!("{text}"),
    }
}

/// `cksum` of `secret`, so that the secret itself is in no file.
fn right(trial: &Trial, secret: &str) {
    let mut sum = Command::new("cksum").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    sum.stdin.take().unwrap().write_all(secret.as_bytes()).unwrap();
    fs::write(trial.path("right"), sum.wait_with_output().unwrap().stdout).unwrap();
}

#[test]
fn only_this_ssh_asks_and_the_answer_goes_nowhere_else() {
    let trial = fake();
    symlink(build_cli(), trial.path("cli")).unwrap();
    let secret_text = "fake-7f3a9";
    right(&trial, secret_text);
    let hosts = trial.hosts();
    let (host, attempt) = (Host::parse("asks").unwrap(), hosts.attempt());
    let (ask, prompts) = asked();
    thread::scope(|scope| {
        let connecting = scope.spawn(|| hosts.connect(&host, &Ports::default(), &attempt, ask));
        secret(&prompts, "robin@asks's password:").send("wrong".into());
        let answer = secret(&prompts, "password:");

        // A helper that this ssh did not start, as a member's command would.
        let outside = Command::new(trial.path("app").join(askpass::HELPER))
            .arg("Password:")
            .env("COLLAB_ASKPASS_SOCKET", trial.path("app").join("askpass.sock"))
            .env_remove("SSH_ASKPASS_PROMPT")
            .output()
            .unwrap();
        assert!(!outside.status.success() && outside.stdout.is_empty());
        assert!(prompts.try_recv().is_err(), "it opened a question");

        assert!(!processes().contains(secret_text));
        answer.send(secret_text.into());
        until(|| fs::read_to_string(trial.path("args")).unwrap().lines().count() == 1 && connecting.is_finished());
        assert_eq!(connecting.join().unwrap().err(), Some(Failure::Lost), "it signed in, and then the fake ended");
    });
    assert!(prompts.try_recv().is_err(), "it asked again");
    drop(hosts);
    assert!(!holds(trial.dir.path(), secret_text));
    assert!(holds(trial.dir.path(), "SSH_ASKPASS_REQUIRE=force"), "the search finds what is there");
}

#[test]
fn cancel_ends_the_question_and_ssh() {
    let trial = fake();
    symlink(build_cli(), trial.path("cli")).unwrap();
    right(&trial, "never");
    for stop in [Hosts::stop as fn(&Hosts), |hosts| lock(&hosts.attempts)[0].upgrade().unwrap().cancel()] {
        let hosts = trial.hosts();
        let (host, attempt) = (Host::parse("asks").unwrap(), hosts.attempt());
        let (ask, prompts) = asked();
        thread::scope(|scope| {
            let connecting = scope.spawn(|| hosts.connect(&host, &Ports::default(), &attempt, ask));
            let answer = secret(&prompts, "password:");
            stop(&hosts);
            assert_eq!(connecting.join().unwrap().err(), Some(Failure::Cancelled));
            answer.send("late".into());
        });
        until(|| !processes().contains(&trial.dir.path().display().to_string()));
        assert_eq!(hosts.connect(&host, &Ports::default(), &attempt, |_| ()).err(), Some(Failure::Cancelled), "a cancelled attempt starts nothing");
        assert!(prompts.try_recv().is_err(), "it asked again");
    }
}

#[test]
fn a_yes_or_no_is_never_typed() {
    let (ask, prompts) = asked();
    // With ssh's hint, and with the text of its question about a host key.
    for (prompt, confirm) in [("Allow this?", true), ("Are you sure you want to continue connecting (yes/no/[fingerprint])?", false)] {
        for (yes, line) in [(true, "yes"), (false, "no")] {
            let (answer, answered) = channel();
            ask(Question { shell: 1, caller: None, prompt: prompt.into(), confirm, answer }.into());
            yes_no(&prompts, prompt).send(yes);
            assert_eq!(answered.recv().unwrap(), line);
        }
    }
    let (answer, answered) = channel();
    SecretAnswer(answer).send("two\nlines".into());
    assert!(answered.recv().is_err(), "ssh would read only a part");
}

/// A private `sshd`, the real `ssh` with settings that work against the
/// connection, and a group that answers on its socket.
pub(crate) struct Server {
    trial: Trial,
    sshd: Child,
    port: u16,
}

pub(crate) const CODE: &str = "493817";
pub(crate) const PHRASE: &str = "fake-phrase-3278";
/// The `/late.js` of each group: it keeps each code that the app gives the page.
const LATE: &str = "window.codes = []; addEventListener('collab-pair', event => codes.push(event.detail));";

/// A group of the host. A test changes what it answers while it runs.
pub(crate) struct Fake {
    pub(crate) root: PathBuf,
    #[cfg(target_os = "linux")]
    sock: PathBuf,
    #[cfg(target_os = "linux")]
    state: Arc<Mutex<FakeState>>,
}

pub(crate) struct FakeState {
    /// The answer to `web`, without the port.
    pub(crate) web: Value,
    /// The Web port that the group says it has.
    pub(crate) port: u16,
    pub(crate) code: String,
    /// The page at the group's first port, also after `port` changed.
    pub(crate) body: String,
    /// The requests that the first port got.
    pub(crate) requests: usize,
    /// The requests for a sign-in, whole, each connection's in one text.
    pub(crate) sign_in: Vec<String>,
    /// How long it waits before it answers the next `web`.
    pub(crate) late: Duration,
    /// Told once when the group is asked for a code.
    pub(crate) opened: Option<Sender<()>>,
}

#[cfg(target_os = "linux")]
impl Fake {
    pub(crate) fn state(&self) -> MutexGuard<'_, FakeState> {
        lock(&self.state)
    }

    /// A stopped group has no socket. It is the same one when it runs again.
    pub(crate) fn run(&self, runs: bool) {
        let away = self.sock.with_extension("away");
        let (from, to) = if runs { (&away, &self.sock) } else { (&self.sock, &away) };
        fs::rename(from, to).unwrap();
    }
}

impl Server {
    /// None where no `sshd` is installed.
    pub(crate) fn start(shell: &str, more: &str) -> Option<Self> {
        let sshd = Path::new("/usr/sbin/sshd");
        if !sshd.exists() {
            eprintln!("skipped: {} is not here", sshd.display());
            return None;
        }
        let trial = Trial::new();
        let dir = trial.dir.path().canonicalize().unwrap();
        let at = dir.display();
        symlink(build_cli(), trial.path("cli")).unwrap();
        fs::create_dir_all(dir.join("home/.local/bin")).unwrap();
        symlink(trial.path("cli"), dir.join("home/.local/bin/collab")).unwrap();
        for (key, phrase) in [("host", ""), ("id", PHRASE)] {
            let made = Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", phrase, "-f"]).arg(dir.join(key)).status().unwrap();
            assert!(made.success());
        }
        let port = free_port();
        // The host's `collab` is not on PATH, and its login shell writes first.
        let runtime = std::env::var("XDG_RUNTIME_DIR").map(|path| format!("XDG_RUNTIME_DIR={path}")).unwrap_or_default();
        fs::write(
            dir.join("sshd_config"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {at}/host\nPidFile none\nAuthorizedKeysFile {at}/id.pub\nStrictModes no\nUsePAM no\n\
                 PasswordAuthentication no\nKbdInteractiveAuthentication no\n{more}\n\
                 ForceCommand echo Welcome; exec env -u COLLAB_MEMBER HOME={at}/home COLLAB_HOME={at}/data {runtime} PATH=/usr/bin:/bin {shell} -c \"$SSH_ORIGINAL_COMMAND\"\n"
            ),
        )
        .unwrap();
        let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
        fs::write(
            dir.join("client"),
            format!(
                "Host *\nHostName 127.0.0.1\nPort {port}\nUser {user}\nIdentityFile {at}/id\nIdentitiesOnly yes\nIdentityAgent none\n\
                 UserKnownHostsFile {at}/known\nGlobalKnownHostsFile /dev/null\nUpdateHostKeys no\n\
                 LocalForward 127.0.0.1:{port} 127.0.0.1:9\nExitOnForwardFailure yes\nClearAllForwardings yes\nRemoteCommand echo wrong\n\
                 BatchMode yes\nLogLevel QUIET\nSessionType none\nStdinNull yes\nForkAfterAuthentication yes\nRequestTTY force\n\
                 ControlMaster auto\nControlPath {at}/control\nForwardAgent yes\n"
            ),
        )
        .unwrap();
        script(
            &trial.path("ssh"),
            &format!(
                "[ -e {at}/away ] && {{ echo 'ssh: Could not resolve hostname trial: Name or service not known' >&2; exit 255; }}\nexec ssh -F {at}/client \"$@\""
            ),
        );
        let log = fs::File::create(dir.join("sshd.log")).unwrap();
        let sshd = Command::new(sshd).args(["-D", "-e", "-f"]).arg(dir.join("sshd_config")).env_remove("COLLAB_MEMBER").stderr(log).spawn().unwrap();
        until(|| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok());
        Some(Self { trial, sshd, port })
    }

    pub(crate) fn hosts(&self) -> Hosts {
        self.trial.hosts()
    }

    /// Records requests and lets a test stand in for `start`. Other commands use the real relay.
    #[cfg(target_os = "linux")]
    pub(crate) fn watch_start(&self, cli: &Path) {
        let collab = self.trial.path("home/.local/bin/collab");
        fs::remove_file(&collab).unwrap();
        let at = self.trial.dir.path().display();
        let cli = cli.display();
        script(
            &collab,
            &format!(
                r#"exec /bin/bash -c '
coproc RELAY {{ exec "{cli}" "$@"; }}
read -r hello <&"${{RELAY[0]}}" || exit 1
printf "%s\n" "$hello"
while IFS= read -r request; do
    printf "%s\n" "$request" >> "{at}/requests"
    case $request in
      *\"do\":\"start\"*)
        if test -f "{at}/start-answer"; then
            answer=$(cat "{at}/start-answer")
        else
            printf "%s\n" "$request" >&"${{RELAY[1]}}"
            IFS= read -r answer <&"${{RELAY[0]}}" || exit 1
        fi
        if test -f "{at}/start-delay"; then
            # The client has no next request yet. EOF ends the delay on Cancel.
            read -r -t "$(cat "{at}/start-delay")" unused
            [ "$?" -gt 128 ] || exit 0
        fi;;
      *) printf "%s\n" "$request" >&"${{RELAY[1]}}"
         IFS= read -r answer <&"${{RELAY[0]}}" || exit 1;;
    esac
    printf "%s\n" "$answer"
done' relay "$@""#
            ),
        );
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn start_answer(&self, answer: Value) {
        fs::write(self.trial.path("start-answer"), answer.to_string()).unwrap();
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn start_delay(&self, seconds: u32) {
        let file = self.trial.path("start-delay");
        if seconds == 0 {
            fs::remove_file(file).unwrap();
        } else {
            fs::write(file, seconds.to_string()).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn group_id(&self, folder: &Path) -> String {
        connect(&self.hosts(), "trial").unwrap().groups(None).unwrap().rows.into_iter().find(|group| Path::new(&group.folder) == folder).unwrap().id
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn requests(&self, what: &str) -> Vec<Value> {
        fs::read_to_string(self.trial.path("requests"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|line| line["do"] == what)
            .collect()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn cli(&self) -> PathBuf {
        self.trial.path("cli")
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn home(&self) -> PathBuf {
        self.trial.path("home")
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn data(&self) -> PathBuf {
        self.trial.path("data")
    }

    /// ssh knows the host's key and asks for no passphrase.
    pub(crate) fn known(&self) {
        let key = fs::read_to_string(self.trial.path("host.pub")).unwrap();
        fs::write(self.trial.path("known"), format!("[127.0.0.1]:{} {key}", self.port)).unwrap();
        let open =
            Command::new("ssh-keygen").args(["-q", "-p", "-P", PHRASE, "-N", "", "-f"]).arg(self.trial.path("id")).stdout(Stdio::null()).status().unwrap();
        assert!(open.success());
    }

    /// The host's `collab` does not know the wanted group of `groups`, as before it could.
    #[cfg(target_os = "linux")]
    pub(crate) fn old_collab(&self) {
        let collab = self.trial.path("home/.local/bin/collab");
        fs::remove_file(&collab).unwrap();
        script(&collab, &format!(r#"sed -u 's/\("do":"groups"\),"id":"[^"]*"/\1/' | "{}" "$@""#, self.trial.path("cli").display()));
    }

    /// A group whose page answers with `body`. It returns the group's folder.
    fn group(&self, body: &'static str) -> PathBuf {
        self.group_in("first", body, json!({ "web": true, "connected": false })).root
    }

    pub(crate) fn group_in(&self, name: &str, body: &str, web: Value) -> Fake {
        group_at(&self.trial.dir.path().canonicalize().unwrap().join("data"), name, body, web)
    }

    /// The folders in `/tmp` that this trial's ssh forwards to.
    fn folders(&self) -> Vec<PathBuf> {
        let mine = self.trial.dir.path().canonicalize().unwrap().join("client").display().to_string();
        let all = processes();
        let names = all.lines().filter(|line| line.contains(&mine)).filter_map(|line| line.split_once(":/tmp/collab-")?.1.get(..32).map(str::to_owned));
        names.map(|name| PathBuf::from(format!("/tmp/collab-{name}"))).collect()
    }

    #[track_caller]
    fn nothing_left(&self, folders: &[PathBuf]) {
        assert!(!folders.is_empty());
        let mine = self.trial.dir.path().canonicalize().unwrap().join("client").display().to_string();
        until(|| {
            let all = processes();
            !all.contains(&mine) && folders.iter().all(|folder| !folder.exists() && !all.contains(&folder.display().to_string()))
        });
    }

    /// Ends each ssh of this trial, as a lost network does.
    #[cfg(target_os = "linux")]
    pub(crate) fn kill_ssh(&self) {
        let mine = self.trial.dir.path().canonicalize().unwrap().join("client").display().to_string();
        assert!(Command::new("pkill").args(["-9", "-f", &format!("ssh -F {mine}")]).status().unwrap().success());
    }

    /// Whether a new ssh finds no network.
    #[cfg(target_os = "linux")]
    pub(crate) fn away(&self, away: bool) {
        let mark = self.trial.path("away");
        if away { fs::write(mark, []).unwrap() } else { fs::remove_file(mark).unwrap() }
    }

    /// Whether a file of the trial or of the app's own folder holds `secret`.
    #[cfg(target_os = "linux")]
    pub(crate) fn holds(&self, secret: &str) -> bool {
        holds(self.trial.dir.path(), secret) || std::env::var_os("HOME").is_some_and(|home| holds(Path::new(&home), secret))
    }

    /// Checks the end of all that the connections started, after `end`.
    pub(crate) fn ends(&self, end: impl FnOnce()) {
        assert!(self.folders().iter().all(|folder| folder.exists()));
        self.leaves_nothing(end);
    }

    /// The same for an ssh that has not signed in yet.
    pub(crate) fn leaves_nothing(&self, end: impl FnOnce()) {
        let folders = self.folders();
        end();
        self.nothing_left(&folders);
    }
}

/// A group whose data is in `home`, which becomes this process's own too.
pub(crate) fn group_at(home: &Path, name: &str, body: &str, web: Value) -> Fake {
    let root = home.join("projects").join(name);
    fs::create_dir_all(&root).unwrap();
    // SAFETY: nextest runs each test in its own process, and no thread reads the environment now.
    unsafe { std::env::set_var("COLLAB_HOME", home) };
    let paths = Paths::for_dir(&root).unwrap();
    paths.make_data().unwrap();
    fs::write(paths.data.join("root"), format!("{}\n", paths.root.display())).unwrap();
    let page = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = page.local_addr().unwrap().port();
    let state = FakeState { web, port, code: CODE.into(), body: body.into(), requests: 0, sign_in: Vec::new(), late: Duration::ZERO, opened: None };
    let state = Arc::new(Mutex::new(state));
    let served = state.clone();
    thread::spawn(move || {
        for stream in page.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let length = stream.read(&mut request).unwrap_or(0);
            if request.starts_with(b"GET /auth/") {
                let served = served.clone();
                // The group holds the connection until Desktop leaves.
                thread::spawn(move || {
                    let index = {
                        let mut state = lock(&served);
                        state.sign_in.push(String::new());
                        state.sign_in.len() - 1
                    };
                    let mut length = length;
                    while length > 0 {
                        lock(&served).sign_in[index].push_str(&String::from_utf8_lossy(&request[..length]));
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                        length = stream.read(&mut request).unwrap_or(0);
                    }
                });
                continue;
            }
            let (kind, body) = if request[..length].starts_with(b"GET /late.js ") {
                thread::sleep(Duration::from_millis(300));
                ("text/javascript", LATE.to_owned())
            } else {
                ("text/html", lock(&served).body.clone())
            };
            if length > 0 {
                lock(&served).requests += 1;
            }
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let socket = UnixListener::bind(&paths.sock).unwrap();
    let answers = state.clone();
    thread::spawn(move || {
        for stream in socket.incoming() {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            let _ = BufReader::new(&stream).read_line(&mut line);
            let (answer, late) = {
                let mut state = lock(&answers);
                let port = state.port;
                match line.split(' ').nth(2) {
                    Some("web") => {
                        let mut web = state.web.clone();
                        web["port"] = port.into();
                        (web, std::mem::take(&mut state.late))
                    }
                    Some("pair") => {
                        if let Some(opened) = state.opened.take() {
                            let _ = opened.send(());
                        }
                        (json!({ "code": state.code, "port": port }), Duration::ZERO)
                    }
                    _ => continue,
                }
            };
            thread::spawn(move || {
                thread::sleep(late);
                let _ = stream.write_all(answer.to_string().as_bytes());
            });
        }
    });
    Fake {
        root: paths.root,
        #[cfg(target_os = "linux")]
        sock: paths.sock,
        #[cfg(target_os = "linux")]
        state,
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.sshd.kill();
        let _ = self.sshd.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn page(origin: &str) -> String {
    let mut stream = TcpStream::connect(origin.strip_prefix("http://").unwrap()).unwrap();
    stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
    let mut text = String::new();
    let _ = stream.read_to_string(&mut text);
    text
}

#[test]
fn one_sign_in_carries_the_list_the_code_and_the_page() {
    let Some(server) = Server::start("sh", "") else { return };
    let root = server.group("the group's page");
    let hosts = server.hosts();
    let (ask, prompts) = asked();
    let mut connection = thread::scope(|scope| {
        let connecting = scope.spawn(|| hosts.connect(&Host::parse("trial").unwrap(), &Ports::default(), &hosts.attempt(), ask));
        yes_no(&prompts, "SHA256:").send(true);
        secret(&prompts, "Enter passphrase for key").send(PHRASE.into());
        connecting.join().unwrap().unwrap_or_else(|failure| panic!("{failure:?} {}", fs::read_to_string(server.trial.path("sshd.log")).unwrap()))
    });
    assert!(page(&connection.origin()).is_empty(), "no page before the code");
    let groups = connection.groups(None).unwrap();
    assert_eq!((groups.rows.len(), groups.more), (1, 0));
    assert_eq!((groups.rows[0].folder.as_str(), groups.rows[0].web, groups.rows[0].connected), (root.to_str().unwrap(), true, false));
    assert_eq!(connection.open("0123456789abcdef").err(), Some(Failure::NoGroup));
    assert!(connection.open(&groups.rows[0].id).is_ok_and(|code| code.digits() == CODE));
    assert!(page(&connection.origin()).ends_with("the group's page"));
    assert!(prompts.try_recv().is_err(), "it asked more than once");

    let origin = connection.origin();
    hosts.hold("address-1", connection, || panic!("the window closed first"));
    server.ends(|| hosts.closed("address-1"));
    assert!(TcpStream::connect(origin.strip_prefix("http://").unwrap()).is_err());
    for secret in [CODE, PHRASE] {
        assert!(!holds(server.trial.dir.path(), secret), "{secret} is in a file");
    }
}

#[test]
fn a_host_key_is_trusted_only_by_a_yes_and_a_changed_one_never() {
    let Some(server) = Server::start("sh", "") else { return };
    let hosts = server.hosts();
    let (ask, prompts) = asked();
    thread::scope(|scope| {
        let connecting = scope.spawn(|| hosts.connect(&Host::parse("trial").unwrap(), &Ports::default(), &hosts.attempt(), ask));
        yes_no(&prompts, "authenticity of host").send(false);
        assert_eq!(connecting.join().unwrap().err(), Some(Failure::NotTrusted));
    });
    let key = fs::read_to_string(server.trial.path("id.pub")).unwrap();
    fs::write(server.trial.path("known"), format!("[127.0.0.1]:{} {key}", server.port)).unwrap();
    assert_eq!(failure(&hosts, "trial"), Failure::HostKeyChanged);
}

#[test]
fn each_login_shell_reads_the_command() {
    for shell in ["bash", "zsh", "dash", "fish"] {
        if !Command::new("sh").args(["-c", &format!("command -v {shell}")]).stdout(Stdio::null()).status().unwrap().success() {
            eprintln!("skipped: no {shell}");
            continue;
        }
        let Some(server) = Server::start(shell, "") else { return };
        server.known();
        let hosts = server.hosts();
        let groups = connect(&hosts, "trial").unwrap_or_else(|failure| panic!("{shell}: {failure:?}")).groups(None).unwrap();
        assert!(groups.rows.is_empty(), "{shell}");

        // Without collab, and with one that does not know the command.
        let collab = server.trial.path("home/.local/bin/collab");
        fs::remove_file(&collab).unwrap();
        assert_eq!(failure(&hosts, "trial"), Failure::NotFound, "{shell}");
        script(&collab, "echo usage >&2; exit 2");
        assert_eq!(failure(&hosts, "trial"), Failure::TooOld, "{shell}");
    }
}

#[test]
fn a_server_that_allows_no_forward_is_named() {
    for limit in ["AllowTcpForwarding no", "AllowStreamLocalForwarding no", "DisableForwarding yes", "PermitOpen 127.0.0.1:1"] {
        let Some(server) = Server::start("sh", limit) else { return };
        server.known();
        assert_eq!(failure(&server.hosts(), "trial"), Failure::ForwardRefused, "{limit}");
    }
    let Some(server) = Server::start("sh", "") else { return };
    server.known();
    let key = fs::read_to_string(server.trial.path("id.pub")).unwrap();
    for limit in ["restrict", "no-port-forwarding"] {
        fs::write(server.trial.path("id.pub"), format!("{limit} {key}")).unwrap();
        assert_eq!(failure(&server.hosts(), "trial"), Failure::ForwardRefused, "{limit}");
    }
}

#[test]
fn a_foreign_listener_gets_no_byte_and_no_code() {
    let Some(server) = Server::start("sh", "") else { return };
    server.known();
    server.group("never");
    let hosts = server.hosts();
    let foreign = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = foreign.local_addr().unwrap().port();
    let seen = thread::spawn(move || {
        let (mut stream, _) = foreign.accept().unwrap();
        stream.write_all(&[b'0'; 32]).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut got = Vec::new();
        let _ = stream.read_to_end(&mut got);
        got
    });
    let attempt = hosts.attempt();
    let host = Host::parse("trial").unwrap();
    assert_eq!(hosts.connect_at(&host, port, &attempt, Arc::new(|_| ())).err(), Some(Failure::PortTaken));
    assert!(seen.join().unwrap().is_empty());
    // The same attempt goes on with another port.
    let ports = |own| Ports { own: Some(own), others: Vec::new() };
    let saved = free_port();
    assert_eq!(hosts.connect(&host, &ports(saved), &attempt, |_| ()).unwrap().port(), saved);
    // A listener that waits on the host's saved port is not even asked.
    let foreign = TcpListener::bind(("127.0.0.1", saved)).unwrap();
    foreign.set_nonblocking(true).unwrap();
    assert_ne!(hosts.connect(&host, &ports(saved), &attempt, |_| ()).unwrap().port(), saved);
    assert_eq!(foreign.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
}

#[test]
fn cancel_ends_the_wait_for_a_foreign_listener() {
    let Some(server) = Server::start("sh", "") else { return };
    server.known();
    let hosts = server.hosts();
    let foreign = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = foreign.local_addr().unwrap().port();
    let (host, attempt) = (Host::parse("trial").unwrap(), hosts.attempt());
    thread::scope(|scope| {
        let connecting = scope.spawn(|| hosts.connect_at(&host, port, &attempt, Arc::new(|_| ())));
        let (mut stream, _) = foreign.accept().unwrap();
        stream.write_all(&[b'0'; 32]).unwrap();
        let cancelled = Instant::now();
        attempt.cancel();
        assert_eq!(connecting.join().unwrap().err(), Some(Failure::Cancelled));
        assert!(cancelled.elapsed() < PROOF / 4, "{:?}", cancelled.elapsed());
        drop(stream);
    });
}

/// On Windows nothing starts while the shell of a terminal does.
#[test]
fn an_attempt_waits_for_the_shell_of_a_terminal_until_a_cancel() {
    let busy = || io::Error::new(io::ErrorKind::ResourceBusy, "a shell starts");
    let mut tries = 0;
    let attempt = Attempt::default();
    let started = attempt.start(None, || {
        tries += 1;
        if tries < 3 {
            return Err(busy());
        }
        proc::spawn_group(Command::new("sleep").arg("60").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()))
    });
    assert!(attempt.runs(started.ok().unwrap().pid));
    attempt.cancel();

    let attempt = Attempt::default();
    let (tried, busy_once) = channel();
    thread::scope(|scope| {
        let starting = scope.spawn(|| {
            attempt.start(None, || {
                let _ = tried.send(());
                Err(busy())
            })
        });
        busy_once.recv_timeout(WAIT).unwrap();
        attempt.cancel();
        assert_eq!(starting.join().unwrap().err(), Some(Failure::Cancelled));
    });
}

#[test]
fn only_a_closed_connection_is_a_proof() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let said = |time: Duration, speak: fn(TcpStream)| {
        thread::scope(|scope| {
            scope.spawn(|| speak(listener.accept().unwrap().0));
            first_words(port, 4, Instant::now() + time, || true)
        })
    };
    assert_eq!(said(WAIT, |mut stream| stream.write_all(b"true").unwrap()), Some(b"true".to_vec()));
    assert_eq!(said(WAIT, |mut stream| stream.write_all(b"truer").unwrap()), None);
    // The right bytes, then silence. It ends when the other side leaves.
    let open = |mut stream: TcpStream| {
        stream.write_all(b"true").unwrap();
        let _ = stream.read(&mut [0]);
    };
    assert_eq!(said(STEP * 3, open), None);
    // A cancel ends ssh, which closes the connection during the last read.
    let runs = AtomicBool::new(true);
    let words = thread::scope(|scope| {
        scope.spawn(|| {
            let mut stream = listener.accept().unwrap().0;
            stream.write_all(b"true").unwrap();
            thread::sleep(STEP / 2);
            runs.store(false, Ordering::Release);
        });
        first_words(port, 4, Instant::now() + WAIT, || runs.load(Ordering::Acquire))
    });
    assert_eq!(words, None);
    // The limit is for the whole, not for each byte.
    let started = Instant::now();
    let slow = |mut stream: TcpStream| {
        while stream.write_all(b"t").is_ok() {
            thread::sleep(STEP * 2);
        }
    };
    assert_eq!(said(STEP * 5, slow), None);
    assert!(started.elapsed() < WAIT / 4, "{:?}", started.elapsed());
}

#[test]
fn the_end_of_ssh_or_of_the_app_leaves_nothing() {
    const DIR: &str = "COLLAB_SSH_TEST";
    let Some(server) = Server::start("sh", "") else { return };
    server.known();
    let hosts = server.hosts();
    let mut connection = connect(&hosts, "trial").unwrap();
    server.ends(|| assert!(Command::new("kill").args(["-9", &connection.pid.to_string()]).status().unwrap().success()));
    assert_eq!(connection.groups(None), Err(Failure::Lost));
    drop(connection);
    drop(hosts);

    let mut app = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "ssh::tests::an_app_that_crashes", "--ignored", "--nocapture"])
        .env(DIR, server.trial.dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    until(|| server.trial.path("ready").exists());
    server.ends(|| {
        drop(app.stdin.take());
        assert!(!app.wait().unwrap().success());
    });
    // The next start takes the place of the socket that the crash left.
    assert!(server.trial.path("app/askpass.sock").exists());
    assert!(server.hosts().listen().is_ok());
}

#[test]
#[ignore = "started by the test above"]
fn an_app_that_crashes() {
    let Some(dir) = std::env::var_os("COLLAB_SSH_TEST").map(PathBuf::from) else { return };
    let hosts = Hosts::with(dir.join("ssh"), dir.join("app"), dir.join("cli"));
    let _connection = connect(&hosts, "trial").unwrap();
    fs::write(dir.join("ready"), []).unwrap();
    let _ = io::stdin().read(&mut [0]);
    std::process::abort();
}
