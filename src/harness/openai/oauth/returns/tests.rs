//! Desktop's side against a stand-in for the host's Web port.

use super::*;

const LINK: &str =
    "https://auth.openai.com/api/accounts/authorize?response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3APORT%2Fauth%2Fcallback&state=STATE&nonce=n";

fn link(port: u16, state: &str) -> String {
    LINK.replace("PORT", &port.to_string()).replace("STATE", state)
}

/// The host's Web port. It holds `/auth/wait`, and keeps each request whole.
struct Host {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    held: Arc<Mutex<Vec<TcpStream>>>,
}

impl Host {
    fn start(status: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = Self { port: listener.local_addr().unwrap().port(), requests: Arc::default(), held: Arc::default() };
        let (requests, held) = (Arc::clone(&host.requests), Arc::clone(&host.held));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let (requests, held) = (Arc::clone(&requests), Arc::clone(&held));
                std::thread::spawn(move || {
                    loop {
                        let head = head(&mut stream);
                        if head.is_empty() {
                            return;
                        }
                        let waits = head.starts_with("GET /auth/wait?") && status.starts_with("200");
                        lock(&requests).push(head);
                        let mut held = lock(&held);
                        if waits {
                            held.push(stream.try_clone().unwrap());
                        }
                        let body = if waits { "" } else { "<script>HOST-PAGE</script>" };
                        write!(stream, "HTTP/1.1 {status}\r\nSet-Cookie: host=1\r\n\r\n{body}").unwrap();
                        if !waits {
                            return;
                        }
                    }
                });
            }
        });
        host
    }

    fn requests(&self) -> Vec<String> {
        lock(&self.requests).clone()
    }

    /// The sign-in ends on the host.
    fn end(&self) {
        for stream in lock(&self.held).drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// A request to the end of its head; empty when the other side has left.
fn head(stream: &mut TcpStream) -> String {
    let (mut head, mut byte) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|read| read == 1) {
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

fn free_port() -> u16 {
    free_listener().unwrap().local_addr().unwrap().port()
}

fn browse(port: u16, target: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: collab=LOCAL-COOKIE\r\nUser-Agent: LOCAL-AGENT\r\n\r\n").unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response
}

fn closed(port: u16) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if TcpStream::connect(("127.0.0.1", port)).is_err() {
            return true;
        }
        std::thread::sleep(TICK);
    }
    false
}

#[test]
fn only_the_link_that_collab_makes_names_a_port() {
    for port in [1455, 32768, 65535] {
        assert_eq!(sign_in_link(&link(port, "s-_9")), Some((port, "s-_9".into())));
    }
    for port in [0, 22, 80, 1454, 3000, 8377, 32767] {
        assert_eq!(sign_in_link(&link(port, "s")), None, "{port}");
    }
    let good = link(1455, "s");
    for (from, to) in [
        ("https://", "http://"),
        ("auth.openai.com", "auth.openai.com.example.test"),
        ("auth.openai.com", "user@auth.openai.com"),
        ("auth.openai.com", "auth.openai.com:8443"),
        ("/authorize?", "/authorize/?"),
        ("http%3A", "https%3A"),
        ("127.0.0.1", "localhost"),
        ("127.0.0.1", "0.0.0.0"),
        ("127.0.0.1", "u%40127.0.0.1"),
        ("%3A1455", "%3A01455"),
        ("%3A1455", "%3A%2B1455"),
        ("%2Fcallback", "%2Fcallback%2F"),
        ("&nonce=n", "&state=s"),
        ("&nonce=n", "&%73tate=t"),
        ("&nonce=n", "&redirect_uri=http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback"),
        ("state=s", "state="),
        ("state=s", "state=a%0D%0Ab"),
        ("state=s&", ""),
    ] {
        let bad = good.replacen(from, to, 1);
        assert_ne!(bad, good, "{from}");
        assert_eq!(sign_in_link(&bad), None, "{bad}");
    }
}

