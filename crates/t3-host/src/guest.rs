//! A suggestion link gives one guest the plain guest reads plus a queue of text
//! for one thread. Nothing a guest writes reaches an agent until the desktop
//! owner reviews it and sends it through the engine's supervised path.
use crate::{Fault, Shared, auth::Expiry, projection};
use async_channel::{Receiver, Sender};
use async_io::Timer;
use futures_lite::{FutureExt, Stream, stream};
use globe_engine::{
    engine::{Accepted, Rejection, Space, SupervisedAction, SupervisedId},
    models::{Catalog, Model},
    thread::{Thread, questions::running},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use uuid::Uuid;

const MAX_TEXT: usize = 16 * 1024;
const MAX_PENDING: usize = 8;
const PER_GUEST: usize = 3;
const KEPT: usize = 16;
// A session lasts 15 minutes. Remember up to 16 KiB of client IDs after
// their full receipts leave the history so a lost reply cannot queue twice.
const PROPOSALS_PER_SESSION: usize = 256;
const MAX_GUESTS: usize = 32;
const MAX_WATCHERS: usize = 64;
const OPENING: Duration = Duration::from_secs(2);
const DELIVERY: Duration = Duration::from_secs(50);

#[derive(Clone, Copy)]
pub(crate) enum Call {
    Watch,
    Propose,
    Withdraw,
}

/// What the owner approved: one visible, supervised thread on the model it had then.
#[derive(Clone)]
pub(crate) struct Invite {
    thread: String,
    model: Model,
}

// The engine repeats its own supervised checks under the lock that sends.
fn approval(thread: &Thread, space: &Space, catalog: &Catalog) -> Result<Model, Rejection> {
    if !projection::visible(thread, space) || !thread.record().opened() || thread.record().unsent()
    {
        return Err(Rejection::NotFound);
    }
    if !thread.direct_supervised(catalog) {
        return Err(Rejection::SettingsChanged);
    }
    Ok(thread.model(catalog))
}

impl Invite {
    pub(crate) fn check(shared: &Shared, thread: &str) -> io::Result<Self> {
        use io::ErrorKind::*;
        let canonical = Uuid::try_parse(thread).map(|id| id.hyphenated().to_string());
        if canonical.ok().as_deref() != Some(thread) {
            return Err(InvalidInput.into());
        }
        let space = shared.space().ok_or(NotFound)?;
        let handle = shared.engine.thread(thread).ok_or(NotFound)?;
        let opened = handle.opened();
        async_io::block_on(
            async {
                let _ = opened.recv().await;
            }
            .or(async {
                Timer::after(OPENING).await;
            }),
        );
        let catalog = shared.engine.models();
        let model = handle
            .read_open(|current| {
                if !current.record().opened() {
                    return Err(io::Error::new(
                        WouldBlock,
                        "The thread is still loading. Try again in a moment.",
                    ));
                }
                approval(current, &space, &catalog).map_err(|rejection| match rejection {
                    Rejection::SettingsChanged => io::Error::new(
                        PermissionDenied,
                        "Suggestions need a thread on Manual approvals with a built-in provider.",
                    ),
                    _ => NotFound.into(),
                })
            })
            .ok_or(NotFound)??;
        Ok(Self {
            thread: thread.to_owned(),
            model,
        })
    }

    async fn current(&self, shared: &Shared) -> Result<(), Fault> {
        let space = shared.space().ok_or(Fault::Missing)?;
        let handle = shared.engine.thread(&self.thread).ok_or(Fault::Missing)?;
        let _ = handle.opened().recv().await;
        let catalog = shared.engine.models();
        match handle.read_open(|thread| approval(thread, &space, &catalog)) {
            Some(Ok(model)) if model == self.model => Ok(()),
            Some(Ok(_) | Err(Rejection::SettingsChanged)) => Err(Fault::Stale),
            _ => Err(Fault::Missing),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SuggestionState {
    Pending,
    Sending,
    Sent,
    Queued,
    Declined,
    Withdrawn,
    Failed,
    Expired,
    Revoked,
}

impl SuggestionState {
    fn open(self) -> bool {
        matches!(self, Self::Pending | Self::Sending)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Send,
    Decline,
}

/// One suggestion as the desktop owner reviews it. It carries no credential.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    pub id: String,
    pub thread_id: String,
    pub text: String,
    /// Lowercase hex SHA-256 of `text`. `review` sends only the text it names.
    pub digest: String,
    pub guest: String,
    pub created_at: String,
    pub expires_at: String,
    pub state: SuggestionState,
    #[serde(default)]
    pub reason: Option<String>,
}

fn reason(fault: Fault) -> &'static str {
    match fault {
        Fault::Denied => "denied",
        Fault::Invalid => "invalid",
        Fault::Stale => "stale",
        Fault::Busy => "busy",
        Fault::Missing => "missing",
        _ => "unknown",
    }
}

pub(crate) fn failure(fault: Fault, message: &str) -> Value {
    json!({"_tag":"OrbitGuestProposalError","reason":reason(fault),"message":message})
}

fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 {
        return None;
    }
    let mut bytes = [0; 32];
    for (byte, pair) in bytes.iter_mut().zip(text.as_bytes().chunks(2)) {
        let pair = std::str::from_utf8(pair).ok()?;
        if pair.bytes().any(|b| b.is_ascii_uppercase()) {
            return None;
        }
        *byte = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(bytes)
}

fn stamp(at: jiff::Timestamp) -> String {
    format!("{at:.3}")
}

struct Entry {
    id: Uuid,
    client: String,
    guest: Uuid,
    text: String,
    digest: [u8; 32],
    created: jiff::Timestamp,
    decided: Option<jiff::Timestamp>,
    state: SuggestionState,
    reason: Option<&'static str>,
}

impl Entry {
    fn receipt(&self) -> Value {
        json!({
            "proposalId":self.client, "text":self.text, "state":self.state,
            "createdAt":stamp(self.created), "decidedAt":self.decided.map(stamp),
            "reason":self.reason,
        })
    }

    fn decide(&mut self, state: SuggestionState, reason: Option<&'static str>) {
        self.state = state;
        self.reason = reason;
        self.decided = Some(jiff::Timestamp::now());
    }
}

struct Guest {
    session: Uuid,
    invite: Invite,
    expiry: Expiry,
    ended: Option<SuggestionState>,
    seen: HashSet<String>,
}

#[derive(Default)]
struct Book {
    guests: Vec<Guest>,
    // Oldest first.
    entries: Vec<Entry>,
    watchers: Vec<Sender<()>>,
    closed: bool,
}

impl Book {
    fn sweep(&mut self) {
        let expired: Vec<Uuid> = self
            .guests
            .iter()
            .filter(|guest| guest.ended.is_none() && !guest.expiry.live())
            .map(|guest| guest.session)
            .collect();
        for session in expired {
            self.end(session, SuggestionState::Expired);
        }
    }

    // A suggestion already handed to the engine keeps its send and its outcome.
    fn end(&mut self, session: Uuid, state: SuggestionState) {
        let Some(guest) = self
            .guests
            .iter_mut()
            .find(|guest| guest.session == session && guest.ended.is_none())
        else {
            return;
        };
        guest.ended = Some(state);
        for entry in &mut self.entries {
            if entry.guest == session && entry.state == SuggestionState::Pending {
                entry.decide(state, None);
            }
        }
        self.notify();
    }

    fn notify(&mut self) {
        self.watchers.retain(|watcher| !watcher.is_closed());
        for watcher in &self.watchers {
            let _ = watcher.try_send(());
        }
    }

    fn live(&self, session: Uuid) -> Option<&Guest> {
        self.guests
            .iter()
            .find(|guest| guest.session == session && guest.ended.is_none())
    }

    fn trim(&mut self, session: Uuid) {
        let finished: Vec<Uuid> = self
            .entries
            .iter()
            .filter(|entry| entry.guest == session && !entry.state.open())
            .map(|entry| entry.id)
            .collect();
        if let Some(extra) = finished.len().checked_sub(KEPT).filter(|n| *n > 0) {
            let dropped = &finished[..extra];
            self.entries.retain(|entry| !dropped.contains(&entry.id));
        }
    }
}

/// The listener's suggestions. Revoking, expiring or closing ends a guest's
/// pending suggestions. Lock order: credentials, then this board.
#[derive(Default)]
pub(crate) struct Board(Mutex<Book>);

/// An approved send. Only [`Board::review`] creates one.
pub(crate) struct Approved {
    id: Uuid,
    thread: String,
    model: Model,
    text: String,
    digest: [u8; 32],
}

impl Approved {
    pub(crate) fn id(&self) -> Uuid {
        self.id
    }
}

impl Board {
    fn book(&self) -> MutexGuard<'_, Book> {
        let mut book = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        book.sweep();
        book
    }

    pub(crate) fn admit(&self, session: Uuid, invite: Invite, expiry: Expiry) {
        let mut book = self.book();
        if book.closed {
            return;
        }
        if book.guests.len() >= MAX_GUESTS {
            let ended: Vec<Uuid> = book
                .guests
                .iter()
                .filter(|guest| guest.ended.is_some())
                .map(|guest| guest.session)
                .collect();
            book.guests.retain(|guest| guest.ended.is_none());
            book.entries.retain(|entry| {
                !ended.contains(&entry.guest) || entry.state == SuggestionState::Sending
            });
        }
        book.guests.push(Guest {
            session,
            invite,
            expiry,
            ended: None,
            seen: HashSet::new(),
        });
    }

    pub(crate) fn end(&self, session: Uuid) {
        self.book().end(session, SuggestionState::Revoked);
    }

    pub(crate) fn close(&self) {
        let mut book = self.book();
        book.closed = true;
        let live: Vec<Uuid> = book
            .guests
            .iter()
            .filter(|guest| guest.ended.is_none())
            .map(|guest| guest.session)
            .collect();
        for session in live {
            book.end(session, SuggestionState::Revoked);
        }
        // Each stream reads its final snapshot, then sees the closed channel.
        book.watchers.clear();
    }

    pub(crate) fn proposer(self: &Arc<Self>, session: Uuid) -> Option<Proposer> {
        let book = self.book();
        book.guests
            .iter()
            .any(|guest| guest.session == session)
            .then(|| Proposer {
                session,
                board: self.clone(),
            })
    }

    fn watch(&self) -> Option<Receiver<()>> {
        let mut book = self.book();
        book.watchers.retain(|watcher| !watcher.is_closed());
        if book.closed || book.watchers.len() >= MAX_WATCHERS {
            return None;
        }
        let (sender, receiver) = async_channel::bounded(1);
        book.watchers.push(sender);
        Some(receiver)
    }

    fn snapshot(&self, session: Uuid) -> Option<Value> {
        let book = self.book();
        let guest = book.guests.iter().find(|guest| guest.session == session)?;
        let proposals: Vec<Value> = book
            .entries
            .iter()
            .rev()
            .filter(|entry| entry.guest == session)
            .map(Entry::receipt)
            .collect();
        Some(json!({
            "threadId":guest.invite.thread, "expiresAt":stamp(guest.expiry.at),
            "active":guest.ended.is_none() && !book.closed,
            "limits":{"pending":PER_GUEST, "textBytes":MAX_TEXT},
            "proposals":proposals,
        }))
    }

    pub(crate) fn list(&self) -> Vec<Suggestion> {
        let book = self.book();
        let mut list: Vec<Suggestion> = book
            .entries
            .iter()
            .rev()
            .filter_map(|entry| {
                let guest = book.guests.iter().find(|g| g.session == entry.guest)?;
                Some(Suggestion {
                    id: entry.id.to_string(),
                    thread_id: guest.invite.thread.clone(),
                    text: entry.text.clone(),
                    digest: hex(&entry.digest),
                    guest: entry.guest.to_string(),
                    created_at: stamp(entry.created),
                    expires_at: stamp(guest.expiry.at),
                    state: entry.state,
                    reason: entry.reason.map(str::to_owned),
                })
            })
            .collect();
        list.sort_by_key(|suggestion| !suggestion.state.open());
        list
    }

    /// Decide one pending suggestion, exactly as the owner saw it.
    pub(crate) fn review(
        &self,
        id: &str,
        digest: &str,
        decision: Decision,
    ) -> io::Result<Option<Approved>> {
        use io::ErrorKind::*;
        let id = Uuid::try_parse(id).map_err(|_| InvalidInput)?;
        let digest = unhex(digest).ok_or(InvalidInput)?;
        let mut book = self.book();
        let index = book
            .entries
            .iter()
            .position(|entry| entry.id == id)
            .ok_or(NotFound)?;
        let session = book.entries[index].guest;
        let Some(invite) = book.live(session).map(|guest| guest.invite.clone()) else {
            return Err(PermissionDenied.into());
        };
        let entry = &mut book.entries[index];
        if entry.state != SuggestionState::Pending {
            return Err(NotFound.into());
        }
        if entry.digest != digest {
            return Err(InvalidData.into());
        }
        let approved = match decision {
            Decision::Decline => {
                entry.decide(SuggestionState::Declined, None);
                None
            }
            Decision::Send => {
                entry.state = SuggestionState::Sending;
                Some(Approved {
                    id,
                    thread: invite.thread,
                    model: invite.model,
                    text: entry.text.clone(),
                    digest,
                })
            }
        };
        book.notify();
        Ok(approved)
    }

    pub(crate) fn finish(&self, id: Uuid, outcome: Result<Accepted, Fault>) {
        let mut book = self.book();
        let Some(entry) = book
            .entries
            .iter_mut()
            .find(|entry| entry.id == id && entry.state == SuggestionState::Sending)
        else {
            return;
        };
        match outcome {
            Ok(Accepted::Started) => entry.decide(SuggestionState::Sent, None),
            Ok(Accepted::Queued) => entry.decide(SuggestionState::Queued, None),
            Ok(_) => entry.decide(SuggestionState::Failed, Some(reason(Fault::Unknown))),
            Err(fault) => entry.decide(SuggestionState::Failed, Some(reason(fault))),
        }
        book.notify();
    }
}

/// Send the reviewed text with a host-minted identity the guest never sees.
/// The selection and approval must still be the ones the owner approved.
pub(crate) async fn deliver(shared: &Shared, approved: &Approved) -> Result<Accepted, Fault> {
    let space = shared.space().ok_or(Fault::Missing)?;
    if !space.root.is_dir() || space.root.canonicalize().as_ref().ok() != Some(&space.root) {
        return Err(Fault::Missing);
    }
    let handle = shared
        .engine
        .thread(&approved.thread)
        .ok_or(Fault::Missing)?;
    let _ = handle.opened().recv().await;
    let id = SupervisedId {
        project: space.id(),
        command: format!("orbit.guest.{}", approved.id),
        message: Some(approved.id.to_string()),
        fingerprint: approved.digest,
        launch: false,
        launched_by: None,
        images: Vec::new(),
    };
    let pending = handle.act_supervised(&space, &id, Vec::new(), |thread, catalog| {
        if approval(thread, &space, catalog)? != approved.model {
            return Err(Rejection::SettingsChanged);
        }
        let text = approved.text.as_str();
        let model = approved.model.clone();
        Ok(if running(thread).is_some() {
            SupervisedAction::Queue { text, model }
        } else {
            SupervisedAction::Send { text, model }
        })
    });
    async {
        match pending.recv().await {
            Ok(verdict) => verdict.map_err(crate::operations::rejection),
            Err(_) => Err(Fault::Unknown),
        }
    }
    .or(async {
        Timer::after(DELIVERY).await;
        Err(Fault::Unknown)
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Propose {
    thread_id: String,
    proposal_id: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Withdraw {
    proposal_id: String,
}

fn client_id(id: &str) -> Result<(), Fault> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Fault::Invalid);
    }
    Ok(())
}

// The owner must see exactly what is sent, so no character may reorder or hide text.
fn check_text(text: &str) -> Result<(), Fault> {
    let trimmed = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    let hidden = |c: char| {
        (c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
            || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}' | '\u{feff}')
    };
    if trimmed.is_empty() || text.len() > MAX_TEXT || text.chars().any(hidden) {
        return Err(Fault::Invalid);
    }
    if trimmed.starts_with('/') {
        return Err(Fault::Denied);
    }
    Ok(())
}

/// One guest session's view of the board.
#[derive(Clone)]
pub(crate) struct Proposer {
    session: Uuid,
    board: Arc<Board>,
}

impl Proposer {
    pub(crate) async fn propose(&self, shared: &Shared, payload: Value) -> Result<Value, Fault> {
        let input: Propose = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        let invite = {
            let book = self.board.book();
            self.check(&book, &input)?.clone()
        };
        invite.current(shared).await?;
        self.queue(input)
    }

    fn check<'a>(&self, book: &'a Book, input: &Propose) -> Result<&'a Invite, Fault> {
        client_id(&input.proposal_id)?;
        check_text(&input.text)?;
        let invite = &book.live(self.session).ok_or(Fault::Denied)?.invite;
        if input.thread_id != invite.thread {
            return Err(Fault::Denied);
        }
        Ok(invite)
    }

    // The guest may have ended while the thread was checked.
    fn queue(&self, input: Propose) -> Result<Value, Fault> {
        let mut book = self.board.book();
        self.check(&book, &input)?;
        let digest: [u8; 32] = Sha256::digest(input.text.as_bytes()).into();
        if let Some(entry) = book
            .entries
            .iter()
            .find(|entry| entry.guest == self.session && entry.client == input.proposal_id)
        {
            if entry.digest != digest {
                return Err(Fault::Stale);
            }
            return Ok(json!({"proposal":entry.receipt()}));
        }
        let guest = book.live(self.session).ok_or(Fault::Denied)?;
        if guest.seen.contains(&input.proposal_id) {
            return Err(Fault::Stale);
        }
        let open = |entry: &&Entry| entry.state.open();
        if guest.seen.len() >= PROPOSALS_PER_SESSION
            || book.entries.iter().filter(open).count() >= MAX_PENDING
            || book
                .entries
                .iter()
                .filter(open)
                .filter(|entry| entry.guest == self.session)
                .count()
                >= PER_GUEST
        {
            return Err(Fault::Busy);
        }
        book.guests
            .iter_mut()
            .find(|guest| guest.session == self.session)
            .ok_or(Fault::Denied)?
            .seen
            .insert(input.proposal_id.clone());
        let entry = Entry {
            id: Uuid::new_v4(),
            client: input.proposal_id,
            guest: self.session,
            text: input.text,
            digest,
            created: jiff::Timestamp::now(),
            decided: None,
            state: SuggestionState::Pending,
            reason: None,
        };
        let receipt = entry.receipt();
        book.entries.push(entry);
        book.trim(self.session);
        book.notify();
        Ok(json!({"proposal":receipt}))
    }

    pub(crate) fn withdraw(&self, payload: Value) -> Result<Value, Fault> {
        let input: Withdraw = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        client_id(&input.proposal_id)?;
        let mut book = self.board.book();
        if book.live(self.session).is_none() {
            return Err(Fault::Denied);
        }
        let entry = book
            .entries
            .iter_mut()
            .find(|entry| entry.guest == self.session && entry.client == input.proposal_id)
            .ok_or(Fault::Missing)?;
        match entry.state {
            SuggestionState::Withdrawn => {}
            SuggestionState::Pending => entry.decide(SuggestionState::Withdrawn, None),
            _ => return Err(Fault::Stale),
        }
        let receipt = entry.receipt();
        book.notify();
        Ok(json!({"proposal":receipt}))
    }

    /// Subscribe before the first snapshot so that no change falls between them.
    pub(crate) fn watch(
        &self,
    ) -> Result<(Value, impl Stream<Item = Result<Value, Fault>> + 'static), Fault> {
        let changes = self.board.watch().ok_or(Fault::Busy)?;
        let initial = self.board.snapshot(self.session).ok_or(Fault::Denied)?;
        let done = initial["active"] == false;
        let board = self.board.clone();
        let session = self.session;
        let updates = stream::unfold(
            (changes, initial.clone(), done),
            move |(changes, previous, done)| {
                let board = board.clone();
                async move {
                    if done {
                        return None;
                    }
                    loop {
                        changes.recv().await.ok()?;
                        let next = board.snapshot(session)?;
                        if next != previous {
                            let ended = next["active"] == false;
                            return Some((Ok(next.clone()), (changes, next, ended)));
                        }
                    }
                }
            },
        );
        Ok((initial, updates))
    }
}

#[cfg(test)]
mod tests;
