use std::io::{BufRead, Read, Write};
use std::sync::mpsc;

use ring::hmac;

use super::*;
use crate::harness::openai::oauth::tests::Remote;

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
    server_with_data(None)
}

fn server_with_data(data: Option<&Path>) -> (Server, mpsc::Receiver<Attached>) {
    let (manifest, files) = assets::tests::fixture();
    let assets = Assets::embedded(manifest.as_bytes(), &files).unwrap();
    server_with_assets(assets, data, Path::new("/test"))
}

fn server_with_assets(assets: Assets, data: Option<&Path>, root: &Path) -> (Server, mpsc::Receiver<Attached>) {
    let (send, inbox) = mpsc::channel();
    (Server::start(assets, Arc::new(TestInbox(Mutex::new(0), send)), data, root).unwrap(), inbox)
}

struct Client {
    wire: BufReader<TcpStream>,
    host: String,
    page: String,
    offers_files: bool,
}

fn tcp(port: u16) -> TcpStream {
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let socket = TcpStream::connect_timeout(&address.into(), Duration::from_secs(2)).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    socket.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
    socket
}

fn get(port: u16, path: &str) -> (String, Vec<u8>) {
    let mut stream = tcp(port);
    write!(stream, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let end = response.windows(4).position(|part| part == b"\r\n\r\n").unwrap();
    let body = response.split_off(end + 4);
    (String::from_utf8(response).unwrap(), body)
}

const HTTPS_HOST: &str = "collab.example:8443";
const HTTPS_ORIGIN: &str = "https://collab.example:8443";

fn https_server(root: &Path) -> (Server, mpsc::Receiver<Attached>) {
    let (manifest, files) = assets::tests::fixture();
    let assets = Assets::embedded(manifest.as_bytes(), &files).unwrap();
    let (send, inbox) = mpsc::channel();
    let allowed = AllowedOrigin::parse(HTTPS_ORIGIN).unwrap();
    (Server::start_with_origin(assets, Arc::new(TestInbox(Mutex::new(0), send)), None, root, Some(allowed), None).unwrap(), inbox)
}

/// The proxy keeps these browser headers and connects to the loopback listener.
fn proxy_head(port: u16, method: &str, path: &str, host: &str, origin: Option<&str>, rest: &str) -> TcpStream {
    let mut stream = tcp(port);
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: {host}\r\n").unwrap();
    if let Some(origin) = origin {
        write!(stream, "Origin: {origin}\r\n").unwrap();
    }
    write!(stream, "{rest}\r\n").unwrap();
    stream
}

const UPGRADE: &str = "Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Protocol: collab-web.1\r\n\
                       Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n";

#[test]
fn https_host_origin_and_connect_policy_are_bound_without_disabling_loopback() {
    let (server, _) = https_server(Path::new("/test"));
    let port = server.port().unwrap();
    let check = |method, path, host, origin, rest, status, body| {
        let (head, text) = files_response(proxy_head(port, method, path, host, origin, rest));
        assert!(head.starts_with(status), "{head}");
        assert!(String::from_utf8_lossy(&text).contains(body), "{text:?}");
        head
    };
    let head = check("GET", "/", HTTPS_HOST, None, "", "HTTP/1.1 200 ", "");
    assert!(head.contains("connect-src https://collab.example:8443 wss://collab.example:8443;"));
    let (local, _) = get(port, "/");
    assert!(local.contains(&format!("connect-src http://127.0.0.1:{port} ws://127.0.0.1:{port};")));
    assert!(!local.contains(HTTPS_HOST));
    let _local_tab = Client::connect(port);

    let (default, _) = test_server();
    assert!(files_response(proxy_head(default.port().unwrap(), "GET", "/", HTTPS_HOST, None, "")).0.starts_with("HTTP/1.1 400 "));

    for host in ["untrusted.example:8443", "Collab.example:8443", "collab.example", "collab.example:443"] {
        let forwarded = "X-Forwarded-Proto: https\r\nX-Forwarded-Host: collab.example:8443\r\n";
        let head = check("GET", "/live", host, Some(HTTPS_ORIGIN), forwarded, "HTTP/1.1 400 ", "Host is not allowed.");
        assert!(!head.contains(host));
    }
    let local_origin = format!("http://127.0.0.1:{port}");
    for origin in [None, Some("https://second.example:8443"), Some(&local_origin), Some("http://collab.example:8443"), Some("null"), Some("")] {
        let reason = if origin.is_none_or(str::is_empty) { "Origin is missing." } else { "Origin does not match this Host." };
        check("GET", "/live", HTTPS_HOST, origin, UPGRADE, "HTTP/1.1 403 ", reason);
        if origin.is_some() {
            check("GET", "/", HTTPS_HOST, origin, "", "HTTP/1.1 403 ", reason);
        }
        for path in wire::POST_PATHS {
            // Send no body. The rejection must not wait for it.
            check("POST", path, HTTPS_HOST, origin, "Content-Length: 24\r\n", "HTTP/1.1 403 ", reason);
        }
    }
    let mut external_tab = Client::connect_at(port, HTTPS_HOST, HTTPS_ORIGIN);
    external_tab.code(&server.pairing_code().unwrap());
}

#[test]
fn the_fifth_wrong_https_code_expires_across_connections() {
    let (server, _) = https_server(Path::new("/test"));
    let port = server.port().unwrap();
    let code = server.pairing_code().unwrap();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for left in (0..5).rev() {
        let mut tab = Client::connect_at(port, HTTPS_HOST, HTTPS_ORIGIN);
        tab.message(json!({ "t": "code", "code": wrong }));
        let expected = if left == 0 { json!({ "t": "no", "why": "expired" }) } else { json!({ "t": "no", "why": "wrong", "left": left }) };
        assert_eq!(tab.json(), expected);
    }
    let mut tab = Client::connect_at(port, HTTPS_HOST, HTTPS_ORIGIN);
    tab.message(json!({ "t": "code", "code": code }));
    assert_eq!(tab.json(), json!({ "t": "no", "why": "expired" }));
    tab.code(&server.pairing_code().unwrap());
}

#[test]
fn a_paired_https_tab_can_read_files_with_its_origin_and_token() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("notes.txt"), "fixture").unwrap();
    let (server, inbox) = https_server(root.path());
    let port = server.port().unwrap();
    let mut tab = Client::connect_at(port, HTTPS_HOST, HTTPS_ORIGIN);
    assert!(!server.connected(), "an open page is not paired yet");
    let (token, _) = files_access(&mut tab, &server);
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(server.connected());
    let get = |port, host, origin: &str| {
        let body = br#"{"path":"notes.txt"}"#;
        let rest = format!("X-Collab-Files: {token}\r\nContent-Length: {}\r\n", body.len());
        let mut socket = proxy_head(port, "POST", "/file", host, Some(origin), &rest);
        socket.write_all(body).unwrap();
        socket
    };
    let (head, body) = files_response(get(port, HTTPS_HOST, HTTPS_ORIGIN));
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(body, b"fixture");
    let host = format!("127.0.0.1:{port}");
    assert_eq!(uploaded(get(port, &host, &format!("http://{host}")), "403")["error"], "forbidden");
}

#[test]
fn an_old_package_returns_no_content_for_the_favicon_fallback() {
    let (server, _) = test_server();
    let port = server.port().unwrap();
    let (headers, body) = get(port, "/favicon.ico");
    assert!(headers.starts_with("HTTP/1.1 204 No Content\r\n"));
    assert!(!headers.contains("Content-Length:"));
    assert!(body.is_empty());
    assert!(get(port, assets::INSTALL_MANIFEST).0.starts_with("HTTP/1.1 404 "));
}

