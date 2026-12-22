//! The part of globe with no UI in it.
//!
//! [`claude`] reads and writes Claude Code's JSON lines and is the only module
//! that knows them. [`session`] is the agent-neutral model the UI reads: a
//! reducer over [`session::Event`]s.

pub mod claude;
pub mod git;
pub mod process;
pub mod runtime;
pub mod session;
