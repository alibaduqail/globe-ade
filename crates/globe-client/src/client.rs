//! One connection at a time: greeting, signing in, staying alive, and trying
//! again. What is asked over it is in `watches.rs` and `changes.rs`.

use crate::{
    changes::{Change, Outcome},
    limits::{
        FIRST_RETRY, LONGEST_RETRY, MESSAGE_BYTES, MISFITS, OPEN, PROBE, QUICK_RETRY, STABLE,
    },
    new_id,
    watches::{Copies, List},
    words,
};
use globe_protocol::{
    Body, ChangeId, ClientMessage, DeviceId, DeviceKey, Error, ErrorCode, FEATURES, Hello, Host,
    HostId, HostMessage, Listing, MessageId, ModelGroup, Op, PairingCode, Response, Side, Space,
    SpaceId, Status, Thread, ThreadId, Turn, TurnId, VERSIONS,
    limits::{CLIENT_MESSAGE_BYTES, PING_INTERVAL, SILENCE_LIMIT},
};
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

/// How this side proves who it is.
#[derive(Clone, Debug)]
pub enum Auth {
    /// It doesn't have to: whatever carries the messages has proved both ends,
    /// as a channel of Globe Connect does.
    Channel,
    /// With the key from pairing, and only to the computer it is from.
    Key {
        host: HostId,
        device: DeviceId,
        key: DeviceKey,
    },
    /// With the code on the computer's screen, once.
    Pair {
        host: HostId,
        code: PairingCode,
        name: String,
    },
    /// Not at all. It only asks who answers, for the user to confirm.
    Look,
}

/// Why no retry will happen until the user acts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// Another computer answered at this address.
    WrongComputer,
    /// The two speak no common version. `App` is the side of this client.
    Update(Side),
    /// The computer no longer knows this device.
    Removed,
    /// The connection ended while pairing, and a code works only once.
    PairingLost,
    Said(Error),
}

/// Whether the computer can be reached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    Off,
    Connecting,
    Connected,
    /// Not now. The next try comes at this time.
    Waiting(Instant),
    Refused(Why),
}

/// What the owner does next, in this order.
#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "each is matched as soon as it is taken"
)]
pub enum Out {
    /// Open a connection. An older one is over.
    Open,
    Close,
    Send(String),
    Told(Told),
}

/// What there is to know.
#[derive(Debug)]
pub enum Told {
    Reach(Reach),
    /// Who answered. See [`Auth::Look`].
    Found(Host),
    /// Save these. The next connections sign in with them.
    Paired {
        host: HostId,
        device: DeviceId,
        key: DeviceKey,
    },
    /// Every space and thread. It replaces what was there.
    List {
        spaces: Vec<Space>,
        threads: Vec<Thread>,
    },
    Space(Space),
    SpaceGone(SpaceId),
    Thread(Thread),
    ThreadGone(ThreadId),
    Models(Vec<ModelGroup>),
    /// The latest turns of a thread. They replace every turn of the copy.
    Turns {
        thread: ThreadId,
        turns: Vec<Turn>,
        earlier: bool,
    },
    /// The turns before the oldest one of the copy.
    Earlier {
        thread: ThreadId,
        turns: Vec<Turn>,
        earlier: bool,
    },
    /// To apply in order.
    Changes {
        thread: ThreadId,
        changes: Vec<globe_protocol::Change>,
    },
    /// Early status can arrive while the transcript is still being sent.
    Status {
        thread: ThreadId,
        status: Status,
        early: bool,
    },
    /// The computer would not show the thread.
    NotShown {
        thread: ThreadId,
        error: Error,
    },
    /// The copies are too large together. Let go of this one.
    Forget(ThreadId),
    /// What became of a change.
    Result {
        id: MessageId,
        outcome: Outcome,
    },
    /// The answer to [`Client::list_changes`] or [`Client::read_change`]. None
    /// comes once the connection is lost.
    Read {
        id: MessageId,
        result: Result<Response, Error>,
    },
}

enum Phase {
    Off,
    Refused,
    Waiting {
        until: Instant,
    },
    /// Waits for `hello`.
    Opening {
        by: Instant,
    },
    SigningIn {
        id: MessageId,
        by: Instant,
    },
    On(Alive),
}

pub(crate) struct Alive {
    since: Instant,
    ping_at: Instant,
    silent_at: Instant,
}

/// What a message of this connection asked, for the reply to it.
pub(crate) enum Asked {
    /// A ping, or something else whose reply says nothing new.
    Nothing,
    Watch(ThreadId),
    Earlier {
        thread: ThreadId,
        before: TurnId,
    },
    Models,
    /// What the agent of a thread changed.
    Read,
    /// What became of this change.
    Outcome(MessageId),
}