#[test]
fn the_install_manifest_names_only_the_local_project_before_pairing() {
    let template = br#"{"name":"collab","short_name":"collab","id":"/","start_url":"/","scope":"/"}"#;
    let path = assets::INSTALL_MANIFEST.trim_start_matches('/');
    let files: [(&str, &[u8]); 3] = [(path, template), ("licenses.txt", b"License"), ("live.html", include_bytes!("../../web/live.html"))];
    let hashes: String =
        files.iter().map(|(path, bytes)| format!("{}  {path}\n", auth::hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref()))).collect();
    for (root, name, title, meta) in [
        (
            "/private/group \"<one>\" & two",
            "group \"<one>\" & two · collab",
            "group \"&lt;one&gt;\" &amp; two · collab",
            "group &quot;&lt;one&gt;&quot; &amp; two · collab",
        ),
        ("/", "collab", "collab", "collab"),
    ] {
        let assets = Assets::embedded(hashes.as_bytes(), &files).unwrap();
        let (send, _inbox) = mpsc::channel();
        let allowed = AllowedOrigin::parse(HTTPS_ORIGIN).unwrap();
        let server = Server::start_with_origin(assets, Arc::new(TestInbox(Mutex::new(0), send)), None, Path::new(root), Some(allowed), None).unwrap();
        let port = server.port().unwrap();
        for proxy in [false, true] {
            let request = |path| if proxy { files_response(proxy_head(port, "GET", path, HTTPS_HOST, None, "")) } else { get(port, path) };
            let (name, title, meta) = if proxy { ("collab", "collab", "collab") } else { (name, title, meta) };
            let (headers, body) = request(assets::INSTALL_MANIFEST);
            assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"));
            assert!(headers.contains("Content-Type: application/manifest+json\r\n"));
            assert!(headers.contains("Cache-Control: no-cache\r\n"));
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                json!({"name": name, "short_name": name, "id": "/", "start_url": "/", "scope": "/"})
            );
            for path in ["/", "/live.html"] {
                let (headers, body) = request(path);
                assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"));
                assert!(headers.contains("manifest-src 'self';"));
                assert!(headers.contains("Cache-Control: no-store\r\n"));
                let html = std::str::from_utf8(&body).unwrap();
                assert!(html.contains(&format!("<title>{title}</title>")));
                assert!(html.contains(&format!("<meta name=\"apple-mobile-web-app-title\" content=\"{meta}\">")));
                if proxy {
                    assert!(!html.contains("&lt;one&gt;"));
                }
            }
        }
        assert!(get(port, "/assets/not-listed.png").0.starts_with("HTTP/1.1 404 "));
    }
}

#[test]
fn each_load_of_the_page_has_the_rename_name_and_the_installed_app_keeps_the_folder() {
    let template = br#"{"name":"collab","short_name":"collab"}"#;
    let path = assets::INSTALL_MANIFEST.trim_start_matches('/');
    let files: [(&str, &[u8]); 3] = [(path, template), ("licenses.txt", b"License"), ("live.html", include_bytes!("../../web/live.html"))];
    let hashes: String =
        files.iter().map(|(path, bytes)| format!("{}  {path}\n", auth::hex(ring::digest::digest(&ring::digest::SHA256, bytes).as_ref()))).collect();
    let data = tempfile::tempdir().unwrap();
    let (send, _inbox) = mpsc::channel();
    let server = Server::start_with_origin(
        Assets::embedded(hashes.as_bytes(), &files).unwrap(),
        Arc::new(TestInbox(Mutex::new(0), send)),
        Some(data.path()),
        Path::new("/private/kite"),
        Some(AllowedOrigin::parse(HTTPS_ORIGIN).unwrap()),
        None,
    )
    .unwrap();
    let port = server.port().unwrap();
    // The members' title never names the page.
    std::fs::write(data.path().join("title"), "Fix the lexer").unwrap();
    for (name, title) in [(None, "kite"), (Some("Paper \"</title>\u{202e}\nKite"), "Paper \"&lt;/title&gt;Kite"), (Some(" \n"), "kite")] {
        if let Some(name) = name {
            std::fs::write(data.path().join("name"), name).unwrap();
        }
        let html = String::from_utf8(get(port, "/").1).unwrap();
        assert!(html.contains(&format!("<title>{title} · collab</title>")), "{name:?}");
        assert!(html.contains("<meta name=\"apple-mobile-web-app-title\" content=\"kite · collab\">"));
        let manifest: serde_json::Value = serde_json::from_slice(&get(port, assets::INSTALL_MANIFEST).1).unwrap();
        assert_eq!(manifest["name"], "kite · collab");
        let proxy = files_response(proxy_head(port, "GET", "/", HTTPS_HOST, None, "")).1;
        assert!(String::from_utf8(proxy).unwrap().contains("<title>collab</title>"), "no name before pairing");
    }
}

impl Client {
    fn connect(port: u16) -> Self {
        let host = format!("127.0.0.1:{port}");
        Self::connect_at(port, &host, &format!("http://{host}"))
    }

    fn connect_at(port: u16, host: &str, origin: &str) -> Self {
        let stream = proxy_head(port, "GET", "/live", host, Some(origin), UPGRADE);
        let mut client = Self { wire: BufReader::new(stream), host: host.into(), page: String::new(), offers_files: false };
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
        client.offers_files = hello["files"] == true;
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
        let (got, bytes) = self.frame();
        assert_eq!(got, opcode);
        bytes
    }

