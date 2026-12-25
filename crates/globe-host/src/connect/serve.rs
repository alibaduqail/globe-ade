//! The time while this device is on the list: the connection to the relay, the
//! devices that come in over it, the ones that want to join, and leaving.

use super::{
    Ask, CANNOT_REACH, Fix, Joined, NOT_CONNECTED, Next, Request, State, Woken, Worker, pause,
};
use futures_lite::FutureExt;
use globe_connect::{
    Control, Members, Refused, Stopped,
    join::Approver,
    list::{Change, Device as Listed, Entry, Kind, Problem, values},
    relay::{Message as ToRelay, Relay, Said, now},
    retry::{Awake, Backoff, LONGEST, LOOK},
};
use globe_remote::one_line;
use serde_json::Value;
use std::{
    collections::{HashSet, VecDeque},
    time::{Duration, Instant},
};

/// The longest that leaving waits for the relay.
const GOODBYE: Duration = Duration::from_secs(8);
/// How often an entry is signed anew because another device was faster.
const TRIES: u8 = 5;
const BUSY: &str = "Globe’s relay can’t take this computer now. Globe goes on trying.";
const JUNK: &str = "Globe’s relay sent something that isn’t right. Globe goes on trying.";
const NEWER: &str =
    "One of your devices has a newer Globe. Update Globe here, so that they can connect again.";
const FORKED: &str = "Two different device lists were signed for your account, so no device can \
     connect. Sign in again, and remove devices that you don’t know.";
const GONE: &str = "This computer isn’t in your account any more. The account may have been deleted \
     or started again. Sign in again.";

/// How a connection to the relay ended.
enum Ended {
    Lost,
    /// The relay has no such device any more.
    Gone,
    /// The relay sent what it can't have from a device of ours.
    Junk,
    /// Look anew at how things are.
    Look,
    Next(Next),
}

/// An entry that the relay has not answered yet.
struct Sent {
    id: u64,
    entry: Entry,
    change: Change,
    tries: u8,
}

/// The connection to the relay, and what is under way on it.
struct Line {
    control: Control,
    approver: Approver,
    /// The relay's list has come.
    ready: bool,
    approved: HashSet<u64>,
    to_sign: VecDeque<(Change, u8)>,
    sent: Option<Sent>,
    /// The message that deletes the account.
    deleting: Option<u64>,
    /// Devices whose removal the relay refused. The next connection tries again.
    refused: HashSet<String>,
    ids: u64,
}

impl Line {
    fn new(control: Control, members: &Members) -> Self {
        let list = members.list();
        Self {
            control,
            approver: Approver::new(members.id(), list.first().unwrap_or_default()),
            ready: false,
            approved: HashSet::new(),
            to_sign: VecDeque::new(),
            sent: None,
            deleting: None,
            refused: HashSet::new(),
            ids: 0,
        }
    }

    fn requests(&self) -> Vec<Request> {
        let asking = self.approver.requests().into_iter();
        let show = |one: globe_connect::join::Asking| Request {
            approved: false,
            join: one.join,
            device: one.device.id,
            name: one_line(&one.device.name),
            kind: one.device.kind,
            open: one.open,
            code: one.code,
        };
        asking.map(show).collect()
    }

    /// The device was not added, so the person may approve it again.
    fn unapprove(&mut self, device: &Listed) {
        for asking in self.approver.requests() {
            if asking.device == *device {
                self.approved.remove(&asking.join);
            }
        }
    }

    fn id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }

    /// Signs the next change, if none is on its way. One after the other, since
    /// each names the one before it.
    fn sign_next(&mut self, members: &Members) {
        if self.sent.is_some() {
            return;
        }
        let list = members.list();
        let removing = members.removing();
        let removal = removing.iter().find(|id| !self.refused.contains(*id));
        let next = removal.map(|id| {
            let tries = 0;
            (Change::Remove(id.clone()), tries)
        });
        let Some((change, tries)) = self.to_sign.pop_front().or(next) else {
            return;
        };
        let entry = list.sign(&change, members.keys(), now());
        let id = self.id();
        self.control.send(&ToRelay::Append {
            id,
            entry: entry.clone(),
        });
        self.sent = Some(Sent {
            id,
            entry,
            change,
            tries,
        });
    }
}

