//! Tests of the HTTP client: addresses, stops, deadlines, TLS and the connection queue.

use super::*;

#[test]
fn a_url_splits_as_the_start_check_and_the_connection_read_it() {
    let ok = |url| split(url).unwrap();
    assert_eq!(ok("http://[::1]/v1"), (false, "[::1]", "::1", 80, "/v1"));
    assert_eq!(ok("http://[::1]:9/v1"), (false, "[::1]:9", "::1", 9, "/v1"));
    assert_eq!(ok("https://h.example"), (true, "h.example", "h.example", 443, "/"));
    assert_eq!(ok("http://127.0.0.1:9/v1/responses"), (false, "127.0.0.1:9", "127.0.0.1", 9, "/v1/responses"));
    // the host's address as the connection asks for it
    let (_, _, host, port, _) = ok("http://[::1]:9/v1");
    assert!((host, port).to_socket_addrs().unwrap().all(|a| a.ip().is_loopback() && a.port() == 9));
    for bad in [
        "http://[::1]:x/v1",
        "http://h:99999/",
        "http://h:/",
        "http://[::1/v1",
        "http://[::1]x/",
        "http://[::1]x]/",
        "http://[::1]]/",
        "http://h/v1 x",
        "http://h/v1\r\nX: y",
        "http://h/v1\t",
        "http://h/\u{85}",
        "http:///v1",
        "http://u@h/",
        "ftp://h/",
    ] {
        assert!(matches!(split(bad), Err(Error::Bad(_))), "{bad}");
    }
}

/// The most a stopped call may take in a test. A few `TICK`s are usual, but
/// a hosted machine can give a test no CPU for longer than that. A call that
/// does not see /stop runs until `CONNECT`.
const SOON: Duration = Duration::from_secs(5);

/// The time a POST to `url` of `body` takes to end when /stop comes
/// at `after`, and whether it ended as stopped.
fn stopped_after(url: &str, body: &[u8], after: Duration) -> (Duration, bool) {
    let stop = AtomicBool::new(after.is_zero());
    let started = Instant::now();
    let set = OnceLock::new();
    std::thread::scope(|s| {
        if !after.is_zero() {
            s.spawn(|| {
                std::thread::sleep(after);
                set.set(Instant::now()).unwrap();
                stop.store(true, Ordering::Relaxed);
            });
        }
        let stopped = matches!(post(url, &[], body, &[], &stop, Duration::from_secs(60)), Err(Error::Stopped));
        (set.get().unwrap_or(&started).elapsed(), stopped)
    })
}

