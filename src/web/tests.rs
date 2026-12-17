use std::io::{BufRead, Read, Write};
use std::sync::mpsc;

use ring::hmac;

use super::*;

type Attached = (u64, Box<dyn Terminal + Send>);
const FIRST: &[u8] = b"\x1b_tsp;r;{\"r\":\"hello\",\"v\":1,\"term\":\"collab-web\"}\x1b\\";

struct TestInbox(Mutex<u64>, mpsc::Sender<Attached>);
impl Inbox for TestInbox {
    fn reserve(&self) -> u64 {
        let mut current = self.0.lock().unwrap();
        *current += 1;
        *current
    }
    fn attach(&self, generation: u64, terminal: Box<dyn Terminal + Send>, _: Wake) -> bool {
        let current = self.0.lock().unwrap();
        *current == generation && self.1.send((generation, terminal)).is_ok()
    }
}

pub(super) fn test_server() -> (Server, mpsc::Receiver<Attached>) {
    let (manifest, files) = assets::tests::fixture();
    let assets = Assets::embedded(manifest.as_bytes(), &files).unwrap();
    let (send, inbox) = mpsc::channel();
    (Server::start(assets, Arc::new(TestInbox(Mutex::new(0), send))).unwrap(), inbox)
}

struct Client {
    wire: BufReader<TcpStream>,
    host: String,
    page: String,
}

fn tcp(port: u16) -> TcpStream {
    let socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    socket.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
    socket
}

#[test]
fn an_old_package_returns_no_content_for_the_favicon_fallback() {
    let (server, _) = test_server();
    let port = server.port().unwrap();
    let mut stream = tcp(port);
    write!(stream, "GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 204 No Content\r\n"));
    assert!(!headers.contains("Content-Length:"));
    assert!(body.is_empty());
}

impl Client {
    fn connect(port: u16) -> Self {
        let host = format!("127.0.0.1:{port}");
        let mut stream = tcp(port);
        write!(
            stream,
            "GET /live HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
            Sec-WebSocket-Protocol: collab-web.1\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
        )
        .unwrap();
        let mut client = Self { wire: BufReader::new(stream), host, page: String::new() };
        let mut line = String::new();
        client.wire.read_line(&mut line).unwrap();
        assert!(line.starts_with("HTTP/1.1 101 "), "{line}");
        while line != "\r\n" {
            line.clear();
            assert!(client.wire.read_line(&mut line).unwrap() > 0);
        }
        let hello = client.json();
        assert_eq!(hello["t"], "hello");
        client.page = hello["page"].as_str().unwrap().into();
        client
    }

    fn send(&mut self, opcode: u8, bytes: &[u8]) {
        assert!(bytes.len() <= 125);
        let mask = [19, 5, 8, 7];
        let mut packet = vec![0x80 | opcode, 0x80 | bytes.len() as u8];
        packet.extend_from_slice(&mask);
        packet.extend(bytes.iter().enumerate().map(|(i, b)| *b ^ mask[i & 3]));
        self.wire.get_mut().write_all(&packet).unwrap();
    }

    fn recv(&mut self, opcode: u8) -> Vec<u8> {
        let mut head = [0; 2];
        self.wire.read_exact(&mut head).unwrap();
        assert_eq!(head[0], 0x80 | opcode);
        let len = match head[1] {
            n @ 0..=125 => usize::from(n),
            126 => {
                let mut length = [0; 2];
                self.wire.read_exact(&mut length).unwrap();
                usize::from(u16::from_be_bytes(length))
            }
            _ => panic!("Unexpected frame length"),
        };
        let mut bytes = vec![0; len];
        self.wire.read_exact(&mut bytes).unwrap();
        bytes
    }

    fn message(&mut self, value: serde_json::Value) {
        self.send(TEXT, &serde_json::to_vec(&value).unwrap());
    }

    fn json(&mut self) -> serde_json::Value {
        serde_json::from_slice(&self.recv(TEXT)).unwrap()
    }

    fn code(&mut self, code: &str) -> [u8; 32] {
        self.message(json!({ "t": "code", "code": code }));
        let opened = self.json();
        assert_eq!(opened["t"], "open");
        unhex(opened["key"].as_str().unwrap()).unwrap()
    }

    fn answer(&mut self, credential: [u8; 32]) -> String {
        let c = [9; 32];
        self.message(json!({ "t": "resume", "c": hex(&c) }));
        let proof = self.json();
        assert_eq!(proof["t"], "proof");
        let s = unhex(proof["s"].as_str().unwrap()).unwrap();
        let page = unhex(&self.page).unwrap();
        let payload = |label: &[u8]| [label, &[0], &c, &s, self.host.as_bytes(), &page].concat();
        let key = hmac::Key::new(hmac::HMAC_SHA256, &credential);
        let mac = unhex(proof["mac"].as_str().unwrap()).unwrap();
        hmac::verify(&key, &payload(b"collab-web.1 server"), &mac).unwrap();
        hex(hmac::sign(&key, &payload(b"collab-web.1 tab")).as_ref())
    }
}