#[test]
fn only_this_sign_ins_query_reaches_the_host_and_then_the_port_closes() {
    let (host, port, desktop) = (Host::start("200 OK"), free_port(), DesktopReturn::default());
    assert!(desktop.listen(&link(port, "mine"), host.port, || true));
    assert!(desktop.listen(&link(port, "mine"), host.port, || true), "a second click keeps the listener");
    let asked = format!("GET /auth/wait?state=mine HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", host.port);
    assert_eq!(host.requests(), [asked.as_str()]);

    // another sign-in on this computer, a repeated state, another path
    for target in ["/auth/callback?code=OTHER&state=theirs", "/auth/callback?code=OTHER&state=mine&state=theirs", "/auth/callback", "/live", "/"] {
        let response = browse(port, target);
        assert!(response.starts_with("HTTP/1.1 404 ") && !response.contains("OTHER"), "{target}: {response}");
    }
    assert_eq!(host.requests().len(), 1, "nothing of these reaches the host");

    let response = browse(port, "/auth/callback?code=SECRET&state=mine");
    assert!(response.starts_with("HTTP/1.1 200 OK") && response.contains("Sign-in response received."), "{response}");
    assert!(!["SECRET", "HOST-PAGE", "Set-Cookie"].iter().any(|text| response.contains(text)), "{response}");
    let passed = format!("GET /auth/callback?code=SECRET&state=mine HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", host.port);
    assert_eq!(host.requests()[1..], [passed]);
    assert_eq!(lock(&host.held).len(), 1, "both came on one connection");
    assert!(closed(port));
}

#[test]
fn the_port_closes_when_the_host_ends_and_a_new_sign_in_takes_it_at_once() {
    let (host, port, desktop) = (Host::start("200 OK"), free_port(), DesktopReturn::default());
    assert!(desktop.listen(&link(port, "one"), host.port, || true));
    host.end();
    assert!(closed(port));

    assert!(desktop.listen(&link(port, "two"), host.port, || true));
    // the earlier attempt has not ended yet
    assert!(desktop.listen(&link(port, "three"), host.port, || true));
    assert!(browse(port, "/auth/callback?code=c&state=two").starts_with("HTTP/1.1 404 "));
    assert!(browse(port, "/auth/callback?code=c&state=three").starts_with("HTTP/1.1 200 "));

    assert!(desktop.listen(&link(port, "four"), host.port, || true));
    drop(desktop);
    assert!(closed(port));
}

/// The group in a container goes on after its tab closed.
#[test]
fn the_port_closes_with_the_tab_while_the_host_still_waits() {
    let (host, port, desktop) = (Host::start("200 OK"), free_port(), DesktopReturn::default());
    let tab = Arc::new(AtomicBool::new(true));
    let open = Arc::clone(&tab);
    assert!(desktop.listen(&link(port, "s"), host.port, move || open.load(Ordering::Acquire)));
    assert!(browse(port, "/").starts_with("HTTP/1.1 404 "));
    tab.store(false, Ordering::Release);
    assert!(closed(port));
    assert_eq!(host.requests().len(), 1);
}

/// The tab closes after Desktop took the browser's connection, before the
/// request is whole. The rest comes at once, or never.
#[test]
fn a_return_that_is_half_sent_when_the_tab_closes_does_not_reach_the_host() {
    for rest in ["RET&state=s HTTP/1.1\r\n\r\n", ""] {
        let (host, port, desktop) = (Host::start("200 OK"), free_port(), DesktopReturn::default());
        let tab = Arc::new(AtomicBool::new(true));
        let open = Arc::clone(&tab);
        assert!(desktop.listen(&link(port, "s"), host.port, move || open.load(Ordering::Acquire)));
        let mut browser = TcpStream::connect(("127.0.0.1", port)).unwrap();
        browser.write_all(b"GET /auth/callback?code=SEC").unwrap();
        std::thread::sleep(5 * TICK);
        let start = Instant::now();
        tab.store(false, Ordering::Release);
        let _ = browser.write_all(rest.as_bytes());
        let mut page = String::new();
        let _ = browser.read_to_string(&mut page);
        // Not timed with `closed`: Windows takes 2 s to refuse a connection.
        assert!(start.elapsed() < Duration::from_secs(1), "a silent browser does not keep the port");
        assert!(closed(port));
        assert!(!page.contains("Sign-in response received."), "{page}");
        assert_eq!(host.requests().len(), 1, "only the wait: {rest:?}");
    }
}

/// The result of `free_from` on a system that gives the ports `given` in turn
/// and has the ports `used` taken, and the ports that it was asked for.
fn free_of(given: impl IntoIterator<Item = u16>, used: impl Fn(u16) -> bool) -> (io::Result<u16>, Vec<u16>) {
    let (mut given, mut asked) = (given.into_iter(), Vec::new());
    let free = free_from(|port| {
        asked.push(port);
        let port = if port == 0 { given.next().ok_or(io::ErrorKind::AddrNotAvailable)? } else { port };
        if used(port) { Err(io::ErrorKind::AddrInUse.into()) } else { Ok((port, port)) }
    });
    (free, asked)
}