/// /stop before the request makes no connection; one while the body
/// waits on a host that reads none, or on one that reads a little at
/// a time, ends it `SOON`.
#[test]
fn a_stop_ends_a_write_that_waits_or_moves_slowly() {
    use std::net::TcpListener;
    let after = Duration::from_millis(300);
    let body = vec![b'a'; 64 << 20];
    // reads none: the body fills both sides' buffers, then waits
    let deaf = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", deaf.local_addr().unwrap());
    let (none, stopped) = stopped_after(&url, b"{}", Duration::ZERO);
    assert!(stopped && none < SOON, "stopped before: {none:?}");
    let (waits, stopped) = stopped_after(&url, &body, after);
    assert!(stopped, "the write that waits");
    // reads 16 KB each 5 ms: each write moves a little
    let slow = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/v1", slow.local_addr().unwrap());
    std::thread::spawn(move || {
        let Ok((mut s, _)) = slow.accept() else { return };
        let mut buf = [0; 16 << 10];
        while s.read(&mut buf).is_ok_and(|n| n > 0) {
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let (moves, stopped) = stopped_after(&url, &body, after);
    assert!(stopped, "the write that moves slowly");
    eprintln!("back after /stop: write that waits {waits:?}, that moves slowly {moves:?}");
    assert!(waits < SOON && moves < SOON, "waits {waits:?}, moves {moves:?}");
}

fn loopback_tls() -> (Arc<rustls::ClientConfig>, Arc<rustls::ServerConfig>) {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
    // A self-signed localhost certificate and its test-only key.
    let pem = include_bytes!("../../tests/fixtures/loopback-test-tls.pem");
    let cert = CertificateDer::from_pem_slice(pem).unwrap();
    let key = PrivateKeyDer::from_pem_slice(pem).unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let client = rustls::ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    let server = rustls::ServerConfig::builder().with_no_client_auth().with_single_cert(vec![cert], key).unwrap();
    (Arc::new(client), Arc::new(server))
}

fn memory_tls() -> (rustls::ClientConnection, rustls::ServerConnection) {
    let (client, server) = loopback_tls();
    let mut client = rustls::ClientConnection::new(client, "localhost".try_into().unwrap()).unwrap();
    let mut server = rustls::ServerConnection::new(server).unwrap();
    for _ in 0..8 {
        let mut records = Vec::new();
        client.write_tls(&mut records).unwrap();
        server.read_tls(&mut records.as_slice()).unwrap();
        server.process_new_packets().unwrap();
        records.clear();
        server.write_tls(&mut records).unwrap();
        client.read_tls(&mut records.as_slice()).unwrap();
        client.process_new_packets().unwrap();
        if !client.is_handshaking() && !server.is_handshaking() {
            return (client, server);
        }
    }
    panic!("in-memory handshake did not finish");
}

#[test]
fn tls_put_continues_when_a_partial_record_leaves_the_send_buffer_full() {
    struct Burst {
        writes: usize,
        block_until: usize,
        wire: Vec<u8>,
    }
    impl Read for Burst {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::WouldBlock.into())
        }
    }
    impl Write for Burst {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            let bytes = match self.writes {
                1 => &bytes[..1],
                n if n <= self.block_until => return Err(io::ErrorKind::WouldBlock.into()),
                _ => bytes,
            };
            self.wire.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let stop = AtomicBool::new(false);
    let clock = Clock { stop: &stop, idle: CONNECT, heard: Instant::now(), until: None };
    let body: Vec<_> = (0..1000).map(|i| (i % 251) as u8).collect();
    let prefix = [b'H'; 32];
    // Allow rustls's post-write attempt to drain the record, then test it blocked too.
    for block_until in [2, 3] {
        let (mut client, mut server) = memory_tls();
        client.set_buffer_limit(Some(prefix.len()));
        client.writer().write_all(&prefix).unwrap();
        let mut stream = rustls::StreamOwned::new(client, Burst { writes: 0, block_until, wire: Vec::new() });
        put_parts(&mut stream, &[&body[..83], &body[83..]], &clock, |s| s.conn.wants_write())
            .unwrap_or_else(|err| panic!("blocked through write {block_until}: {err:?}"));
        assert!(!stream.conn.wants_write());
        let mut wire = stream.sock.wire.as_slice();
        let mut received = Vec::new();
        while !wire.is_empty() {
            assert_ne!(server.read_tls(&mut wire).unwrap(), 0);
            let count = server.process_new_packets().unwrap().plaintext_bytes_to_read();
            let at = received.len();
            received.resize(at + count, 0);
            server.reader().read_exact(&mut received[at..]).unwrap();
        }
        assert_eq!(received, [prefix.as_slice(), &body].concat());
    }
}

#[test]
fn zero_write_without_pending_tls_remains_an_error() {
    let stop = AtomicBool::new(false);
    let clock = Clock { stop: &stop, idle: CONNECT, heard: Instant::now(), until: None };
    let mut conn = io::Cursor::new(&mut [][..]);
    assert!(matches!(put_parts(&mut conn, &[b"body"], &clock, |_| false), Err(Error::Io(e)) if e.kind() == io::ErrorKind::WriteZero));
}

#[test]
fn a_tls_write_without_socket_progress_checks_stop_and_both_deadlines() {
    struct Blocked<'a>(Option<&'a AtomicBool>);
    impl Read for Blocked<'_> {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::WouldBlock.into())
        }
    }
    impl Write for Blocked<'_> {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            if let Some(stop) = self.0 {
                stop.store(true, Ordering::Relaxed);
            }
            Err(io::ErrorKind::WouldBlock.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    for mode in ["stop", "late", "connect"] {
        let stop = AtomicBool::new(false);
        let (mut client, _) = memory_tls();
        client.writer().write_all(b"pending").unwrap();
        let mut stream = rustls::StreamOwned::new(client, Blocked((mode == "stop").then_some(&stop)));
        let at = Instant::now();
        let until = (mode == "late").then(|| at + TICK);
        let clock = Clock { stop: &stop, idle: CONNECT, heard: at, until };
        let result = put_parts(&mut stream, &[b"body"], &clock, |s| s.conn.wants_write());
        assert!(stream.conn.wants_write());
        match mode {
            "stop" => assert!(matches!(result, Err(Error::Stopped)) && at.elapsed() < SOON, "{result:?}"),
            "late" => assert!(matches!(result, Err(Error::Late)), "{result:?}"),
            _ => {
                assert!(matches!(result, Err(Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock));
                assert!(at.elapsed() >= CONNECT);
            }
        }
    }
}

#[test]
fn a_large_tls_body_arrives_whole_at_a_slow_reader() {
    let (client, server) = loopback_tls();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let sock = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (peer, _) = listener.accept().unwrap();
    for s in [&sock, &peer] {
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }
    let stop = AtomicBool::new(false);
    let sock = TlsSocket { socket: sock, stop: &stop, until: None };
    let mut tls = rustls::StreamOwned::new(rustls::ClientConnection::new(client, "localhost".try_into().unwrap()).unwrap(), sock);
    let mut peer = rustls::StreamOwned::new(rustls::ServerConnection::new(server).unwrap(), peer);
    let body: Vec<_> = (0..6 << 20).map(|i| (i % 251) as u8).collect();
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut received = [0; 16 << 10];
            for expected in body.chunks(received.len()) {
                std::thread::sleep(Duration::from_millis(1));
                let received = &mut received[..expected.len()];
                peer.read_exact(received).unwrap();
                assert!(received == expected, "the TLS body changed");
            }
            peer.write_all(b"K").unwrap();
            peer.flush().unwrap();
        });
        while tls.conn.is_handshaking() {
            tls.conn.complete_io(&mut tls.sock).unwrap();
        }
        let clock = Clock { stop: &stop, idle: Duration::from_secs(5), heard: Instant::now(), until: None };
        let mut conn = Conn::Tls(Box::new(tls));
        put(&mut conn, &[&body], &clock).unwrap();
        assert!(matches!(&conn, Conn::Tls(tls) if !tls.conn.wants_write()));
        let mut ack = [0];
        conn.read_exact(&mut ack).unwrap();
        assert_eq!(&ack, b"K");
    });
}