    fn frame(&mut self) -> (u8, Vec<u8>) {
        let mut head = [0; 2];
        self.wire.read_exact(&mut head).unwrap();
        assert_eq!(head[0] & 0xf0, 0x80);
        let len = match head[1] {
            n @ 0..=125 => usize::from(n),
            126 => {
                let mut length = [0; 2];
                self.wire.read_exact(&mut length).unwrap();
                usize::from(u16::from_be_bytes(length))
            }
            127 => {
                let mut length = [0; 8];
                self.wire.read_exact(&mut length).unwrap();
                usize::try_from(u64::from_be_bytes(length)).unwrap()
            }
            _ => panic!("Unexpected frame length"),
        };
        let mut bytes = vec![0; len];
        self.wire.read_exact(&mut bytes).unwrap();
        (head[0] & 0xf, bytes)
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

    fn attachment(&mut self, server: &Server) -> String {
        self.message(json!({ "t": "code", "code": server.pairing_code().unwrap(), "attachments": true }));
        let opened = self.json();
        assert_eq!(opened["attachment"]["max_bytes"], crate::runtime::media::image::IMAGE_MAX);
        opened["attachment"]["token"].as_str().unwrap().into()
    }

    fn answer(&mut self, credential: [u8; 32]) -> String {
        self.answer_with_preview(credential, false)
    }

    fn answer_with_preview(&mut self, credential: [u8; 32], preview: bool) -> String {
        let c = [9; 32];
        let mut request = json!({ "t": "resume", "c": hex(&c) });
        if preview {
            request["image_preview"] = json!(true);
        }
        self.message(request);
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

/// A paired page of a whole group, for the tests of its start.
#[cfg(unix)]
pub(crate) struct Tab {
    client: Client,
    pub(crate) port: u16,
    pub(crate) key: [u8; 32],
    opened: serde_json::Value,
    /// Every packet that `shows` read.
    pub(crate) seen: String,
}

#[cfg(unix)]
impl Tab {
    const WANTS: [&str; 3] = ["attachments", "image_preview", "files"];

    pub(crate) fn pair(port: u16, code: &str) -> Self {
        let mut client = Client::connect(port);
        client.message(Self::WANTS.iter().fold(json!({ "t": "code", "code": code }), |mut request, want| {
            request[*want] = true.into();
            request
        }));
        let opened = client.json();
        let key = unhex(opened["key"].as_str().unwrap_or_else(|| panic!("{opened}"))).unwrap();
        client.send(BINARY, FIRST);
        Self { client, port, key, opened, seen: String::new() }
    }

    /// Comes back with the key of an earlier pairing.
    pub(crate) fn resume(port: u16, key: [u8; 32]) -> Self {
        let mut client = Client::connect(port);
        let mac = client.answer(key);
        client.message(json!({ "t": "answer", "mac": mac }));
        let opened = client.json();
        assert_eq!(opened["t"], "open");
        client.send(BINARY, FIRST);
        Self { client, port, key, opened, seen: String::new() }
    }

    pub(crate) fn paste(&mut self, text: &str) {
        self.write(&format!("\x1b[200~{text}\x1b[201~"));
    }

    /// A packet, or keys as a terminal sends them.
    pub(crate) fn write(&mut self, packet: &str) {
        packet.as_bytes().chunks(125).for_each(|part| self.client.send(BINARY, part));
    }

    pub(crate) fn event(&mut self, value: serde_json::Value) {
        self.write(&format!("\x1b_tsp;e;{value}\x1b\\"));
    }

    pub(crate) fn click(&mut self, surface: &str, id: &str) {
        self.event(json!({ "ev": "action", "sf": surface, "id": id, "act": "click" }));
    }

    /// The surface of the next frame that shows `text`. As the page, it
    /// answers each new screen's hello and says that it drew the frame.
    #[track_caller]
    pub(crate) fn shows(&mut self, text: &str) -> String {
        self.client.wire.get_ref().set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        // a wait that ends the test has no other sign of what it was for
        eprintln!("waits for: {text}");
        loop {
            let (opcode, bytes) = self.client.frame();
            let packet = String::from_utf8_lossy(&bytes);
            assert_ne!(opcode, CLOSE, "the page closed before it showed {text}: {bytes:?}");
            self.seen.push_str(&packet);
            if packet.starts_with("\x1b_tsp;q;") {
                let hello = json!({ "r": "hello", "v": 1, "term": "collab-web", "apc": 65536, "credits": 8, "cols": 100, "features": ["send", "edit"] });
                self.write(&format!("\x1b_tsp;r;{hello}\x1b\\"));
            } else if let Some(frame) = packet.strip_prefix("\x1b_tsp;f;") {
                let frame: serde_json::Value = serde_json::from_str(frame.strip_suffix("\x1b\\").unwrap()).unwrap();
                self.event(json!({ "ev": "ack", "sf": frame["sf"], "s": frame["s"] }));
                if packet.contains(text) {
                    return frame["sf"].as_str().unwrap().into();
                }
            }
        }
    }

    /// The code that the server closes the page with.
    pub(crate) fn closed(mut self) -> u16 {
        self.client.wire.get_ref().set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        loop {
            if let (CLOSE, code) = self.client.frame() {
                return u16::from_be_bytes([code[0], code[1]]);
            }
        }
    }

    /// One good request on each route that takes a body: its path and the
    /// status line. `folder` is the project's and holds `note.txt`.
    pub(crate) fn files(&self, folder: &Path) -> Vec<(&'static str, String, String)> {
        let (port, token) = (self.port, |key: &str| self.opened[key]["token"].as_str().unwrap());
        let origin = format!("http://127.0.0.1:{port}");
        let image = folder.join("image.png");
        fs::write(&image, IMAGE_BYTES).unwrap();
        let text = fs::read(folder.join("note.txt")).unwrap();
        let save = json!({ "path": "note.txt", "base": save::version(&text), "text": "saved" });
        let preview = serde_json::to_vec(&json!({ "path": image })).unwrap();
        let answers = wire::POST_PATHS.iter().map(|path| {
            let socket = match *path {
                "/attachment" => upload(port, &origin, token("attachment"), IMAGE_BYTES.len(), IMAGE_BYTES),
                "/image-preview" => request_preview(port, &origin, token("image_preview"), preview.len(), &preview),
                "/files" => ask_files(port, path, token("files"), ""),
                "/file" => ask_files(port, path, token("files"), "note.txt"),
                "/file-save" => save_file(port, token("files"), save.clone()),
                _ => panic!("{path} has no request here"),
            };
            let (head, body) = files_response(socket);
            (*path, head.lines().next().unwrap().to_owned(), String::from_utf8_lossy(&body).into_owned())
        });
        answers.collect()
    }
}

pub(super) fn check_https_restart_proof(port: u16, host: &str, origin: &str, key: Option<[u8; 32]>) {
    let mut tab = Client::connect_at(port, host, origin);
    if let Some(key) = key {
        let answer = tab.answer(key);
        tab.message(json!({ "t": "answer", "mac": answer }));
        assert_eq!(tab.json(), json!({ "t": "open", "latency": true }));
    } else {
        tab.message(json!({ "t": "resume", "c": hex(&[9; 32]) }));
        assert_eq!(tab.recv(CLOSE), REFUSED.to_be_bytes());
    }
}

const IMAGE_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nfixture pixels";

fn upload(port: u16, origin: &str, token: &str, length: usize, body: &[u8]) -> TcpStream {
    let mut stream = tcp(port);
    write!(
        stream,
        "POST /attachment HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nX-Collab-Attachment: {token}\r\nContent-Length: {length}\r\n\r\n"
    )
    .unwrap();
    stream.write_all(body).unwrap();
    stream
}

fn uploaded(mut socket: TcpStream, status: &str) -> serde_json::Value {
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with(&format!("HTTP/1.1 {status}")), "{response}");
    serde_json::from_str(body).unwrap()
}

fn wait_for_upload(server: &Server) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if server.shared.lock().active.as_ref().and_then(|active| active.attachment.as_ref()).is_some_and(attachment::Tab::receiving) {
            return;
        }
        assert!(Instant::now() < deadline, "the server did not accept the upload");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn only_the_ready_tab_can_upload_an_image_to_the_private_data_directory() {
    let data = tempfile::tempdir().unwrap();
    let (server, inbox) = server_with_data(Some(data.path()));
    let port = server.port().unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let mut tab = Client::connect(port);
    let upload = |origin: &str, token: &str, length, body: &[u8]| upload(port, origin, token, length, body);
    let token = tab.attachment(&server);
    assert_eq!(uploaded(upload(&origin, &token, 1, b""), "403")["error"], "forbidden");
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(uploaded(upload("http://elsewhere.invalid", &token, 1, b""), "403")["error"], "forbidden");
    assert_eq!(uploaded(upload(&origin, &hex(&[0; 32]), 1, b""), "403")["error"], "forbidden");
    assert_eq!(uploaded(upload(&origin, &token, (2 << 20) + 1, b""), "413")["error"], "size");
    assert_eq!(uploaded(upload(&origin, &token, 3, b"txt"), "415")["error"], "type");
    let partial = upload(&origin, &token, 9, b"abcd");
    partial.shutdown(Shutdown::Write).unwrap();
    assert_eq!(uploaded(partial, "400")["error"], "incomplete");
    let path = PathBuf::from(uploaded(upload(&origin, &token, IMAGE_BYTES.len(), IMAGE_BYTES), "201")["path"].as_str().unwrap());
    let dir = data.path().canonicalize().unwrap().join("attachments");
    assert_eq!(path.parent().and_then(Path::parent), Some(dir.as_path()));
    assert_eq!(path.file_name().unwrap(), "image.png");
    assert_eq!(std::fs::read(&path).unwrap(), IMAGE_BYTES);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    assert!(server.is_attachment(&path));
    let flat = dir.join("image-0123456789abcdef01234567.png");
    std::fs::write(&flat, IMAGE_BYTES).unwrap();
    assert!(server.is_attachment(&flat), "an upload from an older version still opens");
    let other = path.with_file_name("screen.png");
    std::fs::write(&other, IMAGE_BYTES).unwrap();
    assert!(!server.is_attachment(&other));
    std::fs::remove_file(&other).unwrap();
    for name in ["image-0123.png", "image-0123456789abcdef01234567.gif", "image-0123456789abcdef0123456z.png"] {
        let bad = dir.join(name);
        std::fs::write(&bad, IMAGE_BYTES).unwrap();
        assert!(!server.is_attachment(&bad), "{name} is not an upload's name");
        std::fs::remove_file(&bad).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let linked = dir.join("0123456789abcdef01234567");
        std::os::unix::fs::symlink(path.parent().unwrap(), &linked).unwrap();
        assert!(!server.is_attachment(&linked.join("image.png")), "a linked folder is not an upload");
        std::fs::remove_file(&linked).unwrap();
        let outside = data.path().join("outside.png");
        std::fs::write(&outside, IMAGE_BYTES).unwrap();
        std::fs::remove_file(&flat).unwrap();
        std::os::unix::fs::symlink(&outside, &flat).unwrap();
        assert!(!server.is_attachment(&flat), "a linked image is not an upload");
        std::fs::remove_file(&flat).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }
    drop(server);
    let stale = dir.join(".collab-upload-test.part");
    std::fs::write(&stale, b"interrupted").unwrap();
    let empty = dir.join("89abcdef0123456789abcdef");
    std::fs::create_dir(&empty).unwrap();
    let kept = dir.join("not-an-upload");
    std::fs::create_dir(&kept).unwrap();
    let (_started_again, _) = server_with_data(Some(data.path()));
    assert!(!stale.exists());
    assert!(!empty.exists(), "an interrupted upload's empty folder is removed");
    assert!(kept.exists());
    assert_eq!(std::fs::read(path).unwrap(), IMAGE_BYTES);
}

#[test]
fn an_active_upload_does_not_block_keys_or_lose_its_slot_to_waiting_connections() {
    let data = tempfile::tempdir().unwrap();
    let (server, inbox) = server_with_data(Some(data.path()));
    let port = server.port().unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let mut tab = Client::connect(port);
    let token = tab.attachment(&server);
    tab.send(BINARY, FIRST);
    let (_, mut terminal) = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let mut slow = upload(port, &origin, &token, IMAGE_BYTES.len(), &IMAGE_BYTES[..4]);
    wait_for_upload(&server);
    let pending: Vec<_> = (0..9).map(|_| tcp(port)).collect();
    tab.send(BINARY, b"still typing");
    let mut bytes = [0; 64];
    assert_eq!(terminal.read(&mut bytes, Some(Duration::from_secs(1))).unwrap(), Some(FIRST.len()));
    assert_eq!(terminal.read(&mut bytes, Some(Duration::from_secs(1))).unwrap(), Some(12));
    assert_eq!(&bytes[..12], b"still typing");
    thread::sleep(Duration::from_millis(5100));
    slow.write_all(&IMAGE_BYTES[4..]).unwrap();
    assert!(uploaded(slow, "201")["path"].is_string());
    drop(pending);
}

#[test]
fn stop_replacement_and_shutdown_cancel_partial_uploads() {
    let data = tempfile::tempdir().unwrap();
    let (server, inbox) = server_with_data(Some(data.path()));
    let port = server.port().unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let mut tab = Client::connect(port);
    let token = tab.attachment(&server);
    tab.send(BINARY, FIRST);
    let _old_terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let mut stopped = upload(port, &origin, &token, IMAGE_BYTES.len(), &IMAGE_BYTES[..1]);
    wait_for_upload(&server);
    server.stop_attachment();
    assert_eq!(tab.json(), json!({ "t": "attachment_stopped" }));
    assert_eq!(stopped.read(&mut [0]).unwrap(), 0);
    let mut replaced = upload(port, &origin, &token, IMAGE_BYTES.len(), &IMAGE_BYTES[..1]);
    wait_for_upload(&server);
    let mut new_tab = Client::connect(port);
    let new_token = new_tab.attachment(&server);
    assert_ne!(token, new_token);
    assert_eq!(tab.recv(CLOSE), REPLACED.to_be_bytes());
    assert_eq!(replaced.read(&mut [0]).unwrap(), 0);
    new_tab.send(BINARY, FIRST);
    let _new_terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(uploaded(upload(port, &origin, &token, 1, b""), "403")["error"], "forbidden");
    let mut closing = upload(port, &origin, &new_token, IMAGE_BYTES.len(), &IMAGE_BYTES[..1]);
    wait_for_upload(&server);
    let at = Instant::now();
    drop(server);
    assert!(at.elapsed() < Duration::from_secs(1));
    assert_eq!(closing.read(&mut [0]).unwrap(), 0);
    assert_eq!(std::fs::read_dir(data.path().join("attachments")).unwrap().count(), 0);
}

fn preview_access(tab: &mut Client, server: &Server) -> (String, String) {
    tab.message(json!({ "t": "code", "code": server.pairing_code().unwrap(), "attachments": true, "image_preview": true }));
    let opened = tab.json();
    assert_eq!(opened["image_preview"]["max_bytes"], crate::runtime::media::image::IMAGE_MAX);
    let access = |key| opened[key]["token"].as_str().unwrap().to_owned();
    (access("attachment"), access("image_preview"))
}

fn request_preview(port: u16, origin: &str, token: &str, length: usize, body: &[u8]) -> TcpStream {
    let mut socket = tcp(port);
    write!(
        socket,
        "POST /image-preview HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {origin}\r\nX-Collab-Image-Preview: {token}\r\nContent-Length: {length}\r\n\r\n"
    )
    .unwrap();
    socket.write_all(body).unwrap();
    socket
}

#[test]
fn a_resumed_tab_can_request_preview_without_upload_access() {
    let (server, inbox) = test_server();
    let port = server.port().unwrap();
    let mut original = Client::connect(port);
    let key = original.code(&server.pairing_code().unwrap());
    let mut tab = Client::connect(port);
    let mac = tab.answer_with_preview(key, true);
    tab.message(json!({ "t": "answer", "mac": mac }));
    let opened = tab.json();
    assert!(opened.get("attachment").is_none());
    let token = opened["image_preview"]["token"].as_str().unwrap();
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let body = br#"{"path":"relative.png"}"#;
    assert_eq!(uploaded(request_preview(port, &origin, token, body.len(), body), "400")["error"], "path");
}

#[test]
fn only_the_ready_tab_can_preview_a_local_raster_image() {
    let data = tempfile::tempdir().unwrap();
    let (server, inbox) = server_with_data(Some(data.path()));
    let port = server.port().unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let preview = |origin: &str, token: &str, path: &Path| {
        let body = serde_json::to_vec(&json!({ "path": path })).unwrap();
        request_preview(port, origin, token, body.len(), &body)
    };
    let image = data.path().join("Screenshot with spaces.png");
    fs::write(&image, IMAGE_BYTES).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&image, fs::Permissions::from_mode(0o664)).unwrap();
    }
    assert_eq!(uploaded(preview(&origin, "", &image), "403")["error"], "forbidden");
    let mut tab = Client::connect(port);
    let (upload_token, read_token) = preview_access(&mut tab, &server);
    assert_eq!(uploaded(preview(&origin, &read_token, &image), "403")["error"], "forbidden");
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(uploaded(preview("http://elsewhere.invalid", &read_token, &image), "403")["error"], "forbidden");
    assert_eq!(uploaded(preview(&origin, &upload_token, &image), "403")["error"], "forbidden");
    assert_eq!(uploaded(upload(port, &origin, &read_token, IMAGE_BYTES.len(), IMAGE_BYTES), "403")["error"], "forbidden");
    for (name, mime, bytes) in [
        ("Screenshot with spaces.png", "image/png", IMAGE_BYTES),
        ("jpeg.png", "image/jpeg", b"\xff\xd8\xff\xe0"),
        ("gif.png", "image/gif", b"GIF89a\x01\x00\x01\x00"),
        ("webp.png", "image/webp", b"RIFF\x04\x00\x00\x00WEBP"),
    ] {
        let path = data.path().join(name);
        fs::write(&path, bytes).unwrap();
        let mut response = Vec::new();
        preview(&origin, &read_token, &path).read_to_end(&mut response).unwrap();
        let end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let header = std::str::from_utf8(&response[..end]).unwrap();
        assert!(header.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(header.contains(&format!("\r\nContent-Type: {mime}\r\n")));
        assert!(header.contains("\r\nCache-Control: no-store\r\n"));
        assert!(header.contains("\r\nX-Content-Type-Options: nosniff\r\n"));
        assert_eq!(&response[end + 4..], bytes);
    }
    let text = data.path().join("text.png");
    fs::write(&text, "<svg/>").unwrap();
    let large = data.path().join("large.png");
    fs::File::create(&large).unwrap().set_len(crate::runtime::media::image::IMAGE_MAX + 1).unwrap();
    assert_eq!(uploaded(preview(&origin, &read_token, &text), "415")["error"], "type");
    assert_eq!(uploaded(preview(&origin, &read_token, &large), "413")["error"], "size");
    assert_eq!(uploaded(preview(&origin, &read_token, &data.path().join("missing.png")), "404")["error"], "unavailable");
    assert_eq!(uploaded(preview(&origin, &read_token, data.path()), "404")["error"], "unavailable");
    assert_eq!(uploaded(preview(&origin, &read_token, Path::new("relative.png")), "400")["error"], "path");
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let fifo = data.path().join("fifo.png");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: c_path is terminated and lives through the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        assert_eq!(uploaded(preview(&origin, &read_token, &fifo), "404")["error"], "unavailable");
        assert_eq!(uploaded(preview(&origin, &read_token, Path::new("/dev/null")), "404")["error"], "unavailable");
    }
}

