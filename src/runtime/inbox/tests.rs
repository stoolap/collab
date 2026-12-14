use std::io::{BufRead, BufReader};

#[cfg(windows)]
use interprocess::local_socket::traits::Listener as _;

use super::*;
use crate::platform::paths::Paths;
use crate::runtime::server::{self, Server};

/// A stop flag never set.
static GO: AtomicBool = AtomicBool::new(false);

fn started() -> (tempfile::TempDir, Paths, Server) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned(), dir.path().join("socket"));
    let (_, server) = server::start(&paths).unwrap();
    (dir, paths, server)
}

/// The invitation's socket and token, as its file has them.
fn contents(inv: &Invitation) -> (String, String) {
    let text = std::fs::read_to_string(inv.path()).unwrap();
    let (sock, token) = text.trim_end().split_once('\n').unwrap();
    (sock.to_owned(), token.to_owned())
}

/// What collab answers to the first line `line`, sent by hand.
fn answer(sock: &str, line: &str) -> String {
    let mut s = ipc::connect(Path::new(sock)).unwrap();
    ipc::read_timeout(&s, Some(Duration::from_secs(5))).unwrap();
    s.write_all(line.as_bytes()).unwrap();
    let mut reply = String::new();
    BufReader::new(s).read_line(&mut reply).unwrap();
    reply
}

/// The main process's answer, waited for as its UI's frames would.
fn accepted(inv: &mut Invitation) -> Result<Stream, Refused> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(s) = inv.try_accept()? {
            return Ok(s);
        }
        assert!(Instant::now() < deadline, "no answer");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn refusal(e: &io::Error) -> Option<Refused> {
    e.get_ref().and_then(|e| e.downcast_ref::<Refused>()).copied()
}

#[test]
fn an_invitation_lets_its_helper_in_once() {
    let (_dir, paths, server) = started();
    let mut inv = server.invite_inbox().unwrap();
    // a new 0600 file in the data directory, whose name is not guessed
    assert_eq!(inv.path().parent(), Some(paths.data.as_path()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(inv.path()).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let (sock, token) = contents(&inv);
    // nothing yet, and the main process does not wait
    assert!(matches!(inv.try_accept(), Ok(None)));
    let mut helper = connect(inv.path(), &GO).unwrap();
    let mut main = accepted(&mut inv).unwrap();
    assert!(!inv.path().exists());
    // one stream: what the main process writes, the helper reads
    writeln!(main, "view").unwrap();
    let mut line = [0u8; 5];
    helper.read_exact(&mut line).unwrap();
    assert_eq!(&line, b"view\n");
    // used once: the same token again is refused, its text names neither
    // the token nor the path
    let again = answer(&sock, &format!("collab-inbox {VERSION} {token}\n"));
    assert_eq!(again, "refused the invitation is unknown or used\n");
    let e = connect(&inv.path().with_extension("gone"), &GO).unwrap_err();
    assert!(!e.to_string().contains(&token));
}

#[test]
fn an_expired_or_wrong_version_invitation_is_refused_with_its_reason() {
    let (_dir, _paths, server) = started();
    // expired: the helper and the main process both learn it
    let mut old = server.invite_inbox_within(Duration::ZERO).unwrap();
    let path = old.path().to_owned();
    let e = connect(&path, &GO).unwrap_err();
    assert_eq!(refusal(&e), Some(Refused::Expired));
    assert!(!e.to_string().contains(&*path.to_string_lossy()), "{e}");
    assert_eq!(accepted(&mut old).err(), Some(Refused::Expired));
    assert!(!path.exists());
    // another version, the one before the conversation view and a later
    // one: refused, and the main process falls back
    for other in [1, VERSION + 1] {
        let mut inv = server.invite_inbox().unwrap();
        let (sock, token) = contents(&inv);
        assert_eq!(answer(&sock, &format!("collab-inbox {other} {token}\n")), "refused the helper speaks another version\n");
        assert_eq!(accepted(&mut inv).err(), Some(Refused::Version));
        assert!(!inv.path().exists());
    }
}

#[test]
fn a_bad_line_is_refused_and_the_invitation_still_waits() {
    let (_dir, _paths, server) = started();
    let mut inv = server.invite_inbox().unwrap();
    let (sock, token) = contents(&inv);
    let long = format!("collab-inbox 1 {}\n", "a".repeat(10_000));
    for line in ["collab-inbox \n", "collab-inbox 1\n", "collab-inbox 1 zz\n", &format!("collab-inbox 1 {token}x\n"), &long] {
        assert_eq!(answer(&sock, line), "refused the invitation is unknown or used\n", "{line}");
    }
    assert!(matches!(inv.try_accept(), Ok(None)));
    connect(inv.path(), &GO).unwrap();
    accepted(&mut inv).unwrap();
}

#[test]
fn a_withdrawn_invitation_or_a_stopped_collab_lets_no_one_in() {
    let (dir, paths, mut server) = started();
    // dropped: its file goes, and its token is refused
    let inv = server.invite_inbox().unwrap();
    let (path, (sock, token)) = (inv.path().to_owned(), contents(&inv));
    drop(inv);
    assert!(!path.exists());
    assert_eq!(answer(&sock, &format!("collab-inbox 1 {token}\n")), "refused the invitation is unknown or used\n");
    // collab stops: the waiting one is closed, no new one is made
    let mut inv = server.invite_inbox().unwrap();
    server.stop().unwrap();
    assert_eq!(inv.try_accept().err(), Some(Refused::Closed));
    assert!(!inv.path().exists());
    assert!(server.invite_inbox().is_err());
    server.close().unwrap();
    // a file a killed collab left goes at the next start; one of another
    // name, even close to it, stays
    let left = paths.data.join(format!("inbox-{}.invite", "0f".repeat(NAME_BYTES)));
    let notes = paths.data.join("inbox-notes.invite");
    for f in [&left, &notes] {
        std::fs::write(f, "x").unwrap();
    }
    let (_, server) = server::start(&paths).unwrap();
    assert!(!left.exists() && notes.exists());
    server.close().unwrap();
    drop(dir);
}

#[test]
fn an_invitation_never_writes_over_a_file_there() {
    let dir = tempfile::tempdir().unwrap();
    let there = dir.path().join("inbox-x.invite");
    std::fs::write(&there, "someone's").unwrap();
    assert_eq!(write_new(&there, b"sock\ntoken\n").unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read_to_string(&there).unwrap(), "someone's");
}

/// An invitation to a socket that takes the connection and never answers.
fn silent() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let sock = dir.path().join("silent.sock");
    let listener = ipc::bind(&sock).unwrap();
    std::thread::spawn(move || {
        let held: Vec<Stream> = listener.incoming().flatten().collect();
        drop(held);
    });
    let path = dir.path().join("invite");
    std::fs::write(&path, format!("{}\n{}\n", sock.display(), "ab".repeat(32))).unwrap();
    (dir, path)
}

#[test]
fn the_helper_s_handshake_ends_on_stop_and_in_time() {
    // stopped before it starts: no connection
    let stop = AtomicBool::new(true);
    let e = connect(Path::new("never-read"), &stop).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    // stopped while it waits for an answer that never comes
    let (_dir, path) = silent();
    let stop = Arc::new(AtomicBool::new(false));
    let setter = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        setter.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let e = connect(&path, &stop).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(2));
    // no answer at all: it ends at its time
    let started = Instant::now();
    let e = connect_within(&path, &GO, Duration::from_millis(100)).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(2));
}
