//! The time while this device is on the list: the connection to the relay, the
//! devices that come in over it, the ones that want to join, and leaving.

use super::cloud::{
    Done as CloudDone, News as CloudNews, Online as CloudOnline, Request as CloudRequest,
};
use super::{
    Ask, CANNOT_REACH, Fix, Joined, NOT_CONNECTED, NOT_INVITED, Next, Request, State, Woken,
    Worker, pause,
};
use futures_lite::FutureExt;
use globe_connect::{
    Control, Members, Refused, Stopped, Unsigned,
    alert::{Alert, Level, Phone},
    join::Approver,
    list::{Change, Device as Listed, Entry, Kind, Problem, values},
    relay::{Message as ToRelay, Relay, Said, Sealed, now},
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
const CLOCK: &str = "This computer’s clock is wrong. Set the right date and time. Globe goes on \
     trying.";
const NOT_REMOVED: &str = "The device has no access to this computer, but your other devices \
     don’t know it yet. Globe tries again when it connects the next time.";
const NOT_ADDED: &str = "The device couldn’t be added. Try again.";
/// The entry is signed, so the relay can still take it.
const NOT_ADDED_YET: &str = "The device wasn’t added now, but it may still be added later. If you \
     don’t want it, remove it from the list then.";
const BUSY: &str = "Globe Connect can’t take this computer now. Globe goes on trying.";
const JUNK: &str = "Globe Connect sent something that isn’t right. Globe goes on trying.";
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
    /// How long the list was then.
    place: usize,
}

/// The connection to the relay, and what is under way on it.
struct Line {
    control: Control,
    approver: Approver,
    /// The relay's list has come.
    ready: bool,
    approved: HashSet<u64>,
    /// The devices that were approved and are not on the list yet.
    to_sign: VecDeque<Change>,
    sent: Option<Sent>,
    /// The message that deletes the account.
    deleting: Option<u64>,
    /// The relay didn't take an entry for this place. Nothing goes out for it
    /// before the person asks for something or the next connection.
    held: Option<usize>,
    /// The phones that want alerts, once the relay said so.
    phones: Option<Vec<Phone>>,
    /// The alert that the relay has not answered yet.
    alerting: Option<(u64, Alert)>,
    /// Apple or the relay took no alert just now. Not before this time.
    later: Option<Instant>,
    tries: Backoff,
    ids: u64,
    cloud: Option<(u64, Instant, CloudRequest)>,
    cloud_news: Option<CloudNews>,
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
            held: None,
            phones: None,
            alerting: None,
            later: None,
            tries: Backoff::default(),
            ids: 0,
            cloud: None,
            cloud_news: None,
        }
    }

    fn cloud_news(&mut self, cloud: &super::cloud::CloudLink, news: CloudNews) {
        if let Err(async_channel::TrySendError::Full(news)) = cloud.news.try_send(news) {
            self.cloud_news = Some(news);
        }
    }

    fn cloud_send(&mut self, mut request: CloudRequest) {
        let id = self.id();
        request.message.number_assistant(id);
        self.control.send(&request.message);
        self.cloud = Some((id, Instant::now() + Duration::from_secs(20), request));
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

    /// Sends the next entry, if none is on its way. One after the other, since
    /// each names the one before it. All that go are in one entry.
    fn sign_next(&mut self, members: &Members) -> Result<(), Unsigned> {
        let place = members.list().entries().len();
        if self.sent.is_some() || self.held == Some(place) {
            return Ok(());
        }
        let removing = Some(members.removing()).filter(|ids| !ids.is_empty());
        let wanted = self.to_sign.front().cloned();
        let wanted = wanted.or(removing.map(Change::Remove));
        let Some((entry, change)) = members.next_entry(wanted.as_ref(), now())? else {
            return Ok(());
        };
        let id = self.id();
        self.control.send(&ToRelay::Append {
            id,
            entry: entry.clone(),
        });
        self.sent = Some(Sent {
            id,
            entry,
            change,
            place,
        });
        Ok(())
    }
}

