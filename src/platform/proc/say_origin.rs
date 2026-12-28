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
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
