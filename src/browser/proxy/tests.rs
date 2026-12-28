use super::*;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::sync::mpsc;

use crate::platform::paths::canonical;

const LIMIT: Duration = Duration::from_secs(3);

/// A folder link that needs no privilege: a junction on Windows.
fn link_dir(to: &Path, at: &Path) {
    #[cfg(unix)]
    symlink(to, at).unwrap();
    #[cfg(windows)]
    {
        // `mklink` reads `/name` in a path as a switch.
        let native = |path: &Path| path.components().collect::<std::path::PathBuf>();
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(native(at)).arg(native(to)).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

fn start(worktree: &Path, scratch: &Path) -> Proxy {
    Proxy::start(worktree, scratch, Box::new(|_| None)).unwrap()
}

fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect_timeout(&address, LIMIT).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    stream.set_write_timeout(Some(LIMIT)).unwrap();
    stream
}

fn accept(listener: TcpListener) -> TcpStream {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + LIMIT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(LIMIT)).unwrap();
                stream.set_write_timeout(Some(LIMIT)).unwrap();
                return stream;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            Err(e) => panic!("test listener: {e}"),
        }
    }
}

fn line_head(reader: &mut impl BufRead) -> String {
    let mut result = String::new();
    while !result.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut result).unwrap(), 0);
    }
    result
}

fn exchange(address: SocketAddr, request: &str) -> String {
    let mut socket = connect(address);
    socket.write_all(request.as_bytes()).unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).unwrap();
    reply
}

fn get(proxy: &Proxy, target: &str) -> String {
    exchange(proxy.address(), &format!("GET {target} HTTP/1.1\r\nHost: untrusted.invalid\r\n\r\n"))
}

#[test]
fn browser_proxy_never_resolves_names_and_counts_refusals_by_target() {
    let tmp = tempfile::tempdir().unwrap();
    let proxy = start(tmp.path(), tmp.path());
    for host in ["0.0.0.0", "10.0.0.1", "192.168.1.1", "169.254.1.1", "[2001:db8::1]", "[::ffff:127.0.0.1]", "example.invalid", "api.localhost"] {
        let url = format!("http://{host}:12345/");
        assert!(get(&proxy, &url).starts_with("HTTP/1.1 403"), "{host}");
    }
    assert!(get(&proxy, "http://EXAMPLE.invalid:12345/again").starts_with("HTTP/1.1 403"));
    let blocked = proxy.take_blocked().into_iter().collect::<BTreeMap<_, _>>();
    assert_eq!(blocked.len(), 8);
    assert_eq!(blocked["example.invalid:12345"], 2);
    assert_eq!(blocked["[::ffff:127.0.0.1]:12345"], 1);
    assert!(proxy.take_blocked().is_empty());
    assert!(loopback("127.1.2.3", 80)[0].is_some());
    assert!(loopback("::1", 80)[0].is_some());
    assert!(get(&proxy, "http://arbitrary.invalid@127.0.0.1/").starts_with("HTTP/1.1 400"));
}

#[test]
fn browser_proxy_http_uses_the_target_not_host_and_forwards_a_body() {
    let tmp = tempfile::tempdir().unwrap();
    let proxy = start(tmp.path(), tmp.path());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let destination = listener.local_addr().unwrap();
    thread::scope(|scope| {
        scope.spawn(move || {
            let mut stream = BufReader::new(accept(listener));
            let head = line_head(&mut stream);
            assert!(head.starts_with("POST /?query HTTP/1.1\r\n"), "{head}");
            assert!(head.contains(&format!("Host: {destination}\r\n")));
            assert!(!head.contains("untrusted") && !head.contains("remove-me"));
            let mut body = [0; 4];
            stream.read_exact(&mut body).unwrap();
            assert_eq!(&body, b"form");
            stream.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nyes").unwrap();
        });
        let request = format!(
            "POST http://{destination}?query HTTP/1.1\r\nHost: untrusted.invalid\r\nContent-Length: 4\r\nConnection: keep-alive, X-Hop\r\nX-Hop: remove-me\r\n\r\nform"
        );
        assert!(exchange(proxy.address(), &request).ends_with("\r\nyes"));
    });
}

