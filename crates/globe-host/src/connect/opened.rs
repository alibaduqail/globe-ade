//! The other computers that a window has open through this host. The host only
//! passes text on, both ways, and holds at most a text or two of each.

use crate::far::{self, THERE};
use async_channel::{Receiver, Sender};
use async_io::{Async, Timer};
use futures_lite::{FutureExt, Stream as _, future::poll_fn, stream};
use globe_connect::{Members, Sealed, list::Kind, relay::Relay};
use rustix::{
    io::Errno,
    net::{RecvFlags, recv},
};
use std::{
    os::unix::net::UnixStream,
    pin::{Pin, pin},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::Poll,
    time::Duration,
};

/// How long another computer may take to answer and prove who it is.
const OPEN: Duration = Duration::from_secs(30);
/// How long a text may take to go out, so that a computer that stopped reading
/// keeps nothing open here once the window is gone.
const STUCK: Duration = Duration::from_secs(60);
/// The same for the last one of a window that has closed.
const LINGER: Duration = Duration::from_secs(1);

/// One that is open: the device at the other end, and what ends it when dropped.
type Open = (String, Sender<()>);

pub(super) struct Opened {
    relay: Arc<Relay>,
    members: Arc<Members>,
    /// Nothing once the host stops.
    open: Mutex<Option<Vec<Open>>>,
}

impl Opened {
    pub fn new(relay: Arc<Relay>, members: Arc<Members>) -> Arc<Self> {
        let opened = Arc::new(Self {
            relay,
            members: members.clone(),
            open: Mutex::new(Some(Vec::new())),
        });
        // Runs before a removal or a switch returns, on the thread that made it.
        let weak = Arc::downgrade(&opened);
        members.on_change(move || {
            if let Some(opened) = weak.upgrade() {
                opened.end_strangers();
            }
        });
        opened
    }

    fn open(&self) -> MutexGuard<'_, Option<Vec<Open>>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether this computer may open that one now. Unlike the devices that come
    /// in here, it may be a server.
    fn may_open(&self, device: &str) -> bool {
        let list = self.members.list();
        device != self.members.id()
            && self.members.serves()
            && list
                .device(self.members.id())
                .is_some_and(|local| local.kind == Kind::Computer)
            && list
                .device(device)
                .is_some_and(|other| matches!(other.kind, Kind::Computer | Kind::Server))
            && !self.members.removing().iter().any(|gone| gone == device)
    }

    fn end_strangers(&self) {
        // Asked without the lock, so that no lock is held within another.
        let devices: Vec<_> = self
            .open()
            .iter()
            .flatten()
            .map(|(device, _)| device.clone())
            .collect();
        let strangers: Vec<_> = devices
            .into_iter()
            .filter(|device| !self.may_open(device))
            .collect();
        if let Some(open) = &mut *self.open() {
            open.retain(|(device, _)| !strangers.contains(device));
        }
    }

    /// Ends every one, and opens no more.
    pub fn close(&self) {
        *self.open() = None;
    }

    /// Notes one that opens. The result closes when it has to end.
    fn enter(&self, device: &str) -> Option<Receiver<()>> {
        let (end, ended) = async_channel::bounded(1);
        let mut open = self.open();
        let open = open.as_mut()?;
        open.retain(|(_, end)| !end.is_closed());
        open.push((device.to_owned(), end));
        Some(ended)
    }

    pub fn carry(&self, window: UnixStream, device: &str) {
        let Some(ended) = self.enter(device) else {
            return;
        };
        // After it is noted, so that no removal falls in between.
        if !self.may_open(device) {
            return;
        }
        let Ok(window) = Async::new(window) else {
            return;
        };
        let ended = async {
            let _ = ended.recv().await;
        };
        async_io::block_on(ended.or(async {
            let open = async {
                let opened = globe_connect::open(&self.relay, &self.members, device);
                opened.await.ok()
            };
            let late = async {
                Timer::after(OPEN).await;
                None
            };
            let gone = async {
                closed(&window).await;
                None
            };
            if let Some(mut far) = open.or(late).or(gone).await {
                pass(&window, &mut far).await;
                // The window has gone, or the other computer has.
                let sent = async {
                    let _ = poll_fn(|cx| far.poll_sent(cx)).await;
                };
                let late = async {
                    Timer::after(LINGER).await;
                };
                sent.or(late).await;
            }
        }));
    }
}