#[test]
fn group_end_drains_the_final_view_and_refuses_a_pending_browser() {
    for (restart, reason) in [(false, ENDED), (true, RESTART)] {
        let (server, inbox) = test_server();
        let port = server.port().unwrap();
        let mut replaced = Client::connect(port);
        replaced.code(&server.pairing_code().unwrap());
        replaced.send(BINARY, FIRST);
        let (_, previous) = inbox.recv_timeout(Duration::from_secs(2)).unwrap();

        let mut tab = Client::connect(port);
        let key = tab.code(&server.pairing_code().unwrap());
        tab.send(BINARY, FIRST);
        let (_, mut terminal) = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
        let mut waiting = Client::connect(port);
        let answer = waiting.answer(key);
        let mut pairing = Client::connect(port);
        let code = server.pairing_code().unwrap();

        server.group_closing(restart);
        terminal.write(b"final group view").unwrap();
        drop(previous);
        drop(terminal);
        assert_eq!(replaced.recv(CLOSE), REPLACED.to_be_bytes());
        assert_eq!(tab.recv(BINARY), b"final group view");
        assert_eq!(tab.recv(CLOSE), reason.to_be_bytes());
        waiting.message(json!({ "t": "answer", "mac": answer }));
        assert_eq!(waiting.recv(CLOSE), reason.to_be_bytes());
        pairing.message(json!({ "t": "code", "code": code }));
        assert_eq!(pairing.recv(CLOSE), reason.to_be_bytes());
        let mut newcomer = Client::connect(port);
        assert_eq!(newcomer.recv(CLOSE), reason.to_be_bytes());
        assert!(inbox.try_recv().is_err());
    }
}

#[test]
fn a_browser_that_does_not_read_cannot_delay_group_end() {
    let (server, inbox) = test_server();
    let mut tab = Client::connect(server.port().unwrap());
    tab.code(&server.pairing_code().unwrap());
    tab.send(BINARY, FIRST);
    let (_, mut terminal) = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let large = vec![0; 7 << 20];
    terminal.write(&large).unwrap();
    server.group_closing(false);
    let start = Instant::now();
    drop(terminal);
    drop(server);
    assert!(start.elapsed() < Duration::from_secs(3));
    drop(tab);
}

#[test]
fn old_proof_and_queued_input_are_discarded_and_pending_open_gets_4000() {
    let (server, inbox) = test_server();
    let port = server.port().unwrap();
    let mut old = Client::connect(port);
    assert!(!server.pairing_code_pending());
    let code = server.pairing_code().unwrap();
    assert!(server.pairing_code_pending());
    let key = old.code(&code);
    assert!(!server.pairing_code_pending());
    assert!(inbox.try_recv().is_err());
    old.send(BINARY, FIRST);
    old.send(BINARY, b"typing");
    let (old_generation, mut terminal) = inbox.recv_timeout(Duration::from_secs(1)).unwrap();
    let mut buf = [0; 128];
    let n = terminal.read(&mut buf, Some(Duration::from_secs(1))).unwrap().unwrap();
    assert_eq!(&buf[..n], FIRST);
    let n = terminal.read(&mut buf, Some(Duration::from_secs(1))).unwrap().unwrap();
    assert_eq!(&buf[..n], b"typing");

    let mut delayed_proof = Client::connect(port);
    let old_answer = delayed_proof.answer(key);
    let mut pending = Client::connect(port);
    let new_key = pending.code(&server.pairing_code().unwrap());
    assert_eq!(old.recv(CLOSE), REPLACED.to_be_bytes());
    assert_eq!(terminal.read(&mut buf, None).unwrap(), Some(0));
    assert!(terminal.write(b"stale").is_err());
    delayed_proof.message(json!({ "t": "answer", "mac": old_answer }));
    assert_eq!(delayed_proof.recv(CLOSE), REFUSED.to_be_bytes());

    let mut current = Client::connect(port);
    let answer = current.answer(new_key);
    current.message(json!({ "t": "answer", "mac": answer }));
    assert_eq!(current.json(), json!({ "t": "open" }));
    assert_eq!(pending.recv(CLOSE), REPLACED.to_be_bytes());
    assert!(inbox.try_recv().is_err());
    current.send(BINARY, FIRST);
    let (generation, mut terminal) = inbox.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(generation > old_generation);
    terminal.write(b"new view").unwrap();
    assert_eq!(current.recv(BINARY), b"new view");
    drop(server);
    assert_eq!(current.recv(CLOSE), ENDED.to_be_bytes());
}