#[test]
fn browser_proxy_localhost_works_with_either_loopback_family() {
    let tmp = tempfile::tempdir().unwrap();
    // Missing file directories must not disable loopback proxying.
    let proxy = start(&tmp.path().join("no-worktree"), &tmp.path().join("no-scratch"));
    assert!(proxy.file_url(Path::new("index.html")).is_err());
    for ip in [IpAddr::V6(Ipv6Addr::LOCALHOST), IpAddr::V4(Ipv4Addr::LOCALHOST)] {
        let listener = TcpListener::bind((ip, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::scope(|scope| {
            scope.spawn(move || {
                let mut stream = BufReader::new(accept(listener));
                let head = line_head(&mut stream);
                assert!(head.contains(&format!("\r\nHost: localhost:{port}\r\n")), "{head}");
                stream.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nhere").unwrap();
            });
            assert!(get(&proxy, &format!("http://localhost:{port}/")).ends_with("\r\nhere"));
        });
    }
}

#[test]
fn browser_proxy_relay_keeps_the_buffered_bytes_for_connect_and_websocket() {
    let tmp = tempfile::tempdir().unwrap();
    let proxy = start(tmp.path(), tmp.path());
    for upgrade in [false, true] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        thread::scope(|scope| {
            scope.spawn(move || {
                let mut stream = BufReader::new(accept(listener));
                if upgrade {
                    let head = line_head(&mut stream);
                    assert!(head.starts_with("GET /room HTTP/1.1\r\n"));
                    assert!(head.contains("\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n"));
                    stream.get_mut().write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").unwrap();
                }
                let mut frame = [0; 4];
                stream.read_exact(&mut frame).unwrap();
                assert_eq!(&frame, b"ping");
                stream.get_mut().write_all(b"pong").unwrap();
            });
            let mut socket = BufReader::new(connect(proxy.address()));
            let head = if upgrade {
                format!("GET ws://{address}/room HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n")
            } else {
                format!("CONNECT {address} HTTP/1.1\r\nHost: {address}\r\n\r\n")
            };
            socket.get_mut().write_all(format!("{head}ping").as_bytes()).unwrap();
            let head = line_head(&mut socket);
            assert!(head.starts_with(if upgrade { "HTTP/1.1 101" } else { "HTTP/1.1 200" }));
            let mut frame = [0; 4];
            socket.read_exact(&mut frame).unwrap();
            assert_eq!(&frame, b"pong");
        });
    }
}

#[test]
fn browser_site_proxy_matches_origin_before_resolution_and_forwards_http_ws_and_connect() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let local = listener.local_addr().unwrap();
    let (resolve, resolved) = mpsc::channel();
    let proxy = Proxy::start_test_site(
        move |name, port| {
            resolve.send((name.to_owned(), port)).unwrap();
            Ok(vec![SocketAddr::new(Ipv4Addr::new(9, 9, 9, 9).into(), port)])
        },
        move |address| {
            assert_eq!(address.ip(), IpAddr::V4(Ipv4Addr::new(9, 9, 9, 9)));
            Some(local)
        },
    )
    .unwrap();
    assert!(proxy.is_site());
    assert!(proxy.allow_origin(Origin::parse("http://site.test/").unwrap()));
    for request in [
        "GET http://site.test/ HTTP/1.1\r\nHost: other.test\r\n\r\n",
        "GET http://site.test/ HTTP/1.1\r\nHost: site.test\r\nHost: site.test\r\n\r\n",
        "GET http://site.test/ HTTP/1.1\r\n\r\n",
        "GET http://site.test:81/ HTTP/1.1\r\nHost: site.test:81\r\n\r\n",
        "GET http://child.site.test/resource HTTP/1.1\r\nHost: child.site.test\r\n\r\n",
        "GET http://elsewhere.test/redirect HTTP/1.1\r\nHost: elsewhere.test\r\n\r\n",
        "GET ws://other.test/socket HTTP/1.1\r\nHost: other.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n",
        "CONNECT site.test:80 HTTP/1.1\r\nHost: site.test:80\r\n\r\n",
    ] {
        assert!(exchange(proxy.address(), request).starts_with("HTTP/1.1 403"), "{request}");
    }
    assert!(resolved.try_recv().is_err());
    assert_eq!(
        proxy.take_blocked(),
        ["http://child.site.test:80", "http://elsewhere.test:80", "http://other.test:80", "http://site.test:80", "http://site.test:81", "https://site.test:80"]
            .into_iter()
            .zip([1, 1, 1, 3, 1, 1])
            .map(|(s, count)| (s.to_owned(), count))
            .collect::<Vec<_>>()
    );
    let https = Origin::parse("https://site.test/").unwrap();
    assert!(proxy.allow_origin(https.clone()));
    assert!(proxy.allow_origin(https));
    thread::scope(|scope| {
        let accepts = listener.try_clone().unwrap();
        scope.spawn(move || {
            let mut server = BufReader::new(accept(accepts.try_clone().unwrap()));
            assert_eq!(line_head(&mut server), "GET /home?test HTTP/1.1\r\nHost: SITE.test\r\nConnection: close\r\n\r\n");
            server.get_mut().write_all(b"HTTP/1.1 302 Found\r\nLocation: http://elsewhere.test/redirect\r\nContent-Length: 0\r\n\r\n").unwrap();
            drop(server);
            let mut server = BufReader::new(accept(accepts.try_clone().unwrap()));
            let head = line_head(&mut server);
            assert!(head.starts_with("GET /socket HTTP/1.1\r\n"));
            assert!(head.contains("Upgrade: websocket\r\n"));
            server.get_mut().write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n").unwrap();
            let mut first = Some(server);
            for _ in 0..2 {
                let mut server = first.take().unwrap_or_else(|| BufReader::new(accept(accepts.try_clone().unwrap())));
                let mut frame = [0; 4];
                server.read_exact(&mut frame).unwrap();
                assert_eq!(&frame, b"ping");
                server.get_mut().write_all(b"pong").unwrap();
            }
        });
        let redirect = exchange(proxy.address(), "GET http://SITE.test/home?test HTTP/1.1\r\nHost: site.test:80\r\n\r\n");
        assert!(redirect.contains("Location: http://elsewhere.test/redirect\r\n"), "{redirect}");
        for (request, response) in [
            ("GET ws://site.test/socket HTTP/1.1\r\nHost: site.test\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\nping", "HTTP/1.1 101"),
            ("CONNECT SITE.test:443 HTTP/1.1\r\nHost: site.test:443\r\n\r\nping", "HTTP/1.1 200"),
        ] {
            let mut client = BufReader::new(connect(proxy.address()));
            client.get_mut().write_all(request.as_bytes()).unwrap();
            assert!(line_head(&mut client).starts_with(response));
            let mut frame = [0; 4];
            client.read_exact(&mut frame).unwrap();
            assert_eq!(&frame, b"pong");
        }
    });
    assert_eq!(resolved.try_iter().collect::<Vec<_>>(), vec![("site.test".into(), 80), ("site.test".into(), 80), ("site.test".into(), 443)]);
    assert!(proxy.take_blocked().is_empty());
}

