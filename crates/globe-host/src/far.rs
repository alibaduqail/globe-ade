//! How a window opens another computer: over a connection of its own to the
//! host, which has the keys and the way to the relay. What the two say to each
//! other stays text that neither the host nor this reads.
//!
//! Each text goes as its length in 4 bytes, big end first, and its bytes. The
//! first one is an [`Asked`]. A window's link starts with `{` instead, so the
//! host knows one from the other by the first byte.

use crate::socket::connect;
use async_channel::{Receiver, Sender};
use async_io::Async;
use futures_lite::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, FutureExt};
use globe_engine::engine::Carrier;
use rustix::net::{RecvFlags, recv};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

/// The longest text to another computer, and from there.
pub(crate) const THERE: usize = 1 << 20;
pub(crate) const BACK: usize = 16 << 20;
/// A header from the host reporting pieces of a text that is still arriving.
const ACTIVITY: u32 = u32::MAX;
/// The longest first text.
const ASKED: usize = 4 << 10;
/// How long a window has to say what it wants.
const GREETING: Duration = Duration::from_secs(2);
/// The texts that may wait for the host. The far engine never waits, and takes
/// a full queue for a connection that is over.
const QUEUE: usize = 1024;

/// What a window asks for with the first text.
#[derive(Serialize, Deserialize)]
struct Asked {
    /// Only a window of the same build is served. See [`crate::build_id`].
    build: String,
    /// The `id` on the device list.
    open: String,
}

/// Dials another computer of Globe Connect, for `Computer::dial`. `data` and
/// `build` are those of the window's host, and `device` is the id that
/// [`Status::devices`](crate::connect::Status::devices) has. A connection that
/// can't be made, for whatever reason, is over at once.
pub fn dial(
    data: PathBuf,
    build: String,
    device: String,
) -> impl FnMut() -> Carrier + Send + 'static {
    move || {
        let (outgoing, out) = async_channel::bounded(QUEUE);
        // A window that doesn't read makes the other computer wait.
        let (heard, incoming) = async_channel::bounded(1);
        let (active, activity) = async_channel::bounded(1);
        let (data, build, open) = (data.clone(), build.clone(), device.clone());
        // Without its thread both channels close, as when the connection ends.
        let _ = thread::Builder::new()
            .name("other computer".into())
            .spawn(move || run(&data, &Asked { build, open }, &out, &heard, &active));
        Carrier {
            outgoing,
            incoming,
            activity: Some(activity),
        }
    }
}

fn run(
    data: &Path,
    asked: &Asked,
    out: &Receiver<String>,
    heard: &Sender<String>,
    active: &Sender<()>,
) -> Option<()> {
    let mut host = connect(data).ok()?;
    let mut text = serde_json::to_string(asked).ok()?;
    // A host that is older reads lines. This ends one that it can't read, so it
    // closes at once.
    text.push('\n');
    host.write_all(&length(&text).ok()?).ok()?;
    host.write_all(text.as_bytes()).ok()?;
    let host = Async::new(host).ok()?;
    let there = async {
        while let Ok(text) = out.recv().await {
            write(&host, &text).await.ok()?;
        }
        Some(())
    };
    let back = async {
        while let Some(frame) = read_frame(&host, BACK).await.ok()? {
            match frame {
                Frame::Text(text) => heard.send(text).await.ok()?,
                Frame::Activity => {
                    let _ = active.try_send(());
                }
            }
        }
        Some(())
    };
    async_io::block_on(there.or(back))
}

/// Whether this connection is for another computer. Waits for the first byte.
pub(crate) fn is_asked(window: &UnixStream) -> bool {
    let mut first = [0];
    let _ = window.set_read_timeout(Some(GREETING));
    // Only looked at, so that whoever serves the connection reads it too.
    let looked = recv(window, &mut first, RecvFlags::PEEK);
    // A first text is far too short to need this byte of its length.
    looked.is_ok_and(|(_, length)| length == 1) && first == [0]
}

/// The device that a window of this build asks for.
pub(crate) fn asked(mut window: &UnixStream, build: &str) -> Option<String> {
    let mut length = [0; 4];
    window.read_exact(&mut length).ok()?;
    let length = u32::from_be_bytes(length) as usize;
    let mut text = vec![0; Some(length).filter(|length| *length <= ASKED)?];
    window.read_exact(&mut text).ok()?;
    let asked: Asked = serde_json::from_slice(&text).ok()?;
    (asked.build == build).then_some(asked.open)
}

fn length(text: &str) -> io::Result<[u8; 4]> {
    let length = u32::try_from(text.len()).map_err(io::Error::other)?;
    Ok(length.to_be_bytes())
}

pub(crate) async fn write(mut to: impl AsyncWrite + Unpin, text: &str) -> io::Result<()> {
    to.write_all(&length(text)?).await?;
    to.write_all(text.as_bytes()).await
}

pub(crate) async fn write_activity(mut to: impl AsyncWrite + Unpin) -> io::Result<()> {
    to.write_all(&ACTIVITY.to_be_bytes()).await
}

enum Frame {
    Text(String),
    Activity,
}

/// The next text, or nothing once the other end has closed. A longer one than
/// `most` is an error, before any of it is held.
pub(crate) async fn read(
    mut from: impl AsyncRead + Unpin,
    most: usize,
) -> io::Result<Option<String>> {
    loop {
        match read_frame(&mut from, most).await? {
            Some(Frame::Text(text)) => return Ok(Some(text)),
            None => return Ok(None),
            Some(Frame::Activity) => {}
        }
    }
}

async fn read_frame(mut from: impl AsyncRead + Unpin, most: usize) -> io::Result<Option<Frame>> {
    let mut length = [0; 4];
    match from.read_exact(&mut length).await {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        read => read?,
    }
    let length = u32::from_be_bytes(length);
    if most == BACK && length == ACTIVITY {
        return Ok(Some(Frame::Activity));
    }
    let length = length as usize;
    if length > most {
        return Err(io::Error::other("a text was too long"));
    }
    let mut text = Vec::new();
    from.take(length as u64).read_to_end(&mut text).await?;
    if text.len() < length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    String::from_utf8(text)
        .map(|text| Some(Frame::Text(text)))
        .map_err(io::Error::other)
}
