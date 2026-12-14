use std::io::{BufRead, BufReader};

use super::*;
use crate::platform::paths::Paths;
use crate::runtime::server::{self, Server};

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
    let mut helper = connect(inv.path()).unwrap();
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
    let e = connect(&inv.path().with_extension("gone")).unwrap_err();
    assert!(!e.to_string().contains(&token));
}

#[test]
fn an_expired_or_wrong_version_invitation_is_refused_with_its_reason() {
    let (_dir, _paths, server) = started();
    // expired: the helper and the main process both learn it
    let mut old = server.invite_inbox_within(Duration::ZERO).unwrap();
    let path = old.path().to_owned();
    let e = connect(&path).unwrap_err();
    assert_eq!(refusal(&e), Some(Refused::Expired));
    assert!(!e.to_string().contains(&*path.to_string_lossy()), "{e}");
    assert_eq!(accepted(&mut old).err(), Some(Refused::Expired));
    assert!(!path.exists());
    // another version: refused, and the main process falls back
    let mut inv = server.invite_inbox().unwrap();
    let (sock, token) = contents(&inv);
    assert_eq!(answer(&sock, &format!("collab-inbox 2 {token}\n")), "refused the helper speaks another version\n");
    assert_eq!(accepted(&mut inv).err(), Some(Refused::Version));
    assert!(!inv.path().exists());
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
    connect(inv.path()).unwrap();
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
    // a file a killed collab left goes at the next start
    let left = paths.data.join("inbox-left.invite");
    std::fs::write(&left, "x").unwrap();
    let (_, server) = server::start(&paths).unwrap();
    assert!(!left.exists());
    server.close().unwrap();
    drop(dir);
}