#[test]
fn browser_site_proxy_refuses_all_mixed_answers_and_the_local_file_gate() {
    let root = tempfile::tempdir().unwrap();
    let local = start(root.path(), root.path());
    fs::write(root.path().join("index.html"), "local only").unwrap();
    let file = local.file_url(Path::new("index.html")).unwrap();
    assert!(get(&local, &file).ends_with("local only"));
    let origin = Origin::parse(&file).unwrap();
    let local_host = origin.to_string();
    let local_host = local_host.strip_prefix("http://").unwrap();
    let proxy = Proxy::start_site().unwrap();
    assert!(!proxy.allow_origin(origin));
    assert!(proxy.file_origin().is_none());
    assert!(proxy.file_url(Path::new("index.html")).is_err());
    assert!(proxy.take_file_refusals().is_empty());
    assert!(exchange(proxy.address(), &format!("GET {file} HTTP/1.1\r\nHost: {local_host}\r\n\r\n")).starts_with("HTTP/1.1 403"));

    let (attempt, attempts) = mpsc::channel();
    let proxy = Proxy::start_test_site(
        |_, port| Ok(vec![SocketAddr::new(Ipv4Addr::new(9, 9, 9, 9).into(), port), SocketAddr::new(Ipv4Addr::UNSPECIFIED.into(), port)]),
        move |address| {
            attempt.send(address).unwrap();
            None
        },
    )
    .unwrap();
    assert!(proxy.allow_origin(Origin::parse("http://mixed.test/").unwrap()));
    assert!(exchange(proxy.address(), "GET http://mixed.test/item HTTP/1.1\r\nHost: mixed.test\r\n\r\n").starts_with("HTTP/1.1 403"));
    assert_eq!(proxy.take_blocked(), vec![("http://mixed.test:80".into(), 1)]);
    assert!(attempts.try_recv().is_err());
}

