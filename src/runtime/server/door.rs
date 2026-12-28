//! The group's lock, socket and connections. A start with no terminal opens
//! them before the group runs: `web` and `pair` get their answer from then
//! on, and every other request is told that the group starts.

use super::*;
use crate::platform::log::{self, Target};
use crate::platform::proc::{GroupProcess, PeerServer, SayOrigin};
use crate::runtime::pairing::{Asks, CLOSING};

pub(super) const STARTING: &str = "This group is starting. Try again when it runs.";

/// What a connection uses of the group that runs.
#[derive(Clone)]
pub(super) struct Group {
    pub hub: Arc<Hub>,
    pub db: Database,
    pub root: Arc<Path>,
    pub data: Arc<Path>,
}

#[derive(Default)]
pub(super) struct Shared {
    pub asks: Asks,
    stopping: AtomicBool,
    /// None until the group runs.
    group: Mutex<Option<Group>>,
    process: GroupProcess,
    #[cfg(test)]
    say_origin: Option<Box<dyn Fn() -> Option<SayOrigin> + Send + Sync>>,
    #[cfg(test)]
    peer_server: Option<Box<dyn Fn() -> PeerServer + Send + Sync>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Option<Group>> {
        self.group.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Err: why there is none to serve.
    pub fn group(&self) -> Result<Group, &'static str> {
        let group = self.lock().clone();
        group.ok_or_else(|| if self.is_stopping() { CLOSING } else { STARTING })
    }

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire) || self.lock().as_ref().is_some_and(|group| group.hub.is_stopping())
    }

    /// Whose process sent this `say` or `pair`. None: the system does not say.
    pub(super) fn say_origin(&self, stream: &Stream) -> Option<SayOrigin> {
        #[cfg(test)]
        if let Some(origin) = &self.say_origin {
            return origin();
        }
        self.process.say_origin(ipc::peer_pid(stream)?)
    }

    /// What the process that sent this `post` is.
    pub(super) fn peer_server(&self, stream: &Stream) -> PeerServer {
        #[cfg(test)]
        if let Some(server) = &self.peer_server {
            return server();
        }
        ipc::peer_pid(stream).map_or(PeerServer::NotServer, |pid| self.process.peer_server(pid))
    }
}

pub(crate) struct Door {
    shared: Arc<Shared>,
    listener: Option<(ipc::AcceptWait, Listener)>,
    accept: Option<thread::JoinHandle<io::Result<()>>>,
    wake: ipc::AcceptWake,
    /// Its path, once this door bound it.
    socket: Option<PathBuf>,
    /// The group's `root` file, when this door made it and no group ran yet.
    new_root: Option<PathBuf>,
    /// A group runs behind it, and `Server::close` closes both.
    admitted: bool,
    pub(crate) log: Target,
    owner: Arc<ProjectOwner>,
}

impl Door {
    /// Closed: it has the project and no socket yet.
    pub(crate) fn new(paths: &Paths, owner: ProjectOwner) -> io::Result<Self> {
        Self::with_process(paths, owner, GroupProcess::default())
    }

    /// A project server started by Collab, not an in-process test group.
    pub(crate) fn tracked(paths: &Paths, owner: ProjectOwner) -> io::Result<Self> {
        Self::with_process(paths, owner, GroupProcess::track())
    }

