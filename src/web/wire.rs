//! The restricted local HTTP and WebSocket envelope (RFC 9112 and RFC 6455).

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, TcpStream};
use std::time::{Duration, Instant};

use ring::digest;

use super::auth::PROTOCOL;

pub(super) const TEXT: u8 = 1;
pub(super) const BINARY: u8 = 2;
pub(super) const CLOSE: u8 = 8;
pub(super) const PING: u8 = 9;
pub(super) const PONG: u8 = 10;
pub(super) const MAX_INPUT: usize = 4 << 20;
pub(super) const IO_TICK: Duration = Duration::from_millis(250);
/// How long an ended connection waits for the browser to close it. One that
/// runs closes it at once: this is for one that the system holds up.
pub(super) const CLOSE_WAIT: Duration = Duration::from_millis(500);
const IO_LIMIT: Duration = Duration::from_secs(5);
const HEAD_LIMIT: usize = 16 << 10;
pub(super) const POST_PATHS: &[&str] = &["/attachment", "/image-preview", "/files", "/file", "/file-save"];

/// The exact origin that the operator trusts the HTTPS proxy to serve.
#[derive(Clone, Debug)]
pub struct AllowedOrigin(String);

impl AllowedOrigin {
    pub fn parse(origin: &str) -> io::Result<Self> {
        let Some(authority) = origin.strip_prefix("https://") else { return Err(Self::invalid()) };
        let (host, port) = if let Some(ip) = authority.strip_prefix('[') {
            let Some((ip, suffix)) = ip.split_once(']') else { return Err(Self::invalid()) };
            if !ip.parse::<Ipv6Addr>().is_ok_and(|addr| {
                if addr.to_ipv4_mapped().is_some() {
                    let parts = addr.segments();
                    format!("::ffff:{:x}:{:x}", parts[6], parts[7]) == ip
                } else {
                    addr.to_string() == ip
                }
            }) {
                return Err(Self::invalid());
            }
            let port = if suffix.is_empty() { None } else { Some(suffix.strip_prefix(':').ok_or_else(Self::invalid)?) };
            (None, port)
        } else {
            let (host, port) = authority.split_once(':').map_or((authority, None), |(host, port)| (host, Some(port)));
            (Some(host), port)
        };
        if host.is_some_and(|host| !canonical_host(host))
            || port.is_some_and(|port| !port.parse::<u16>().is_ok_and(|n| n != 0 && n != 443 && n.to_string() == port))
            || loopback_host(authority)
        {
            return Err(Self::invalid());
        }
        Ok(Self(origin.into()))
    }

    fn invalid() -> io::Error {
        invalid("Set --allow-origin to one HTTPS origin, for example https://collab.example:8443. Do not add a path or the default port :443.")
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(super) fn allows_host(&self, host: &str) -> bool {
        &self.0["https://".len()..] == host
    }
}

/// The origin of a running group's page, from the address a person enters.
/// Names under `.localhost` belong to the desktop app's own pages.
pub fn address(text: &str) -> io::Result<String> {
    let text = text.trim();
    let origin = text.strip_suffix('/').unwrap_or(text);
    let known = origin.strip_prefix("http://").is_some_and(loopback_host)
        || AllowedOrigin::parse(origin).is_ok_and(|https| !https.as_str().rsplit(':').any(|part| part.ends_with(".localhost")));
    if known {
        Ok(origin.into())
    } else {
        Err(invalid(
            "Enter the forwarded address, for example http://127.0.0.1:48123, or the group's HTTPS address, for example https://collab.example:8443. Do not add a path.",
        ))
    }
}

fn canonical_host(host: &str) -> bool {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return ip.to_string() == host;
    }
    // Reject numeric final labels that browsers can interpret as IPv4, including hexadecimal.
    let last = host.rsplit('.').next().unwrap_or_default();
    !last.bytes().all(|b| b.is_ascii_digit())
        && !last.strip_prefix("0x").is_some_and(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

#[derive(Clone, Copy)]
pub(super) struct Site<'a> {
    host: &'a str,
    https: bool,
}

impl<'a> Site<'a> {
    pub const LOOPBACK: Site<'static> = Site { host: "127.0.0.1", https: false };

    fn check(host: &'a str, allowed: Option<&AllowedOrigin>) -> io::Result<Self> {
        if loopback_host(host) {
            Ok(Self { host, https: false })
        } else if allowed.is_some_and(|origin| origin.allows_host(host)) {
            Ok(Self { host, https: true })
        } else {
            Err(invalid("Host is not allowed. Use the loopback address or set --allow-origin to the HTTPS origin."))
        }
    }

