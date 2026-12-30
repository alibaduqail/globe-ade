//! The host's cloud connections and the sequence numbers it reserves for board
//! entries. The boards own the task data. This file contains no credentials.

use super::{Keeper, Path, PathBuf};
use crate::connect::cloud::{CloudLink, Done, News, Request};
use globe_connect::{
    assistant::{self, Removed, Report, Said, State, What, Writer},
    relay::{Message, Relay, now},
};
use globe_core::policy::{self, Capability};
use globe_engine::{
    board::{Board, By, CloudAsk, CloudStatus, CloudStep, Fact, Maker, TaskId, TaskState, Told},
    saved_file,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    sync::{Arc, atomic::Ordering, mpsc},
    time::{Duration, Instant},
};

const FILE: &str = "assistants.json";
const MAX_NUMBER: u64 = (1 << 53) - 1;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    seats: BTreeMap<String, Seat>,
    /// After a clear, a task number can name a different assignment. Older
    /// boards use the space ID itself until the first time they are cleared.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    aliases: BTreeMap<String, String>,
    /// This counter only rises, including after an acknowledged request.
    last: u64,
    pending: Option<Pending>,
}

impl Saved {
    fn read(folder: &Path) -> io::Result<Self> {
        const LIMIT: u64 = 8 << 20;
        let file = super::profile_file(folder, FILE, LIMIT, 0o077)?;
        Ok(serde_json::from_reader(io::BufReader::new(file))?)
    }

    fn valid(&self) -> bool {
        let mut aliases = std::collections::HashSet::new();
        self.last <= MAX_NUMBER
            && self.seats.len() <= 10
            && self.seats.iter().all(|(id, seat)| {
                assistant::valid_id(id) && !seat.device.is_empty() && seat.heard <= MAX_NUMBER
            })
            && self.aliases.iter().all(|(space, route)| {
                uuid::Uuid::try_parse(space).is_ok()
                    && uuid::Uuid::try_parse(route).is_ok()
                    && !self.aliases.contains_key(route)
                    && aliases.insert(route)
            })
            && self.pending.as_ref().is_none_or(|pending| {
                pending.number > 0
                    && pending.number == self.last
                    && pending.entry > 0
                    && uuid::Uuid::try_parse(&pending.space).is_ok()
                    && self
                        .seats
                        .get(&pending.assistant)
                        .is_some_and(|seat| !seat.removing)
            })
    }

    fn route<'a>(&'a self, space: &'a str) -> &'a str {
        self.aliases.get(space).map_or(space, String::as_str)
    }