pub struct Client {
    auth: Auth,
    phase: Phase,
    out: VecDeque<Out>,
    pub(crate) asked: HashMap<MessageId, Asked>,
    pub(crate) changes: HashMap<MessageId, Change>,
    pub(crate) copies: Copies,
    pub(crate) list: List,
    /// The parts that the computer named in its last `hello`, of those known here.
    features: Vec<&'static str>,
    /// The computer still reads its model lists, so ask again.
    models_loading: bool,
    /// How far up the ladder the next wait is.
    rung: u32,
    quick_retry_used: bool,
    /// The watches that had to start over on this connection.
    misfits: u32,
}

/// The version both speak, or the side to update.
fn common(host: globe_protocol::Versions) -> Result<u32, Side> {
    let version = host.max.min(VERSIONS.max);
    if version >= host.min.max(VERSIONS.min) {
        Ok(version)
    } else if host.min > VERSIONS.max {
        Err(Side::App)
    } else {
        Err(Side::Computer)
    }
}

/// Between a half and a whole of `most`, so that many clients don't come back
/// at once.
fn spread(most: Duration) -> Duration {
    let half = most / 2;
    let random = (uuid::Uuid::new_v4().as_u128() & 0xffff) as u32;
    half + half * random / 0xffff
}

impl Client {
    pub fn new(auth: Auth) -> Self {
        Self {
            auth,
            phase: Phase::Off,
            out: VecDeque::new(),
            asked: HashMap::new(),
            changes: HashMap::new(),
            copies: Copies::default(),
            list: List::default(),
            features: Vec::new(),
            models_loading: false,
            rung: 0,
            quick_retry_used: false,
            misfits: 0,
        }
    }

    /// The next thing to do. Call it until it returns nothing, after every
    /// other call.
    pub fn take(&mut self) -> Option<Out> {
        self.out.pop_front()
    }

    pub(crate) fn tell(&mut self, told: Told) {
        self.out.push_back(Out::Told(told));
    }

    /// When to call [`Client::tick`], if nothing else happens first.
    pub fn deadline(&self) -> Option<Instant> {
        match &self.phase {
            Phase::Off | Phase::Refused => None,
            Phase::Waiting { until } => Some(*until),
            Phase::Opening { by } | Phase::SigningIn { by, .. } => Some(*by),
            Phase::On(alive) => Some(alive.ping_at.min(alive.silent_at)),
        }
    }

    pub fn connected(&self) -> bool {
        matches!(self.phase, Phase::On(_))
    }

    /// Whether the computer has this optional part of the protocol. It keeps
    /// what the last connection said.
    pub fn offers(&self, feature: &str) -> bool {
        self.features.contains(&feature)
    }

    /// Connects now, also after a refusal. If it is connected, it makes sure
    /// of that quickly. Call it when the network comes back or the computer
    /// wakes, and when the user asks.
    pub fn retry(&mut self, now: Instant) {
        self.rung = 0;
        self.quick_retry_used = false;
        match &mut self.phase {
            Phase::On(alive) => {
                alive.silent_at = alive.silent_at.min(now + PROBE);
                alive.ping_at = now;
                self.tick(now);
            }
            Phase::Opening { .. } | Phase::SigningIn { .. } => {}
            _ => self.open(now),
        }
    }

    /// Ends the connection for good.
    pub fn stop(&mut self) {
        self.hang_up();
        self.phase = Phase::Off;
        self.tell(Told::Reach(Reach::Off));
    }

    /// Removes this device from the computer, which then closes.
    pub fn unpair(&mut self) {
        self.ask(Op::Unpair, Asked::Nothing);
    }

    fn open(&mut self, now: Instant) {
        self.phase = Phase::Opening { by: now + OPEN };
        self.out.push_back(Out::Open);
        self.tell(Told::Reach(Reach::Connecting));
    }

    /// Forgets the connection. What was asked over it stays open.
    fn hang_up(&mut self) {
        if matches!(
            self.phase,
            Phase::Opening { .. } | Phase::SigningIn { .. } | Phase::On(_)
        ) {
            self.out.push_back(Out::Close);
        }
        self.asked.clear();
        self.misfits = 0;
        self.unwatch_all();
        self.changes_lost();
    }

    fn refuse(&mut self, why: Why) {
        self.hang_up();
        self.phase = Phase::Refused;
        self.tell(Told::Reach(Reach::Refused(why)));
    }