#[test]
fn browser_site_proxy_drop_does_not_wait_for_dns() {
    let (begin, began) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let (attempt, attempts) = mpsc::channel();
    let released = Mutex::new(released);
    let proxy = Proxy::start_test_site(
        move |_, port| {
            begin.send(()).unwrap();
            let _ = released.lock().unwrap().recv_timeout(LIMIT);
            Ok(vec![SocketAddr::new(Ipv4Addr::new(9, 9, 9, 9).into(), port)])
        },
        move |address| {
            attempt.send(address).unwrap();
            None
        },
    )
    .unwrap();
    assert!(proxy.allow_origin(Origin::parse("http://slow.test/").unwrap()));
    let mut client = connect(proxy.address());
    client.write_all(b"GET http://slow.test/ HTTP/1.1\r\nHost: slow.test\r\n\r\n").unwrap();
    began.recv_timeout(LIMIT).unwrap();
    let start = Instant::now();
    drop(proxy);
    assert!(start.elapsed() < Duration::from_secs(1));
    let _ = release.send(());
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
    assert!(attempts.try_recv().is_err());
}

fn site_addresses(count: u8) -> impl Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync {
    move |_, port| Ok((1..=count).map(|n| SocketAddr::new(Ipv4Addr::new(9, 9, 9, n).into(), port)).collect())
}

#[test]
fn browser_site_proxy_waits_for_a_slow_address_beside_a_silent_one() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let local = listener.local_addr().unwrap();
    let proxy = Proxy::start_test_site(site_addresses(3), move |address| match address.ip() {
        IpAddr::V4(ip) if ip.octets()[3] == 1 => None,
        IpAddr::V4(ip) if ip.octets()[3] == 2 => {
            thread::sleep(LIMIT);
            None
        }
        _ => {
            thread::sleep(Duration::from_millis(400));
            Some(local)
        }
    })
    .unwrap();
    assert!(proxy.allow_origin(Origin::parse("http://slow.test/").unwrap()));
    let start = Instant::now();
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut server = BufReader::new(accept(listener));
            line_head(&mut server);
            server.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nslow").unwrap();
        });
        let reply = exchange(proxy.address(), "GET http://slow.test/ HTTP/1.1\r\nHost: slow.test\r\n\r\n");
        assert!(reply.ends_with("slow"), "{reply}");
    });
    assert!(start.elapsed() < LIMIT, "{:?}", start.elapsed());
    assert!(proxy.take_unreached().is_empty());
}