    fn scheme(self) -> &'static str {
        if self.https { "https://" } else { "http://" }
    }
}

pub(super) struct Request {
    pub path: String,
    pub host: String,
    pub body_length: Option<usize>,
    https: bool,
    headers: BTreeMap<String, String>,
}

pub(super) struct Frame {
    pub opcode: u8,
    pub data: Vec<u8>,
}

pub(super) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn idle(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted)
}

pub(super) fn loopback_host(host: &str) -> bool {
    let (name, port) = host.split_once(':').map_or((host, None), |(name, port)| (name, Some(port)));
    matches!(name, "127.0.0.1" | "localhost")
        && port.is_none_or(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n != 0))
}

fn request(head: &[u8], allowed: Option<&AllowedOrigin>) -> io::Result<Request> {
    let head = std::str::from_utf8(head).map_err(|_| invalid("Invalid HTTP headers."))?;
    let mut lines = head.strip_suffix("\r\n\r\n").ok_or_else(|| invalid("Missing end of HTTP headers."))?.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next();
    let path = first.next().unwrap_or_default();
    let post = method == Some("POST") && POST_PATHS.contains(&path);
    if (method != Some("GET") && !post)
        || first.next() != Some("HTTP/1.1")
        || first.next().is_some()
        || !path.starts_with('/')
        || !path.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(invalid("Invalid HTTP request line."));
    }
    let mut headers = BTreeMap::new();
    for line in lines {
        let (name, value) = line.split_once(':').ok_or_else(|| invalid("Invalid HTTP header."))?;
        if name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || !value.bytes().all(|b| b.is_ascii_graphic() || b == b' ' || b == b'\t')
        {
            return Err(invalid("Invalid HTTP header."));
        }
        if headers.insert(name.to_ascii_lowercase(), value.trim().to_owned()).is_some() {
            return Err(invalid("Repeated HTTP header."));
        }
    }
    let host = headers.get("host").map_or("", String::as_str);
    let https = Site::check(host, allowed)?.https;
    let length = headers.get("content-length");
    if headers.contains_key("transfer-encoding") || (!post && length.is_some_and(|length| length != "0")) {
        return Err(invalid("Invalid HTTP body framing."));
    }
    let body_length = if post {
        Some(
            length
                .filter(|length| !length.is_empty() && length.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|length| length.parse().ok())
                .ok_or_else(|| invalid("Expected a request body length."))?,
        )
    } else {
        None
    };
    Ok(Request { path: path.into(), host: host.into(), body_length, https, headers })
}

pub(super) fn read_request(reader: &mut BufReader<TcpStream>, allowed: Option<&AllowedOrigin>) -> io::Result<Request> {
    let until = Instant::now() + IO_LIMIT;
    let mut head = Vec::with_capacity(1024);
    loop {
        if Instant::now() >= until {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "HTTP request timed out."));
        }
        let data = match reader.fill_buf() {
            Ok([]) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(data) => data,
            Err(e) if idle(&e) => continue,
            Err(e) => return Err(e),
        };
        let take = data.iter().position(|b| *b == b'\n').map_or(data.len(), |pos| pos + 1);
        if head.len() + take > HEAD_LIMIT {
            return Err(invalid("HTTP headers exceed the size limit."));
        }
        head.extend_from_slice(&data[..take]);
        reader.consume(take);
        if head.ends_with(b"\r\n\r\n") {
            return request(&head, allowed);
        }
    }
}

impl Request {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    pub fn site(&self) -> Site<'_> {
        Site { host: &self.host, https: self.https }
    }

    pub fn check_origin(&self) -> io::Result<()> {
        let origin = self.header("origin");
        if origin.is_empty() {
            return Err(invalid("Origin is missing. Open Collab from its allowed address."));
        }
        if origin.strip_prefix(self.site().scheme()) != Some(self.host.as_str()) {
            return Err(invalid("Origin does not match this Host. Open Collab from its allowed address."));
        }
        Ok(())
    }

    pub fn check_https_request(&self) -> io::Result<()> {
        // The live upgrade checks its own Origin, including for loopback.
        if self.https && (self.body_length.is_some() || self.path != "/live" && self.headers.contains_key("origin")) {
            self.check_origin()?;
        }
        Ok(())
    }

    /// Check origin and the client handshake before emitting an upgrade response.
    pub fn upgrade(&self, stream: &mut impl Write) -> io::Result<()> {
        self.check_origin()?;
        let header = |name: &str| self.header(name);
        let list = |name, value: &str| header(name).split(',').any(|entry| entry.trim().eq_ignore_ascii_case(value));
        let key = header("sec-websocket-key").as_bytes();
        if self.path != "/live"
            || !list("connection", "upgrade")
            || !header("upgrade").eq_ignore_ascii_case("websocket")
            || header("sec-websocket-version") != "13"
            || !header("sec-websocket-protocol").split(',').any(|p| p.trim() == PROTOCOL)
            || key.len() != 24
            || !key.ends_with(b"==")
            || !matches!(key[21], b'A' | b'Q' | b'g' | b'w')
            || !key[..21].iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        {
            return Err(invalid("Invalid WebSocket upgrade."));
        }
        let mut hash = digest::Context::new(&digest::SHA1_FOR_LEGACY_USE_ONLY);
        hash.update(key);
        hash.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let mut accept = String::with_capacity(28);
        crate::text::base64(hash.finish(), &mut accept);
        write!(
            stream,
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: {PROTOCOL}\r\n\r\n"
        )
    }
}