    /// The connection is gone, or has to go. Another one follows.
    fn lose(&mut self, now: Instant) {
        let since = match &self.phase {
            Phase::Off | Phase::Refused | Phase::Waiting { .. } => return,
            Phase::Opening { .. } | Phase::SigningIn { .. } => None,
            Phase::On(alive) => Some(alive.since),
        };
        if matches!(self.auth, Auth::Pair { .. }) {
            return self.refuse(Why::PairingLost);
        }
        self.hang_up();
        if since.is_some_and(|since| now.saturating_duration_since(since) >= STABLE) {
            self.rung = 0;
            self.quick_retry_used = false;
        }
        let wait = if since.is_some() && !self.quick_retry_used {
            self.quick_retry_used = true;
            QUICK_RETRY
        } else {
            self.rung = (self.rung + 1).min(16);
            spread((FIRST_RETRY * 2_u32.pow(self.rung)).min(LONGEST_RETRY))
        };
        let until = now + wait;
        self.phase = Phase::Waiting { until };
        self.tell(Told::Reach(Reach::Waiting(until)));
    }

    /// The computer said something that makes no sense. It may have been a
    /// change, so the copies start over.
    pub(crate) fn nonsense(&mut self, now: Instant) {
        self.copies.start_over();
        self.lose(now);
    }

    /// Counts a push that didn't fit. `false` once there were too many.
    pub(crate) fn may_misfit(&mut self) -> bool {
        self.misfits += 1;
        self.misfits <= MISFITS
    }

    /// The connection ended, or could not be opened.
    pub fn closed(&mut self, now: Instant) {
        self.lose(now);
    }

    /// Does what is due. See [`Client::deadline`].
    pub fn tick(&mut self, now: Instant) {
        match &mut self.phase {
            Phase::Waiting { until } if now >= *until => self.open(now),
            Phase::Opening { by } | Phase::SigningIn { by, .. } if now >= *by => self.lose(now),
            Phase::On(alive) if now >= alive.silent_at => self.lose(now),
            Phase::On(alive) if now >= alive.ping_at => {
                alive.ping_at = now + PING_INTERVAL;
                self.ask(Op::Ping, Asked::Nothing);
                if self.models_loading {
                    self.list_models();
                }
                self.ask_outcomes(false);
                self.watch_wanted();
            }
            _ => {}
        }
    }

    /// A piece reached a sealed carrier before it had a whole message.
    pub fn heard(&mut self, now: Instant) {
        if matches!(self.auth, Auth::Channel)
            && let Phase::On(alive) = &mut self.phase
        {
            alive.silent_at = now + SILENCE_LIMIT;
        }
    }

    /// Takes one text message from the computer.
    pub fn received(&mut self, now: Instant, text: &str) {
        match &mut self.phase {
            Phase::Off | Phase::Refused | Phase::Waiting { .. } => return,
            Phase::On(alive) => alive.silent_at = now + SILENCE_LIMIT,
            _ => {}
        }
        // Checked first, so that nothing that large is ever taken apart.
        let read = (text.len() <= MESSAGE_BYTES).then(|| serde_json::from_str(text).ok());
        let Some(message) = read.flatten() else {
            return self.nonsense(now);
        };
        match (message, &self.phase) {
            (HostMessage::Unknown, _) => {}
            (HostMessage::Error { error }, _) => self.ended(now, error),
            (HostMessage::Hello(hello), Phase::Opening { .. }) => self.greeted(now, hello),
            (HostMessage::Reply { id, body }, Phase::SigningIn { id: mine, .. }) => {
                if id == *mine {
                    self.signed_in(now, body);
                }
            }
            (HostMessage::Hello(_), _) | (_, Phase::Opening { .. } | Phase::SigningIn { .. }) => {
                self.nonsense(now);
            }
            (HostMessage::Reply { id, body }, _) => self.replied(id, body, text.len()),
            (push, _) => self.pushed(now, push, text.len()),
        }
    }

    /// An error about the connection itself, or a refused sign-in.
    fn ended(&mut self, now: Instant, mut error: Error) {
        words::error(&mut error);
        match error.code {
            ErrorCode::DeviceRemoved => self.refuse(Why::Removed),
            ErrorCode::VersionMismatch { update } => self.refuse(Why::Update(update)),
            ErrorCode::TooManyConnections => self.lose(now),
            _ if self.connected() => self.lose(now),
            _ => self.refuse(Why::Said(error)),
        }
    }