    fn space<'a>(&'a self, route: &'a str) -> Option<&'a str> {
        if self.aliases.contains_key(route) {
            return None;
        }
        Some(
            self.aliases
                .iter()
                .find_map(|(space, current)| (current == route).then_some(space.as_str()))
                .unwrap_or(route),
        )
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Seat {
    maker: Maker,
    device: String,
    heard: u64,
    removing: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    space: String,
    entry: u64,
    number: u64,
    assistant: String,
}

enum Action {
    Register(String),
    Remove(String),
    Code(String),
    Wake(String, Option<String>, Option<String>),
    Say(Pending),
    Heard(String, u64),
}

pub(super) struct Cloud {
    link: Arc<CloudLink>,
    folder: PathBuf,
    saved: Option<Saved>,
    address: Option<String>,
    device: Option<String>,
    offline_since: Instant,
    status: BTreeMap<String, CloudStatus>,
    /// A successful registration is not evidence that a routine is disabled.
    /// Wait for the relay's status before relying on that under machine policy.
    registered: BTreeMap<String, Option<assistant::Status>>,
    asked: VecDeque<Action>,
    incoming: VecDeque<News>,
    heard: BTreeMap<String, u64>,
    sent: Option<(Action, mpsc::Receiver<Result<Done, String>>)>,
    retry: BTreeMap<(String, u64), Instant>,
    idle_until: Option<Instant>,
    shown: BTreeMap<String, Told>,
}

fn permitted() -> Result<(), String> {
    let policy = policy::current();
    policy.require(Capability::Connect)?;
    policy.require(Capability::McpGateway)?;
    policy.api_generator()
}

impl Cloud {
    pub fn open(folder: &Path, link: Arc<CloudLink>) -> Self {
        let saved = match Saved::read(folder) {
            Ok(saved) => saved.valid().then_some(saved),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Saved::default()),
            Err(_) => None,
        };
        Self {
            link,
            folder: folder.into(),
            saved,
            address: Relay::of_this_build().map(|relay| relay.mcp_address()),
            device: None,
            offline_since: Instant::now(),
            status: BTreeMap::new(),
            registered: BTreeMap::new(),
            asked: VecDeque::new(),
            incoming: VecDeque::new(),
            heard: BTreeMap::new(),
            sent: None,
            retry: BTreeMap::new(),
            idle_until: None,
            shown: BTreeMap::new(),
        }
    }

    fn save(&mut self, edit: impl FnOnce(&mut Saved)) -> Result<(), String> {
        let mut saved = self
            .saved
            .clone()
            .ok_or("Globe couldn’t read its cloud assistants.")?;
        edit(&mut saved);
        let file = saved_file::prepare(&self.folder, |file| {
            serde_json::to_writer(file, &saved).map_err(io::Error::other)
        })
        .and_then(|file| {
            file.as_file().sync_all()?;
            file.persist(self.folder.join(FILE))?;
            Ok(())
        });
        file.map_err(|_| "Globe couldn’t save its cloud assistants.")?;
        self.saved = Some(saved);
        Ok(())
    }

    pub(super) fn clear(&mut self, space: &str) -> Result<(), String> {
        if self
            .saved
            .as_ref()
            .and_then(|s| s.pending.as_ref())
            .is_some_and(|p| p.space == space)
            || matches!(&self.sent, Some((Action::Say(pending), _)) if pending.space == space)
        {
            return Err("Wait for Globe Connect to confirm the last board update.".into());
        }
        self.save(|saved| {
            saved
                .aliases
                .insert(space.into(), uuid::Uuid::new_v4().to_string());
        })?;
        self.retry.retain(|(board, _), _| board != space);
        Ok(())
    }

    pub(super) fn check(&self) -> Result<(), String> {
        permitted()?;
        self.saved.as_ref().map(|_| ()).ok_or_else(|| {
            "Globe couldn’t read its cloud assistants. The file is unchanged.".into()
        })
    }

    pub(super) fn delayed(&self) -> bool {
        self.device.is_none() && self.offline_since.elapsed() >= Duration::from_secs(60)
    }

    pub(super) fn has(&self, id: &str, maker: Maker) -> bool {
        self.saved
            .as_ref()
            .and_then(|saved| saved.seats.get(id))
            .is_some_and(|seat| !seat.removing && seat.maker == maker)
    }

    fn problem(&mut self, id: &str, problem: &str) {
        self.status.entry(id.into()).or_default().problem = Some(problem.into());
    }

    pub(super) fn show_again(&mut self, space: &str) {
        self.shown.remove(space);
    }

    pub fn ask(&mut self, space: &str, ask: CloudAsk) -> Result<(), String> {
        // Restrictions on new links and tasks must not prevent revocation.
        if !matches!(
            &ask,
            CloudAsk::Remove { .. }
                | CloudAsk::Wake {
                    url: None,
                    key: None,
                    ..
                }
        ) {
            self.check()?;
        }
        if matches!(&ask, CloudAsk::Wake { url: Some(_), .. }) {
            policy::current().require(Capability::WebhookTasks)?;
        }
        self.show_again(space);
        let action = match ask {
            CloudAsk::List => return Ok(()),
            CloudAsk::Add { assistant, maker } => {
                if !assistant::valid_id(&assistant) {
                    return Err("Globe couldn’t make an assistant id.".into());
                }
                let Some(device) = self.device.clone() else {
                    return Err(
                        "Turn on Globe Connect in Settings before adding an assistant.".into(),
                    );
                };
                let saved = self
                    .saved
                    .as_ref()
                    .ok_or("Globe couldn’t read its cloud assistants.")?;
                if saved.seats.contains_key(&assistant) {
                    return Err("That assistant already exists.".into());
                }
                if saved.seats.len() >= 10 {
                    return Err("This computer has ten cloud assistants.".into());
                }
                self.save(|saved| {
                    saved.seats.insert(
                        assistant.clone(),
                        Seat {
                            maker,
                            device,
                            heard: 0,
                            removing: false,
                        },
                    );
                })?;
                return Ok(());
            }
            CloudAsk::Remove { assistant } => {
                self.save(|saved| {
                    if let Some(seat) = saved.seats.get_mut(&assistant) {
                        seat.removing = true;
                    }
                    if saved
                        .pending
                        .as_ref()
                        .is_some_and(|pending| pending.assistant == assistant)
                    {
                        saved.pending = None;
                    }
                })?;
                self.asked.retain(|action| !matches!(action, Action::Code(id) | Action::Wake(id, ..) if *id == assistant));
                self.status.remove(&assistant);
                return Ok(());
            }
            CloudAsk::Code { assistant } => Action::Code(assistant),
            CloudAsk::Wake {
                assistant,
                url,
                key,
            } => {
                let valid = match (&url, &key) {
                    (None, None) => true,
                    (Some(url), Some(key)) => {
                        url.len() <= 2048
                            && url.starts_with("https://")
                            && (1..=512).contains(&key.len())
                            && key.bytes().all(|byte| (33..=126).contains(&byte))
                    }
                    _ => false,
                };
                if !valid || !self.has(&assistant, Maker::Grok) {
                    return Err("Enter the HTTPS URL and key of a Grok Bot routine.".into());
                }
                Action::Wake(assistant, url, key)
            }
        };
        let id = match &action {
            Action::Code(id) | Action::Wake(id, ..) => id,
            _ => return Ok(()),
        };
        if !self.ready_on(id) {
            return Err("Globe Connect is away. Try again when it is connected.".into());
        }
        if self.asked.len() >= 10 {
            return Err("Globe is still waiting for the relay. Try again in a moment.".into());
        }
        self.status.entry(id.clone()).or_default().problem = None;
        self.asked.push_back(action);
        Ok(())
    }

    fn news(&mut self, news: News) {
        match news {
            News::Status(list) => {
                self.registered.clear();
                for status in list {
                    if self
                        .saved
                        .as_ref()
                        .is_some_and(|saved| saved.seats.contains_key(&status.assistant))
                    {
                        let shown = self.status.entry(status.assistant.clone()).or_default();
                        shown.looked = status
                            .looked
                            .filter(|at| *at <= now().saturating_add(60_000));
                        if status.linked && !shown.linked {
                            shown.code = None;
                        }
                        shown.linked = status.linked;
                        self.registered
                            .insert(status.assistant.clone(), Some(status));
                    }
                }
            }
            news => self.incoming.push_back(news),
        }
    }

    fn ready_on(&self, id: &str) -> bool {
        self.saved
            .as_ref()
            .and_then(|saved| saved.seats.get(id))
            .is_some_and(|seat| !seat.removing && Some(&seat.device) == self.device.as_ref())
    }

    fn may_deliver(&self, id: &str) -> bool {
        self.ready_on(id)
            && (policy::current().allows(Capability::WebhookTasks)
                || !self.has(id, Maker::Grok)
                || matches!(self.registered.get(id), Some(Some(status)) if !status.wakes))
    }

    fn begin(&mut self, action: Action, message: Message) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let (reply, received) = mpsc::sync_channel(1);
        if self
            .link
            .requests
            .try_send(Request {
                device,
                message,
                reply,
            })
            .is_ok()
        {
            self.sent = Some((action, received));
        }
    }