impl Worker {
    /// This device is on the list. Lets the others reach it while it is on.
    pub(super) async fn serve(&mut self) -> Next {
        let (Some(relay), Some(joined)) = (self.setup.relay.clone(), self.kept.get()) else {
            return Next::Rest;
        };
        let members = joined.members.clone();
        let mut backoff = Backoff::default();
        let mut wait = Duration::ZERO;
        loop {
            self.online.clear();
            self.requests.clear();
            if !members.is_listed() {
                self.forget();
                self.notice = Some(
                    "This computer was removed on another of your devices. Its keys are deleted."
                        .into(),
                );
                return Next::Rest;
            }
            let on = members.on();
            let forked = members.stopped() == Some(Stopped::Forked);
            if on && !forked && wait.is_zero() {
                if !matches!(self.state, State::Trouble { .. }) {
                    self.state = State::Connecting;
                }
                let mut dialing = Box::pin(globe_connect::connect(&relay, &members));
                let dialed = loop {
                    match self.or(&mut dialing).await {
                        Woken::Done(dialed) => break Some(dialed),
                        Woken::Asked(ask) => {
                            if let Some(next) = self.asked(&joined, None, ask) {
                                return next;
                            }
                        }
                        Woken::Changed => {}
                        Woken::Stop(done) => return Next::Stop(done),
                    }
                    if !members.on() || members.stopped() == Some(Stopped::Forked) {
                        break None;
                    }
                };
                drop(dialing);
                wait = match dialed {
                    None => Duration::ZERO,
                    Some(Ok(control)) => {
                        let mut line = Line::new(control, &members);
                        let ended = self.online(&joined, &mut line).await;
                        // Only this connection said that a newer Globe is needed.
                        let _ = members.merge(&[]);
                        match ended {
                            Ended::Next(next) => return next,
                            Ended::Look => Duration::ZERO,
                            Ended::Gone => self.gone(),
                            Ended::Lost => backoff.after(Some(line.control.held())),
                            Ended::Junk => {
                                self.trouble(JUNK, Fix::Wait);
                                backoff.after(None)
                            }
                        }
                    }
                    Some(Err(Refused::NotListed)) => self.gone(),
                    Some(Err(Refused::Unreachable)) => {
                        self.trouble(CANNOT_REACH, Fix::Wait);
                        backoff.after(None)
                    }
                    Some(Err(_)) => {
                        self.trouble(BUSY, Fix::Wait);
                        backoff.after(None)
                    }
                };
                continue;
            }
            if !on {
                self.state = State::Off;
            } else if forked {
                self.trouble(FORKED, Fix::JoinAgain);
            } else if matches!(self.state, State::On) {
                self.state = State::Connecting;
            }
            // Off or stopped, it sleeps until somebody asks for something.
            let time = (on && !forked).then_some(wait);
            let mut waiting = Box::pin(sleep(time));
            wait = Duration::ZERO;
            loop {
                match self.or(&mut waiting).await {
                    Woken::Done(()) => break,
                    Woken::Asked(Ask::Retry | Ask::Switch(_)) => {
                        backoff = Backoff::default();
                        break;
                    }
                    Woken::Asked(ask) => {
                        if let Some(next) = self.asked(&joined, None, ask) {
                            return next;
                        }
                    }
                    Woken::Changed if members.on() != on || !members.is_listed() => break,
                    Woken::Changed => {}
                    Woken::Stop(done) => return Next::Stop(done),
                }
            }
        }
    }

    /// The relay doesn't know this device. It may be wrong, so the keys stay.
    fn gone(&mut self) -> Duration {
        self.trouble(GONE, Fix::JoinAgain);
        LONGEST
    }