#[test]
fn a_free_port_is_one_that_desktop_opens_also_where_the_system_gives_lower_ones() {
    // the given port, when Desktop opens it
    let (free, asked) = free_of([40000], |_| false);
    assert_eq!((free.unwrap(), asked), (40000, vec![0]));
    // a system that gives only low ones
    let (free, asked) = free_of([15000], |_| false);
    assert_eq!((free.unwrap(), asked), (47768, vec![0, 47768]));
    // the upper one is taken, once and then until the last try
    let (free, asked) = free_of([15000, 15001], |port| port == 47768);
    assert_eq!((free.unwrap(), asked), (47769, vec![0, 47768, 0, 47769]));
    let (free, _) = free_of((15000..15016).chain([40000]), |port| port > 47000);
    assert_eq!(free.unwrap(), 40000);
    // no such port is free: the sign-in still gets one, after a limited number of tries
    let (free, asked) = free_of(15000.., |port| port >= 32768);
    assert_eq!((free.unwrap(), asked.len()), (15016, 34));
    // the system has none
    assert!(free_of([], |_| false).0.is_err());
}

#[test]
fn a_port_in_use_an_older_host_and_no_host_leave_the_paste() {
    let host = Host::start("200 OK");
    let used = free_listener().unwrap();
    let desktop = DesktopReturn::default();
    assert!(!desktop.listen(&link(used.local_addr().unwrap().port(), "s"), host.port, || true));
    assert!(host.requests().is_empty(), "the host is asked only once the port is open");

    let port = free_port();
    assert!(!desktop.listen(&link(port, "s"), Host::start("404 Not Found").port, || true));
    assert!(closed(port));
    assert!(!desktop.listen(&link(port, "s"), free_port(), || true));
    assert!(closed(port));
    assert!(!desktop.listen("https://example.test/", host.port, || true));
    assert!(host.requests().is_empty());
}

/// A host that takes the question and says nothing delays the browser 2 s at most.
#[test]
fn a_silent_host_does_not_keep_the_browser() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let start = Instant::now();
    assert!(!DesktopReturn::default().listen(&link(free_port(), "s"), silent.local_addr().unwrap().port(), || true));
    assert!(start.elapsed() < ASK + Duration::from_secs(1));
}

/// SSH ends while the browser still sends its request, and another program
/// takes the forwarded port.
#[test]
fn a_program_that_takes_the_forwarded_port_gets_nothing() {
    let forward = TcpListener::bind("127.0.0.1:0").unwrap();
    let web = forward.local_addr().unwrap().port();
    let ssh = std::thread::spawn(move || {
        let (mut stream, _) = forward.accept().unwrap();
        assert!(head(&mut stream).starts_with("GET /auth/wait?"));
        stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
        stream
    });
    let (port, desktop) = (free_port(), DesktopReturn::default());
    assert!(desktop.listen(&link(port, "s"), web, || true));
    let mut held = ssh.join().unwrap();
    let mut browser = TcpStream::connect(("127.0.0.1", port)).unwrap();
    browser.write_all(b"GET /auth/callback?code=SEC").unwrap();
    // Desktop reads the request now, and looks at the connection only after it.
    std::thread::sleep(5 * TICK);
    let other = TcpListener::bind(("127.0.0.1", web)).unwrap();
    other.set_nonblocking(true).unwrap();
    held.shutdown(std::net::Shutdown::Both).unwrap();
    browser.write_all(b"RET&state=s HTTP/1.1\r\n\r\n").unwrap();
    let mut page = String::new();
    browser.read_to_string(&mut page).unwrap();
    assert!(page.starts_with("HTTP/1.1 502 ") && !page.contains("SECRET"), "{page}");
    assert!(closed(port));
    assert_eq!(other.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(head(&mut held), "");
}

/// The host refuses the return, or SSH hangs and no answer comes.
#[test]
fn a_return_that_the_host_does_not_take_says_to_paste_it() {
    for answer in ["HTTP/1.1 404 Not Found\r\n\r\n", ""] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let web = listener.local_addr().unwrap().port();
        let wait = connect(web).unwrap();
        let (mut host, _) = listener.accept().unwrap();
        host.write_all(answer.as_bytes()).unwrap();
        let start = Instant::now();
        let page = pass_on("code=SECRET&state=s", wait, web, &|| true);
        assert!(page.starts_with("HTTP/1.1 502 ") && page.contains("Sign-in response not delivered.") && !page.contains("SECRET"), "{page}");
        assert!(page.contains("Copy this page’s address") && page.contains("no-store") && page.contains("no-referrer"), "{page}");
        assert!(start.elapsed() < PASS_ON + Duration::from_secs(1));
    }
}