#[test]
fn preview_cancels_only_its_previous_read_and_stops_with_the_tab() {
    let data = tempfile::tempdir().unwrap();
    let (server, inbox) = server_with_data(Some(data.path()));
    let port = server.port().unwrap();
    let origin = format!("http://127.0.0.1:{port}");
    let mut tab = Client::connect(port);
    let (upload_token, read_token) = preview_access(&mut tab, &server);
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let reading = || server.shared.lock().active.as_ref().and_then(|a| a.attachment.as_ref()?.reading.as_ref().map(|(id, _)| *id));
    let slow_preview = |token: &str| {
        let old = reading();
        let socket = request_preview(port, &origin, token, 100, b"{");
        let deadline = Instant::now() + Duration::from_secs(2);
        while reading().is_none_or(|id| Some(id) == old) {
            assert!(Instant::now() < deadline, "the server did not accept the preview");
            thread::sleep(Duration::from_millis(5));
        }
        socket
    };
    let mut upload_socket = upload(port, &origin, &upload_token, IMAGE_BYTES.len(), &IMAGE_BYTES[..1]);
    wait_for_upload(&server);
    let mut superseded = slow_preview(&read_token);
    let mut stopped = slow_preview(&read_token);
    assert_eq!(superseded.read(&mut [0]).unwrap(), 0);
    upload_socket.write_all(&IMAGE_BYTES[1..]).unwrap();
    assert!(uploaded(upload_socket, "201")["path"].is_string());
    server.stop_attachment();
    assert_eq!(tab.json(), json!({ "t": "attachment_stopped" }));
    assert_eq!(stopped.read(&mut [0]).unwrap(), 0);
    let mut replaced = slow_preview(&read_token);
    let mut new_tab = Client::connect(port);
    let (_, new_token) = preview_access(&mut new_tab, &server);
    assert_eq!(tab.recv(CLOSE), REPLACED.to_be_bytes());
    assert_eq!(replaced.read(&mut [0]).unwrap(), 0);
    new_tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let mut closing = slow_preview(&new_token);
    server.group_closing(false);
    assert_eq!(closing.read(&mut [0]).unwrap(), 0);
}

