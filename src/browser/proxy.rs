//! The browser's only HTTP route. Only the site proxy resolves names.

mod files;
mod site;
mod socket;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use files::Files;
use site::Scope;
use socket::Socket;

use super::Origin;

const CONNECT: Duration = Duration::from_millis(150);
const HEAD_TIMEOUT: Duration = Duration::from_secs(5);
const HEAD_LIMIT: u64 = 32 * 1024;
const CLIENTS: usize = 48;

pub(crate) type FileRule = Box<dyn Fn(&Path) -> Option<String> + Send + Sync>;

pub(crate) struct Proxy {
    address: SocketAddr,
    files: Option<Arc<Files>>,
    state: Arc<State>,
    listener: Option<JoinHandle<()>>,
}

pub(super) struct Cancel(Arc<State>);

impl Cancel {
    pub(super) fn stop(&self) {
        self.0.stop.store(true, Ordering::Release);
    }
}

#[derive(Default)]
struct State {
    stop: AtomicBool,
    blocked: Mutex<BTreeMap<String, usize>>,
    /// Approved origins without a connection, each with its last reason.
    unreached: Mutex<BTreeMap<String, String>>,
    site: Option<Scope>,
}

impl State {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn block(&self, key: String) {
        let mut blocked = self.blocked.lock().unwrap_or_else(|e| e.into_inner());
        let count = blocked.entry(key).or_default();
        *count = count.saturating_add(1);
    }

    fn unreached(&self, origin: String, why: String) {
        self.unreached.lock().unwrap_or_else(|e| e.into_inner()).insert(origin, why);
    }
}

impl Proxy {
    pub(crate) fn start(worktree: &Path, scratch: &Path, deny_file: FileRule) -> io::Result<Self> {
        let file_server = bind()?;
        let files = Arc::new(Files::new(file_server.local_addr()?, worktree, scratch, deny_file)?);
        Self::start_listener(Some((file_server, files)), State::default())
    }

    pub(crate) fn start_site() -> io::Result<Self> {
        Self::start_listener(None, State { site: Some(Scope::default()), ..State::default() })
    }

    pub(crate) fn is_site(&self) -> bool {
        self.state.site.is_some()
    }

    pub(crate) fn allow_origin(&self, origin: Origin) -> bool {
        self.state.site.as_ref().is_some_and(|scope| scope.allow(origin))
    }

    pub(super) fn site_allows(&self, origin: &Origin) -> bool {
        self.state.site.as_ref().is_some_and(|scope| scope.contains(origin))
    }

    pub(super) fn cancel_handle(&self) -> Cancel {
        Cancel(self.state.clone())
    }

    #[cfg(test)]
    pub(crate) fn start_test_site(
        resolve: impl Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync + 'static,
        map: impl Fn(SocketAddr) -> Option<SocketAddr> + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::start_listener(None, State { site: Some(Scope::fixture(Box::new(resolve), Box::new(map))), ..State::default() })
    }

    fn start_listener(file_server: Option<(TcpListener, Arc<Files>)>, state: State) -> io::Result<Self> {
        let proxy = bind()?;
        let address = proxy.local_addr()?;
        let files = file_server.as_ref().map(|(_, files)| files.clone());
        let state = Arc::new(state);
        let worker_state = state.clone();
        let listener = thread::Builder::new().name("browser boundary".into()).spawn(move || {
            listen(&proxy, file_server.as_ref(), address, &worker_state);
        })?;
        Ok(Self { address, files, state, listener: Some(listener) })
    }

    pub(crate) fn address(&self) -> SocketAddr {
        self.address
    }

    pub(crate) fn file_origin(&self) -> Option<String> {
        self.files.as_ref().map(|files| files.origin())
    }

    pub(crate) fn file_url(&self, file: &Path) -> Result<String, String> {
        self.files.as_ref().ok_or("The site browser cannot open local files.")?.url(file)
    }

    pub(crate) fn take_blocked(&self) -> Vec<(String, usize)> {
        std::mem::take(&mut *self.state.blocked.lock().unwrap_or_else(|e| e.into_inner())).into_iter().collect()
    }

