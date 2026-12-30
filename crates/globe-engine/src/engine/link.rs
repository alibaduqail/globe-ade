//! The link between a window and the engine that owns its threads: one JSON
//! value on each line of a Unix stream. Both ends come from the same build, so
//! the lines need no compatibility rules. No line is ever logged: it can hold
//! prompts and replies.

#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::{Heard, Space, spaces::Review};
use crate::{
    accounts::Provider,
    history::{Outline, Record},
    models::{Catalog, Model},
    thread::{Acted, Action, Live, Message},
};
use async_channel::Sender;
use globe_core::{
    session::{Event, Passing, Process, Session},
    usage::Limits,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{self, BufRead, BufWriter, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::PathBuf,
    thread::{self, JoinHandle},
};

const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;

/// Why there is no link.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkError {
    /// The engine comes from another build of Globe, named here.
    Build { engine: String },
    /// Another window holds the engine.
    Taken,
    /// The stream failed, or what came over it was not a line of the link.
    Broken(String),
}

impl From<io::Error> for LinkError {
    fn from(error: io::Error) -> Self {
        Self::Broken(error.to_string())
    }
}

/// Files the window must know reached disk before it can forget another copy.
#[derive(Serialize, Deserialize)]
pub(super) enum Save {
    Picture { file: String, data: Vec<u8> },
    Draft(Message),
    AddRepository(Box<super::repositories::Request>),
    ForkTopic { before: u64 },
    DiscardSideChat(Message),
    Rewind(Box<crate::thread::rewind::Request>),
}

/// What the window says.
#[derive(Serialize, Deserialize)]
pub(super) enum Up {
    /// The first line of a link, and only then.
    Hello {
        build: String,
    },
    /// One command from this build. It never registers a window.
    Command {
        build: String,
    },
    /// A foreground service controller. It never registers a window.
    Service {
        build: String,
    },
    /// For the process that holds the engine, which the engine doesn't read.
    Host(serde_json::Value),
    DesktopReply {
        id: String,
        result: Result<serde_json::Value, String>,
    },
    /// The window is closing. The engine decides whether it stays.
    Bye,
    /// Ends the engine. `now` stops the running turns. Otherwise they finish
    /// first, and nothing new starts. A window of any build can send this as its
    /// first line, so its shape never changes.
    End {
        now: bool,
    },
    Models(Catalog),
    ThreadGroups(bool),
    Spaces(Vec<Space>),
    SaveSpaces {
        ask: u64,
        snapshot: String,
        spaces: Vec<Space>,
        registration: Option<Box<Review>>,
    },
    RepositoriesChanged(PathBuf),
    Hold(Box<Hold>),
    /// Every saved thread of this project has been held.
    Loaded(PathBuf),
    /// An action on a thread. With `ask`, the window waits for the answer. With
    /// `heard`, the number of notices it has had, the engine does nothing while
    /// more are on their way.
    Do {
        thread: String,
        ask: Option<u64>,
        heard: Option<u64>,
        action: Action,
    },
    CancelRepository {
        ask: u64,
    },
    Save {
        thread: String,
        ask: u64,
        what: Save,
    },
    CopyThread {
        project: String,
        ask: u64,
        copy: globe_core::portable::ThreadCopy,
    },
    /// Nothing comes back: what follows is read after the thread is closed.
    Close {
        thread: String,
    },
    /// Answered once everything before it is done.
    Ping {
        ask: u64,
    },
}

/// A record on its way. Its own format leaves out the transcript, which a thread
/// on disk has apart too.
#[derive(Serialize, Deserialize)]
pub(super) struct Sent {
    head: Record,
    /// The outline of a transcript that is only on disk, or else all of it.
    transcript: Result<Session, Outline>,
}

impl Sent {
    pub fn of(record: &Record) -> Box<Self> {
        Box::new(Self {
            head: record.head(),
            transcript: match &record.outline {
                Some(outline) => Err(outline.clone()),
                None => Ok(record.session.clone()),
            },
        })
    }

    pub fn record(self) -> Record {
        let mut record = self.head;
        match self.transcript {
            Ok(session) => record.open_with(session),
            Err(outline) => record.outline = Some(outline),
        }
        record
    }
}

/// What a copy has of its thread's transcript.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) enum Has {
    Outline,
    /// All of it, as of this event count and process state. They are absent when
    /// its events came from another run of the engine, which may have numbered
    /// others the same.
    All(Option<(u64, Process)>),
}

/// The window has a copy of this thread.
#[derive(Serialize, Deserialize)]
pub(super) struct Hold {
    pub id: String,
    pub project: PathBuf,
    pub default_model: Model,
    pub instructions: Option<bool>,
    pub has: Has,
    /// The window asked for the transcript.
    pub wants: bool,
    /// For a thread that the engine may not find on disk.
    pub record: Option<Box<Sent>>,
    /// The unsent text this window typed.
    pub draft: Option<Message>,
    /// The notices it has had, if it was linked to this run of the engine before.
    pub heard: Option<u64>,
}