fn project_server(root: &Path) -> (Server, mpsc::Receiver<Attached>) {
    let (manifest, files) = assets::tests::fixture();
    server_with_assets(Assets::embedded(manifest.as_bytes(), &files).unwrap(), None, root)
}

/// Pairs a tab that asks for the project files and image previews; returns (files, preview) tokens.
fn files_access(tab: &mut Client, server: &Server) -> (String, String) {
    tab.message(json!({ "t": "code", "code": server.pairing_code().unwrap(), "image_preview": true, "files": true }));
    let opened = tab.json();
    assert_eq!(opened["files"]["max_bytes"], tree::FILE_MAX);
    let access = |key| opened[key]["token"].as_str().unwrap().to_owned();
    (access("files"), access("image_preview"))
}

fn request_files(port: u16, endpoint: &str, token: &str, length: usize, body: &[u8]) -> TcpStream {
    let mut socket = tcp(port);
    write!(
        socket,
        "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nX-Collab-Files: {token}\r\nContent-Length: {length}\r\n\r\n"
    )
    .unwrap();
    socket.write_all(body).unwrap();
    socket
}

fn ask_files(port: u16, endpoint: &str, token: &str, path: &str) -> TcpStream {
    let body = serde_json::to_vec(&json!({ "path": path })).unwrap();
    request_files(port, endpoint, token, body.len(), &body)
}

/// The status line, the headers and the body of a whole response.
fn files_response(mut socket: TcpStream) -> (String, Vec<u8>) {
    let mut response = Vec::new();
    socket.read_to_end(&mut response).unwrap();
    let end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    (String::from_utf8(response[..end].to_vec()).unwrap(), response[end + 4..].to_vec())
}

#[test]
fn only_the_paired_tab_reads_the_project_folder_and_only_inside_it() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::create_dir_all(root.join("src/.git")).unwrap();
    fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    fs::write(root.join("README.md"), "<script>alert(1)</script>\n").unwrap();
    fs::write(root.join("empty"), "").unwrap();
    fs::write(root.join("latin1"), b"caf\xe9").unwrap();
    // Windows reserves "nul" as a device name
    fs::write(root.join("nulls"), b"ok\0").unwrap();
    fs::File::create(root.join("large")).unwrap().set_len(tree::FILE_MAX + 1).unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), root.join("away")).unwrap();
    let (server, inbox) = project_server(root);
    let port = server.port().unwrap();

    let mut tab = Client::connect(port);
    let (token, preview_token) = files_access(&mut tab, &server);
    assert_eq!(uploaded(ask_files(port, "/files", &token, ""), "403")["error"], "forbidden", "not ready yet");
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(uploaded(ask_files(port, "/files", "", ""), "403")["error"], "forbidden");
    assert_eq!(uploaded(ask_files(port, "/file", &preview_token, "README.md"), "403")["error"], "forbidden");

    let listing = uploaded(ask_files(port, "/files", &token, ""), "200");
    let names: Vec<_> = listing["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    let expected: &[&str] = if cfg!(unix) {
        &["away", "src", "empty", "large", "latin1", "nulls", "README.md"]
    } else {
        &["src", "empty", "large", "latin1", "nulls", "README.md"]
    };
    assert_eq!(names, expected);
    assert_eq!(listing["more"], 0);
    assert_eq!(uploaded(ask_files(port, "/files", &token, "src"), "200")["entries"], json!([{ "name": "main.rs", "size": 13 }]));

    let (head, body) = files_response(ask_files(port, "/file", &token, "README.md"));
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    for header in ["Content-Type: text/plain; charset=utf-8", "Cache-Control: no-store", "X-Content-Type-Options: nosniff"] {
        assert!(head.contains(&format!("\r\n{header}\r\n")), "{head}");
    }
    assert_eq!(body, b"<script>alert(1)</script>\n");
    let (head, body) = files_response(ask_files(port, "/file", &token, "empty"));
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && head.contains("\r\nContent-Length: 0\r\n") && body.is_empty(), "{head}");

    for (endpoint, path, status, error) in [
        ("/file", "large", "413", "size"),
        ("/file", "latin1", "415", "binary"),
        ("/file", "nulls", "415", "binary"),
        ("/file", "src", "404", "unavailable"),
        ("/files", "README.md", "404", "unavailable"),
        ("/file", "missing", "404", "unavailable"),
        ("/file", "../secret", "400", "path"),
        ("/file", "src/../README.md", "400", "path"),
        ("/file", "/etc/hostname", "400", "path"),
        ("/files", "src/.git", "400", "path"),
    ] {
        assert_eq!(uploaded(ask_files(port, endpoint, &token, path), status)["error"], error, "{endpoint} {path}");
    }
    #[cfg(unix)]
    {
        assert_eq!(uploaded(ask_files(port, "/files", &token, "away"), "403")["error"], "outside");
        assert_eq!(uploaded(ask_files(port, "/file", &token, "away/secret"), "403")["error"], "outside");
    }
    let body = br#"{"path":"","extra":1}"#;
    assert_eq!(uploaded(request_files(port, "/files", &token, body.len(), body), "400")["error"], "path");
}

fn save_file(port: u16, token: &str, save: serde_json::Value) -> TcpStream {
    let body = serde_json::to_vec(&save).unwrap();
    request_files(port, "/file-save", token, body.len(), &body)
}