    pub(crate) fn take_unreached(&self) -> BTreeMap<String, String> {
        std::mem::take(&mut *self.state.unreached.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub(crate) fn take_file_refusals(&self) -> Vec<(PathBuf, String)> {
        self.files.as_ref().map_or_else(Vec::new, |files| files.take_refusals())
    }
}

fn bind() -> io::Result<TcpListener> {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_nonblocking(true)?;
    Ok(socket)
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::Release);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

fn listen(proxy: &TcpListener, file_server: Option<&(TcpListener, Arc<Files>)>, address: SocketAddr, state: &Arc<State>) {
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    while !state.stopped() {
        let ready = if let Some((file, _)) = file_server { socket::waiting([proxy, file]) } else { [socket::waiting([proxy])[0], false] };
        if ready == [false; 2] || state.stopped() {
            continue;
        }
        let mut i = 0;
        while i < workers.len() {
            if workers[i].is_finished() {
                let _ = workers.swap_remove(i).join();
            } else {
                i += 1;
            }
        }
        let file_listener = file_server.map(|(listener, files)| (listener, Some(files)));
        for (target, ready) in [Some((proxy, None)), file_listener].into_iter().zip(ready) {
            let Some((listener, files)) = target.filter(|_| ready) else { continue };
            let Ok((stream, _)) = listener.accept() else { continue };
            if workers.len() >= CLIENTS {
                continue;
            }
            let state = state.clone();
            let files = files.cloned();
            if let Ok(worker) = thread::Builder::new().name("browser connection".into()).spawn(move || {
                let _ = connection(stream, address, files.as_deref(), &state);
            }) {
                workers.push(worker);
            }
        }
    }
    for worker in workers {
        let _ = worker.join();
    }
}

struct Head<'a> {
    method: &'a str,
    target: &'a str,
    fields: Vec<(&'a str, &'a str)>,
}

fn request_head(reader: &mut BufReader<Socket>, state: &State, head: &mut String) -> io::Result<()> {
    let deadline = Instant::now() + HEAD_TIMEOUT;
    let mut read = reader.take(HEAD_LIMIT);
    let mut bytes = Vec::new();
    loop {
        if state.stopped() || Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let buf = match read.fill_buf() {
            Ok([]) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(buf) => buf,
            Err(e) if retry(&e) => continue,
            Err(e) => return Err(e),
        };
        let n = buf.iter().position(|b| *b == b'\n').map_or(buf.len(), |i| i + 1);
        bytes.extend_from_slice(&buf[..n]);
        read.consume(n);
        if bytes.ends_with(b"\r\n\r\n") {
            *head = String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData)?;
            return Ok(());
        }
    }
}

fn token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn parse_head(head: &str) -> Option<Head<'_>> {
    let mut lines = head.strip_suffix("\r\n\r\n")?.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target, version) = (first.next()?, first.next()?, first.next()?);
    if !token(method)
        || target.is_empty()
        || !target.bytes().all(|b| b.is_ascii_graphic())
        || !matches!(version, "HTTP/1.0" | "HTTP/1.1")
        || first.next().is_some()
    {
        return None;
    }
    let mut fields = Vec::new();
    for line in lines {
        let (name, value) = line.split_once(':')?;
        if !token(name) || value.bytes().any(|b| b.is_ascii_control() && b != b'\t') {
            return None;
        }
        fields.push((name, value.trim_matches([' ', '\t'])));
    }
    Some(Head { method, target, fields })
}

struct Target<'a> {
    authority: &'a str,
    host: &'a str,
    port: u16,
    path: &'a str,
    tunnel: bool,
}

impl<'a> Target<'a> {
    fn parse(head: &Head<'a>) -> Option<Self> {
        let tunnel = head.method == "CONNECT";
        let rest = if tunnel { head.target } else { head.target.strip_prefix("http://").or_else(|| head.target.strip_prefix("ws://"))? };
        let (authority, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
        if authority.contains(['@', '\\']) || path.contains('#') || tunnel && !path.is_empty() {
            return None;
        }
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (host, end) = v6.split_once(']')?;
            host.parse::<Ipv6Addr>().ok()?;
            (host, if end.is_empty() { None } else { Some(end.strip_prefix(':')?) })
        } else if let Some((host, port)) = authority.split_once(':') {
            (host, Some(port))
        } else {
            (authority, None)
        };
        if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_:".contains(&b)) {
            return None;
        }
        let port = match port {
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => p.parse().ok()?,
            None if !tunnel => 80,
            _ => return None,
        };
        (port != 0).then_some(Self { authority, host, port, path, tunnel })
    }

    fn key(&self) -> String {
        if self.host.contains(':') { format!("[{}]:{}", self.host, self.port) } else { format!("{}:{}", self.host.to_ascii_lowercase(), self.port) }
    }
}

/// Only construct socket addresses. Do not call `ToSocketAddrs` on a name.
fn loopback(host: &str, port: u16) -> [Option<SocketAddr>; 2] {
    if host.eq_ignore_ascii_case("localhost") {
        return [Some(SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port)), Some(SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port))];
    }
    let ip = host.parse::<IpAddr>().ok().filter(IpAddr::is_loopback);
    [ip.map(|ip| SocketAddr::new(ip, port)), None]
}

fn connection(client: TcpStream, proxy: SocketAddr, files: Option<&Files>, state: &State) -> io::Result<()> {
    let mut client = BufReader::new(Socket::new(client)?);
    let mut raw = String::new();
    request_head(&mut client, state, &mut raw)?;
    let Some(head) = parse_head(&raw) else { return status(client.get_mut(), "400 Bad Request", state) };
    if let Some(files) = files {
        return files.serve(client.get_mut(), &head, state);
    }
    if let Some(scope) = &state.site {
        return site::connection(client, &head, state, scope);
    }
    let Some(target) = Target::parse(&head) else { return status(client.get_mut(), "400 Bad Request", state) };
    let candidates = loopback(target.host, target.port);
    if candidates[0].is_none() || candidates.contains(&Some(proxy)) {
        state.block(target.key());
        return status(client.get_mut(), "403 Target is not allowed", state);
    }
    let mut server = None;
    for addr in candidates.into_iter().flatten() {
        if state.stopped() {
            return Ok(());
        }
        if let Ok(stream) = TcpStream::connect_timeout(&addr, CONNECT) {
            server = Some(stream);
            break;
        }
    }
    let Some(server) = server else { return status(client.get_mut(), "502 Loopback connection failed", state) };
    forward_to(client, server, &head, &target, state)
}

