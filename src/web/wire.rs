//! The restricted local HTTP and WebSocket envelope (RFC 9112 and RFC 6455).

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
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
const IO_LIMIT: Duration = Duration::from_secs(5);
const HEAD_LIMIT: usize = 16 << 10;

pub(super) struct Request {
    pub path: String,
    pub host: String,
    pub body_length: Option<usize>,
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

fn request(head: &[u8]) -> io::Result<Request> {
    let head = std::str::from_utf8(head).map_err(|_| invalid("Invalid HTTP headers."))?;
    let mut lines = head.strip_suffix("\r\n\r\n").ok_or_else(|| invalid("Missing end of HTTP headers."))?.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let method = first.next();
    let path = first.next().unwrap_or_default();
    let post = method == Some("POST") && matches!(path, "/attachment" | "/image-preview" | "/files" | "/file" | "/file-save");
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
    let host = headers.get("host").filter(|host| loopback_host(host)).ok_or_else(|| invalid("Only loopback hosts are accepted."))?;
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
    Ok(Request { path: path.into(), host: host.clone(), body_length, headers })
}

pub(super) fn read_request(reader: &mut BufReader<TcpStream>) -> io::Result<Request> {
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
            return request(&head);
        }
    }
}

impl Request {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    /// Check origin and the client handshake before emitting an upgrade response.
    pub fn upgrade(&self, stream: &mut impl Write) -> io::Result<()> {
        let header = |name: &str| self.header(name);
        let list = |name, value: &str| header(name).split(',').any(|entry| entry.trim().eq_ignore_ascii_case(value));
        let key = header("sec-websocket-key").as_bytes();
        if self.path != "/live"
            || !list("connection", "upgrade")
            || !header("upgrade").eq_ignore_ascii_case("websocket")
            || header("sec-websocket-version") != "13"
            || !header("sec-websocket-protocol").split(',').any(|p| p.trim() == PROTOCOL)
            || header("origin") != format!("http://{}", self.host)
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

pub(super) fn response(stream: &mut impl Write, status: &str, mime: &str, host: &str, body: &[u8]) -> io::Result<()> {
    response_with(stream, status, mime, host, &[], body)
}

/// A response with more headers, each a fixed name and a value the server made (no request text).
pub(super) fn response_with(stream: &mut impl Write, status: &str, mime: &str, host: &str, headers: &[(&str, &str)], body: &[u8]) -> io::Result<()> {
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
    write!(
        stream,
        "\
        Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob:; font-src 'self'; manifest-src 'self'; \
        connect-src http://{host} ws://{host}; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\n\r\n"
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

/// A read timeout before a frame is normal. After its first byte, the entire
/// frame must arrive before the deadline. Only complete, masked client frames are accepted.
pub(super) fn read_frame(input: &mut impl Read, limit: usize, deadline: Instant) -> io::Result<Option<Frame>> {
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
    if length > limit as u64 || opcode == CLOSE && length == 1 {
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
    fn rfc_upgrade_accept_hash_and_origin_are_checked() {
        let mut response = Vec::new();
        request(REQUEST).unwrap().upgrade(&mut response).unwrap();
        assert!(std::str::from_utf8(&response).unwrap().contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
        let bad = std::str::from_utf8(REQUEST).unwrap().replace("Origin: http://127.0.0.1:5555", "Origin: http://elsewhere.invalid");
        assert!(request(bad.as_bytes()).unwrap().upgrade(&mut Vec::new()).is_err());
        let duplicate = std::str::from_utf8(REQUEST).unwrap().replace("Origin:", "Host: localhost\r\nOrigin:");
        assert!(request(duplicate.as_bytes()).is_err());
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

    /// The web library's test page loads images under the live page's rule,
    /// so a browser check there sees what this page refuses (#26771).
    #[test]
    fn the_test_page_loads_images_under_the_live_rule() {
        let mut head = Vec::new();
        response(&mut head, "200 OK", "text/html", "127.0.0.1:1", b"").unwrap();
        let img_src = |s: &str| s.split("img-src ").nth(1).and_then(|r| r.split(';').next()).map(str::to_owned);
        let live = img_src(std::str::from_utf8(&head).unwrap());
        assert_eq!(live.as_deref(), Some("'self' blob:"));
        assert_eq!(img_src(include_str!("../../web/framework.html")), live);
    }
}