#[test]
fn browser_site_proxy_says_why_an_approved_origin_has_no_connection() {
    let proxy = Proxy::start_test_site(
        |name, port| match name {
            "missing.test" => Err(io::ErrorKind::NotFound.into()),
            _ => Ok(vec![SocketAddr::new(Ipv4Addr::new(9, 9, 9, if name == "silent.test" { 1 } else { 2 }).into(), port)]),
        },
        |address| {
            if address.ip() == IpAddr::V4(Ipv4Addr::new(9, 9, 9, 1)) {
                thread::sleep(LIMIT);
            }
            None
        },
    )
    .unwrap();
    thread::scope(|scope| {
        for name in ["missing", "closed", "silent"] {
            let proxy = &proxy;
            assert!(proxy.allow_origin(Origin::parse(&format!("http://{name}.test/")).unwrap()));
            scope.spawn(move || {
                let mut client = connect(proxy.address());
                client.set_read_timeout(Some(LIMIT * 2)).unwrap();
                write!(client, "GET http://{name}.test/ HTTP/1.1\r\nHost: {name}.test\r\n\r\n").unwrap();
                let mut reply = String::new();
                client.read_to_string(&mut reply).unwrap();
                assert!(reply.starts_with("HTTP/1.1 502"), "{reply}");
            });
        }
    });
    let mut said = proxy.take_unreached();
    let silent = said.remove("http://silent.test:80").unwrap();
    let waited = silent.strip_prefix("connect timed out after ").and_then(|rest| rest.strip_suffix(" ms")).unwrap();
    assert!((3000..4000).contains(&waited.parse::<u32>().unwrap()), "{silent}");
    let pair = |name: &str, why: &str| (format!("http://{name}.test:80"), why.to_owned());
    assert_eq!(said, BTreeMap::from([pair("closed", "connect failed"), pair("missing", "the name was not found")]));
    assert!(proxy.take_blocked().is_empty());
}

#[test]
fn browser_site_proxy_leaves_a_pending_connect_for_a_stop_or_a_closed_client() {
    // Each connect outlasts the test, so only a stop ends the row of attempts.
    let silent = || {
        let (attempt, attempts) = mpsc::channel();
        let proxy = Proxy::start_test_site(site_addresses(20), move |address| {
            let _ = attempt.send(address);
            thread::sleep(LIMIT);
            None
        })
        .unwrap();
        assert!(proxy.allow_origin(Origin::parse("http://slow.test/").unwrap()));
        let mut client = connect(proxy.address());
        client.write_all(b"GET http://slow.test/ HTTP/1.1\r\nHost: slow.test\r\n\r\n").unwrap();
        attempts.recv_timeout(LIMIT).unwrap();
        (proxy, client, attempts)
    };
    let (proxy, client, attempts) = silent();
    attempts.recv_timeout(LIMIT).expect("the next address has its turn");
    drop(client);
    thread::sleep(Duration::from_millis(200));
    attempts.try_iter().count();
    assert!(attempts.recv_timeout(Duration::from_millis(600)).is_err());
    drop(proxy);

    for cancel in [false, true] {
        let (proxy, mut client, _attempts) = silent();
        let start = Instant::now();
        if cancel {
            proxy.cancel_handle().stop();
        } else {
            drop(proxy);
        }
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }
}