/// The alert for each phone that wants it. The relay is only the one who says
/// which those are, so the phone has to be on the list and its key signed.
fn sealed(members: &Members, phones: &[Phone], needed: bool, alert: &Alert) -> Vec<Sealed> {
    let list = members.list();
    let Some(first) = list.first() else {
        return Vec::new();
    };
    let wants = |phone: &&Phone| {
        let listed = list.device(&phone.id);
        listed.is_some_and(|device| device.kind == Kind::Phone)
            && members.allows(&phone.id)
            && (phone.level == Level::All || needed && phone.level == Level::Needed)
            && phone.is_true(first)
    };
    let sealed = phones.iter().filter(wants).filter_map(|phone| {
        let (id, sealed) = (phone.id.clone(), alert.seal(members.keys(), phone)?);
        Some(Sealed { id, sealed })
    });
    sealed.collect()
}

impl Worker {
    /// Sends the next alert, if none is on its way.
    fn alert_next(&self, members: &Members, line: &mut Line) {
        let Some(alerts) = &self.setup.alerts else {
            return;
        };
        let early = line.later.is_some_and(|later| later > Instant::now());
        if line.alerting.is_some() || early {
            return;
        }
        line.later = None;
        while let Some(phones) = &line.phones
            && let Some((needed, alert)) = alerts.next()
        {
            let to = sealed(members, phones, needed, &alert);
            if to.is_empty() {
                alerts.done(&alert);
                continue;
            }
            let id = line.id();
            line.control.send(&ToRelay::Alert { id, needed, to });
            line.alerting = Some((id, alert));
            return;
        }
    }