    fn next_setup(&mut self, enabled: bool) -> bool {
        let Some(saved) = &self.saved else {
            return false;
        };
        if let Some(id) = saved.seats.iter().find_map(|(id, seat)| {
            (seat.removing && Some(&seat.device) == self.device.as_ref()).then(|| id.clone())
        }) {
            self.begin(
                Action::Remove(id.clone()),
                Message::AssistantRemove {
                    id: 0,
                    assistant: id,
                },
            );
        } else if enabled
            && let Some((id, seat)) = saved.seats.iter().find(|(id, seat)| {
                Some(&seat.device) == self.device.as_ref() && !self.registered.contains_key(*id)
            })
        {
            let assistant = id.clone();
            let maker = seat.maker.word().into();
            self.begin(
                Action::Register(assistant.clone()),
                Message::AssistantAdd {
                    id: 0,
                    assistant,
                    maker,
                },
            );
        } else if let Some(action) = self.asked.pop_front() {
            let message = match &action {
                Action::Code(assistant) => Message::AssistantCode {
                    id: 0,
                    assistant: assistant.clone(),
                },
                Action::Wake(assistant, url, key) => Message::AssistantWake {
                    id: 0,
                    assistant: assistant.clone(),
                    url: url.clone(),
                    key: key.clone(),
                },
                _ => return false,
            };
            self.begin(action, message);
        } else {
            return false;
        }
        true
    }