#[test]
fn tls_handshake_checks_stop_and_deadline_between_socket_reads() {
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("https://{}/v1", listener.local_addr().unwrap());
    assert!(matches!(post(&url, &[], b"{}", &[], &AtomicBool::new(true), Duration::from_secs(5)), Err(Error::Stopped)));
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock));
    listener.set_nonblocking(false).unwrap();
    for deadline in [false, true] {
        let stop = AtomicBool::new(false);
        // The connection comes before it, also on a slow machine.
        let until = deadline.then(|| Instant::now() + 20 * TICK);
        std::thread::scope(|s| {
            s.spawn(|| {
                let (mut peer, _) = listener.accept().unwrap();
                peer.set_read_timeout(Some(SOON)).unwrap();
                assert_ne!(peer.read(&mut [0; 4096]).unwrap(), 0);
                // A partial handshake record, arriving without a pause as long as TICK, past the deadline.
                peer.write_all(&[22, 3, 3, 4, 0]).unwrap();
                for i in 0..400 {
                    if i == 3 && !deadline {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if peer.write_all(&[0]).is_err() {
                        break;
                    }
                    std::thread::sleep(TICK / 10);
                }
            });
            let error = send("POST", None, &url, &[], b"", &[], &stop, Duration::from_secs(5), until).err().unwrap();
            assert!(if deadline { matches!(error, Error::Late) } else { matches!(error, Error::Stopped) }, "{error:?}");
        });
    }
}

