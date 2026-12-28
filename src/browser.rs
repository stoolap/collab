//! Managed members' local browser sessions.

mod cdp;
mod origin;
mod page;
mod pipe;
mod pool;
mod process;
mod proxy;
mod tool;

pub(crate) use origin::Origin;
pub(crate) use pool::Pool;
pub(crate) use tool::{Call, CheckFile, Image, Output, Site, available, shot_count};

#[cfg(all(test, target_os = "linux"))]
pub(crate) use page::assert_jpeg_reply;
#[cfg(test)]
pub(crate) mod tests;