    fn status(&self) -> Vec<CloudStatus> {
        let Some(saved) = &self.saved else {
            return Vec::new();
        };
        saved
            .seats
            .iter()
            .map(|(id, seat)| {
                let mut status = self.status.get(id).cloned().unwrap_or_default();
                status.assistant = id.clone();
                status.maker = Some(seat.maker);
                status.removing = seat.removing;
                if self
                    .device
                    .as_ref()
                    .is_some_and(|device| device != &seat.device)
                {
                    status.problem =
                        Some("This assistant belongs to a different Globe Connect device.".into());
                }
                if let Some(Some(known)) = self.registered.get(id) {
                    status.linked = known.linked;
                    status.looked = known
                        .looked
                        .filter(|at| *at <= now().saturating_add(60_000));
                    status.wakes = known.wakes;
                    if known.wakes && !policy::current().allows(Capability::WebhookTasks) {
                        status.problem = Some("Your organization disabled webhook tasks. Turn off this routine to receive assignments.".into());
                    }
                    if status.linked {
                        status.code = None;
                    }
                }
                status.code = status.code.filter(|(_, until)| *until > now());
                status
            })
            .collect()
    }
}

impl Keeper {
    pub(super) fn cloud(&mut self) {
        let enabled = self.cloud.check().is_ok();
        if !policy::current().allows(Capability::Connect) || self.cloud.saved.is_none() {
            for _ in 0..64 {
                if self.cloud.link.heard.try_recv().is_err() {
                    break;
                }
            }
            return;
        }
        let device = self.cloud.link.device();
        let connected = device.is_some();
        if device != self.cloud.device {
            self.cloud.device = device;
            if !connected {
                self.cloud.offline_since = Instant::now();
            }
            self.cloud.registered.clear();
            // Codes and routine credentials belong to a single connection.
            // Durable board deliveries already have a reserved retry number.
            self.cloud.status.clear();
            self.cloud.sent = None;
            self.cloud.asked.clear();
            self.cloud.incoming.clear();
            self.cloud.heard.clear();
        }
        for _ in self.cloud.incoming.len()..64 {
            let Ok(news) = self.cloud.link.heard.try_recv() else {
                break;
            };
            if enabled || matches!(news, News::Status(_)) {
                self.cloud.news(news);
            }
        }
        self.cloud_receive();
        if enabled {
            self.cloud_incoming();
        }
        if self.cloud.sent.is_none() && connected && !self.front.draining.load(Ordering::SeqCst) {
            self.cloud_send(enabled);
        }
        self.cloud
            .shown
            .retain(|space, _| self.open.contains_key(space));
        let assistants = self.cloud.status();
        for space in self.open.keys() {
            let told = Told::Cloud {
                space: space.clone(),
                assistants: assistants.clone(),
                address: self.cloud.address.clone(),
                online: connected,
            };
            if self.cloud.shown.get(space) != Some(&told) {
                self.cloud.shown.insert(space.clone(), told.clone());
                self.tell(told);
            }
        }
    }

