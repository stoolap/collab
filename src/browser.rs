//! Managed members' local browser sessions.

mod cdp;
mod page;
mod pipe;
mod pool;
mod process;
mod proxy;
mod tool;

pub(crate) use pool::Pool;
pub(crate) use tool::{Call, CheckFile, Output, available};

#[cfg(test)]
pub(crate) mod tests;
