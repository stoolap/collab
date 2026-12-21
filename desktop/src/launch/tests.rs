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
        assert_eq!(project.recv_timeout(TIMEOUT).unwrap(), Some(forwarded));
        assert!(matches!(start(&endpoint, None).unwrap(), Launch::Forwarded));
        assert_eq!(project.recv_timeout(TIMEOUT).unwrap(), None);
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

#[cfg(unix)]
#[test]
fn an_owner_replaces_a_stale_socket_after_taking_the_lock() {
    let (_dir, endpoint) = fixture();
    drop(std::os::unix::net::UnixListener::bind(&endpoint).unwrap());
    assert!(endpoint.exists());
    let owner = ipc::Owner::acquire(&endpoint).unwrap().unwrap();
    let server = Server::start(owner, |request| request.is_none()).unwrap();
    assert!(matches!(start(&endpoint, None).unwrap(), Launch::Forwarded));
    drop(server);
    assert!(!endpoint.exists());
}