    /// The relay answered, with a code if it didn't take the alert.
    fn alerted(&self, line: &mut Line, alert: &Alert, code: Option<&str>) {
        match code {
            // It stays, and goes again later.
            Some("failed" | "limit") => {
                line.later = Some(Instant::now() + line.tries.after(None));
                return;
            }
            Some(_) => {}
            None => line.tries = Backoff::default(),
        }
        if let Some(alerts) = &self.setup.alerts {
            alerts.done(alert);
        }
    }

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
                self.notice = Some("This computer was removed on another of your devices.".into());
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
                    Some(Err(why)) => {
                        let why = match why {
                            Refused::Clock => CLOCK,
                            Refused::NotInvited => NOT_INVITED,
                            _ => BUSY,
                        };
                        self.trouble(why, Fix::Wait);
                        backoff.after(None)
                    }
                };
                continue;
            }
            if !on {
                self.state = State::Off;
                if forked {
                    self.notice = Some(FORKED.into());
                }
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
                    Woken::Changed
                        if members.on() != on
                            || !members.is_listed()
                            || (members.stopped() == Some(Stopped::Forked)) != forked =>
                    {
                        break;
                    }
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
            Ask::Remove { devices, .. } if devices.iter().any(|id| id == members.id()) => {
                return Some(Next::Leave);
            }
            Ask::Remove { .. } | Ask::DeleteAccount | Ask::Approve(_) if server => {
                self.notice =
                    Some("A server can’t do that. Do it on your phone or your computer.".into());
            }
            // They have no access from here on. The relay hears of it when it can.
            Ask::Remove { devices, entries } => {
                members.remove_all(&devices, entries);
                let gone = members.removing();
                self.let_in.retain(|one| !gone.contains(&one.device));
                if let Some(line) = line {
                    line.held = None;
                }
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
                    line.to_sign.push_back(add);
                    line.held = None;
                }
            }
            Ask::Refuse(join) => {
                if let Some(line) = line.filter(|line| !line.approved.contains(&join)) {
                    let refuse = line.approver.refuse(join);
                    line.control.send(&refuse);
                }
            }
            Ask::DeleteAccount => match line {
                // The answer to the first one tells all there is to tell.
                Some(line) if line.deleting.is_some() => {}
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
        let cloud = self.cloud.clone();
        let _online = cloud.as_deref().map(CloudOnline);
        let members = &joined.members;
        loop {
            if !members.on() || !members.is_listed() || members.stopped() == Some(Stopped::Forked) {
                return Ended::Look;
            }
            // Before the relay's list came, an entry would be for an old one.
            self.added_late(members);
            if line.ready {
                while let Err(why) = line.sign_next(members) {
                    self.unsigned(members, line, why);
                }
                match members.stopped() {
                    Some(_) => self.trouble(NEWER, Fix::Update),
                    None => self.state = State::On,
                }
            }
            self.adding = members.adding();
            self.requests = line.requests();
            self.alert_next(members, line);
            let cloud_ready = line.ready && members.stopped().is_none();
            if let Some(cloud) = &cloud {
                cloud.connected(cloud_ready.then(|| members.id()));
            }
            let empty = line.cloud.is_none();
            let deadline = line.cloud.as_ref().map(|(_, at, _)| *at);
            if deadline.is_some_and(|at| at <= Instant::now()) {
                return Ended::Lost;
            }
            let later = [line.later, deadline].into_iter().flatten().min();
            enum NextMessage {
                Relay(Option<Said>),
                Cloud(CloudRequest),
                News,
                Timer,
            }
            let queued = line.cloud_news.clone();
            let next = async {
                if let Some(news) = queued
                    && let Some(cloud) = &cloud
                {
                    let _ = cloud.news.send(news).await;
                    NextMessage::News
                } else {
                    NextMessage::Relay(line.control.next().await)
                }
            }
            .or(async {
                match later {
                    Some(later) => async_io::Timer::at(later).await,
                    None => std::future::pending().await,
                };
                NextMessage::Timer
            })
            .or(async {
                if let Some(cloud) = &cloud
                    && cloud_ready
                    && empty
                    && let Ok(request) = cloud.asked.recv().await
                {
                    return NextMessage::Cloud(request);
                }
                std::future::pending().await
            });
            let said = match self.or(next).await {
                Woken::Done(NextMessage::Relay(Some(said))) => said,
                Woken::Done(NextMessage::Relay(None)) => return Ended::Lost,
                Woken::Done(NextMessage::Timer) => continue,
                Woken::Done(NextMessage::News) => {
                    line.cloud_news = None;
                    continue;
                }
                Woken::Done(NextMessage::Cloud(request)) => {
                    if request.device == members.id() {
                        line.cloud_send(request);
                    }
                    continue;
                }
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

    /// Says so when a device came onto the list after its approval was no longer
    /// on the screen, whoever brought the entry.
    fn added_late(&mut self, members: &Members) {
        let Some(device) = self.adding.take() else {
            return;
        };
        let shown = self.let_in.iter().any(|one| one.device == device.id);
        if !shown && members.list().device(&device.id).is_some() {
            self.notice = Some(format!(
                "{} was added to your devices. You approved it earlier. If you don’t want it, \
                 remove it from the list.",
                one_line(&device.name)
            ));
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
            Said::Alerts { phones } => line.phones = Some(phones),
            Said::Assistants { assistants } => {
                if assistants.len() <= 10
                    && let Some(cloud) = &self.cloud
                {
                    line.cloud_news(cloud, CloudNews::Status(assistants));
                }
            }
            Said::AssistantSaid {
                assistant,
                n,
                task,
                what,
            } => {
                use globe_connect::assistant::{self, Said};
                if !assistant::valid_id(&assistant) {
                    return None;
                }
                let task = if task.len() <= 64 {
                    task
                } else {
                    String::new()
                };
                let what = serde_json::from_value::<Said>(what)
                    .ok()
                    .filter(|said| match said {
                        Said::Posted { text } | Said::Report { text, .. } => {
                            text.len() <= 16 * 1024
                        }
                        Said::Unknown => false,
                    });
                if let Some(cloud) = &self.cloud {
                    line.cloud_news(
                        cloud,
                        CloudNews::Said {
                            assistant,
                            n,
                            task,
                            what,
                        },
                    );
                }
            }
            Said::Done { id, code, until } => {
                if let Some((_, _, request)) = line.cloud.take_if(|(sent, _, _)| *sent == id) {
                    let _ = request.reply.send(Ok(CloudDone { code, until }));
                }
                if let Some((_, alert)) = line.alerting.take_if(|(sent, _)| *sent == id) {
                    self.alerted(line, &alert, None);
                }
                if line.deleting == Some(id) {
                    self.forget();
                    return Some(Ended::Next(Next::Rest));
                }
                // The relay sends an entry to everybody but the one that made it.
                if let Some(sent) = line.sent.take_if(|sent| sent.id == id) {
                    if line.to_sign.front() == Some(&sent.change) {
                        line.to_sign.pop_front();
                    }
                    if let Change::Add(device) = &sent.change {
                        let requests = line.requests().into_iter();
                        // Without a code nobody approved it on this connection,
                        // and there is nothing left to compare.
                        let seen = |one: &Request| one.device == device.id && one.code.is_some();
                        for mut request in requests.filter(seen) {
                            line.approver.ended(request.join);
                            request.approved = true;
                            self.let_in.push(request);
                        }
                    }
                    return merge(members, &values(&[sent.entry]));
                }
            }
            Said::Error { id: Some(id), code } => {
                if let Some((_, _, request)) = line.cloud.take_if(|(sent, _, _)| *sent == id) {
                    let _ = request.reply.send(Err(code.clone()));
                }
                if let Some((_, alert)) = line.alerting.take_if(|(sent, _)| *sent == id) {
                    self.alerted(line, &alert, Some(&code));
                }
                if line.deleting.take_if(|deleting| *deleting == id).is_some() {
                    self.notice =
                        Some("Globe Connect didn’t delete the account. Try again.".into());
                }
                if let Some(sent) = line.sent.take_if(|sent| sent.id == id) {
                    // Another device was first. Its entry is here by now, and
                    // the change is signed anew after it. The relay's word
                    // alone is no reason to try again.
                    let moved = members.list().entries().len() > sent.place;
                    if code != "conflict" || !moved {
                        self.hold(members, line, Some(sent.change));
                    }
                }
            }
            _ => {}
        }
        None
    }

    /// There is no entry for what is wanted next.
    fn unsigned(&mut self, members: &Members, line: &mut Line, why: Unsigned) {
        let (Unsigned::Problem(problem), Some(Change::Add(device))) = (why, line.to_sign.front())
        else {
            self.hold(members, line, None);
            if why == Unsigned::Unsaved && self.notice.as_deref() == Some(NOT_REMOVED) {
                // That it can't be saved is said in its place.
                self.notice = None;
            }
            return;
        };
        let device = device.clone();
        line.to_sign.pop_front();
        line.unapprove(&device);
        let why = match problem {
            Problem::TooManyDevices => {
                "You have 32 devices, which is the most there can be. Remove one first."
            }
            Problem::TooManyEntries => {
                "This account has seen too many devices come and go. To add another one, delete \
                 the account and sign in again on each device."
            }
            _ => NOT_ADDED,
        };
        self.notice = Some(why.into());
    }

    /// Nothing can be added now. The person may approve again, and a removal
    /// waits for the next connection.
    fn hold(&mut self, members: &Members, line: &mut Line, sent: Option<Change>) {
        line.held = Some(members.list().entries().len());
        let mut why = NOT_REMOVED;
        for change in line.to_sign.split_off(0).into_iter().chain(sent) {
            if let Change::Add(device) = change {
                line.unapprove(&device);
                why = NOT_ADDED;
            }
        }
        if members.adding().is_some() {
            why = NOT_ADDED_YET;
        }
        self.notice = Some(why.into());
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
                "This computer has left, but your other devices don’t know it yet. Remove it on one of them."
                    .into(),
            );
        }
        Next::Rest
    }
}