/// What the engine says.
#[derive(Serialize, Deserialize)]
pub(super) enum Down {
    Welcome {
        run: String,
        /// The turns under way.
        working: usize,
        /// The engine before this one ended without quitting.
        crashed: bool,
    },
    Refused(LinkError),
    Thread(Box<Update>),
    /// The answer to [`Up::Do`]. No `acted` means that the window has notices
    /// to hear first.
    Acted {
        ask: u64,
        acted: Option<Acted>,
    },
    /// A thread the window holds no copy of.
    Created(Box<Sent>),
    /// From the process that holds the engine. See [`Up::Host`].
    Host(serde_json::Value),
    Visuals {
        thread: String,
    },
    DesktopTool {
        id: String,
        thread: String,
        action: crate::engine::cli::DesktopAction,
    },
    /// See [`Feed::Limits`](super::Feed::Limits).
    Limits(Provider, Limits),
}

/// What happened to one thread. The window applies the parts in this order.
#[derive(Serialize, Deserialize)]
pub(super) struct Update {
    pub thread: String,
    /// The record, in place of the copy's.
    pub whole: Option<Box<Sent>>,
    /// Every field of the record but its transcript.
    pub head: Option<Box<Record>>,
    /// For a copy without the transcript.
    pub outline: Option<Outline>,
    pub events: Vec<Event>,
    /// What a serialized record lacks.
    pub passing: Option<Passing>,
    pub live: Option<Box<Live>>,
    pub changed: bool,
    pub notices: Vec<Noted>,
    pub heard: Heard,
    /// How many of the window's actions on this thread the engine had read.
    pub actions: u64,
}

/// A [`Notice`](super::Notice) on its way. A checked folder is proof of a
/// check, so the window makes its own.
#[derive(Serialize, Deserialize)]
pub(super) enum Noted {
    Taken { queued: bool },
    Sent(Message),
    Declined(String),
    Opened,
    Moved,
    Ready,
}

/// One end's lines.
pub(super) trait Line: Serialize + DeserializeOwned + Send + 'static {
    /// The longest line of the kind that `tag` names.
    fn limit(tag: &str) -> usize;
}

// A whole record can be long, so its lines have the most room.
impl Line for Up {
    fn limit(tag: &str) -> usize {
        match tag {
            "Hold" => 512 * MIB,
            "Do" | "Save" | "SaveSpaces" => 32 * MIB,
            "Models" | "Spaces" | "DesktopReply" => 8 * MIB,
            "Host" | "CopyThread" => MIB,
            "Loaded" | "Close" => 64 * KIB,
            _ => 4 * KIB,
        }
    }
}

impl Line for Down {
    fn limit(tag: &str) -> usize {
        match tag {
            "Thread" | "Created" => 512 * MIB,
            "Acted" => 32 * MIB,
            "Host" => MIB,
            "DesktopTool" => 8 * MIB,
            "Limits" => 64 * KIB,
            _ => 4 * KIB,
        }
    }
}

/// The variant a line starts with.
fn tag(line: &[u8]) -> &str {
    line.strip_prefix(b"{\"")
        .and_then(|rest| rest.split(|byte| *byte == b'"').next())
        .and_then(|tag| std::str::from_utf8(tag).ok())
        .unwrap_or_default()
}

/// The next line, or nothing once the other end has closed. It reads no more of
/// a line than its kind may hold.
pub(super) fn read<T: Line>(input: &mut impl BufRead) -> Result<Option<T>, LinkError> {
    read_within(input, T::limit)
}

/// The first line. It is short, whatever kind it claims to be.
pub(super) fn greeting<T: Line>(input: &mut impl BufRead) -> Result<Option<T>, LinkError> {
    read_within(input, |_| 4 * KIB)
}

fn read_within<T: Line>(
    input: &mut impl BufRead,
    limit: impl Fn(&str) -> usize,
) -> Result<Option<T>, LinkError> {
    let broken = |why: &str| LinkError::Broken(why.into());
    let mut line = Vec::new();
    loop {
        let buffer = match input.fill_buf() {
            Ok(buffer) => buffer,
            // On Linux a signal ends a read that has a time limit, whatever the
            // signal was for. A process that starts others gets many.
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.into()),
        };
        if buffer.is_empty() {
            return match line.is_empty() {
                true => Ok(None),
                false => Err(broken("a line was cut off")),
            };
        }
        let end = buffer.iter().position(|byte| *byte == b'\n');
        let take = end.map_or(buffer.len(), |end| end + 1);
        line.extend_from_slice(buffer.get(..take).unwrap_or(buffer));
        input.consume(take);
        if line.len() > limit(tag(&line)) {
            return Err(broken("a line was too long"));
        }
        if end.is_some() {
            // The parser's words can quote the line, so they are left out.
            return serde_json::from_slice(&line)
                .map(Some)
                .map_err(|_| broken("a line was damaged"));
        }
    }
}