    fn cloud_incoming(&mut self) {
        let count = self.cloud.incoming.len();
        for _ in 0..count {
            let Some(news) = self.cloud.incoming.pop_front() else {
                break;
            };
            let News::Said {
                assistant,
                n,
                task,
                what,
            } = &news
            else {
                continue;
            };
            if !self.cloud.ready_on(assistant) || !(1..=MAX_NUMBER).contains(n) {
                continue;
            }
            let Some(last) = self
                .cloud
                .saved
                .as_ref()
                .and_then(|saved| saved.seats.get(assistant))
                .map(|seat| seat.heard)
            else {
                continue;
            };
            if *n <= last {
                self.cloud.heard.insert(assistant.clone(), last);
                continue;
            }
            if *n != last + 1 {
                self.cloud.incoming.push_back(news);
                continue;
            }
            let target = task.rsplit_once('-').and_then(|(space, number)| {
                let number = number.parse::<u64>().ok()?;
                let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
                (!space.is_empty()
                    && space.chars().all(plain)
                    && *task == format!("{space}-{number}"))
                .then_some((self.cloud.saved.as_ref()?.space(space)?, TaskId(number)))
            });
            let heard = match (target, what) {
                (Some((space, task)), Some(what)) => {
                    let apply = |board: &mut Board| match what {
                        Said::Posted { text } => board.cloud_said(assistant, task, *n, None, text),
                        Said::Report {
                            state: Report::Ready,
                            text,
                        } => board.cloud_said(assistant, task, *n, Some(TaskState::Ready), text),
                        Said::Report {
                            state: Report::Blocked,
                            text,
                        } => board.cloud_said(assistant, task, *n, Some(TaskState::Blocked), text),
                        _ => true,
                    };
                    match self.open.get_mut(space) {
                        Some(open) => open.board.unreadable() == 0 && apply(&mut open.board),
                        // A board cannot receive an assignment before the owner
                        // selects a team. Let the relay retry while it opens.
                        None => {
                            !self.open.is_empty()
                                && !self.engine.spaces().iter().any(|known| known.id() == space)
                        }
                    }
                }
                _ => true,
            };
            if heard
                && self
                    .cloud
                    .save(|saved| {
                        if let Some(seat) = saved.seats.get_mut(assistant) {
                            seat.heard = *n;
                        }
                    })
                    .is_ok()
            {
                self.cloud
                    .heard
                    .entry(assistant.clone())
                    .and_modify(|known| *known = (*known).max(*n))
                    .or_insert(*n);
            } else {
                self.cloud.incoming.push_back(news);
            }
        }
    }