pub(super) fn response(stream: &mut impl Write, status: &str, mime: &str, site: Site<'_>, body: &[u8]) -> io::Result<()> {
    response_with(stream, status, mime, site, &[], body)
}

/// A response with more headers, each a fixed name and a value the server made (no request text).
pub(super) fn response_with(stream: &mut impl Write, status: &str, mime: &str, site: Site<'_>, headers: &[(&str, &str)], body: &[u8]) -> io::Result<()> {
    let cache = if mime == super::assets::MANIFEST_MIME { "no-cache" } else { "no-store" };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: {cache}\r\nX-Content-Type-Options: nosniff\r\n\
        Content-Type: {mime}\r\n",
    )?;
    for (name, value) in headers {
        write!(stream, "{name}: {value}\r\n")?;
    }
    if status != "204 No Content" {
        write!(stream, "Content-Length: {}\r\n", body.len())?;
    }
    let Site { host, https } = site;
    let scheme = site.scheme();
    let socket = if https { "wss" } else { "ws" };
    write!(
        stream,
        "\
        Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob:; font-src 'self'; manifest-src 'self'; \
        connect-src {scheme}{host} {socket}://{host}; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\n\r\n"
    )?;
    stream.write_all(body)
}

fn exact(input: &mut impl Read, mut out: &mut [u8], until: Instant) -> io::Result<()> {
    while !out.is_empty() {
        if Instant::now() >= until {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match input.read(out) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => out = &mut out[n..],
            Err(e) if idle(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub(super) fn read_body(input: &mut impl Read, out: &mut [u8]) -> io::Result<()> {
    exact(input, out, Instant::now() + IO_LIMIT)
}

const LATENCY_PREFIX: &[u8] = br#"{"t":"latency","n":"#;
const LATENCY_SIZE: usize = LATENCY_PREFIX.len() + 9 + 1;

pub(super) fn latency_probe(data: &[u8]) -> bool {
    data.strip_prefix(LATENCY_PREFIX)
        .and_then(|data| data.strip_suffix(b"}"))
        .is_some_and(|digits| digits.len() == 9 && digits[0] != b'0' && digits.iter().all(u8::is_ascii_digit))
}

pub(super) fn read_live_frame(input: &mut impl Read, deadline: Instant) -> io::Result<Option<Frame>> {
    read_frame_with_limits(input, MAX_INPUT, LATENCY_SIZE, deadline)
}

pub(super) fn read_frame(input: &mut impl Read, limit: usize, deadline: Instant) -> io::Result<Option<Frame>> {
    read_frame_with_limits(input, limit, limit, deadline)
}

/// A read timeout before a frame is normal. After its first byte, the entire
/// frame must arrive before the deadline. Only complete, masked client frames are accepted.
fn read_frame_with_limits(input: &mut impl Read, limit: usize, text_limit: usize, deadline: Instant) -> io::Result<Option<Frame>> {
    let mut head = [0; 2];
    match input.read(&mut head[..1]) {
        Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
        Ok(_) => {}
        Err(e) if idle(&e) => return Ok(None),
        Err(e) => return Err(e),
    }
    let deadline = deadline.min(Instant::now() + IO_LIMIT);
    exact(input, &mut head[1..], deadline)?;
    let opcode = head[0] & 15;
    if head[0] & 0xf0 != 0x80 || head[1] & 0x80 == 0 || !matches!(opcode, TEXT | BINARY | CLOSE | PING | PONG) {
        return Err(invalid("Invalid WebSocket frame header."));
    }
    let short = head[1] & 127;
    if opcode >= CLOSE && short > 125 {
        return Err(invalid("Invalid WebSocket control frame length."));
    }
    let length = match short {
        126 => {
            let mut long = [0; 2];
            exact(input, &mut long, deadline)?;
            let n = u16::from_be_bytes(long);
            if n < 126 {
                return Err(invalid("Noncanonical WebSocket frame length."));
            }
            u64::from(n)
        }
        127 => {
            let mut long = [0; 8];
            exact(input, &mut long, deadline)?;
            let n = u64::from_be_bytes(long);
            if n <= u64::from(u16::MAX) || n >> 63 != 0 {
                return Err(invalid("Noncanonical WebSocket frame length."));
            }
            n
        }
        n => u64::from(n),
    };
    if length > limit as u64 || opcode == TEXT && length > text_limit as u64 || opcode == CLOSE && length == 1 {
        return Err(invalid("Invalid WebSocket frame length."));
    }
    let mut mask = [0; 4];
    exact(input, &mut mask, deadline)?;
    let mut data = vec![0; length as usize];
    exact(input, &mut data, deadline)?;
    for (i, byte) in data.iter_mut().enumerate() {
        *byte ^= mask[i & 3];
    }
    if opcode == CLOSE && data.len() >= 2 {
        let code = u16::from_be_bytes([data[0], data[1]]);
        if !(matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999) && std::str::from_utf8(&data[2..]).is_ok()) {
            return Err(invalid("Invalid WebSocket close code or reason."));
        }
    }
    Ok(Some(Frame { opcode, data }))
}

/// Ends a connection after its last frame. Bytes that come to a closed socket
/// reset the connection, and Windows then drops what the browser did not read:
/// the close code. So tell the browser that nothing follows, and take what it
/// still sends until it closes too, for at most `wait`.
pub(super) fn finish(mut stream: &TcpStream, wait: Duration) {
    let until = Instant::now() + wait;
    if stream.shutdown(Shutdown::Write).is_ok() {
        let mut rest = [0; 4096];
        // no time left is a zero timeout, which the socket refuses
        while stream.set_read_timeout(Some(until.saturating_duration_since(Instant::now()))).is_ok() {
            match stream.read(&mut rest) {
                Ok(0) => break,
                Err(e) if !idle(&e) => break,
                _ => {}
            }
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

pub(super) fn write_frame(stream: &mut impl Write, opcode: u8, body: &[u8]) -> io::Result<()> {
    let mut head = [0; 10];
    head[0] = 0x80 | opcode;
    let length = match body.len() {
        0..=125 => {
            head[1] = body.len() as u8;
            2
        }
        126..=65535 => {
            head[1] = 126;
            head[2..4].copy_from_slice(&(body.len() as u16).to_be_bytes());
            4
        }
        length => {
            head[1] = 127;
            head[2..].copy_from_slice(&(length as u64).to_be_bytes());
            10
        }
    };
    stream.write_all(&head[..length])?;
    stream.write_all(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUEST: &[u8] = b"GET /live HTTP/1.1\r\nHost: 127.0.0.1:5555\r\nOrigin: http://127.0.0.1:5555\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Protocol: collab-web.1\r\n\r\n";

    #[test]
    fn the_allowed_origin_has_one_canonical_https_authority() {
        for origin in
            ["https://collab.example", "https://collab.example:8443", "https://192.0.2.1:8443", "https://[2001:db8::1]:8443", "https://[::ffff:c000:201]:8443"]
        {
            assert_eq!(AllowedOrigin::parse(origin).unwrap().as_str(), origin);
        }
        for origin in [
            "http://collab.example",
            "HTTPS://collab.example",
            "https://",
            "https://Collab.Example",
            "https://collab.example:443",
            "https://collab.example:0",
            "https://collab.example:+8443",
            "https://collab.example:08443",
            "https://collab.example:65536",
            "https://collab.example/",
            "https://collab.example?x=1",
            "https://collab.example#x",
            "https://user@collab.example",
            "https://*.example",
            "https://collab.example;",
            "https://collab.example\r\nX:",
            "https://localhost:8443",
            "https://127.0.0.1",
            "https://127.1",
            "https://[2001:db8::1]tail",
            "https://[2001:db8::1]:443",
            "https://[2001:DB8::1]",
            "https://[::ffff:192.0.2.1]",
            "https://0x7f000001",
        ] {
            assert!(AllowedOrigin::parse(origin).is_err(), "{origin:?}");
        }
    }

    #[test]
    fn an_entered_address_is_a_loopback_page_or_one_https_origin() {
        for (entered, origin) in [
            ("http://127.0.0.1:48123", "http://127.0.0.1:48123"),
            (" http://127.0.0.1:48123/\n", "http://127.0.0.1:48123"),
            ("http://localhost:48123/", "http://localhost:48123"),
            ("http://127.0.0.1", "http://127.0.0.1"),
            ("https://collab.example:8443/", "https://collab.example:8443"),
            ("https://[2001:db8::1]:8443", "https://[2001:db8::1]:8443"),
        ] {
            assert_eq!(address(entered).unwrap(), origin);
        }
        for entered in [
            "",
            "/",
            "127.0.0.1:48123",
            "http://collab.example:48123",
            "http://192.0.2.1:48123",
            "http://user@127.0.0.1:48123",
            "http://127.0.0.1:48123/live",
            "http://127.0.0.1:48123//",
            "http://127.0.0.1:48123?x=1",
            "http://127.0.0.1:0",
            "https://127.0.0.1:48123",
            "https://collab.example/group",
            "https://tauri.localhost",
            "https://tauri.localhost:8443",
            "tauri://localhost",
            "file:///etc/hosts",
        ] {
            let error = address(entered).expect_err(entered).to_string();
            assert!(error.contains("http://127.0.0.1:48123") && error.contains("https://collab.example:8443"), "{error}");
        }
    }

    #[test]
    fn rfc_upgrade_accept_hash_and_origin_are_checked() {
        let mut response = Vec::new();
        request(REQUEST, None).unwrap().upgrade(&mut response).unwrap();
        assert!(std::str::from_utf8(&response).unwrap().contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
        let bad = std::str::from_utf8(REQUEST).unwrap().replace("Origin: http://127.0.0.1:5555", "Origin: http://elsewhere.invalid");
        assert!(request(bad.as_bytes(), None).unwrap().upgrade(&mut Vec::new()).is_err());
        let duplicate = std::str::from_utf8(REQUEST).unwrap().replace("Origin:", "Host: localhost\r\nOrigin:");
        assert!(request(duplicate.as_bytes(), None).is_err());
        for host in ["127.0.0.1.example", "localhost:0", "localhost:+80", "0.0.0.0", "[::1]"] {
            assert!(!loopback_host(host));
        }
    }

    #[test]
    fn one_masked_frame_decodes_and_bad_headers_fail_before_body_read() {
        let until = Instant::now() + IO_LIMIT;
        let frame = read_frame(&mut [0x82, 0x83, 1, 2, 3, 4, 10, 22, 30].as_slice(), 32, until).unwrap().unwrap();
        assert_eq!(frame.opcode, BINARY);
        assert_eq!(frame.data, [11, 20, 29]);
        for bad in [[0x02, 0x80, 0, 0], [0x82, 0x00, 0, 0], [0x89, 0xfe, 0, 126], [0x82, 0xfe, 1, 0], [0x82, 0xfe, 0, 32]] {
            assert_eq!(read_frame(&mut bad.as_slice(), 32, until).err().unwrap().kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn a_finished_connection_takes_what_the_browser_still_sends_until_it_closes() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let connect = || {
            let browser = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (mut server, _) = listener.accept().unwrap();
            server.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
            write_frame(&mut server, CLOSE, &4001u16.to_be_bytes()).unwrap();
            (browser, server)
        };
        let (mut browser, server) = connect();
        let ending = std::thread::spawn(move || finish(&server, IO_LIMIT * 6));
        let mut last = Vec::new();
        browser.read_to_end(&mut last).unwrap();
        assert_eq!(last, [0x88, 2, 15, 161]);
        for _ in 0..3 {
            // a closed socket answers the first of these with a reset, and the next one fails
            browser.write_all(b"typed").unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!ending.is_finished());
        drop(browser);
        ending.join().unwrap();

        // one that never closes does not hold the connection
        let (mut browser, server) = connect();
        finish(&server, Duration::from_millis(20));
        drop(server);
        browser.read_to_end(&mut Vec::new()).unwrap();
    }

    /// The web library's test page loads images under the live page's rule,
    /// so a browser check there sees what this page refuses.
    #[test]
    fn the_test_page_loads_images_under_the_live_rule() {
        let mut head = Vec::new();
        response(&mut head, "200 OK", "text/html", Site::LOOPBACK, b"").unwrap();
        let img_src = |s: &str| s.split("img-src ").nth(1).and_then(|r| r.split(';').next()).map(str::to_owned);
        let live = img_src(std::str::from_utf8(&head).unwrap());
        assert_eq!(live.as_deref(), Some("'self' blob:"));
        assert_eq!(img_src(include_str!("../../web/framework.html")), live);
    }
}