#[test]
fn shutdown_cancels_an_incomplete_http_request_and_bad_hello_only_closes_its_tab() {
    let (server, inbox) = test_server();
    let port = server.port().unwrap();
    let mut partial = tcp(port);
    partial.write_all(b"GET / HTTP/1.1\r\nHost: ").unwrap();
    let mut bad = Client::connect(port);
    bad.code(&server.pairing_code().unwrap());
    bad.send(BINARY, b"not a hello");
    assert_eq!(bad.recv(CLOSE), INVALID.to_be_bytes());
    assert!(inbox.try_recv().is_err());
    let mut page = tcp(port);
    write!(page, "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
    let mut text = String::new();
    page.read_to_string(&mut text).unwrap();
    assert!(text.starts_with("HTTP/1.1 200 "));
    let at = Instant::now();
    drop(server);
    assert!(at.elapsed() < Duration::from_secs(2));
}

#[test]
fn an_unanswered_proof_closes_without_refusing_the_key() {
    let (server, _) = test_server();
    let port = server.port().unwrap();
    let key = Client::connect(port).code(&server.pairing_code().unwrap());
    let next_code = server.pairing_code().unwrap();
    let mut slow = Client::connect(port);
    slow.answer(key);
    slow.wire.get_mut().set_read_timeout(Some(Duration::from_secs(7))).unwrap();
    assert_eq!(slow.wire.read(&mut [0; 1]).unwrap(), 0);

    let mut current = Client::connect(port);
    let answer = current.answer(key);
    current.message(json!({ "t": "answer", "mac": answer }));
    assert_eq!(current.json(), json!({ "t": "open" }));
    let wrong = if next_code == "000000" { "123456" } else { "000000" };
    let mut pairing = Client::connect(port);
    pairing.message(json!({ "t": "code", "code": wrong }));
    assert_eq!(pairing.json(), json!({ "t": "no", "why": "wrong", "left": 4 }));
}

#[test]
fn missing_first_hello_allows_the_same_key_to_reconnect() {
    let (server, inbox) = test_server();
    let port = server.port().unwrap();
    let mut slow = Client::connect(port);
    let key = slow.code(&server.pairing_code().unwrap());
    slow.wire.get_mut().set_read_timeout(Some(Duration::from_secs(7))).unwrap();
    assert_eq!(slow.recv(CLOSE), 1000u16.to_be_bytes());
    assert!(inbox.try_recv().is_err());

    let mut current = Client::connect(port);
    let answer = current.answer(key);
    current.message(json!({ "t": "answer", "mac": answer }));
    assert_eq!(current.json(), json!({ "t": "open" }));
    current.send(BINARY, FIRST);
    assert!(inbox.recv_timeout(Duration::from_secs(1)).is_ok());
}

#[test]
fn a_fresh_challenge_rejects_an_old_answer_from_the_same_key() {
    let (server, _) = test_server();
    let port = server.port().unwrap();
    let key = Client::connect(port).code(&server.pairing_code().unwrap());
    let mut previous = Client::connect(port);
    let old_answer = previous.answer(key);
    previous.message(json!({ "t": "answer", "mac": old_answer }));
    assert_eq!(previous.json(), json!({ "t": "open" }));

    let mut replay = Client::connect(port);
    assert_ne!(replay.answer(key), old_answer);
    replay.message(json!({ "t": "answer", "mac": old_answer }));
    assert_eq!(replay.recv(CLOSE), REFUSED.to_be_bytes());
}

#[test]
fn the_updated_package_keeps_the_port_and_requires_proof_of_the_new_page() {
    let (server, inbox) = test_server();
    let port = server.port().unwrap();
    let mut browser = Client::connect(port);
    let key = browser.code(&server.pairing_code().unwrap());
    browser.send(BINARY, FIRST);
    let (generation, mut terminal) = inbox.recv_timeout(Duration::from_secs(1)).unwrap();
    let (manifest, mut files) = assets::tests::fixture();
    assert!(!server.replace_assets(Assets::embedded(manifest.as_bytes(), &files).unwrap()));
    files[1].1 = b"<title>New page</title>";
    let digest = |bytes: &[u8]| hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref());
    let manifest: String = files.iter().map(|(path, bytes)| format!("{}  {path}\n", digest(bytes))).collect();
    assert!(server.replace_assets(Assets::embedded(manifest.as_bytes(), &files).unwrap()));
    assert_eq!(browser.recv(CLOSE), RESTART.to_be_bytes());
    assert_eq!(terminal.read(&mut [0; 16], None).unwrap(), Some(0));
    let mut new = Client::connect(port);
    assert_ne!(browser.page, new.page);
    let mac = new.answer(key);
    new.message(json!({ "t": "answer", "mac": mac }));
    assert_eq!(new.json(), json!({ "t": "open" }));
    new.send(BINARY, FIRST);
    let (next, mut terminal) = inbox.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(next > generation);
    terminal.write(b"last frame").unwrap();
    drop(terminal);
    assert_eq!(new.recv(BINARY), b"last frame");
    assert_eq!(new.recv(CLOSE), 1000u16.to_be_bytes());
}