#[test]
fn tls_application_record_checks_stop_deadline_and_idle() {
    let (client, server) = loopback_tls();
    for mode in ["stop", "late", "idle"] {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let sock = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (peer, _) = listener.accept().unwrap();
        // For the handshake. The read under test waits only TICK.
        sock.set_read_timeout(Some(SOON)).unwrap();
        peer.set_read_timeout(Some(SOON)).unwrap();
        let stop = AtomicBool::new(false);
        let (ready, start) = mpsc::channel();
        std::thread::scope(|s| {
            let (stop, server) = (&stop, server.clone());
            s.spawn(move || {
                let mut peer = rustls::StreamOwned::new(rustls::ServerConnection::new(server).unwrap(), peer);
                peer.read_exact(&mut [0; 1]).unwrap();
                start.recv_timeout(SOON).unwrap();
                // Raw fragment of an application data record after a valid handshake.
                peer.sock.write_all(&[23, 3, 3, 4, 0]).unwrap();
                if mode == "idle" {
                    // Leave the record incomplete while the client waits.
                    let _ = peer.sock.read(&mut [0; 1]);
                    return;
                }
                for i in 0..80 {
                    if i == 3 && mode == "stop" {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if peer.sock.write_all(&[0]).is_err() {
                        break;
                    }
                    std::thread::sleep(TICK / 10);
                }
            });
            let sock = TlsSocket { socket: sock, stop, until: None };
            let mut tls = rustls::StreamOwned::new(rustls::ClientConnection::new(client.clone(), "localhost".try_into().unwrap()).unwrap(), sock);
            while tls.conn.is_handshaking() {
                tls.conn.complete_io(&mut tls.sock).unwrap();
            }
            tls.write_all(b"G").unwrap();
            tls.flush().unwrap();
            tls.sock.socket.set_read_timeout(Some(TICK)).unwrap();
            let until = (mode == "late").then(|| Instant::now() + 3 * TICK);
            tls.sock.until = until;
            let idle = if mode == "idle" { 2 * TICK } else { Duration::from_secs(5) };
            let clock = Clock { stop, idle, heard: Instant::now(), until };
            let mut res =
                Response { status: 200, headers: Vec::new(), r: BufReader::new(Conn::Tls(Box::new(tls))), framing: Framing::Close, clock, size: Vec::new() };
            ready.send(()).unwrap();
            let error = res.line(&mut Vec::new()).unwrap_err();
            assert!(matches!((mode, &error), ("stop", Error::Stopped) | ("late", Error::Late) | ("idle", Error::Idle)), "{mode}: {error:?}");
        });
    }
}

/// Stop while two workers wait. Neither caller waits for the worker,
/// and another caller can stop while it waits for a free place.
#[test]
fn a_stop_ends_a_connect_and_stopped_ones_stay_few() {
    static LIVE: Connections = Connections::new(2);
    let running = || LIVE.state.lock().unwrap().running;
    let stop = Arc::new(AtomicBool::new(false));
    let clock = Clock { stop: &stop, idle: Duration::from_secs(60), heard: Instant::now(), until: None };
    let mut held = Vec::new();
    for n in 1..=2 {
        stop.store(false, Ordering::Relaxed);
        let (release, blocked) = mpsc::channel::<()>();
        let stop_worker = stop.clone();
        let started = Instant::now();
        let got = connect_on("", 0, &clock, &LIVE, move |_, _, _| {
            stop_worker.store(true, Ordering::Relaxed);
            let _ = blocked.recv_timeout(CONNECT);
            Err(Error::Stopped)
        });
        assert!(matches!(got, Err(Error::Stopped)), "{got:?}");
        assert!(started.elapsed() < SOON);
        assert_eq!(running(), n);
        held.push(release);
    }
    stop.store(false, Ordering::Relaxed);
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(TICK);
            stop.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let got = connect_on("", 0, &clock, &LIVE, |_, _, _| panic!("no slot is free"));
        assert!(matches!(got, Err(Error::Stopped)), "{got:?}");
        assert!(started.elapsed() < SOON);
    });
    assert_eq!(running(), 2);
    drop(held);
    let deadline = Instant::now() + SOON;
    while running() != 0 {
        assert!(Instant::now() < deadline, "the workers did not return their slots");
        std::thread::sleep(TICK / 10);
    }
}

