//! An approved Globe Connect computer, opened from its device row. All IDs and
//! drafts here belong to this channel. Only the local host address reaches dial.

mod actions;
mod balance;
mod changes;
mod link;
mod transcript;
mod view;

#[cfg(test)]
mod tests;

use crate::press::Subject;
use actions::{Action, Controls, Pending, Review};
use balance::{Dial, Launch, Probe, Saved};
use globe_client::{Outcome, Reach, Told, Why};
use globe_connect::list::Kind;
use globe_core::{
    policy::{self, Capability},
    readable::visible,
};
use globe_host::{
    Carrier,
    connect::{Device, State, Status},
};
use globe_protocol::{self as wire, ErrorCode, RequestId, SpaceId, ThreadId, TurnId};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, TextareaState};
use link::{Command, Link, Route, Seen, Update};
use std::{cmp::Reverse, collections::HashMap, path::PathBuf, rc::Rc};
use transcript::Transcript;

const UNKNOWN: &str = "Globe couldn’t confirm the last action. Check the thread before trying again. Nothing will be sent again automatically.";

fn allowed() -> bool {
    let policy = policy::current();
    policy.allows(Capability::Connect) && policy.allows(Capability::LinkedEnvironments)
}

enum Stage {
    Connecting,
    Listing,
    Online,
    Offline(&'static str),
    Closed,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Place {
    Space(SpaceId),
    Thread(ThreadId),
}

impl Subject for Place {}

struct Space {
    name: String,
    /// What a new thread in it starts with.
    model: wire::ModelRef,
}

impl Space {
    fn entry(space: wire::Space) -> (SpaceId, Self) {
        let name = title(&space.name, "Untitled space");
        (
            space.id,
            Self {
                name,
                model: space.model,
            },
        )
    }
}

struct Row {
    place: Place,
    title: String,
    detail: String,
}

struct Conversation {
    id: ThreadId,
    seen: Seen,
    transcript: Option<Transcript>,
    changes: bool,
    earlier: bool,
    loading: bool,
    controls: Option<Controls>,
    draft: Entity<TextareaState>,
    review: Option<Review>,
    pending: Option<Pending>,
    stopped: Option<TurnId>,
    answered: Option<RequestId>,
    notice: Option<&'static str>,
}

pub(super) struct PeerComputer {
    focus: FocusHandle,
    device: String,
    local: String,
    kind: Kind,
    who: Option<String>,
    name: String,
    link: Option<Link>,
    stage: Stage,
    spaces: HashMap<SpaceId, Space>,
    threads: HashMap<ThreadId, wire::Thread>,
    space: Option<SpaceId>,
    rows: Vec<Row>,
    list: ListState,
    view: u64,
    thread: Option<Conversation>,
    recovery: Option<SharedString>,
    /// The latest membership, which decides which bound computers to read.
    status: Status,
    dial: Dial,
    saved: Saved,
    saved_epoch: u64,
    saving: Option<Task<()>>,
    launch: Option<Launch>,
    probes: HashMap<String, Probe>,
    probe: u64,
    started: Option<SharedString>,
}

impl EventEmitter<DismissEvent> for PeerComputer {}

impl Drop for PeerComputer {
    fn drop(&mut self) {
        // Persist changes the user already made even when the last panel
        // closes while an earlier write is still in progress.
        if let Some(saving) = self.saving.take() {
            saving.detach();
        }
    }
}

impl Focusable for PeerComputer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PeerComputer {
    fn local(status: &Status) -> Option<&str> {
        let mut local = status.devices.iter().filter(|d| d.this);
        let member = local.next()?;
        (!member.removing && !member.id.is_empty() && local.next().is_none())
            .then_some(member.id.as_str())
    }

    pub(super) fn can_open(status: &Status, device: &Device) -> bool {
        (device.online || device.connected) && Self::approved(status, device)
    }

    fn approved(status: &Status, device: &Device) -> bool {
        allowed()
            && status.state == State::On
            && Self::local(status).is_some()
            && matches!(device.kind, Kind::Computer | Kind::Server)
            && !device.this
            && !device.removing
            && !device.id.is_empty()
            && status
                .devices
                .iter()
                .filter(|other| other.id == device.id)
                .eq(std::iter::once(device))
    }

    pub(super) fn open(
        (data, build): (PathBuf, String),
        status: &Status,
        device: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let device = status.devices.iter().find(|d| d.id == device)?;
        if !Self::can_open(status, device) {
            return None;
        }
        let carrier = globe_host::dial(data.clone(), build.clone(), device.id.clone())();
        let dial = Dial {
            data: data.clone(),
            open: Rc::new(move |id: &str| {
                globe_host::dial(data.clone(), build.clone(), id.into())()
            }),
        };
        Some(cx.new(|cx| Self::new(device, status, carrier, dial, window, cx)))
    }

    fn new(
        device: &Device,
        status: &Status,
        carrier: Carrier,
        dial: Dial,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        cx.observe_window_activation(window, |peer, window, cx| {
            if !window.is_window_active() {
                peer.pause_approval(cx);
            } else if peer.launch.is_some() && peer.saving.is_none() {
                peer.reload_settings(window, cx);
            }
        })
        .detach();
        cx.on_focus_out(&focus, window, |peer, _, _, cx| peer.pause_approval(cx))
            .detach();
        window.focus(&focus, cx);
        let name = if device.name.trim().is_empty() {
            "Remote computer".into()
        } else {
            visible(&device.name).into_owned()
        };
        balance::read_settings(dial.data.clone(), window, cx);
        Self {
            focus,
            device: device.id.clone(),
            local: Self::local(status).unwrap_or_default().to_owned(),
            kind: device.kind,
            who: status.who.clone(),
            name,
            link: Some(Link::new(carrier, Route::Main, window, cx)),
            stage: Stage::Connecting,
            spaces: HashMap::new(),
            threads: HashMap::new(),
            space: None,
            rows: Vec::new(),
            list: ListState::new(0, ListAlignment::Top, px(80.)),
            view: 0,
            thread: None,
            recovery: None,
            status: status.clone(),
            dial,
            saved: Saved::Loading,
            saved_epoch: 0,
            saving: None,
            launch: None,
            probes: HashMap::new(),
            probe: 0,
            started: None,
        }
    }

    pub(super) fn report(&mut self, status: &Status, cx: &mut Context<Self>) {
        let same = status.devices.iter().find(|d| d.id == self.device);
        if status.who != self.who
            || Self::local(status) != Some(self.local.as_str())
            || !same.is_some_and(|d| d.kind == self.kind && Self::approved(status, d))
        {
            self.dismiss(cx);
        } else if same.is_some_and(|d| !d.online && !d.connected) {
            // A reachability update can beat the carrier close. Keep only
            // local unsent text in either order. Never reopen automatically.
            self.disconnected(cx);
        } else {
            // A computer that lost its approval is not read again, and a
            // thread that was starting there is reported as unconfirmed.
            self.status = status.clone();
            let mut dropped = Vec::new();
            self.probes.retain(|device, _| {
                let keep = status
                    .devices
                    .iter()
                    .find(|d| &d.id == device)
                    .is_some_and(|d| Self::can_open(status, d));
                if !keep {
                    dropped.push(device.clone());
                }
                keep
            });
            for device in dropped {
                self.unconfirm_start(&device);
            }
            if let Some(device) = self
                .launch
                .as_ref()
                .and_then(|l| l.pending.as_ref())
                .map(|p| p.device.clone())
                .filter(|d| *d != self.device)
                && !status
                    .devices
                    .iter()
                    .find(|d| d.id == device)
                    .is_some_and(|d| Self::can_open(status, d))
            {
                self.unconfirm_start(&device);
            }
            cx.notify();
        }
    }

    fn pause_approval(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = &mut self.thread
            && matches!(thread.review, Some(Review::Permission { .. }))
        {
            thread.review = None;
            thread.notice = Some("Review the request again before answering.");
            cx.notify();
        }
    }

    fn clear(&mut self) {
        self.link = None;
        self.thread = None;
        self.launch = None;
        self.probes.clear();
        self.space = None;
        self.spaces.clear();
        self.threads.clear();
        self.rows.clear();
        self.list.reset(0);
    }

    pub(super) fn dismiss(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.stage, Stage::Closed) {
            self.clear();
            self.recovery = None;
            self.stage = Stage::Closed;
            cx.emit(DismissEvent);
            cx.notify();
        }
    }

    fn disconnected(&mut self, cx: &mut Context<Self>) {
        self.offline(
            "Connection closed. Open this computer again to reconnect.",
            cx,
        );
    }

    fn offline(&mut self, reason: &'static str, cx: &mut Context<Self>) {
        if self.link.is_none() {
            return;
        }
        let unknown = self.thread.as_ref().is_some_and(|t| t.pending.is_some())
            || self.launch.as_ref().is_some_and(|l| l.pending.is_some());
        let draft = match (&self.thread, &self.launch) {
            (Some(thread), _) => Some(&thread.draft),
            (None, Some(launch)) => Some(&launch.draft),
            (None, None) => None,
        };
        self.recovery = draft
            .map(|draft| draft.read(cx).value())
            .filter(|s| !s.is_empty());
        self.clear();
        self.stage = Stage::Offline(if unknown { UNKNOWN } else { reason });
        cx.notify();
    }

    /// Rebuild only the current directory, never for a streaming transcript.
    fn browse(&mut self, cx: &mut Context<Self>) {
        if self
            .space
            .as_ref()
            .is_some_and(|s| !self.spaces.contains_key(s))
        {
            self.space = None;
        }
        if let Some(launch) = &self.launch
            && self.space.as_ref() != Some(&launch.space)
        {
            if launch.pending.is_some() || !launch.draft.read(cx).value().is_empty() {
                return self.offline(
                    "The space is no longer available. You can copy your draft.",
                    cx,
                );
            }
            self.launch = None;
            self.probes.clear();
        }
        if let Some(open) = &self.thread {
            if self
                .threads
                .get(&open.id)
                .is_some_and(|t| Some(&t.space) == self.space.as_ref() && !t.archived)
            {
                return;
            }
            // Do not let a removed or moved thread inherit an open draft.
            if open.pending.is_some() || !open.draft.read(cx).value().is_empty() {
                return self.offline(
                    "The thread is no longer available. You can copy your draft.",
                    cx,
                );
            }
            self.leave_thread(cx);
            if self.link.is_none() {
                return;
            }
        }
        self.rows = if let Some(space) = &self.space {
            let mut data: Vec<_> = self
                .threads
                .values()
                .filter(|t| &t.space == space && !t.archived)
                .collect();
            data.sort_unstable_by_key(|&t| {
                (
                    !t.pinned,
                    !t.needs_attention,
                    t.settled,
                    Reverse(t.active_ms),
                    &t.id,
                )
            });
            data.into_iter()
                .map(|t| {
                    let mut detail = view::state(&t.state).to_owned();
                    if t.settled {
                        detail.push_str(" · Settled");
                    }
                    if t.unread {
                        detail.push_str(" · Unread");
                    }
                    if let Some(branch) = &t.branch {
                        detail.push_str(" · ");
                        detail.push_str(&visible(branch));
                    }
                    Row {
                        place: Place::Thread(t.id.clone()),
                        title: title(&t.title, "Untitled thread"),
                        detail,
                    }
                })
                .collect()
        } else {
            let mut counts = HashMap::<&SpaceId, usize>::new();
            for thread in self.threads.values().filter(|t| !t.archived) {
                *counts.entry(&thread.space).or_default() += 1;
            }
            let mut data: Vec<_> = self.spaces.iter().collect();
            data.sort_unstable_by_key(|(id, space)| (&space.name, *id));
            data.into_iter()
                .map(|(id, space)| {
                    let count = counts.get(id).copied().unwrap_or(0);
                    Row {
                        place: Place::Space(id.clone()),
                        title: space.name.clone(),
                        detail: if count == 1 {
                            "1 thread".into()
                        } else {
                            format!("{count} threads")
                        },
                    }
                })
                .collect()
        };
        self.list.splice(0..self.list.item_count(), self.rows.len());
    }

    fn select(&mut self, place: &Place, window: &mut Window, cx: &mut Context<Self>) {
        if self.thread.is_some()
            || self.launch.is_some()
            || !matches!(self.stage, Stage::Online)
            || !allowed()
        {
            return;
        }
        self.started = None;
        match place {
            Place::Space(id) if self.space.is_none() && self.spaces.contains_key(id) => {
                self.space = Some(id.clone());
                self.list.reset(0);
                self.browse(cx);
            }
            Place::Thread(id) => {
                if !self
                    .threads
                    .get(id)
                    .is_some_and(|t| Some(&t.space) == self.space.as_ref() && !t.archived)
                {
                    return;
                }
                self.view += 1;
                let command = Command::Watch {
                    view: self.view,
                    thread: Some(id.clone()),
                };
                if !self.command(command, cx) {
                    return;
                }
                // Each watch gets its own editor, including a new undo history.
                let draft = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(2, 4)
                        .placeholder("Write a follow-up")
                });
                cx.subscribe(&draft, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        if let Some(t) = &mut this.thread
                            && matches!(t.review, Some(Review::Send(_)))
                        {
                            t.review = None;
                        }
                        cx.notify();
                    }
                })
                .detach();
                self.thread = Some(Conversation {
                    id: id.clone(),
                    seen: Seen::start(cx.entity_id(), self.view),
                    transcript: None,
                    changes: false,
                    earlier: false,
                    loading: false,
                    controls: None,
                    draft,
                    review: None,
                    pending: None,
                    stopped: None,
                    answered: None,
                    notice: None,
                });
            }
            _ => return,
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn command(&mut self, command: Command, cx: &mut Context<Self>) -> bool {
        if self
            .link
            .as_ref()
            .is_some_and(|link| link.live() && link.commands.try_send(command).is_ok())
        {
            true
        } else {
            self.disconnected(cx);
            false
        }
    }

    fn leave_thread(&mut self, cx: &mut Context<Self>) {
        self.thread = None;
        self.view += 1;
        self.command(
            Command::Watch {
                view: self.view,
                thread: None,
            },
            cx,
        );
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(thread) = &mut self.thread {
            if let Some(Review::Changes(browser)) = &mut thread.review
                && browser.back()
            {
                window.focus(&self.focus, cx);
                cx.notify();
                return;
            }
            if thread.review.take().is_some() {
                thread.notice = None;
            } else if thread.pending.is_some() {
                thread.notice = Some("Wait for the other computer to confirm the action.");
            } else if !thread.draft.read(cx).value().is_empty() {
                thread.review = Some(Review::Discard);
            } else {
                self.leave_thread(cx);
                self.browse(cx);
            }
        } else if let Some(launch) = &mut self.launch {
            if launch.pending.is_some() {
                launch.notice =
                    Some("Wait for the other computer to confirm the new thread.".into());
            } else if !launch.draft.read(cx).value().is_empty() && !launch.discard {
                launch.discard = true;
                launch.notice = Some("Go back again to discard this message.".into());
            } else {
                self.launch = None;
                self.probes.clear();
            }
        } else if self.space.take().is_some() {
            self.started = None;
            self.list.reset(0);
            self.browse(cx);
        } else {
            return self.dismiss(cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn receive(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        if self.link.is_none() {
            return;
        }
        let (seen, told) = match update {
            Update::Read(token, reply) => {
                if let Some(Review::Changes(browser)) =
                    self.thread.as_mut().and_then(|t| t.review.as_mut())
                {
                    browser.show(token, reply);
                }
                return;
            }
            Update::Watching(seen, changes) => {
                if let Some(t) = &mut self.thread
                    && seen.view == self.view
                {
                    t.seen = seen;
                    t.changes = changes;
                    t.transcript = None;
                    t.controls = None;
                    t.review = None;
                    t.earlier = false;
                    t.loading = false;
                }
                return;
            }
            Update::EarlierFailed(view) => {
                if let Some(t) = &mut self.thread
                    && view == self.view
                {
                    t.loading = false;
                    t.notice = Some("Couldn’t load earlier messages.");
                }
                return;
            }
            Update::Said(seen, told) => (seen, *told),
        };
        if let Some(t) = &mut self.thread
            && seen.view == self.view
            && t.seen != seen
        {
            t.seen = seen;
            if matches!(t.review, Some(Review::Permission { .. } | Review::Send(_))) {
                t.review = None;
                t.notice =
                    Some("The thread changed. Review the current details before continuing.");
            }
        }
        match told {
            Told::Reach(Reach::Connecting) => self.stage = Stage::Connecting,
            Told::Reach(Reach::Connected) => self.stage = Stage::Listing,
            Told::Reach(Reach::Refused(Why::Removed)) => self.dismiss(cx),
            Told::Reach(Reach::Refused(Why::Update(_))) => {
                self.offline("These computers need compatible versions of Globe.", cx);
            }
            Told::Reach(_) => self.disconnected(cx),
            Told::List { spaces, threads } => {
                self.spaces = spaces.into_iter().map(Space::entry).collect();
                self.threads = threads.into_iter().map(|t| (t.id.clone(), t)).collect();
                self.stage = Stage::Online;
                self.browse(cx);
            }
            Told::Space(space) => {
                let (id, space) = Space::entry(space);
                self.spaces.insert(id, space);
                self.browse(cx);
            }
            Told::SpaceGone(id) => {
                self.spaces.remove(&id);
                self.threads.retain(|_, thread| thread.space != id);
                self.browse(cx);
            }
            Told::Thread(thread) => {
                self.threads.insert(thread.id.clone(), thread);
                self.browse(cx);
            }
            Told::ThreadGone(id) => {
                self.threads.remove(&id);
                self.browse(cx);
            }
            Told::Result { id, outcome }
                if self
                    .launch
                    .as_ref()
                    .and_then(|l| l.pending.as_ref())
                    .is_some_and(|p| p.id == id) =>
            {
                let device = self.device.clone();
                self.finish_start(&device, &id, outcome, cx);
            }
            event => {
                if let Some(t) = self.thread.as_mut().filter(|t| t.seen.view == seen.view) {
                    let initial = t.controls.is_none();
                    if let Err(why) = t.apply(event, window, cx) {
                        return self.offline(why, cx);
                    }
                    if initial
                        && self.focus.is_focused(window)
                        && t.controls.as_ref().is_some_and(|c| c.access(false).is_ok())
                    {
                        t.draft.focus_handle(cx).focus(window, cx);
                    }
                }
            }
        }
    }
}

fn title(text: &str, fallback: &'static str) -> String {
    if text.trim().is_empty() {
        fallback.into()
    } else {
        visible(text).into_owned()
    }
}

impl Conversation {
    fn apply(
        &mut self,
        event: Told,
        window: &mut Window,
        cx: &mut Context<PeerComputer>,
    ) -> Result<(), &'static str> {
        match event {
            Told::Turns {
                thread,
                turns,
                earlier,
            } if self.id == thread => {
                self.transcript = Some(Transcript::new(turns)?);
                self.controls = None;
                self.earlier = earlier;
                self.loading = false;
            }
            Told::Changes { thread, changes } if self.id == thread => {
                if let Some(transcript) = &mut self.transcript {
                    let previous = transcript.running().cloned();
                    transcript.apply(changes)?;
                    if previous.as_ref() != transcript.running() {
                        // A turn's open requests and launch settings cannot be
                        // carried over to its replacement.
                        self.controls = None;
                    }
                }
            }
            Told::Earlier {
                thread,
                turns,
                earlier,
            } if self.id == thread => {
                self.loading = false;
                if turns.is_empty() && earlier {
                    self.notice = Some("Couldn’t load earlier messages.");
                }
                if let Some(transcript) = &mut self.transcript {
                    transcript.prepend(turns)?;
                }
                self.earlier = earlier;
            }
            Told::Status {
                thread,
                status,
                early: false,
            } if self.id == thread && self.transcript.is_some() => {
                self.controls = Some(Controls::from(status));
            }
            Told::NotShown { thread, .. } | Told::Forget(thread) if self.id == thread => {
                self.controls = None;
                self.transcript = None;
                self.review = None;
                self.notice = Some("This conversation isn’t available. Return to the thread list.");
            }
            Told::Result { id, outcome } if self.pending.as_ref().is_some_and(|p| p.id == id) => {
                let Some(pending) = self.pending.take() else {
                    return Ok(());
                };
                self.notice = Some(match (pending.action, outcome) {
                    (_, Outcome::Refused(error)) => match error.code {
                        ErrorCode::DeviceRemoved => {
                            return Err("This computer no longer has access.");
                        }
                        code => code.message(),
                    },
                    (_, Outcome::NotSent) => {
                        "The thread changed. Nothing was sent. Review the latest details."
                    }
                    (
                        Action::Send(text),
                        result @ (Outcome::Started | Outcome::Queued | Outcome::Ran),
                    ) => {
                        if self.draft.read(cx).value() == text {
                            self.draft
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        if matches!(result, Outcome::Queued) {
                            "Queued on the other computer."
                        } else {
                            "Sent."
                        }
                    }
                    (Action::Answer(id, _), Outcome::Done) => {
                        self.answered = Some(id);
                        "Answer received."
                    }
                    (Action::Stop(id), Outcome::Done) => {
                        self.stopped = Some(id);
                        "Stop requested."
                    }
                    _ => return Err(UNKNOWN),
                });
            }
            _ => {}
        }
        Ok(())
    }
}