    /// What can be asked of a device that has joined. `Some` ends what is under
    /// way.
    fn asked(&mut self, joined: &Joined, line: Option<&mut Line>, ask: Ask) -> Option<Next> {
        let members = &joined.members;
        let server = self.setup.kind == Kind::Server;
        match ask {
            Ask::SignIn => {
                let State::Trouble { fix, .. } = &self.state else {
                    return None;
                };
                return (*fix == Fix::JoinAgain).then_some(Next::SignIn);
            }
            Ask::Leave => return Some(Next::Leave),
            Ask::Remove(id) if id == members.id() => return Some(Next::Leave),
            Ask::Remove(_) | Ask::DeleteAccount | Ask::Approve(_) if server => {
                self.notice =
                    Some("A server can’t do that. Do it on your phone or your computer.".into());
            }
            // It has no access from here on. The relay hears of it when it can.
            Ask::Remove(id) => {
                self.let_in.retain(|one| one.device != id);
                members.remove(&id);
            }
            Ask::Open(join) => {
                if let Some(line) = line {
                    match line.approver.open(join) {
                        Ok(Some(answer)) => line.control.send(&answer),
                        Ok(None) => {}
                        Err(_) => {
                            self.notice = Some(
                                "This computer gave Globe no random numbers. Try again.".into(),
                            );
                        }
                    }
                }
            }
            Ask::Close(join) if self.let_in.iter().any(|one| one.join == join) => {
                self.let_in.retain(|one| one.join != join);
            }
            Ask::Close(join) => {
                // What is approved can't be taken back this way.
                if let Some(line) = line.filter(|line| !line.approved.contains(&join)) {
                    line.approver.close(join);
                }
            }
            Ask::Approve(join) => {
                if let Some(line) = line
                    && let Some(add) = line.approver.approve(join)
                    && line.approved.insert(join)
                {
                    line.to_sign.push_back((add, 0));
                }
            }
            Ask::Refuse(join) => {
                if let Some(line) = line.filter(|line| !line.approved.contains(&join)) {
                    let refuse = line.approver.refuse(join);
                    line.control.send(&refuse);
                }
            }
            Ask::DeleteAccount => match line {
                Some(line) => {
                    let id = line.id();
                    line.deleting = Some(id);
                    line.control.send(&ToRelay::DeleteAccount { id });
                }
                None => self.notice = Some(NOT_CONNECTED.into()),
            },
            _ => {}
        }
        None
    }

    /// Serves over one connection to the relay until it ends.
    async fn online(&mut self, joined: &Joined, line: &mut Line) -> Ended {
        let members = &joined.members;
        loop {
            if !members.on() || !members.is_listed() || members.stopped() == Some(Stopped::Forked) {
                return Ended::Look;
            }
            // Before the relay's list came, an entry would be for an old one.
            if line.ready {
                line.sign_next(members);
                match members.stopped() {
                    Some(_) => self.trouble(NEWER, Fix::Update),
                    None => self.state = State::On,
                }
            }
            self.requests = line.requests();
            let said = match self.or(line.control.next()).await {
                Woken::Done(Some(said)) => said,
                Woken::Done(None) => return Ended::Lost,
                Woken::Asked(ask) => {
                    if let Some(next) = self.asked(joined, Some(line), ask) {
                        return Ended::Next(next);
                    }
                    continue;
                }
                Woken::Changed => continue,
                Woken::Stop(done) => return Ended::Next(Next::Stop(done)),
            };
            if let Some(ended) = self.heard(joined, line, said) {
                return ended;
            }
        }
    }

    fn heard(&mut self, joined: &Joined, line: &mut Line, said: Said) -> Option<Ended> {
        let Joined {
            members, channels, ..
        } = joined;
        match said {
            Said::List { entries, online } => {
                self.online = online.into_iter().collect();
                line.ready = true;
                return merge(members, &entries);
            }
            Said::Entry { entry } => return merge(members, &[entry]),
            Said::Online { online } => self.online = online.into_iter().collect(),
            Said::Join {
                join,
                round,
                device,
                commit,
            } => line.approver.asked(join, round, &device, &commit),
            Said::Reveal { join, round, nonce } => line.approver.revealed(join, round, &nonce),
            Said::JoinEnded { join } => {
                line.approver.ended(join);
                line.approved.remove(&join);
            }
            Said::Stream { stream, .. } if members.serves() => channels.answer(stream),
            Said::Gone => return Some(Ended::Gone),
            Said::Done { id } => {
                if line.deleting == Some(id) {
                    self.forget();
                    return Some(Ended::Next(Next::Rest));
                }
                // The relay sends an entry to everybody but the one that made it.
                if let Some(sent) = line.sent.take_if(|sent| sent.id == id) {
                    if let Change::Add(device) = &sent.change {
                        let requests = line.requests().into_iter();
                        for mut request in requests.filter(|one| one.device == device.id) {
                            line.approver.ended(request.join);
                            request.approved = true;
                            self.let_in.push(request);
                        }
                    }
                    return merge(members, &values(&[sent.entry]));
                }
            }
            Said::Error { id: Some(id), code } => {
                if line.deleting.take_if(|deleting| *deleting == id).is_some() {
                    self.notice = Some("The relay didn’t delete the account. Try again.".into());
                }
                if let Some(sent) = line.sent.take_if(|sent| sent.id == id) {
                    self.not_added(line, sent, &code);
                }
            }
            _ => {}
        }
        None
    }