#[test]
fn only_the_paired_tab_saves_a_project_file_over_the_version_it_read() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".git/config"), "x").unwrap();
    fs::write(root.join("notes.md"), "one\r\ntwo").unwrap();
    fs::write(root.join("large"), "x").unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret"), "x").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path().join("secret"), root.join("away")).unwrap();
    let (server, inbox) = project_server(root);
    let port = server.port().unwrap();
    let mut tab = Client::connect(port);
    let (token, preview_token) = files_access(&mut tab, &server);
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();

    // `/file` names the version of the text it sends.
    let (head, body) = files_response(ask_files(port, "/file", &token, "notes.md"));
    let base = save::version(&body);
    assert!(head.contains(&format!("\r\nX-Collab-Version: {base}\r\n")), "{head}");
    let save = |token: &str, path: &str, base: &str, text: &str| save_file(port, token, json!({ "path": path, "base": base, "text": text }));

    assert_eq!(uploaded(save(&preview_token, "notes.md", &base, "lost"), "403")["error"], "forbidden");
    assert_eq!(uploaded(save("", "notes.md", &base, "lost"), "403")["error"], "forbidden");
    for (path, status, error) in [
        ("missing", "404", "unavailable"),
        ("../secret", "400", "path"),
        ("/etc/hostname", "400", "path"),
        (".git/config", "400", "path"),
        ("", "404", "unavailable"),
    ] {
        assert_eq!(uploaded(save(&token, path, &base, "lost"), status)["error"], error, "{path}");
    }
    #[cfg(unix)]
    assert_eq!(uploaded(save(&token, "away", &base, "lost"), "403")["error"], "outside");
    let large = "x".repeat(tree::FILE_MAX as usize + 1);
    assert_eq!(uploaded(save(&token, "large", &save::version(b"x"), &large), "413")["error"], "size");
    assert_eq!(uploaded(save(&token, "notes.md", &base, "a\0b"), "415")["error"], "binary");
    // A read probes only the start for NUL; a save checks the whole text.
    let late = format!("{}\0", "a".repeat(8192));
    assert_eq!(uploaded(save(&token, "notes.md", &base, &late), "415")["error"], "binary");
    let body = br#"{"path":"notes.md","base":"","text":"","force":true}"#;
    assert_eq!(uploaded(request_files(port, "/file-save", &token, body.len(), body), "400")["error"], "request");
    // A body that is not UTF-8 is not JSON text.
    let body = b"{\"path\":\"notes.md\",\"base\":\"\",\"text\":\"\xff\"}";
    assert_eq!(uploaded(request_files(port, "/file-save", &token, body.len(), body), "400")["error"], "request");
    assert_eq!(fs::read(root.join("notes.md")).unwrap(), b"one\r\ntwo", "no refused save wrote");

    let saved = uploaded(save(&token, "notes.md", &base, "one\r\nthree"), "200");
    assert_eq!(fs::read(root.join("notes.md")).unwrap(), b"one\r\nthree");
    assert_eq!(saved["version"], save::version(b"one\r\nthree"));
    // A member wrote the file after the tab read it: the old version does not overwrite it.
    fs::write(root.join("notes.md"), "member").unwrap();
    let changed = uploaded(save(&token, "notes.md", saved["version"].as_str().unwrap(), "mine"), "409");
    assert_eq!(changed, json!({ "error": "changed", "version": save::version(b"member") }));
    // Overwrite sends the version on disk.
    uploaded(save(&token, "notes.md", changed["version"].as_str().unwrap(), "mine"), "200");
    assert_eq!(fs::read(root.join("notes.md")).unwrap(), b"mine");
    let names = uploaded(ask_files(port, "/files", &token, ""), "200")["entries"].as_array().unwrap().len();
    assert_eq!(names, if cfg!(unix) { 3 } else { 2 }, "no temporary file is left or listed");

    let mut replacement = Client::connect(port);
    let (current, _) = files_access(&mut replacement, &server);
    replacement.send(BINARY, FIRST);
    let _replacement = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let base = save::version(b"mine");
    assert_eq!(uploaded(save(&token, "notes.md", &base, "old tab"), "403")["error"], "forbidden");
    assert_eq!(fs::read(root.join("notes.md")).unwrap(), b"mine");
    uploaded(save(&current, "notes.md", &base, "new tab"), "200");
    assert_eq!(fs::read(root.join("notes.md")).unwrap(), b"new tab");
}

#[test]
fn project_images_use_the_same_root_as_text_files() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("picture.png"), IMAGE_BYTES).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_image = outside.path().join("picture.png");
    fs::write(&outside_image, IMAGE_BYTES).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside_image, root.join("outside.png")).unwrap();
    let (server, inbox) = project_server(root);
    let port = server.port().unwrap();
    let mut tab = Client::connect(port);
    let (token, preview) = files_access(&mut tab, &server);
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let (head, body) = files_response(ask_files(port, "/image-preview", &token, "picture.png"));
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n") && head.contains("\r\nContent-Type: image/png\r\n"), "{head}");
    assert_eq!(body, IMAGE_BYTES);
    for bad in [outside_image.to_str().unwrap(), "../picture.png", ".git/picture.png"] {
        assert_eq!(uploaded(ask_files(port, "/image-preview", &token, bad), "400")["error"], "path");
    }
    #[cfg(unix)]
    assert_eq!(uploaded(ask_files(port, "/image-preview", &token, "outside.png"), "403")["error"], "outside");
    assert_eq!(uploaded(ask_files(port, "/image-preview", &preview, "picture.png"), "403")["error"], "forbidden");
}

#[test]
fn a_tab_that_does_not_ask_for_files_gets_no_access_and_a_server_without_a_root_offers_none() {
    let project = tempfile::tempdir().unwrap();
    let (server, _inbox) = project_server(project.path());
    let mut tab = Client::connect(server.port().unwrap());
    assert!(tab.offers_files);
    tab.message(json!({ "t": "code", "code": server.pairing_code().unwrap(), "image_preview": true }));
    assert!(tab.json().get("files").is_none());

    let (server, _inbox) = project_server(Path::new("/no/such/project"));
    let mut tab = Client::connect(server.port().unwrap());
    assert!(!tab.offers_files);
    tab.message(json!({ "t": "code", "code": server.pairing_code().unwrap(), "files": true }));
    assert!(tab.json().get("files").is_none());
}

#[test]
fn a_listing_never_cancels_a_file_read_and_each_slot_stops_with_the_tab() {
    let project = tempfile::tempdir().unwrap();
    let (server, inbox) = project_server(project.path());
    let port = server.port().unwrap();
    let mut tab = Client::connect(port);
    let (token, preview_token) = files_access(&mut tab, &server);
    tab.send(BINARY, FIRST);
    let _terminal = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let holder = |slot| server.shared.lock().active.as_ref().and_then(|a| a.attachment.as_ref()?.holder(slot));
    // A body that never arrives keeps the request holding its slot.
    let slow = |endpoint: &str, header: &str, token: &str, slot| {
        let old = holder(slot);
        let mut socket = tcp(port);
        write!(
            socket,
            "POST {endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{header}: {token}\r\nContent-Length: 100\r\n\r\n{{"
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while holder(slot).is_none_or(|id| Some(id) == old) {
            assert!(Instant::now() < deadline, "the server did not take the {endpoint} request");
            thread::sleep(Duration::from_millis(5));
        }
        socket
    };
    let mut file = slow("/file", "X-Collab-Files", &token, attachment::Slot::Read);
    let mut listing = slow("/files", "X-Collab-Files", &token, attachment::Slot::List);
    let mut next_listing = slow("/files", "X-Collab-Files", &token, attachment::Slot::List);
    assert_eq!(listing.read(&mut [0]).unwrap(), 0, "a new listing cancels the old one");
    file.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    assert!(file.read(&mut [0]).is_err(), "a listing must not cancel a file read");
    let mut image = slow("/image-preview", "X-Collab-Image-Preview", &preview_token, attachment::Slot::Read);
    assert_eq!(file.read(&mut [0]).unwrap(), 0, "an image preview takes the viewer's read slot");
    server.stop_attachment();
    assert_eq!(image.read(&mut [0]).unwrap(), 0);
    assert_eq!(next_listing.read(&mut [0]).unwrap(), 0);

    let mut file = slow("/file", "X-Collab-Files", &token, attachment::Slot::Read);
    let mut listing = slow("/files", "X-Collab-Files", &token, attachment::Slot::List);
    drop(tab);
    assert_eq!(file.read(&mut [0]).unwrap(), 0, "closing the tab ends its file read");
    assert_eq!(listing.read(&mut [0]).unwrap(), 0, "closing the tab ends its listing");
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
        // The server closes a waiting connection at its next read tick: these come before or after.
        waiting.message(json!({ "t": "answer", "mac": answer }));
        pairing.message(json!({ "t": "code", "code": code }));
        terminal.write(b"final group view").unwrap();
        drop(previous);
        drop(terminal);
        // The person still types as the group ends.
        tab.send(BINARY, b"typed");
        assert_eq!(replaced.recv(CLOSE), REPLACED.to_be_bytes());
        assert_eq!(tab.recv(BINARY), b"final group view");
        assert_eq!(tab.recv(CLOSE), reason.to_be_bytes());
        assert_eq!(waiting.recv(CLOSE), reason.to_be_bytes());
        assert_eq!(pairing.recv(CLOSE), reason.to_be_bytes());
        let mut newcomer = Client::connect(port);
        assert_eq!(newcomer.recv(CLOSE), reason.to_be_bytes());
        assert!(inbox.try_recv().is_err());
    }
}