    fn greeted(&mut self, now: Instant, hello: Hello) {
        let mut found = hello.host;
        if let Auth::Look = self.auth {
            words::host(&mut found);
            self.hang_up();
            self.phase = Phase::Off;
            return self.tell(match common(hello.protocol) {
                Ok(_) => Told::Found(found),
                Err(side) => Told::Reach(Reach::Refused(Why::Update(side))),
            });
        }
        // Before anything secret is sent.
        if let Auth::Key { host, .. } | Auth::Pair { host, .. } = &self.auth
            && *host != found.id
        {
            return self.refuse(Why::WrongComputer);
        }
        let protocol = match common(hello.protocol) {
            Ok(version) => version,
            Err(side) => return self.refuse(Why::Update(side)),
        };
        let offers = |feature: &&str| hello.features.iter().any(|named| named == feature);
        self.features = FEATURES.into_iter().filter(offers).collect();
        let op = match &self.auth {
            Auth::Channel | Auth::Look => return self.begin(now),
            Auth::Key { device, key, .. } => Op::SignIn {
                protocol,
                device: device.clone(),
                key: key.clone(),
            },
            Auth::Pair { code, name, .. } => Op::Pair {
                protocol,
                code: code.clone(),
                name: name.clone(),
            },
        };
        let id = new_id();
        let by = now + OPEN;
        self.send(&id, op);
        self.phase = Phase::SigningIn { id, by };
    }

    fn signed_in(&mut self, now: Instant, body: Body) {
        let result = match body {
            Body::Result(result) => result,
            Body::Error(error) => return self.ended(now, error),
        };
        match (&self.auth, result) {
            (Auth::Pair { host, .. }, Response::Paired { device, key }) => {
                let host = host.clone();
                self.auth = Auth::Key {
                    host: host.clone(),
                    device: device.clone(),
                    key: key.clone(),
                };
                self.tell(Told::Paired { host, device, key });
            }
            (Auth::Key { .. }, Response::Done) => {}
            _ => return self.nonsense(now),
        }
        self.begin(now);
    }

    fn begin(&mut self, now: Instant) {
        self.phase = Phase::On(Alive {
            since: now,
            ping_at: now + PING_INTERVAL,
            silent_at: now + SILENCE_LIMIT,
        });
        self.tell(Told::Reach(Reach::Connected));
        self.ask_outcomes(true);
        self.watch_list();
        self.watch_wanted();
    }

    fn replied(&mut self, id: MessageId, mut body: Body, bytes: usize) {
        if let Body::Error(error) = &mut body {
            words::error(error);
            if error.code == ErrorCode::DeviceRemoved {
                return self.refuse(Why::Removed);
            }
        }
        if self.changes.contains_key(&id) {
            return self.answered(&id, body);
        }
        match (self.asked.remove(&id), body) {
            (Some(Asked::Watch(thread)), Body::Error(error)) => self.not_shown(&id, thread, error),
            (Some(Asked::Outcome(of)), body) => self.outcome(&of, body),
            (Some(Asked::Earlier { thread, before }), body) => {
                self.earlier((thread, before), body, bytes);
            }
            (Some(Asked::Models), Body::Result(Response::Models { mut groups })) => {
                words::models(&mut groups);
                self.models_loading = groups.iter().any(|g| g.listing == Listing::Loading);
                self.tell(Told::Models(groups));
            }
            (Some(Asked::Read), Body::Result(mut result)) => {
                words::read(&mut result);
                let result = Ok(result);
                self.tell(Told::Read { id, result });
            }
            (Some(Asked::Read), Body::Error(error)) => {
                let result = Err(error);
                self.tell(Told::Read { id, result });
            }
            // A reply to nothing that was asked changes nothing.
            _ => {}
        }
    }

    /// Asks for the models. The answer comes as [`Told::Models`], and again
    /// while the computer still reads them.
    pub fn list_models(&mut self) {
        self.models_loading = false;
        self.ask(Op::ListModels, Asked::Models);
    }

    /// Asks which files the agent of this thread changed. `None` without a
    /// connection. The computer has to offer `changes`.
    pub fn list_changes(&mut self, thread: &ThreadId) -> Option<MessageId> {
        let thread = thread.clone();
        self.ask(Op::ListChanges { thread }, Asked::Read)
    }

    /// Asks for the diff of one of them, as [`Client::list_changes`] does.
    pub fn read_change(&mut self, thread: &ThreadId, change: ChangeId) -> Option<MessageId> {
        let thread = thread.clone();
        self.ask(Op::ReadChange { thread, change }, Asked::Read)
    }

    /// Asks something new, if there is a connection. Nothing is held for a
    /// later one.
    pub(crate) fn ask(&mut self, op: Op, asked: Asked) -> Option<MessageId> {
        if !self.connected() {
            return None;
        }
        let id = new_id();
        self.send(&id, op);
        self.asked.insert(id.clone(), asked);
        Some(id)
    }

    /// `false` when the message is over the limit, and then nothing is sent.
    pub(crate) fn send(&mut self, id: &MessageId, op: Op) -> bool {
        let id = id.clone();
        let text = serde_json::to_string(&ClientMessage { id, op });
        match text {
            Ok(text) if text.len() <= CLIENT_MESSAGE_BYTES => {
                self.out.push_back(Out::Send(text));
                true
            }
            _ => false,
        }
    }
}
