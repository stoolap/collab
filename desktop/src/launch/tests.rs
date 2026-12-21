use super::*;
use std::sync::{Barrier, mpsc};

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::Builder::new().prefix("cld").tempdir().unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    let endpoint = dir.path().join("app.sock");
    (dir, endpoint)
}

#[test]
fn simultaneous_launches_share_one_server_and_forward_the_other_folder() {
    let (dir, endpoint) = fixture();
    let barrier = Barrier::new(2);
    let (send, recv) = mpsc::channel();
    let (queued, project) = mpsc::channel();
    thread::scope(|scope| {
        for name in ["first folder", "ikinci klasör"] {
            let path = dir.path().join(name);
            let send = send.clone();
            let queued = queued.clone();
            let (barrier, endpoint) = (&barrier, &endpoint);
            scope.spawn(move || {
                barrier.wait();
                let server = match start(endpoint, Some(&path)).unwrap() {
                    Launch::Owner(owner) => Some(Server::start(owner, move |path| queued.send(path).is_ok()).unwrap()),
                    Launch::Forwarded => None,
                    Launch::Rejected => panic!("the owner rejected a launch"),
                };
                send.send((path, server)).unwrap();
            });
        }
        let (first, second) = (recv.recv_timeout(TIMEOUT).unwrap(), recv.recv_timeout(TIMEOUT).unwrap());
        let forwarded = match (&first.1, &second.1) {
            (Some(_), None) => second.0,
            (None, Some(_)) => first.0,
            _ => panic!("Expected one owner and one forwarded request"),
        };
        assert_eq!(project.recv_timeout(TIMEOUT).unwrap(), Request::Open(Some(forwarded)));
        assert!(matches!(start(&endpoint, None).unwrap(), Launch::Forwarded));
        assert_eq!(project.recv_timeout(TIMEOUT).unwrap(), Request::Open(None));
    });
    assert!(ipc::Owner::acquire(&endpoint).unwrap().is_some());
}

#[test]
fn a_busy_owner_without_a_listener_times_out_instead_of_starting_a_second_app() {
    let (_dir, endpoint) = fixture();
    let _owner = ipc::Owner::acquire(&endpoint).unwrap().unwrap();
    let stop = AtomicBool::new(false);
    let wait = Wait::new(&stop, Duration::from_millis(50));
    assert!(matches!(try_start(&wait, &endpoint, None), Err(error) if error.kind() == io::ErrorKind::TimedOut));
    stop.store(true, Ordering::Release);
    let wait = Wait::new(&stop, TIMEOUT);
    assert!(matches!(try_start(&wait, &endpoint, None), Err(error) if error.kind() == io::ErrorKind::Interrupted));
}

#[test]
fn an_accept_failure_keeps_app_ownership_until_the_server_is_dropped() {
    let (_dir, endpoint) = fixture();
    let owner = ipc::Owner::acquire(&endpoint).unwrap().unwrap();
    let mut server = Server::start_with(owner, |_| panic!("no request was accepted"), |_| Err(io::Error::other("accept failed"))).unwrap();
    server.thread.take().unwrap().join().unwrap();
    assert!(ipc::Owner::acquire(&endpoint).unwrap().is_none());
    drop(server);
    assert!(ipc::Owner::acquire(&endpoint).unwrap().is_some());
}

#[test]
fn stopping_the_server_interrupts_an_incomplete_request_and_releases_ownership() {
    let (_dir, endpoint) = fixture();
    let owner = ipc::Owner::acquire(&endpoint).unwrap().unwrap();
    let server = Server::start(owner, |_| panic!("incomplete request was queued")).unwrap();
    let mut stream = ipc::connect(&endpoint).unwrap();
    let stop = AtomicBool::new(false);
    write(&Wait::new(&stop, TIMEOUT), &mut stream, &MAGIC).unwrap();
    thread::sleep(Duration::from_millis(40));
    let before = Instant::now();
    drop(server);
    assert!(before.elapsed() < Duration::from_secs(2), "stop waited for the request deadline");
    assert!(ipc::Owner::acquire(&endpoint).unwrap().is_some());
}