fn stop_server(server: Server) {
    let (send, done) = mpsc::channel();
    let worker = thread::spawn(move || {
        drop(server);
        let _ = send.send(());
    });
    done.recv_timeout(Duration::from_secs(3)).expect("web server did not stop");
    worker.join().unwrap();
}

#[test]
fn the_listener_stops_without_another_connection() {
    let (server, _) = test_server();
    let (headers, _) = get(server.port().unwrap(), "/");
    assert!(headers.starts_with("HTTP/1.1 200 "));
    stop_server(server);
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
    drop(terminal);
    stop_server(server);
    drop(tab);
}

/// The first view is one frame, and a remote link needs more than a second for a large one.
#[test]
fn a_slow_link_gets_the_whole_first_view() {
    let (server, inbox) = test_server();
    let mut tab = Client::connect(server.port().unwrap());
    tab.code(&server.pairing_code().unwrap());
    tab.send(BINARY, FIRST);
    let (_, mut terminal) = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let view = vec![7; 7 << 20];
    terminal.write(&view).unwrap();
    let mut head = [0; 10];
    tab.wire.read_exact(&mut head).unwrap();
    assert_eq!((head[0], head[1]), (0x80 | BINARY, 127));
    let mut got = 0;
    let mut part = vec![0; 1 << 20];
    // Each pause is longer than the socket's write tick, and all of them take over two seconds.
    while got < view.len() {
        thread::sleep(Duration::from_millis(350));
        tab.wire.read_exact(&mut part).unwrap_or_else(|e| panic!("The server closed after {got} bytes: {e}"));
        got += part.len();
    }
    terminal.write(b"next").unwrap();
    assert_eq!(tab.recv(BINARY), b"next");
}

/// Two large images in one queue closed every new connection.
#[test]
fn images_over_the_queue_limit_do_not_close_the_connection() {
    let (server, inbox) = test_server();
    let mut tab = Client::connect(server.port().unwrap());
    tab.code(&server.pairing_code().unwrap());
    tab.send(BINARY, FIRST);
    let (_, mut terminal) = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    // Each fits the queue. Two of them do not.
    let sizes = [terminal::LIMIT / 3 * 2, terminal::LIMIT / 2, terminal::LIMIT / 10];
    let screen = thread::spawn(move || {
        for size in sizes {
            terminal.write(&vec![7; size]).unwrap();
        }
        terminal
    });
    for size in sizes {
        // The writer is still on the first image when the second one comes.
        thread::sleep(Duration::from_millis(300));
        let mut head = [0; 10];
        tab.wire.read_exact(&mut head).unwrap();
        assert_eq!((head[0], u64::from_be_bytes(head[2..].try_into().unwrap())), (0x80 | BINARY, size as u64));
        tab.wire.read_exact(&mut vec![0; size]).unwrap();
    }
    drop(screen.join().unwrap());
}

#[test]
fn a_browser_that_takes_no_byte_loses_its_connection() {
    let (server, inbox) = test_server();
    let mut tab = Client::connect(server.port().unwrap());
    tab.code(&server.pairing_code().unwrap());
    tab.send(BINARY, FIRST);
    let (_, mut terminal) = inbox.recv_timeout(Duration::from_secs(2)).unwrap();
    let start = Instant::now();
    // The socket's own buffers take a part of this. The rest waits for the browser.
    while terminal.write(&vec![0; 7 << 20]).is_ok() {
        assert!(start.elapsed() < Duration::from_secs(10), "The server waits for a browser that does not read");
    }
    let until = Instant::now() + Duration::from_secs(5);
    while server.connected() {
        assert!(Instant::now() < until, "The slot is still taken");
        thread::sleep(Duration::from_millis(10));
    }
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
    assert_eq!(terminal.read(&mut buf, Some(Duration::from_secs(2))).unwrap(), Some(0));
    assert!(terminal.write(b"stale").is_err());
    delayed_proof.message(json!({ "t": "answer", "mac": old_answer }));
    assert_eq!(delayed_proof.recv(CLOSE), REFUSED.to_be_bytes());

    let mut current = Client::connect(port);
    let answer = current.answer(new_key);
    current.message(json!({ "t": "answer", "mac": answer }));
    assert_eq!(current.json(), json!({ "t": "open", "latency": true }));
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
    assert_eq!(current.json(), json!({ "t": "open", "latency": true }));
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
    assert_eq!(current.json(), json!({ "t": "open", "latency": true }));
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
    assert_eq!(previous.json(), json!({ "t": "open", "latency": true }));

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
    assert_eq!(terminal.read(&mut [0; 16], Some(Duration::from_secs(2))).unwrap(), Some(0));
    let mut new = Client::connect(port);
    assert_ne!(browser.page, new.page);
    let mac = new.answer(key);
    new.message(json!({ "t": "answer", "mac": mac }));
    assert_eq!(new.json(), json!({ "t": "open", "latency": true }));
    new.send(BINARY, FIRST);
    let (next, mut terminal) = inbox.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(next > generation);
    terminal.write(b"last frame").unwrap();
    drop(terminal);
    assert_eq!(new.recv(BINARY), b"last frame");
    assert_eq!(new.recv(CLOSE), 1000u16.to_be_bytes());
}

#[test]
fn a_latency_probe_stays_on_the_socket_and_follows_the_queued_screen() {
    let (server, inbox) = test_server();
    let mut tab = Client::connect(server.port().unwrap());
    tab.message(json!({ "t": "code", "code": server.pairing_code().unwrap() }));
    assert_eq!(tab.json()["latency"], true);
    tab.send(BINARY, FIRST);
    let (_, mut terminal) = inbox.recv_timeout(Duration::from_secs(1)).unwrap();
    terminal.write(b"first view").unwrap();
    let probe = br#"{"t":"latency","n":100000001}"#;
    tab.send(TEXT, probe);
    assert_eq!(tab.recv(BINARY), b"first view");
    assert_eq!(tab.recv(TEXT), probe);

    tab.send(BINARY, b"keys");
    let mut buf = [0; 128];
    let first = terminal.read(&mut buf, Some(Duration::from_secs(1))).unwrap().unwrap();
    assert_eq!(&buf[..first], FIRST);
    let keys = terminal.read(&mut buf, Some(Duration::from_secs(1))).unwrap().unwrap();
    assert_eq!(&buf[..keys], b"keys");
}

#[test]
fn oversized_and_invalid_latency_probes_have_no_echo() {
    let (server, inbox) = test_server();
    for bad in [br#"{"t":"latency","n":-10000000}"#.as_slice(), br#"{"t":"latency","n":1000000000}"#, br#"{"t":"latency"}"#] {
        let mut tab = Client::connect(server.port().unwrap());
        tab.code(&server.pairing_code().unwrap());
        tab.send(BINARY, FIRST);
        let (_, _terminal) = inbox.recv_timeout(Duration::from_secs(1)).unwrap();
        tab.send(TEXT, bad);
        assert_eq!(tab.recv(CLOSE), INVALID.to_be_bytes());
    }
}

