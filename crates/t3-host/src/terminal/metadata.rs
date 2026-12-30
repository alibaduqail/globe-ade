//! Slow metadata readers need only the latest state of the four lease slots.
//! Keep output in the PTY worker, never in a metadata subscriber's queue.
use async_channel::{Receiver, Sender, bounded};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

type Key = (String, String);
pub(crate) type Summaries = BTreeMap<Key, Value>;

#[derive(Default)]
struct State {
    entries: Summaries,
    listeners: Vec<Sender<()>>,
}

#[derive(Default)]
pub(crate) struct Index(Mutex<State>);

impl Index {
    pub(crate) fn watch(&self) -> Receiver<()> {
        let (tx, rx) = bounded(1);
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        state.listeners.retain(|tx| !tx.is_closed());
        state.listeners.push(tx);
        rx
    }

    pub(crate) fn snapshot(&self) -> Summaries {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .clone()
    }

    pub(super) fn register(self: &Arc<Self>, thread: &str, id: &str) -> Entry {
        Entry {
            index: self.clone(),
            key: (thread.to_owned(), id.to_owned()),
        }
    }

    fn change(&self, edit: impl FnOnce(&mut Summaries)) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        edit(&mut state.entries);
        state.listeners.retain(|tx| match tx.try_send(()) {
            Ok(()) => true,
            Err(error) => error.is_full(),
        });
    }
}

pub(super) struct Entry {
    index: Arc<Index>,
    key: Key,
}

impl Entry {
    pub(super) fn update(&self, summary: Value) {
        self.index.change(|entries| {
            entries.insert(self.key.clone(), summary);
        });
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.index.change(|entries| {
            entries.remove(&self.key);
        });
    }
}