    fn cloud_receive(&mut self) {
        let Some((_, received)) = &self.cloud.sent else {
            return;
        };
        let answer = match received.try_recv() {
            Ok(answer) => Some(answer),
            Err(mpsc::TryRecvError::Disconnected) => None,
            Err(mpsc::TryRecvError::Empty) => return,
        };
        let Some((action, _)) = self.cloud.sent.take() else {
            return;
        };
        match action {
            Action::Say(pending) => {
                let close = answer.as_ref().is_some_and(|answer| {
                    answer.is_ok()
                        || matches!(answer, Err(code) if code == "not_found" || code == "invalid")
                });
                if close {
                    let carry =
                        |board: &mut Board| board.cloud_carried(pending.entry, pending.number);
                    let saved = match self.open.get_mut(&pending.space) {
                        Some(open) => carry(&mut open.board).is_ok(),
                        None => Board::open(&self.folder, &pending.space)
                            .is_ok_and(|mut board| carry(&mut board).is_ok()),
                    };
                    if !saved {
                        return;
                    }
                } else {
                    self.cloud.retry.insert(
                        (pending.space.clone(), pending.entry),
                        Instant::now() + Duration::from_secs(5),
                    );
                }
                // With no answer the same reserved number must be retried.
                // An explicit refusal leaves other assistants free to work.
                if answer.is_some() {
                    let _ = self.cloud.save(|saved| {
                        if saved.pending.as_ref() == Some(&pending) {
                            saved.pending = None;
                        }
                    });
                }
            }
            Action::Register(assistant) => match answer {
                Some(Ok(_)) => {
                    self.cloud.registered.entry(assistant).or_insert(None);
                }
                _ => {
                    self.cloud.problem(
                        &assistant,
                        "Globe Connect could not add this assistant. It will try again.",
                    );
                    self.cloud.idle_until = Some(Instant::now() + Duration::from_secs(5));
                }
            },
            Action::Remove(assistant) => {
                if matches!(answer, Some(Ok(_))) {
                    let _ = self.cloud.save(|saved| {
                        saved.seats.remove(&assistant);
                    });
                    self.cloud.registered.remove(&assistant);
                    self.cloud.status.remove(&assistant);
                } else {
                    self.cloud.idle_until = Some(Instant::now() + Duration::from_secs(5));
                }
            }
            Action::Code(assistant) => {
                if let Some(Ok(Done {
                    code: Some(code),
                    until: Some(until),
                })) = answer
                    && code.len() == 8
                    && code
                        .bytes()
                        .all(|ch| b"ACDEFHJKMNPQRTUWXY34679".contains(&ch))
                    && (now()..=now().saturating_add(660_000)).contains(&until)
                {
                    self.cloud.status.entry(assistant).or_default().code = Some((code, until));
                } else {
                    self.cloud.problem(
                        &assistant,
                        "Globe Connect could not make a code. Try again.",
                    );
                }
            }
            Action::Wake(assistant, ..) => {
                if !matches!(answer, Some(Ok(_))) {
                    self.cloud.problem(
                        &assistant,
                        "The relay didn’t accept the routine URL and key.",
                    );
                }
            }
            Action::Heard(assistant, n) => {
                if matches!(answer, Some(Ok(_))) && self.cloud.heard.get(&assistant) == Some(&n) {
                    self.cloud.heard.remove(&assistant);
                }
            }
        }
    }