#[test]
fn browser_proxy_file_gate_checks_tokens_links_paths_and_subresources() {
    let dir = tempfile::tempdir().unwrap();
    let tree = dir.path().join("tree");
    let alias = dir.path().join("tree-link");
    let scratch = dir.path().join("scratch");
    fs::create_dir_all(tree.join("sub")).unwrap();
    fs::create_dir(&scratch).unwrap();
    link_dir(&tree, &alias);
    fs::write(tree.join("sub/index #.html"), r#"<script type="module" src="app.js"></script><img src="icon.svg">"#).unwrap();
    fs::write(tree.join("sub/app.js"), "local app").unwrap();
    fs::write(tree.join("sub/icon.svg"), "<svg></svg>").unwrap();
    fs::write(scratch.join("note.txt"), "scratch file").unwrap();
    fs::write(dir.path().join("outside.txt"), "outside content").unwrap();
    link_dir(dir.path(), &tree.join("sub/up"));
    link_dir(&tree.join("sub"), &tree.join("same"));
    fs::create_dir(tree.join("swap")).unwrap();
    fs::write(tree.join("swap/outside.txt"), "inside content").unwrap();
    #[cfg(unix)]
    symlink(dir.path().join("outside.txt"), tree.join("sub/escape.txt")).unwrap();
    #[cfg(unix)]
    symlink(tree.join("sub/app.js"), tree.join("sub/link.js")).unwrap();
    let proxy = start(&alias, &scratch);
    let url = proxy.file_url(&alias.join("sub/index #.html")).unwrap();
    assert!(url.ends_with("/w/sub/index%20%23.html"));
    let html = get(&proxy, &url);
    assert!(html.contains("Referrer-Policy: no-referrer\r\n"));
    assert!(html.contains(r#"<script type="module" src="app.js">"#));
    assert!(html.contains("X-Content-Type-Options: nosniff\r\n"));
    let prefix = url.rsplit_once('/').unwrap().0;
    let module = get(&proxy, &format!("{prefix}/app.js?cache=false"));
    assert!(module.ends_with("local app") && module.contains("Content-Type: text/javascript; charset=utf-8\r\n"));
    assert!(get(&proxy, &format!("{prefix}/icon.svg")).contains("Content-Type: image/svg+xml\r\n"));
    assert!(get(&proxy, &proxy.file_url(&scratch.join("note.txt")).unwrap()).ends_with("scratch file"));
    assert!(proxy.file_url(&dir.path().join("outside.txt")).is_err());
    assert!(get(&proxy, &proxy.file_url(Path::new("same/app.js")).unwrap()).ends_with("local app"));
    #[cfg(unix)]
    assert!(get(&proxy, &proxy.file_url(Path::new("sub/link.js")).unwrap()).ends_with("local app"));
    let base = url.splitn(4, '/').take(3).collect::<Vec<_>>().join("/");
    for url in [
        format!("{prefix}/escape.txt"),
        format!("{prefix}/up/outside.txt"),
        prefix.to_string(),
        format!("{prefix}/%2e%2e/%2e%2e/outside.txt"),
        format!("{prefix}/%2Fetc%2Fpasswd"),
        format!("{base}/sub/app.js"),
        format!("{base}/wrong/w/sub/app.js"),
    ] {
        assert!(get(&proxy, &url).starts_with("HTTP/1.1 404"), "{url}");
    }
    let old = proxy.file_url(Path::new("swap/outside.txt")).unwrap();
    assert!(get(&proxy, &old).ends_with("inside content"));
    fs::remove_dir_all(tree.join("swap")).unwrap();
    link_dir(dir.path(), &tree.join("swap"));
    assert!(get(&proxy, &old).starts_with("HTTP/1.1 404"));
}

#[test]
fn browser_proxy_file_rule_holds_for_every_name_of_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("secret file.txt");
    fs::write(&secret, "not for the browser").unwrap();
    fs::write(dir.path().join("index.html"), "page").unwrap();
    fs::create_dir(dir.path().join("folder")).unwrap();
    let path = canonical(&secret).unwrap();
    let denied = path.clone();
    let proxy = Proxy::start(dir.path(), dir.path(), Box::new(move |file| (file == denied).then(|| "Denied.".into()))).unwrap();
    let base = proxy.file_url(Path::new("index.html")).unwrap().rsplit_once('/').unwrap().0.to_owned();
    // `\`, a stream, a short name, a last dot or space, a device and a folder.
    for name in [
        "secret%20file.txt",
        "SECRET%20FILE.TXT",
        "secret%20file.txt::$DATA",
        "secret%20file.txt%3A%3A$DATA",
        "SECRET~1.TXT",
        "secret%20file.txt.",
        "secret%20file.txt%20",
        "folder%5C..%5Csecret%20file.txt",
        "folder\\..\\secret%20file.txt",
        "NUL",
        "CON",
        "COM1",
        "folder",
    ] {
        let reply = get(&proxy, &format!("{base}/{name}"));
        assert!(reply.starts_with("HTTP/1.1 404"), "{name}: {reply}");
    }
    let refused = proxy.take_file_refusals();
    assert!(refused.iter().all(|(file, _)| *file == path) && refused.len() == 1, "{refused:?}");
    assert!(proxy.file_url(Path::new("SECRET FILE.TXT")).is_err());
    assert!(proxy.file_url(Path::new("secret file.txt::$DATA")).is_err());
}

#[test]
fn browser_proxy_does_not_lock_a_file_that_it_serves() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("large.txt");
    fs::write(&file, vec![b'a'; 32 * 1024 * 1024]).unwrap();
    let proxy = start(dir.path(), dir.path());
    let mut client = BufReader::new(connect(proxy.address()));
    let url = proxy.file_url(&file).unwrap();
    client.get_mut().write_all(format!("GET {url} HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
    assert!(line_head(&mut client).starts_with("HTTP/1.1 200"));
    // The client reads no more, so the proxy still has the file open.
    fs::OpenOptions::new().append(true).open(&file).unwrap().write_all(b"more").unwrap();
    fs::rename(&file, dir.path().join("moved.txt")).unwrap();
    fs::remove_file(dir.path().join("moved.txt")).unwrap();
}

#[test]
fn browser_proxy_drop_joins_idle_and_relay_workers() {
    let tmp = tempfile::tempdir().unwrap();
    let proxy = start(tmp.path(), tmp.path());
    let state = proxy.state.clone();
    let address = proxy.address();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let target = listener.local_addr().unwrap();
    let (ready, active) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            let mut stream = accept(listener);
            ready.send(()).unwrap();
            let mut buf = [0; 1];
            assert_eq!(stream.read(&mut buf).unwrap(), 0);
        });
        let mut idle = connect(address);
        idle.write_all(b"GET http:").unwrap();
        let mut tunnel = BufReader::new(connect(address));
        tunnel.get_mut().write_all(format!("CONNECT {target} HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
        assert!(line_head(&mut tunnel).starts_with("HTTP/1.1 200"));
        active.recv_timeout(LIMIT).unwrap();
        let deadline = Instant::now() + LIMIT;
        while Arc::strong_count(&state) < 5 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(Arc::strong_count(&state), 5); // test, proxy, listener, both connections
        drop(proxy);
        assert_eq!(Arc::strong_count(&state), 1);
        assert!(TcpStream::connect_timeout(&address, LIMIT).is_err());
        let mut buf = [0; 1];
        assert_eq!(idle.read(&mut buf).unwrap(), 0);
        assert_eq!(tunnel.read(&mut buf).unwrap(), 0);
    });
}

#[test]
fn browser_proxy_streams_open_http_and_keeps_idle_websocket() {
    let tmp = tempfile::tempdir().unwrap();
    let proxy = start(tmp.path(), tmp.path());
    thread::scope(|scope| {
        let mut clients = Vec::new();
        for websocket in [false, true] {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let target = listener.local_addr().unwrap();
            let (release, wait) = mpsc::channel();
            scope.spawn(move || {
                let mut stream = BufReader::new(accept(listener));
                let _ = line_head(&mut stream);
                let header: &[u8] = if websocket {
                    b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n"
                } else {
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ndata\r\n"
                };
                stream.get_mut().write_all(header).unwrap();
                wait.recv_timeout(LIMIT).unwrap();
                stream.get_mut().write_all(if websocket { b"pong" } else { b"4\r\nmore\r\n" }).unwrap();
                let mut buf = [0; 1];
                assert_eq!(stream.read(&mut buf).unwrap(), 0);
            });
            let mut client = BufReader::new(connect(proxy.address()));
            let headers = if websocket { "Connection: Upgrade\r\nUpgrade: websocket\r\n" } else { "" };
            client.get_mut().write_all(format!("GET http://{target}/ HTTP/1.1\r\n{headers}\r\n").as_bytes()).unwrap();
            let head = line_head(&mut client);
            assert!(head.starts_with(if websocket { "HTTP/1.1 101" } else { "HTTP/1.1 200" }));
            if !websocket {
                let mut chunk = [0; 9];
                client.read_exact(&mut chunk).unwrap();
                assert_eq!(&chunk, b"4\r\ndata\r\n");
            }
            clients.push((client, release, websocket));
        }
        thread::sleep(3 * socket::POLL);
        for (client, release, websocket) in &mut clients {
            release.send(()).unwrap();
            let data: &[u8] = if *websocket { b"pong" } else { b"4\r\nmore\r\n" };
            let mut actual = vec![0; data.len()];
            client.read_exact(&mut actual).unwrap();
            assert_eq!(actual, data);
        }
        drop(proxy);
        for (mut client, _, _) in clients {
            assert_eq!(client.read(&mut [0]).unwrap(), 0);
        }
    });
}

#[test]
fn browser_proxy_closes_a_silent_http_stream_when_its_client_leaves() {
    let tmp = tempfile::tempdir().unwrap();
    let proxy = start(tmp.path(), tmp.path());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let target = listener.local_addr().unwrap();
    let (released, eof) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            let mut first = BufReader::new(accept(listener.try_clone().unwrap()));
            assert!(line_head(&mut first).starts_with("GET /events "));
            first.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ndata\r\n").unwrap();
            assert_eq!(first.read(&mut [0]).unwrap(), 0, "the proxy must release the origin without another event");
            released.send(()).unwrap();

            let mut second = BufReader::new(accept(listener));
            assert!(line_head(&mut second).starts_with("GET /next "));
            second.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnext").unwrap();
        });
        let mut client = BufReader::new(connect(proxy.address()));
        client.get_mut().write_all(format!("GET http://{target}/events HTTP/1.1\r\n\r\n").as_bytes()).unwrap();
        assert!(line_head(&mut client).starts_with("HTTP/1.1 200"));
        let mut chunk = [0; 9];
        client.read_exact(&mut chunk).unwrap();
        assert_eq!(&chunk, b"4\r\ndata\r\n");
        drop(client);
        eof.recv_timeout(LIMIT).expect("the origin did not see EOF while the proxy was running");
        assert!(get(&proxy, &format!("http://{target}/next")).ends_with("\r\nnext"));
    });
}