/// The browser keeps notification permission per port: the group's next
/// start takes its last port, but not the last start's tab.
#[test]
fn a_new_start_takes_the_last_port_and_refuses_the_old_tab() {
    let data = tempfile::tempdir().unwrap();
    let (server, _inbox) = server_with_data(Some(data.path()));
    let port = server.port().unwrap();
    assert_eq!(std::fs::read_to_string(data.path().join(PORT_FILE)).unwrap(), port.to_string());
    let mut old = Client::connect(port);
    old.code(&server.pairing_code().unwrap());
    drop(server);
    assert_eq!(old.recv(CLOSE), ENDED.to_be_bytes());

    let (server, inbox) = server_with_data(Some(data.path()));
    assert_eq!(server.port().unwrap(), port);
    let mut stale = Client::connect(port);
    stale.message(json!({ "t": "resume", "c": hex(&[9; 32]) }));
    assert_eq!(stale.recv(CLOSE), REFUSED.to_be_bytes());
    assert!(inbox.try_recv().is_err());

    // the port is taken: a new one, kept for the next start
    let (other, _inbox) = server_with_data(Some(data.path()));
    let moved = other.port().unwrap();
    assert_ne!(moved, port);
    assert_eq!(std::fs::read_to_string(data.path().join(PORT_FILE)).unwrap(), moved.to_string());
}

/// `--port N` binds N or fails: no other port. It is kept for later starts.
#[test]
fn a_chosen_port_is_bound_kept_and_never_replaced() {
    let data = tempfile::tempdir().unwrap();
    let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let chosen = free.local_addr().unwrap().port();
    drop(free);
    std::fs::write(data.path().join(PORT_FILE), "1").unwrap();
    let listener = bind_saved(Some(data.path()), Some(chosen)).unwrap();
    assert_eq!(listener.local_addr().unwrap(), SocketAddrV4::new(Ipv4Addr::LOCALHOST, chosen).into());
    assert_eq!(std::fs::read_to_string(data.path().join(PORT_FILE)).unwrap(), chosen.to_string());

    // in use: the error names the port, and the saved port does not move
    let err = bind_saved(Some(data.path()), Some(chosen)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AddrInUse);
    assert_eq!(err.to_string(), format!("Port {chosen} is in use. Choose another port with --port."));
    assert_eq!(std::fs::read_to_string(data.path().join(PORT_FILE)).unwrap(), chosen.to_string());
    drop(listener);

    // a later start without the option takes it
    assert_eq!(bind_saved(Some(data.path()), None).unwrap().local_addr().unwrap().port(), chosen);
}

const SECOND: Duration = Duration::from_secs(1);

/// Desktop's question for a sign-in, and the head of the answer.
fn sign_in_wait(port: u16, host: &str, state: &str) -> (TcpStream, String) {
    let mut stream = tcp(port);
    let head = next_on(&mut stream, host, &format!("/auth/wait?state={state}"));
    (stream, head)
}

/// One more request on a connection that stays open, and the head of the answer.
fn next_on(stream: &mut TcpStream, host: &str, path: &str) -> String {
    write!(stream, "GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
    let (mut head, mut byte) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

#[test]
fn the_sign_in_routes_answer_one_desktop_and_only_while_the_sign_in_waits() {
    let (server, _) = https_server(Path::new("/test"));
    let port = server.port().unwrap();
    let local = format!("127.0.0.1:{port}");
    let nothing = get(port, "/nothing");
    assert!(nothing.0.starts_with("HTTP/1.1 404 "));
    let closed = |state: &str| {
        assert_eq!(get(port, &format!("/auth/wait?state={state}")), nothing);
        assert_eq!(get(port, &format!("/auth/callback?code=SECRET&state={state}")), nothing);
    };
    closed("none");
    let remote = Remote::start(Remote::listener());
    closed("wrong");
    assert_eq!(get(port, "/auth/wait"), nothing);
    assert!(sign_in_wait(port, HTTPS_HOST, &remote.state).1.starts_with("HTTP/1.1 404 "), "only through a loopback address");

    let (first, head) = sign_in_wait(port, &local, &remote.state);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert_eq!(remote.desktop.recv_timeout(5 * SECOND), Ok(true));
    assert_eq!(get(port, &format!("/auth/wait?state={}", remote.state)), nothing, "one Desktop listens");
    // many waiting pages do not push it out
    let _pages: Vec<_> = (0..WAITING_LIMIT + 2).map(|_| tcp(port)).collect();
    assert_eq!(remote.desktop.recv_timeout(SECOND), Err(mpsc::RecvTimeoutError::Timeout));
    // the return comes only on the held connection
    assert_eq!(get(port, &remote.target), nothing);
    drop(first);
    assert_eq!(remote.desktop.recv_timeout(5 * SECOND), Ok(false));
    // another request there ends it, and the sign-in still waits
    for path in ["/", "/auth/callback?code=SECRET&state=wrong"] {
        let (mut other, _) = sign_in_wait(port, &local, &remote.state);
        assert_eq!(remote.desktop.recv_timeout(5 * SECOND), Ok(true));
        assert_eq!(next_on(&mut other, &local, path), "");
        assert_eq!(remote.desktop.recv_timeout(5 * SECOND), Ok(false));
    }
    assert!(!remote.end.is_finished(), "the paste still works");
    // on the person's own computer the sign-in itself has the port
    assert!(!sign_in::DesktopReturn::default().listen(&remote.link, port, || true));

    // Cancel and /stop end the connection
    let (mut second, head) = sign_in_wait(port, &local, &remote.state);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    remote.stop.store(true, std::sync::atomic::Ordering::Release);
    assert_eq!(second.read(&mut [0]).unwrap(), 0);
    assert_eq!(remote.end.join().unwrap().unwrap_err(), "stopped");
    closed(&remote.state);

    // so does the return, also after more idle time than a request may take
    let remote = Remote::start(Remote::listener());
    let (mut third, _) = sign_in_wait(port, &local, &remote.state);
    thread::sleep(6 * SECOND);
    let head = next_on(&mut third, &local, &remote.target);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    let mut page = String::new();
    third.read_to_string(&mut page).unwrap();
    assert!(page.contains("Sign-in response received.") && !page.contains("SECRET-CODE"), "{page}");
    assert!(remote.end.join().unwrap().unwrap().1);
    closed(&remote.state);

    // and the group's end
    let remote = Remote::start(Remote::listener());
    let (_fourth, head) = sign_in_wait(port, &local, &remote.state);
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    stop_server(server);
    remote.stop.store(true, std::sync::atomic::Ordering::Release);
}

/// The host's listener and Desktop's have the same port, so Desktop's is on
/// another loopback address here. Only Linux has more than one.
#[cfg(target_os = "linux")]
#[test]
fn a_browser_on_another_computer_signs_in_through_desktop_with_no_paste() {
    const DESKTOP: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
    let (server, _) = test_server();
    let web = server.port().unwrap();
    let desktop = sign_in::DesktopReturn::default();
    let browse = |port: u16, target: &str| {
        let mut stream = TcpStream::connect((DESKTOP, port)).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    };
    let listener = Remote::listener();
    let port = listener.local_addr().unwrap().port();

    // a canceled sign-in, then a new one on the same port
    let canceled = Remote::start(listener.try_clone().unwrap());
    assert!(desktop.listen_at(DESKTOP, &canceled.link, web, || true), "port {port}");
    assert_eq!(canceled.desktop.recv_timeout(5 * SECOND), Ok(true));
    canceled.stop.store(true, std::sync::atomic::Ordering::Release);
    canceled.end.join().unwrap().unwrap_err();

    let remote = Remote::start(listener);
    assert!(desktop.listen_at(DESKTOP, &remote.link, web, || true));
    assert_eq!(remote.desktop.recv_timeout(5 * SECOND), Ok(true));
    assert!(browse(port, &canceled.target).starts_with("HTTP/1.1 404 "));
    let page = browse(port, &remote.target);
    assert!(page.starts_with("HTTP/1.1 200 OK") && page.contains("Sign-in response received."), "{page}");
    assert!(!page.contains("SECRET-CODE") && !page.contains(&remote.state));
    let (said, allowed) = remote.end.join().unwrap().unwrap();
    assert!(allowed && said.contains("Signed in as a@example.com."), "{said}");
    assert!(TcpStream::connect((DESKTOP, port)).is_err(), "the port is closed");
}

#[test]
fn only_a_port_in_use_is_called_in_use() {
    let denied = port_error(80, io::Error::from(io::ErrorKind::PermissionDenied));
    assert_eq!(denied.kind(), io::ErrorKind::PermissionDenied);
    assert!(denied.to_string().starts_with("Cannot use port 80: "), "{denied}");
    assert!(denied.to_string().ends_with(". Choose another port with --port."), "{denied}");
    assert!(!denied.to_string().contains("in use"), "{denied}");
}
