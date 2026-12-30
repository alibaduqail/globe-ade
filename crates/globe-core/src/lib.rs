//! The part of globe with no UI in it.
//!
//! [`claude`] reads and writes Claude Code's JSON lines and is the only module
//! that knows them. [`session`] is the agent-neutral model the UI reads: a
//! reducer over [`session::Event`]s.

// Fixtures write plain files. See `clippy.toml`.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod claude;
pub mod collab;
pub mod credentials;
pub mod git;
pub mod goals;
pub mod instructions;
pub mod login_shell;
pub mod policy;
pub mod portable;
pub mod process;
pub mod reach;
pub mod readable;
pub mod runtime;
pub mod session;
mod strict_json;
pub mod thread_group;
pub mod usage;
pub mod workspace_files;