#[test]
fn browser_proxy_file_rule_refuses_subresources_by_resolved_path_once() {
    let dir = tempfile::tempdir().unwrap();
    let page = dir.path().join("index.html");
    let hidden = dir.path().join("hidden.svg");
    fs::write(&page, r#"<img src="hidden.svg"><img src="alias.svg">"#).unwrap();
    fs::write(&hidden, "not for the browser").unwrap();
    link_dir(dir.path(), &dir.path().join("same"));
    #[cfg(unix)]
    symlink(&hidden, dir.path().join("alias.svg")).unwrap();
    let path = canonical(&hidden).unwrap();
    let proxy = Proxy::start(
        dir.path(),
        dir.path(),
        Box::new({
            let path = path.clone();
            move |request| (request == path).then(|| "Read rule denies this file.".into())
        }),
    )
    .unwrap();
    assert_eq!(proxy.file_url(&hidden).unwrap_err(), "Read rule denies this file.");
    let url = proxy.file_url(&page).unwrap();
    assert!(get(&proxy, &url).starts_with("HTTP/1.1 200"));
    let base = url.rsplit_once('/').unwrap().0;
    for file in ["hidden.svg", "same/hidden.svg", "alias.svg"] {
        let response = get(&proxy, &format!("{base}/{file}"));
        assert!(response.starts_with("HTTP/1.1 404") && !response.contains("Read rule"));
    }
    assert_eq!(proxy.take_file_refusals(), vec![(path, "Read rule denies this file.".into())]);
    assert!(proxy.take_file_refusals().is_empty());
    assert!(proxy.take_blocked().is_empty());
}
