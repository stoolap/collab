//! A project server marks its own process, not the desktop process that starts it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SayOrigin {
    Person,
    OwnGroup,
    #[cfg_attr(
        not(any(test, target_os = "linux", target_os = "macos")),
        expect(dead_code, reason = "Only these platforms can check another group's process tree.")
    )]
    OtherGroup,
}

/// Whether each group's server has a record here. Without it no group can
/// check another, so none sends a message to another.
pub(crate) const RECORDS_SERVERS: bool = cfg!(any(target_os = "linux", target_os = "macos"));

/// What the process at the other end is, for a message between groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), expect(dead_code, reason = "Only these platforms keep a record of each group's server."))]
pub(crate) enum PeerServer {
    /// The server of another group, which no member's process started.
    Group,
    /// The server that asks.
    Own,
    NotServer,
    /// This server keeps no record, so it cannot check another.
    Unknown,
}

#[derive(Default)]
pub(crate) struct GroupProcess {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    record: Option<unix::Record>,
}

impl GroupProcess {
    pub(crate) fn track() -> Self {
        #[cfg(all(not(test), any(target_os = "linux", target_os = "macos")))]
        if let Some(dir) = super::super::paths::group_processes() {
            return Self { record: unix::Record::current(&dir).inspect_err(|e| crate::log!("collab: could not mark group process: {e}")).ok() };
        }
        Self::default()
    }

    /// Who may speak through `peer`. None: the system does not name every
    /// parent of it.
    pub(crate) fn say_origin(&self, peer: u32) -> Option<SayOrigin> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(record) = &self.record {
            return record.say_origin(peer);
        }
        super::own_descendant(peer).map(|own| if own { SayOrigin::OwnGroup } else { SayOrigin::Person })
    }

    /// Whether `peer` itself is a group's server. The record of a server is a
    /// file of this user account, so this does not stop a process that forges
    /// one.
    pub(crate) fn peer_server(&self, peer: u32) -> PeerServer {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(record) = &self.record {
            return record.peer_server(peer);
        }
        let _ = peer;
        PeerServer::Unknown
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