    fn with_process(paths: &Paths, owner: ProjectOwner, process: GroupProcess) -> io::Result<Self> {
        Ok(Self {
            shared: Arc::new(Shared { process, ..Shared::default() }),
            listener: None,
            accept: None,
            wake: ipc::AcceptWake::default(),
            socket: None,
            new_root: None,
            admitted: false,
            log: Target::open(&paths.data.join("collab.log"))?,
            owner: Arc::new(owner),
        })
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(super) fn test_say_origin(&mut self, origin: impl Fn() -> Option<SayOrigin> + Send + Sync + 'static) {
        Arc::get_mut(&mut self.shared).unwrap().say_origin = Some(Box::new(origin));
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(super) fn test_peer_server(&mut self, server: impl Fn() -> PeerServer + Send + Sync + 'static) {
        Arc::get_mut(&mut self.shared).unwrap().peer_server = Some(Box::new(server));
    }

    /// Answers on the socket before the group runs. `collab web remote`
    /// finds the group by its `root`, so that comes first.
    pub(crate) fn open(&mut self, paths: &Paths, stopped: impl Fn() -> bool) -> io::Result<()> {
        let _scope = self.log.enter();
        let root = paths.data.join("root");
        if !root.exists() {
            self.new_root = Some(root);
            write_root(paths)?;
        }
        self.bind(paths, stopped)?;
        self.serve()
    }

    /// The requests of `web` and `pair`, for the screen's thread.
    pub(crate) fn asks(&self) -> &Asks {
        &self.shared.asks
    }

    /// The group's database exists now, so its `root` stays.
    pub(super) fn keep_root(&mut self) {
        self.new_root = None;
    }

    /// Binds the socket once: the listener stays the same to the end.
    pub(super) fn bind(&mut self, paths: &Paths, stopped: impl Fn() -> bool) -> io::Result<()> {
        if self.socket.is_none() {
            let (wait, wake) = ipc::accept_pair()?;
            self.listener = Some((wait, super::bind(paths, stopped)?));
            self.wake = wake;
            self.socket = Some(paths.sock.clone());
        }
        Ok(())
    }

    /// Every connection reaches the group from now on.
    pub(super) fn admit(&mut self, group: Group) -> io::Result<()> {
        *self.shared.lock() = Some(group);
        self.serve()?;
        // The listener can have failed before the group came.
        if self.shared.stopping.load(Ordering::Acquire) {
            return self.join().and(Err(other("the group's socket closed")));
        }
        self.admitted = true;
        Ok(())
    }

    fn serve(&mut self) -> io::Result<()> {
        let Some((wait, listener)) = self.listener.take() else { return Ok(()) };
        let (shared, owner) = (self.shared.clone(), self.owner.clone());
        self.accept = Some(log::spawn(thread::Builder::new().name("accept".into()), move || {
            // Keep ownership until the listener and its connections have ended.
            let _owner = owner;
            accept(&wait, listener, &shared)
        })?);
        Ok(())
    }

    /// Ends the wait for connections. It works even if the public socket was removed.
    pub(super) fn stop(&mut self) -> io::Result<()> {
        let (Some(socket), Some(accept)) = (&self.socket, &self.accept) else { return Ok(()) };
        self.wake.stop(socket, || accept.is_finished()).map_err(|e| other(format!("wake listener at {}: {e}", socket.display())))
    }

    pub(super) fn join(&mut self) -> io::Result<()> {
        self.accept.take().map_or(Ok(()), |accept| accept.join().map_err(|_| other("the listener panicked"))?)
    }

    /// After `join`: nothing here uses the group any more.
    pub(super) fn clear(&mut self) {
        self.wake.clear();
        self.shared.lock().take();
    }

    pub(super) fn remove_socket(&mut self) -> io::Result<()> {
        self.socket.take().map_or(Ok(()), |socket| ipc::remove_group_socket(&socket))
    }
}

/// A start that ended before its group ran leaves no socket and no new `root`.
impl Drop for Door {
    fn drop(&mut self) {
        if self.admitted {
            return;
        }
        let _scope = self.log.enter();
        self.shared.stopping.store(true, Ordering::Release);
        if let Err(e) = self.stop().and_then(|()| self.join()) {
            crate::log!("collab: closing the socket of a start that ended: {e}");
        }
        let _ = self.remove_socket();
        if let Some(root) = self.new_root.take() {
            let _ = std::fs::remove_file(root);
        }
    }
}

/// Which project the data is of, read as `ls ~/.collab/*/*/root`.
pub(super) fn write_root(paths: &Paths) -> io::Result<()> {
    crate::platform::paths::whole(&paths.data.join("root"), &format!("{}\n", paths.root.display()))
}

fn accept(wait: &ipc::AcceptWait, listener: Listener, shared: &Arc<Shared>) -> io::Result<()> {
    let mut active: Vec<(Weak<ipc::ConnectionWake>, thread::JoinHandle<()>)> = Vec::new();
    let result = loop {
        let next = wait.next(&listener);
        let stream = match next {
            _ if shared.is_stopping() => break Ok(()),
            Ok(Some(stream)) => stream,
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        };
        active.retain(|(_, worker)| !worker.is_finished());
        let Ok(cancel) = ipc::connection_wake(&stream) else { continue };
        let cancel = Arc::new(cancel);
        let weak = Arc::downgrade(&cancel);
        let shared = shared.clone();
        if let Ok(worker) = log::spawn(thread::Builder::new().name("conn".into()), move || {
            let _cancel = cancel;
            if let Err(e) = super::serve(&shared, stream) {
                crate::log!("collab: connection: {e}");
            }
        }) {
            active.push((weak, worker));
        }
    };
    drop(listener);
    shared.stopping.store(true, Ordering::Release);
    if let Ok(group) = shared.group() {
        group.hub.stop_work();
    }
    for stream in active.iter().filter_map(|(stream, _)| stream.upgrade()) {
        if let Err(e) = ipc::disconnect(&stream) {
            crate::log!("collab: disconnecting a client: {e}");
        }
    }
    for (_, worker) in active {
        let _ = worker.join();
    }
    result
}