fn forward_to(mut client: BufReader<Socket>, server: TcpStream, head: &Head<'_>, target: &Target<'_>, state: &State) -> io::Result<()> {
    let server = Socket::new(server)?;
    if target.tunnel {
        send(client.get_mut(), b"HTTP/1.1 200 Connection Established\r\n\r\n", state)?;
        return relay(client, server, None, state);
    }
    forward(client, server, head, target, state)
}

fn forward(mut client: BufReader<Socket>, mut server: Socket, head: &Head<'_>, target: &Target<'_>, state: &State) -> io::Result<()> {
    let named = head.fields.iter().filter(|(name, _)| name.eq_ignore_ascii_case("connection")).flat_map(|(_, value)| value.split(',').map(str::trim));
    let upgrade = named.clone().any(|part| part.eq_ignore_ascii_case("upgrade"))
        && head.fields.iter().any(|(name, value)| name.eq_ignore_ascii_case("upgrade") && value.eq_ignore_ascii_case("websocket"));
    let mut length = None;
    for (name, value) in &head.fields {
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return status(client.get_mut(), "501 Transfer encoding is not supported", state);
        }
        if name.eq_ignore_ascii_case("content-length") {
            let size = value.parse::<u64>().ok().filter(|_| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()));
            if length.is_some() || size.is_none() || upgrade && size != Some(0) {
                return status(client.get_mut(), "400 Bad Request", state);
            }
            length = size;
        }
    }
    let lead = if target.path.starts_with('/') { "" } else { "/" };
    let conn = if upgrade { "Upgrade\r\nUpgrade: websocket" } else { "close" };
    let mut header = format!("{} {lead}{} HTTP/1.1\r\nHost: {}\r\nConnection: {conn}\r\n", head.method, target.path, target.authority);
    if let Some(length) = length {
        header.push_str(&format!("Content-Length: {length}\r\n"));
    }
    for (name, value) in &head.fields {
        if ["host", "connection", "upgrade", "keep-alive", "te", "trailer", "content-length", "proxy-connection", "proxy-authorization"]
            .iter()
            .any(|skip| name.eq_ignore_ascii_case(skip))
            || named.clone().any(|skip| name.eq_ignore_ascii_case(skip))
        {
            continue;
        }
        header.push_str(&format!("{name}: {value}\r\n"));
    }
    header.push_str("\r\n");
    send(&mut server, header.as_bytes(), state)?;
    relay(client, server, (!upgrade).then_some(length.unwrap_or(0)), state)
}

fn relay(mut client: BufReader<Socket>, mut server: Socket, length: Option<u64>, state: &State) -> io::Result<()> {
    let mut request = server.try_clone()?;
    let mut response = client.get_ref().try_clone()?;
    thread::scope(|scope| -> io::Result<()> {
        // Read the response while forwarding a body (including 100 Continue).
        let up = thread::Builder::new().name("browser upload".into()).spawn_scoped(scope, || {
            let result = if let Some(length) = length {
                pump(&mut client.by_ref().take(length), &mut request, state, false)
            } else {
                pump(&mut client, &mut request, state, false)
            };
            if result.is_err() {
                let _ = request.shutdown(Shutdown::Both);
                let _ = client.get_ref().shutdown(Shutdown::Both);
            } else if length.is_none() {
                let _ = request.shutdown(Shutdown::Write);
            }
        })?;
        let result = pump(&mut server, &mut response, state, length.is_some());
        let how = if length.is_some() || result.is_err() { Shutdown::Both } else { Shutdown::Write };
        let _ = response.shutdown(how);
        if result.is_err() || length.is_some() {
            let _ = server.shutdown(Shutdown::Both);
        }
        let _ = up.join();
        result
    })
}

fn retry(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

fn pump(input: &mut impl Read, output: &mut Socket, state: &State, watch_http_client: bool) -> io::Result<()> {
    let mut buf = [0; 16 * 1024];
    while !state.stopped() {
        match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => send(output, &buf[..n], state)?,
            Err(e) if retry(&e) => {
                // A Chromium HTTP client closes its connection to abandon a reply.
                // Check only when the origin is silent. Tunnels preserve half-closes.
                if watch_http_client && output.read_ended() {
                    break;
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn send(stream: &mut Socket, mut bytes: &[u8], state: &State) -> io::Result<()> {
    while !bytes.is_empty() && !state.stopped() {
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if retry(&e) => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn status(stream: &mut Socket, status: &str, state: &State) -> io::Result<()> {
    send(stream, format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").as_bytes(), state)
}