/// Returns once the window is gone. Without reading what it says meanwhile.
async fn closed(window: &Async<UnixStream>) {
    while window.readable().await.is_ok() {
        match recv(window, &mut [0], RecvFlags::PEEK) {
            Ok((_, 0)) => return,
            // It speaks already, which is read once the other computer is there.
            Ok(_) => std::future::pending().await,
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(_) => return,
        }
    }
}

/// Passes texts on until either end is gone. A window that doesn't read keeps
/// the next text of the other computer from being taken, and that computer has
/// room for only so much on the way.
async fn pass(window: &Async<UnixStream>, far: &mut Sealed) {
    let mut said = pin!(stream::unfold(window, |window| async move {
        let text = far::read(window, THERE).await.ok()??;
        Some((text, window))
    }));
    let write = async |text: Option<String>| match text {
        Some(text) => far::write(window, &text).await,
        None => far::write_activity(window).await,
    };
    let mut reported = far.received();
    let mut writing = None;
    let mut next: Option<String> = None;
    let mut stuck = Timer::never();
    poll_fn(|cx| {
        loop {
            // Again after each step, because each one may make room for another.
            let mut moved = false;
            if next.is_none() {
                match said.as_mut().poll_next(cx) {
                    Poll::Ready(Some(text)) => (next, moved) = (Some(text), true),
                    Poll::Ready(None) => return Poll::Ready(()),
                    Poll::Pending => {}
                }
            }
            if far.sent()
                && let Some(text) = next.take()
            {
                far.queue(text);
                stuck.set_after(STUCK);
                moved = true;
            }
            let had_sent = far.sent();
            match &mut writing {
                None => match far.poll_text(cx) {
                    Poll::Ready(Ok(Some(text))) => {
                        reported = far.received();
                        writing = Some(Box::pin(write(Some(text))));
                        moved = true;
                    }
                    Poll::Ready(_) => return Poll::Ready(()),
                    Poll::Pending if reported != far.received() => {
                        reported = far.received();
                        writing = Some(Box::pin(write(None)));
                        moved = true;
                    }
                    Poll::Pending => {}
                },
                Some(work) => {
                    match work.as_mut().poll(cx) {
                        Poll::Ready(Ok(())) => (writing, moved) = (None, true),
                        Poll::Ready(Err(_)) => return Poll::Ready(()),
                        Poll::Pending => {}
                    }
                    if let Poll::Ready(Err(_)) = far.poll_sent(cx) {
                        return Poll::Ready(());
                    }
                }
            }
            moved |= far.sent() && !had_sent;
            if !far.sent() && Pin::new(&mut stuck).poll(cx).is_ready() {
                return Poll::Ready(());
            }
            if !moved {
                return Poll::Pending;
            }
        }
    })
    .await;
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod progress_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use futures_lite::AsyncReadExt;
    use globe_connect::testing::{Kept, Streams, household, known};
    use std::thread;

    #[test]
    fn a_window_hears_progress_before_a_full_text_arrives() {
        let streams = Streams::default();
        let here = Kept::new(known("computer"), household());
        let there = Kept::new(known("server"), household());
        let relay = Arc::new(streams.relay());
        let opened = Opened::new(relay.clone(), here.members.clone());
        let (window, host) = UnixStream::pair().unwrap();
        let device = there.members.id().to_owned();
        let carrying = thread::spawn(move || opened.carry(host, &device));
        let window = Async::new(window).unwrap();
        let first = async_io::block_on(async {
            let stream = streams.opened.recv().await.unwrap();
            let (mut computer, _) = globe_connect::accept(&relay, &there.members, &stream)
                .await
                .unwrap();
            let sending = thread::spawn(move || {
                async_io::block_on(computer.send("a".repeat(2 << 20))).unwrap();
                computer
            });
            let mut header = [0; 4];
            (&window).read_exact(&mut header).await.unwrap();
            // Drain the text so that the sender can finish on either implementation.
            let first = u32::from_be_bytes(header);
            if first == u32::MAX {
                assert_eq!(
                    far::read(&window, far::BACK).await.unwrap().unwrap().len(),
                    2 << 20
                );
            } else {
                let mut text = vec![0; first as usize];
                (&window).read_exact(&mut text).await.unwrap();
            }
            let _computer = sending.join().unwrap();
            first
        });
        drop(window);
        carrying.join().unwrap();
        assert_eq!(first, u32::MAX);
    }
}
