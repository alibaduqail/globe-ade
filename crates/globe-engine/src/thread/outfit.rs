//! What the process that holds the engine gives an agent besides the prompt: its
//! role, its tools and the project memory.

use super::Thread;
use crate::history::Record;
use globe_core::runtime::Kit;
use std::sync::Arc;

/// Set once with [`Engine::set_outfit`](crate::engine::Engine::set_outfit). Every
/// call comes with the thread locked. It may not wait for the disk, a board, an
/// agent or another thread, and any lock it takes must be one under which nobody
/// locks a thread.
pub trait Outfit: Send + Sync {
    /// For a new process of this thread's agent, with the version of the project
    /// memory that the instructions hold.
    fn kit(&self, record: &Record) -> (Kit, Option<String>);
    /// The message with the project memory and its version, unless
    /// [`Record::memory`] says that the chat has it.
    fn note(&self, record: &Record) -> Option<(String, String)>;
}

impl Thread {
    pub(crate) fn set_outfit(&mut self, outfit: Arc<dyn Outfit>) {
        self.outfit = Some(outfit);
    }

    /// The chat knows this version of the project memory without being told.
    pub(crate) fn knows_memory(&mut self, version: String) {
        self.record.memory = Some(version);
        // An agent can write it before the start of its turn is heard here.
        self.given = None;
        self.dirty = true;
    }
}