/// Signs this device's own removal, with those that still wait here. Whoever it
/// let in and was told about as not added goes too: that entry may have to go
/// out first. `None` if the relay did not take it.
async fn goodbye(relay: &Relay, members: &Members) -> Option<()> {
    if members.stopped() == Some(Stopped::Forked) {
        return None;
    }
    let mut control = match globe_connect::connect(relay, members).await {
        // Somebody else has removed it.
        Err(Refused::NotListed) => return Some(()),
        connected => connected.ok()?,
    };
    let since = members.list().entries().len();
    let going = [vec![members.id().into()], members.removing()].concat();
    let mut last: Option<Sent> = None;
    loop {
        let sent = |id| last.as_ref().filter(|sent| sent.id == id);
        match control.next().await? {
            Said::List { entries, .. } => {
                members.merge(&entries).ok()?;
            }
            Said::Entry { entry } => {
                members.merge(&[entry]).ok()?;
                continue;
            }
            Said::Done { id, .. } => {
                let Some(sent) = sent(id) else { continue };
                members
                    .merge(&values(std::slice::from_ref(&sent.entry)))
                    .ok()?;
            }
            Said::Error { id: Some(id), code } => {
                let Some(sent) = sent(id) else { continue };
                let moved = members.list().entries().len() > sent.place;
                if code != "conflict" || !moved {
                    return None;
                }
            }
            _ => continue,
        }
        if !members.is_listed() {
            return Some(());
        }
        let list = members.list();
        let place = list.entries().len();
        let remove = Change::Remove(list.going_with(&going, since));
        let (entry, change) = members.next_entry(Some(&remove), now()).ok()??;
        let id = last.map_or(1, |sent| sent.id + 1);
        control.send(&ToRelay::Append {
            id,
            entry: entry.clone(),
        });
        last = Some(Sent {
            id,
            entry,
            change,
            place,
        });
    }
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
