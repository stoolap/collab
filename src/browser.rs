//! Managed members' local browser sessions.

#[cfg(target_os = "linux")]
mod cdp;
#[cfg(target_os = "linux")]
mod page;
#[cfg(target_os = "linux")]
mod pool;
#[cfg(target_os = "linux")]
mod process;
#[cfg(target_os = "linux")]
mod proxy;
mod tool;

pub(crate) use tool::{Call, CheckFile, Output, Pool, available};

#[cfg(all(test, target_os = "linux"))]
mod tests;
