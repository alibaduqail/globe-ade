//! The board worker owns cloud assistants. The Connect worker owns the socket.

use globe_connect::{assistant, relay::Message};
use std::sync::{Mutex, PoisonError, mpsc};

pub(crate) struct Request {
    pub device: String,
    pub message: Message,
    pub reply: mpsc::SyncSender<Result<Done, String>>,
}

pub(crate) struct Done {
    pub code: Option<String>,
    pub until: Option<u64>,
}

#[derive(Clone)]
pub(crate) enum News {
    Status(Vec<assistant::Status>),
    Said {
        assistant: String,
        n: u64,
        task: String,
        what: Option<assistant::Said>,
    },
}

pub(crate) struct CloudLink {
    pub requests: async_channel::Sender<Request>,
    pub asked: async_channel::Receiver<Request>,
    pub news: async_channel::Sender<News>,
    pub heard: async_channel::Receiver<News>,
    online: Mutex<Option<String>>,
}

impl CloudLink {
    pub fn device(&self) -> Option<String> {
        self.online
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn connected(&self, device: Option<&str>) {
        *self.online.lock().unwrap_or_else(PoisonError::into_inner) = device.map(str::to_owned);
    }

    pub fn new() -> Self {
        let (requests, asked) = async_channel::bounded(1);
        let (news, heard) = async_channel::bounded(64);
        Self {
            requests,
            asked,
            news,
            heard,
            online: Mutex::new(None),
        }
    }
}

pub(super) struct Online<'a>(pub &'a CloudLink);

impl Drop for Online<'_> {
    fn drop(&mut self) {
        self.0.connected(None);
        // The work stays on the board. Its request gets a fresh transport id
        // next time and keeps its saved assistant sequence number.
        while self.0.asked.try_recv().is_ok() {}
    }
}