    fn cloud_send(&mut self, enabled: bool) {
        if let Some((assistant, n)) = self
            .cloud
            .heard
            .iter()
            .next()
            .map(|(id, n)| (id.clone(), *n))
        {
            self.cloud.begin(
                Action::Heard(assistant.clone(), n),
                Message::AssistantHeard {
                    id: 0,
                    assistant,
                    n,
                },
            );
            return;
        }
        if self.cloud.idle_until.is_some_and(|at| at > Instant::now())
            || self.cloud.next_setup(enabled)
            || !enabled
        {
            return;
        }
        let Some(saved) = &self.cloud.saved else {
            return;
        };
        let pending = saved.pending.clone();
        let last = saved.last;
        let now = Instant::now();
        self.cloud.retry.retain(|_, until| *until > now);
        let step = if let Some(pending) = &pending {
            if self
                .cloud
                .retry
                .contains_key(&(pending.space.clone(), pending.entry))
            {
                return;
            }
            let Some(open) = self.open.get(&pending.space) else {
                // The numbers go out in order, so this one holds up every space.
                // It waits for a board that is about to open, and for no other.
                let spaces = self.engine.spaces();
                let known = spaces.iter().any(|space| space.id() == pending.space);
                if !self.open.is_empty()
                    && (!known || Board::open(&self.folder, &pending.space).is_err())
                {
                    let _ = self.cloud.save(|saved| saved.pending = None);
                }
                return;
            };
            if open.board.state().paused || open.board.unreadable() > 0 {
                return;
            }
            let step = open
                .board
                .cloud_steps()
                .find(|step| step.entry == pending.entry && step.assistant == pending.assistant)
                .cloned();
            match step {
                Some(step) => Some((pending.space.clone(), step)),
                None => {
                    let _ = self.cloud.save(|saved| saved.pending = None);
                    return;
                }
            }
        } else {
            self.open.iter().find_map(|(space, open)| {
                if open.board.state().paused || open.board.unreadable() > 0 {
                    return None;
                }
                let mut older = std::collections::HashSet::new();
                open.board
                    .cloud_steps()
                    .find(|step| {
                        older.insert(step.task)
                            && self.cloud.may_deliver(&step.assistant)
                            && !self.cloud.retry.contains_key(&(space.clone(), step.entry))
                    })
                    .map(|step| (space.clone(), step.clone()))
            })
        };
        let Some((space, step)) = step else { return };
        if !self.cloud.may_deliver(&step.assistant) {
            return;
        }
        let Some(open) = self.open.get_mut(&space) else {
            return;
        };
        let project = open
            .project
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Project");
        let number = pending
            .as_ref()
            .map_or(last.saturating_add(1), |pending| pending.number);
        if number > MAX_NUMBER {
            return;
        }
        let Some(what) = payload(&step, project, &open.board) else {
            // A locally skipped post has no relay sequence. If we reserved
            // one earlier, the relay may already have seen that post.
            let sequence = pending.as_ref().map_or(0, |pending| pending.number);
            let _ = open.board.cloud_carried(step.entry, sequence);
            return;
        };
        let task = format!("{}-{}", saved.route(&space), step.task);
        let assistant = step.assistant;
        let pending = Pending {
            space,
            entry: step.entry,
            number,
            assistant: assistant.clone(),
        };
        if self
            .cloud
            .saved
            .as_ref()
            .and_then(|saved| saved.pending.as_ref())
            != Some(&pending)
            && self
                .cloud
                .save(|saved| {
                    saved.last = number;
                    saved.pending = Some(pending.clone());
                })
                .is_err()
        {
            return;
        }
        self.cloud.begin(
            Action::Say(pending),
            Message::AssistantSay {
                id: 0,
                assistant,
                seq: number,
                task,
                what,
            },
        );
    }
}

fn payload(step: &CloudStep, project: &str, board: &globe_engine::board::Board) -> Option<What> {
    match &step.fact {
        Fact::Assigned { title, text, .. } if board.state().tasks.get(&step.task)?.state.open() => {
            Some(What::Assigned {
                project: project.chars().take(120).collect(),
                title: title.clone(),
                text: text.clone(),
            })
        }
        Fact::Posted { text, .. } => {
            let post = board.state().posts.get(&step.entry)?;
            if post.removed || !board.state().tasks.get(&step.task)?.state.open() {
                return None;
            }
            let author = post.by;
            let (by, from) = match author {
                By::Main => ("Main", Writer::Main),
                By::User => ("User", Writer::User),
                _ => return None,
            };
            Some(What::Posted {
                by: by.into(),
                from,
                text: text.clone(),
            })
        }
        Fact::Moved { to, text, .. } => {
            let (state, text) = match to {
                TaskState::Done => (State::Done, None),
                TaskState::Dropped => (State::Dropped, None),
                TaskState::Assigned => (State::SentBack, Some(text.clone())),
                _ => return None,
            };
            Some(What::State { state, text })
        }
        Fact::Removed { post } => {
            let state = board.state();
            let post = if let Some(seq) = state.cloud_sequence(*post) {
                Removed::Sent { seq }
            } else {
                Removed::Received {
                    n: state.cloud_reply(*post)?,
                }
            };
            Some(What::Removed { post })
        }
        _ => None,
    }
}
