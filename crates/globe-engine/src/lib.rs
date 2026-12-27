//! Globe's threads without a window: what an agent is doing, what may be sent to
//! it, and what is saved. Nothing here draws, so any client can drive it.

// Fixtures write plain files. See `clippy.toml`.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod accounts;
pub mod archive;
pub mod board;
pub mod branch;
pub mod engine;
pub mod history;
pub mod models;
mod roster;
pub mod saved_file;
mod store;
pub mod thread;
pub mod usage;
