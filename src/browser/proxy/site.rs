//! The site proxy only connects to a checked numeric address of an approved origin.

use std::collections::BTreeSet;
use std::io::{self, BufReader};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use super::{CONNECT, Head, Socket, State, Target, forward_to, status};
use crate::browser::origin::{Origin, public_ip};

const DNS_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_LIMIT: Duration = Duration::from_millis(500);
const DNS_WORKERS: usize = 8;
static RESOLVING: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
type Resolve = Box<dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync>;
#[cfg(test)]
type MapAddress = Box<dyn Fn(SocketAddr) -> Option<SocketAddr> + Send + Sync>;

#[derive(Default)]
pub(super) struct Scope {
    approved: Mutex<BTreeSet<Origin>>,
    #[cfg(test)]
    fixture: Option<std::sync::Arc<(Resolve, MapAddress)>>,
}

impl Scope {
    #[cfg(test)]
    pub(super) fn fixture(resolve: Resolve, map: MapAddress) -> Self {
        Self { fixture: Some(std::sync::Arc::new((resolve, map))), ..Self::default() }
    }

    pub(super) fn allow(&self, origin: Origin) -> bool {
        if !origin.can_request_site() {
            return false;
        }
        self.approved.lock().unwrap_or_else(|e| e.into_inner()).insert(origin);
        true
    }

    pub(super) fn contains(&self, origin: &Origin) -> bool {
        self.approved.lock().unwrap_or_else(|e| e.into_inner()).contains(origin)
    }

    fn resolve(&self, origin: &Origin, stopped: impl Fn() -> bool) -> io::Result<Vec<SocketAddr>> {
        if stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let port = origin.port();
        if let Some(ip) = origin.ip() {
            return Ok(vec![SocketAddr::new(ip, port)]);
        }
        let name = origin.name().ok_or(io::ErrorKind::InvalidInput)?.to_owned();
        #[cfg(test)]
        let fixture = self.fixture.clone();
        // An OS resolver call can outlive the request. The global cap also
        // counts calls abandoned by stopped or expired site processes.
        let worker = ResolverSlot::take()?;
        let (send, receive) = mpsc::sync_channel(1);
        thread::Builder::new().name("browser DNS".into()).spawn(move || {
            let _worker = worker;
            let resolve = || (format!("{name}."), port).to_socket_addrs().map(Iterator::collect);
            #[cfg(test)]
            let resolve = || fixture.as_deref().map_or_else(resolve, |(fixture, _)| fixture(&name, port));
            let _ = send.send(resolve());
        })?;
        let until = Instant::now() + DNS_TIMEOUT;
        loop {
            if stopped() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match receive.recv_timeout(left.min(super::socket::POLL)) {
                Ok(result) => return result,
                Err(RecvTimeoutError::Timeout) => (),
                Err(RecvTimeoutError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
    }

    fn dial_address(&self, address: SocketAddr) -> Option<SocketAddr> {
        #[cfg(test)]
        if let Some((_, map)) = self.fixture.as_deref() {
            return map(address);
        }
        Some(address)
    }
}

struct ResolverSlot;

impl ResolverSlot {
    fn take() -> io::Result<Self> {
        RESOLVING
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| (count < DNS_WORKERS).then_some(count + 1))
            .map(|_| Self)
            .map_err(|_| io::ErrorKind::WouldBlock.into())
    }
}

impl Drop for ResolverSlot {
    fn drop(&mut self) {
        RESOLVING.fetch_sub(1, Ordering::Release);
    }
}

fn checked(address: SocketAddr, port: u16) -> bool {
    address.port() == port && public_ip(address.ip()) && !matches!(address, SocketAddr::V6(v6) if v6.scope_id() != 0)
}

pub(super) fn connection(mut client: BufReader<Socket>, head: &Head<'_>, state: &State, scope: &Scope) -> io::Result<()> {
    let Some(target) = Target::parse(head) else { return status(client.get_mut(), "400 Bad Request", state) };
    if target.path.contains('\\') {
        return status(client.get_mut(), "400 Bad Request", state);
    }
    let Ok(origin) = Origin::authority(target.authority, target.tunnel, target.tunnel) else {
        return status(client.get_mut(), "400 Bad Request", state);
    };
    let refused = |client: &mut Socket| {
        state.block(origin.to_string());
        status(client, "403 Origin is not allowed", state)
    };
    let mut host = head.fields.iter().filter(|(name, _)| name.eq_ignore_ascii_case("host"));
    if !host.next().is_some_and(|(_, value)| Origin::authority(value, target.tunnel, false).is_ok_and(|host| host == origin))
        || host.next().is_some()
        || !scope.contains(&origin)
    {
        return refused(client.get_mut());
    }

    let stopped = || state.stopped() || client.get_ref().read_ended();
    let addresses = match scope.resolve(&origin, stopped) {
        Ok(addresses) if !addresses.is_empty() => addresses,
        _ if stopped() => return Ok(()),
        _ => return status(client.get_mut(), "502 Origin resolution failed", state),
    };
    if !addresses.iter().all(|&address| checked(address, origin.port())) {
        return refused(client.get_mut());
    }
    let until = Instant::now() + CONNECT_LIMIT;
    for address in addresses {
        if stopped() {
            return Ok(());
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        if let Some(address) = scope.dial_address(address)
            && let Ok(server) = TcpStream::connect_timeout(&address, CONNECT.min(left))
        {
            return forward_to(client, server, head, &target, state);
        }
    }
    status(client.get_mut(), "502 Origin connection failed", state)
}