/// The waiting callers get the places in the order they came. One
/// stopped before it starts never waits; one stopped while it waits
/// leaves the queue and holds up nobody behind it.
#[test]
fn connects_wait_first_in_first_out_and_a_stopped_one_leaves_the_queue() {
    static POOL: Connections = Connections::new(1);
    fn clock(stop: &AtomicBool) -> Clock<'_> {
        Clock { stop, idle: Duration::from_secs(5), heard: Instant::now(), until: Some(Instant::now() + Duration::from_secs(5)) }
    }
    let waiting = || POOL.state.lock().unwrap().waiting.len();
    let stops = [const { AtomicBool::new(false) }; 4];
    let held = POOL.take(&clock(&stops[0])).unwrap();
    assert!(matches!(POOL.take(&clock(&AtomicBool::new(true))), Err(Error::Stopped)));
    assert_eq!(waiting(), 0);
    let (tx, served) = mpsc::channel();
    std::thread::scope(|s| {
        let mut callers: Vec<_> = (0..4)
            .map(|n| {
                let (tx, stop) = (tx.clone(), &stops[n]);
                let caller = s.spawn(move || {
                    let place = POOL.take(&clock(stop))?;
                    tx.send(n).unwrap();
                    drop(place);
                    Ok(())
                });
                let deadline = Instant::now() + Duration::from_secs(5);
                while waiting() != n + 1 {
                    assert!(Instant::now() < deadline, "caller {n} does not wait");
                    std::thread::yield_now();
                }
                caller
            })
            .collect();
        stops[1].store(true, Ordering::Relaxed);
        let stopped: Result<(), Error> = callers.remove(1).join().unwrap();
        assert!(matches!(stopped, Err(Error::Stopped)), "{stopped:?}");
        assert_eq!(waiting(), 3);
        assert!(served.try_recv().is_err(), "no place is free");
        drop(held);
        for caller in callers {
            caller.join().unwrap().unwrap();
        }
    });
    assert_eq!(served.try_iter().collect::<Vec<_>>(), [0, 2, 3]);
    let state = POOL.state.lock().unwrap();
    assert!(state.running == 0 && state.waiting.is_empty());
}

/// A 3xx is the answer: its `Location` is not followed, nor kept
/// unless asked for.
#[test]
fn a_redirect_is_the_answer_and_not_followed() {
    use std::net::TcpListener;
    let b = TcpListener::bind("127.0.0.1:0").unwrap();
    b.set_nonblocking(true).unwrap();
    let a = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/a", a.local_addr().unwrap());
    let to = format!("http://{}/b?secret=s3", b.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut s, _) = a.accept().unwrap();
        // Read the whole request, its body `{}` last: a close with
        // unread bytes sends a reset that can beat the answer.
        let mut got = Vec::new();
        let mut buf = [0; 4096];
        while !got.ends_with(b"\r\n\r\n{}") {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0, "the request ended early");
            got.extend_from_slice(&buf[..n]);
        }
        write!(s, "HTTP/1.1 307 Temporary Redirect\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n").unwrap();
    });
    let stop = AtomicBool::new(false);
    let res = post(&url, &[], b"{}", &["Mcp-Session-Id"], &stop, Duration::from_secs(5)).unwrap();
    server.join().unwrap();
    assert_eq!(res.status, 307);
    assert_eq!(res.header("Location"), None);
    assert!(b.accept().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock), "the redirect's target got a connection");
}

#[test]
fn the_whole_response_head_has_a_byte_limit() {
    use std::net::TcpListener;
    for extra in [0, 1] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut conn);
            let mut line = Vec::new();
            loop {
                line.clear();
                assert!(reader.read_until(b'\n', &mut line).unwrap() > 0);
                if line == b"\r\n" {
                    break;
                }
            }
            let mut head = b"HTTP/1.1 200 OK\r\n".to_vec();
            for _ in 0..3 {
                head.extend_from_slice(b"X-Pad: ");
                head.resize(head.len() + LINE_MAX / 4, b'a');
                head.extend_from_slice(b"\r\n");
            }
            head.extend_from_slice(b"X-Pad: ");
            head.resize(LINE_MAX + extra - 4, b'a');
            head.extend_from_slice(b"\r\n\r\n");
            let _ = conn.write_all(&head);
        });
        let stop = AtomicBool::new(false);
        let reply = get(&url, &[], &stop, Duration::from_secs(5));
        server.join().unwrap();
        if extra == 0 {
            assert_eq!(reply.unwrap().status, 200);
        } else {
            assert!(matches!(reply, Err(Error::Bad("the answer's head is too long"))));
        }
    }
}

/// A connect its wait left tries no further address.
#[test]
fn a_connect_left_by_its_wait_tries_no_further_address() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    assert!(matches!(open("127.0.0.1", port, &AtomicBool::new(true)), Err(Error::Stopped)));
    assert!(l.accept().is_err_and(|e| e.kind() == io::ErrorKind::WouldBlock), "no connection");
    assert!(open("127.0.0.1", port, &AtomicBool::new(false)).is_ok());
}