    /// The relay did not take an entry.
    fn not_added(&mut self, line: &mut Line, sent: Sent, code: &str) {
        // Another device was first. Its entry is here by now.
        if code == "conflict" && sent.tries < TRIES {
            line.to_sign.push_front((sent.change, sent.tries + 1));
            return;
        }
        self.notice = Some(match sent.change {
            Change::Remove(id) => {
                line.refused.insert(id);
                "The device has no access to this computer, but the relay didn’t take the removal. \
                 Globe tries again when it connects the next time."
                    .into()
            }
            Change::Add(device) => {
                line.unapprove(&device);
                match code {
                    "too_many_devices" => {
                        "You have 32 devices, which is the most there can be. Remove one first."
                    }
                    "too_many_entries" => {
                        "The device list is full. Leave with every device, and start again."
                    }
                    _ => "The device couldn’t be added. Try again.",
                }
                .into()
            }
        });
    }

    /// Takes this device off the list. The keys go first, so that whatever
    /// happens then they are gone.
    pub(super) async fn leave(&mut self) -> Next {
        let joined = self.kept.get();
        self.forget();
        let (Some(relay), Some(joined)) = (self.setup.relay.clone(), joined) else {
            return Next::Rest;
        };
        self.state = State::Leaving;
        let mut goodbye = Box::pin(
            async { goodbye(&relay, &joined.members).await.is_some() }.or(async {
                pause(GOODBYE).await;
                false
            }),
        );
        let told = loop {
            match self.or(&mut goodbye).await {
                Woken::Done(told) => break told,
                Woken::Stop(done) => return Next::Stop(done),
                _ => {}
            }
        };
        self.state = State::SignedOut;
        if !told && self.notice.is_none() {
            self.notice = Some(
                "This computer has left and its keys are deleted, but your other devices don’t \
                 know it yet. Remove it on one of them."
                    .into(),
            );
        }
        Next::Rest
    }
}

/// Signs this device's own removal. `None` if the relay did not take it.
async fn goodbye(relay: &Relay, members: &Members) -> Option<()> {
    let mut control = match globe_connect::connect(relay, members).await {
        // Somebody else has removed it.
        Err(Refused::NotListed) => return Some(()),
        connected => connected.ok()?,
    };
    let remove = Change::Remove(members.id().into());
    let mut last = None;
    for id in 1..=u64::from(TRIES) {
        loop {
            match control.next().await? {
                Said::List { entries, .. } => {
                    members.merge(&entries).ok()?;
                    break;
                }
                Said::Entry { entry } => {
                    members.merge(&[entry]).ok()?;
                }
                Said::Done { id } if last == Some(id) => return Some(()),
                Said::Error { id: Some(id), .. } if last == Some(id) => break,
                _ => {}
            }
        }
        if !members.is_listed() {
            return Some(());
        }
        let entry = members.list().sign(&remove, members.keys(), now());
        control.send(&ToRelay::Append { id, entry });
        last = Some(id);
    }
    None
}

/// Takes entries of the relay. What it can't know is the relay's fault, and
/// what stops this device shows in its members.
fn merge(members: &Members, entries: &[Value]) -> Option<Ended> {
    match members.merge(entries) {
        Ok(_) | Err(Problem::Newer | Problem::Forked) => None,
        // The account was started again.
        Err(Problem::OtherList) => Some(Ended::Gone),
        Err(_) => Some(Ended::Junk),
    }
}

/// Waits, for ever if there is no `time`, but no longer once the computer slept:
/// the network is another one now.
async fn sleep(time: Option<Duration>) {
    let Some(time) = time else {
        return std::future::pending().await;
    };
    let until = Instant::now() + time;
    let mut awake = Awake::new();
    while !awake.slept() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        pause(left.min(LOOK)).await;
    }
}