#[test]
fn wire_rejects_wrong_magic_oversized_and_relative_paths() {
    let stop = AtomicBool::new(false);
    let wait = Wait::new(&stop, TIMEOUT);
    for header in [*b"CLD2\x00\x00\x00\x00", *b"CLD1\x01\x00\x01\x00"] {
        assert_eq!(receive(&wait, &mut header.as_slice()).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
    let path = encode_path(Path::new("relative"));
    let mut frame = Vec::from(MAGIC);
    frame.extend_from_slice(&(path.len() as u32).to_le_bytes());
    frame.extend(path);
    assert_eq!(receive(&wait, &mut frame.as_slice()).unwrap_err().kind(), io::ErrorKind::InvalidData);
}

#[test]
fn notice_uri_is_exact_and_never_falls_back_to_a_project_path() {
    use std::ffi::OsString;
    let parse = |args: &[&str]| NoticeClick::argument(args.iter().map(OsString::from));
    let valid = "collab:notice:0123456789abcdef:0000000000000001";
    let click = NoticeClick { session: 0x0123456789abcdef, id: 1 };
    assert_eq!(parse(&[valid]), Some(Some(click)));
    assert_eq!(click.active_id(Some(click.session)), Some(1));
    assert_eq!(click.active_id(Some(click.session + 1)), None);
    assert_eq!(click.active_id(None), None);
    assert_eq!(parse(&[]), None);
    assert_eq!(parse(&["./collab:notice"]), None);
    for invalid in [
        "Collab:notice:0123456789abcdef:0000000000000001",
        "collab:notice:0123456789abcdeF:0000000000000001",
        "collab:notice:0123456789abcdef:0000000000000000",
        "collab:notice:0000000000000000:0000000000000001",
        "collab:notice:0123456789abcdef:1",
        "collab:notice:0123456789abcdef:0000000000000001?arg=x",
        "collab:notice:0123456789abcdef%3A0000000000000001",
        "collab:../project",
    ] {
        assert_eq!(parse(&[invalid]), Some(None), "{invalid}");
    }
    assert_eq!(parse(&[valid, "extra"]), Some(None));
}

#[test]
fn a_notice_only_reaches_an_existing_server_as_an_activation() {
    let (_dir, endpoint) = fixture();
    let click = NoticeClick { session: 9, id: 1 };
    assert!(activate(&endpoint, click).is_err());
    let owner = ipc::Owner::acquire(&endpoint).unwrap().unwrap();
    let (tx, rx) = mpsc::channel();
    let _server = Server::start(owner, move |request| tx.send(request).is_ok()).unwrap();
    assert!(matches!(activate(&endpoint, click).unwrap(), Launch::Forwarded));
    assert_eq!(rx.recv_timeout(TIMEOUT).unwrap(), Request::Activate(click));
}

#[test]
fn notice_wire_rejects_wrong_lengths_and_invalid_ids() {
    let stop = AtomicBool::new(false);
    let wait = Wait::new(&stop, TIMEOUT);
    let mut frame = *b"CLN1\x10\x00\x00\x00\x09\x00\x00\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00";
    assert_eq!(receive(&wait, &mut frame.as_slice()).unwrap(), Request::Activate(NoticeClick { session: 9, id: 1 }));
    assert!(receive(&wait, &mut [&frame[..], &[0]].concat().as_slice()).is_err());
    assert!(receive(&wait, &mut &frame[..23]).is_err());
    frame[8] = 0;
    assert!(receive(&wait, &mut frame.as_slice()).is_err());
    frame[8] = 9;
    frame[4] = 17;
    assert!(receive(&wait, &mut frame.as_slice()).is_err());
}

#[cfg(unix)]
#[test]
fn an_owner_replaces_a_stale_socket_after_taking_the_lock() {
    let (_dir, endpoint) = fixture();
    drop(std::os::unix::net::UnixListener::bind(&endpoint).unwrap());
    assert!(endpoint.exists());
    let owner = ipc::Owner::acquire(&endpoint).unwrap().unwrap();
    let server = Server::start(owner, |request| request == Request::Open(None)).unwrap();
    assert!(matches!(start(&endpoint, None).unwrap(), Launch::Forwarded));
    drop(server);
    assert!(!endpoint.exists());
}
