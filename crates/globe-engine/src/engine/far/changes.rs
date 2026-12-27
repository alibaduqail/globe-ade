//! Asks another computer what an agent changed there.

use super::{Ask, Driver, Port};
use crate::{
    engine::{
        ThreadHandle,
        remote::changes::{Answer, failed, refused},
    },
    thread::Thread,
};
use async_channel::Sender;
use globe_protocol::{ChangeDiff, ChangeId, ChangeList, Error, ErrorCode, MessageId, Response};
use std::sync::atomic::Ordering;

/// Waits for one answer.
pub(super) enum Reader {
    List(Sender<Result<ChangeList, Error>>),
    Diff(ChangeId, Sender<Result<ChangeDiff, Error>>),
}

impl Reader {
    fn answer(self, result: Result<Response, Error>) {
        // An answer to something else is no answer.
        let why = match &result {
            Ok(_) => ErrorCode::Failed.into(),
            Err(error) => error.clone(),
        };
        // Nobody may wait any more.
        match (self, result) {
            (Self::List(to), Ok(Response::ChangeList(list))) => drop(to.try_send(Ok(list))),
            (Self::List(to), _) => drop(to.try_send(Err(why))),
            (Self::Diff(_, to), Ok(Response::ChangeDiff(diff))) => drop(to.try_send(Ok(diff))),
            (Self::Diff(_, to), _) => drop(to.try_send(Err(why))),
        }
    }
}

impl ThreadHandle {
    /// Whether [`ThreadHandle::list_changes`] can have an answer. A computer
    /// with an older Globe has none, so show nothing of it. Ask again after
    /// [`Far::Reach`](super::Far::Reach).
    pub fn shows_changes(&self) -> bool {
        self.engine.0.far.as_ref().is_none_or(|port| {
            port.changes.load(Ordering::Relaxed) && self.read(Thread::exists_elsewhere)
        })
    }

    pub(in crate::engine) fn list_far_changes(&self, port: &Port) -> Answer<ChangeList> {
        self.ask_changes(port, Reader::List)
    }

    pub(in crate::engine) fn read_far_change(
        &self,
        port: &Port,
        change: ChangeId,
    ) -> Answer<ChangeDiff> {
        self.ask_changes(port, |to| Reader::Diff(change, to))
    }

    fn ask_changes<T>(
        &self,
        port: &Port,
        reader: impl FnOnce(Sender<Result<T, Error>>) -> Reader,
    ) -> Answer<T> {
        if !self.shows_changes() {
            return refused(ErrorCode::UnknownOperation.into());
        }
        let (to, answer) = async_channel::bounded(1);
        let _ = port.asks.try_send(Ask::Read(self.id().into(), reader(to)));
        answer
    }
}

impl Driver {
    pub(super) fn read(&mut self, copy: &str, reader: Reader) {
        let there = self.copies.get(copy).and_then(|copy| copy.there.as_ref());
        let asked = there.and_then(|there| match &reader {
            Reader::List(_) => self.client.list_changes(there),
            Reader::Diff(change, _) => self.client.read_change(there, change.clone()),
        });
        match asked {
            Some(id) => drop(self.reading.insert(id, reader)),
            None => reader.answer(Err(self.not_connected())),
        }
    }

    pub(super) fn read_result(&mut self, id: &MessageId, result: Result<Response, Error>) {
        if let Some(reader) = self.reading.remove(id) {
            reader.answer(result);
        }
    }

    /// The connection is over, and what was asked over it has no answer.
    pub(super) fn reading_lost(&mut self) {
        let why = self.not_connected();
        for (_, reader) in self.reading.drain() {
            reader.answer(Err(why.clone()));
        }
    }

    fn not_connected(&self) -> Error {
        failed(&format!("{} can’t be reached.", self.computer.name))
    }
}
