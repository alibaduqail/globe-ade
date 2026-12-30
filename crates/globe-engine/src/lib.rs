//! Globe's threads without a window: what an agent is doing, what may be sent to
//! it, and what is saved. Nothing here draws, so any client can drive it.

// Fixtures write plain files. See `clippy.toml`.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod accounts;
pub mod acp_registry;
pub mod archive;
pub mod board;
pub mod branch;
pub mod engine;
pub mod generation;
pub mod history;
mod http;
pub mod identity;
pub mod links;
pub mod mcp_gateway;
pub mod models;
mod roster;
pub mod saved_file;
pub mod side_chat;
mod store;
pub mod thread;
pub mod usage;