pub(super) fn write<T: Line>(out: &mut impl Write, line: &T) -> io::Result<()> {
    serde_json::to_writer(&mut *out, line)?;
    out.write_all(b"\n")
}

enum Out<T> {
    Line(T),
    /// Dropped once every line before it has been written.
    Mark {
        _reached: Sender<()>,
    },
}

/// One end's way to write to the other. A thread of its own does the writing,
/// so that nobody waits for a reader.
pub(super) struct Wire<T> {
    lines: Sender<Out<T>>,
    stream: UnixStream,
}

impl<T: Line> Wire<T> {
    /// The lines the other end may fall behind by before the link ends.
    pub fn new(stream: &UnixStream, backlog: usize) -> io::Result<(Self, JoinHandle<()>)> {
        let (lines, queued) = async_channel::bounded::<Out<T>>(backlog);
        let out = stream.try_clone()?;
        let writer = thread::spawn(move || {
            let mut buffer = BufWriter::new(&out);
            while let Ok(next) = queued.recv_blocking() {
                let written = match next {
                    Out::Line(line) => {
                        write(&mut buffer, &line).and_then(|()| match queued.is_empty() {
                            true => buffer.flush(),
                            false => Ok(()),
                        })
                    }
                    Out::Mark { .. } => buffer.flush(),
                };
                if written.is_err() {
                    break;
                }
            }
            queued.close();
            // A closed queue keeps what is in it, and someone may be waiting at
            // a mark there.
            while queued.try_recv().is_ok() {}
            drop(buffer);
            let _ = out.shutdown(Shutdown::Both);
        });
        let stream = stream.try_clone()?;
        Ok((Self { lines, stream }, writer))
    }

    /// Never waits. A full queue ends the link.
    pub fn push(&self, line: T) {
        if self.lines.try_send(Out::Line(line)).is_err() {
            self.end();
        }
    }

    /// Waits for the writer, when more than `behind` lines are queued.
    pub fn catch_up(&self, behind: usize) {
        if self.lines.len() > behind {
            self.drain();
        }
    }

    /// Waits until the writer has sent all that is queued, so that a process
    /// that ends next cuts nothing off.
    pub fn drain(&self) {
        let (_reached, wait) = async_channel::bounded::<()>(1);
        if self.lines.send_blocking(Out::Mark { _reached }).is_ok() {
            let _ = wait.recv_blocking();
        }
    }

    /// Takes no more lines. The writer sends what is queued, then ends.
    pub fn close(&self) {
        self.lines.close();
    }

    /// Cuts the link now.
    pub fn end(&self) {
        self.lines.close();
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    pub fn ended(&self) -> bool {
        self.lines.is_closed()
    }

    pub(super) fn connected(&self) -> bool {
        !self.ended() && super::serve::there(&self.stream)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{Down, Wire};
    use std::{
        io::{self, BufReader, Read},
        os::unix::net::UnixStream,
        sync::{Arc, mpsc},
        thread,
        time::Duration,
    };

    /// Fails like a socket that a signal interrupted, then goes on.
    struct Interrupted<'a> {
        times: usize,
        input: &'a [u8],
    }

    impl Read for Interrupted<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.times > 0 {
                self.times -= 1;
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.input.read(buffer)
        }
    }

    #[test]
    fn a_signal_does_not_end_the_link() {
        let mut line = Vec::new();
        let (ask, acted) = (7, None);
        super::write(&mut line, &Down::Acted { ask, acted }).unwrap();
        let input = Interrupted {
            times: 3,
            input: &line,
        };
        let mut input = BufReader::new(input);
        let heard = super::read::<Down>(&mut input).unwrap();
        assert!(matches!(heard, Some(Down::Acted { ask: 7, .. })));
    }

    /// A window can quit while the engine waits for its writer to catch up.
    #[test]
    fn a_reader_that_leaves_ends_the_wait_for_the_writer() {
        let (near, far) = UnixStream::pair().unwrap();
        let (wire, _writer) = Wire::<Down>::new(&near, 8).unwrap();
        let wire = Arc::new(wire);
        // More than the socket holds, so the writer blocks on the first line.
        for _ in 0..3 {
            let run = "x".repeat(1 << 20);
            wire.push(Down::Welcome {
                run,
                working: 0,
                crashed: false,
            });
        }
        while wire.lines.len() > 2 {
            thread::yield_now();
        }
        let (waiting, (went_on, done)) = (wire.clone(), mpsc::channel());
        thread::spawn(move || {
            waiting.catch_up(0);
            let _ = went_on.send(());
        });
        // Until the wait is queued behind the lines.
        while wire.lines.len() < 3 {
            thread::yield_now();
        }
        drop(far);
        let ended = done.recv_timeout(Duration::from_secs(10));
        assert_eq!(ended, Ok(()), "still waiting for a writer that is gone");
    }
}
