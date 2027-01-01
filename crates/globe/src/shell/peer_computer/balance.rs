//! A new thread on an approved computer, and opt-in load balancing across the
//! computers whose spaces the user bound to this one. The computer on screen is
//! always a candidate. A bound computer is read over its own channel, and a
//! thread starts only on the host that the preview names or the user picked.

use super::{
    PeerComputer, Stage, UNKNOWN,
    actions::{TEXT_LIMIT, invalid_text},
    allowed,
    link::{Command, Link, Route, Update},
    view::{column, row, small},
};
use crate::ui::{self, button};
use globe_client::{Outcome, Reach, Told};
use globe_core::readable::visible;
use globe_engine::engine::cli::balance::{Candidate, Health, Load, Member, Plan, Settings};
use globe_host::{Carrier, connect::Device};
use globe_protocol::{self as wire, ErrorCode, MessageId, Op, SpaceId, State, ThreadId};
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::PathBuf,
    rc::Rc,
};

/// Reaches another approved computer over the same path as the one on screen.
pub(super) struct Dial {
    pub data: PathBuf,
    pub open: Rc<dyn Fn(&str) -> Carrier>,
}

pub(super) enum Saved {
    Loading,
    Ready(Settings),
    /// Globe can't read the file, so it never writes it.
    Damaged,
}

pub(super) struct Launch {
    pub space: SpaceId,
    pub draft: Entity<TextareaState>,
    /// A host the user picked. Balancing never replaces it.
    pub(super) choice: Option<String>,
    pub pending: Option<Starting>,
    /// Hosts where a start could not be confirmed; blocked until the user resolves it.
    pub(super) unconfirmed: HashSet<String>,
    pub notice: Option<SharedString>,
    pub discard: bool,
}

pub(super) struct Starting {
    pub id: MessageId,
    pub(super) device: String,
    label: String,
    text: SharedString,
}

/// What a bound computer said about itself, read over its own channel.
pub(super) struct Probe {
    serial: u64,
    link: Option<Link>,
    space: SpaceId,
    health: Health,
    model: Option<wire::ModelRef>,
    busy: HashMap<ThreadId, bool>,
}

impl Probe {
    fn running(&self) -> u32 {
        let count = self.busy.values().filter(|busy| **busy).count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }
}

fn busy(state: &State) -> bool {
    matches!(
        state,
        State::Preparing { .. } | State::Running | State::Stopping
    )
}

fn name(device: &Device) -> String {
    if device.name.trim().is_empty() {
        "Remote computer".into()
    } else {
        visible(&device.name).into_owned()
    }
}

pub(super) fn read_settings(data: PathBuf, window: &Window, cx: &mut Context<PeerComputer>) {
    cx.spawn_in(window, async move |this, cx| {
        let read = cx
            .background_executor()
            .spawn(async move { Settings::read(&data) })
            .await;
        let _ = this.update_in(cx, |peer, window, cx| {
            if peer.saved_epoch != 0 {
                return;
            }
            peer.apply_reloaded(read, None, cx);
            peer.refresh_probes(window, cx);
            cx.notify();
        });
    })
    .detach();
}

impl PeerComputer {
    pub(super) fn route(
        &mut self,
        route: &Route,
        update: Update,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match route {
            Route::Main => self.receive(update, window, cx),
            Route::Probe(device, serial) => self.probed(device, *serial, update, cx),
        }
    }

    pub(super) fn routed(&self, route: &Route) -> bool {
        match route {
            Route::Main => self.link.is_some(),
            Route::Probe(device, serial) => self
                .probes
                .get(device)
                .is_some_and(|p| p.serial == *serial && p.link.is_some()),
        }
    }

    pub(super) fn unconfirm_start(&mut self, device: &str) {
        if let Some(launch) = &mut self.launch
            && let Some(pending) = launch.pending.take_if(|p| p.device == device)
        {
            launch.choice = Some(pending.device.clone());
            launch.unconfirmed.insert(pending.device);
            launch.notice = Some(UNKNOWN.into());
        }
    }

    pub(super) fn reload_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.launch.as_ref().is_some_and(|l| l.pending.is_some()) {
            return;
        }
        self.saved_epoch += 1;
        let epoch = self.saved_epoch;
        let data = self.dial.data.clone();
        let previous = self.saving.take();
        let handle = window.window_handle();
        if previous.is_none() {
            self.saved = Saved::Loading;
        }
        self.saving = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let read = cx
                .background_executor()
                .spawn(async move { Settings::read(&data) })
                .await;
            let _ = this.update(cx, |peer, cx| {
                if peer.saved_epoch != epoch {
                    return;
                }
                let note = read.as_ref().ok().and_then(|settings| {
                    (!settings.enabled
                        && peer
                            .launch
                            .as_ref()
                            .and_then(|l| l.choice.as_deref())
                            .is_some_and(|h| h != peer.device))
                    .then_some("Load balancing is off. Start won’t switch automatically.")
                });
                peer.apply_reloaded(read, note, cx);
            });
            cx.update(|cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |peer, cx| {
                        if peer.saved_epoch == epoch {
                            peer.refresh_probes(window, cx);
                            cx.notify();
                        }
                    });
                });
            });
            let _ = this.update(cx, |peer, _| {
                if peer.saved_epoch == epoch {
                    peer.saving = None;
                }
            });
        }));
    }

    fn apply_reloaded(
        &mut self,
        read: io::Result<Settings>,
        notice: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        self.saved = read.map_or(Saved::Damaged, Saved::Ready);
        self.prune_probes();
        if let Some(note) = notice
            && let Some(launch) = &mut self.launch
            && (launch.unconfirmed.is_empty() || launch.notice.is_none())
        {
            launch.notice = Some(note.into());
        }
        cx.notify();
    }

    fn apply_save_failed(&mut self, restore_choice: Option<String>, cx: &mut Context<Self>) {
        self.saved = Saved::Damaged;
        if let Some(launch) = &mut self.launch {
            if let Some(prior) = restore_choice
                && launch.choice.is_none()
            {
                launch.choice = Some(prior);
            }
            if launch.unconfirmed.is_empty() || launch.notice.is_none() {
                let note = if launch.choice.as_deref().is_some_and(|h| h != self.device) {
                    "Couldn’t save the load balancing settings. Start won’t switch to this computer automatically."
                } else {
                    "Couldn’t save the load balancing settings. Reopen this computer to read the saved choices."
                };
                launch.notice = Some(note.into());
            }
        }
        self.prune_probes();
        cx.notify();
    }

    pub(super) fn lost(&mut self, route: &Route, cx: &mut Context<Self>) {
        match route {
            Route::Main => self.disconnected(cx),
            Route::Probe(device, serial) => {
                let is_current = self.probes.get(device).is_none_or(|p| p.serial == *serial);
                if let Some(probe) = self.probes.get_mut(device).filter(|p| p.serial == *serial) {
                    probe.health = Health::Unreachable;
                    probe.link = None;
                }
                // Start stays on that computer, so another one needs a new pick.
                if is_current {
                    self.unconfirm_start(device);
                }
                cx.notify();
            }
        }
    }

    fn probed(&mut self, device: &str, serial: u64, update: Update, cx: &mut Context<Self>) {
        let Update::Said(_, told) = update else {
            return;
        };
        if !self.probes.get(device).is_some_and(|p| p.serial == serial) {
            return;
        }
        let told = match *told {
            Told::Result { id, outcome } => {
                self.finish_start(device, &id, outcome, cx);
                return;
            }
            Told::Reach(reach) => {
                if !matches!(reach, Reach::Connecting | Reach::Connected) {
                    self.lost(&Route::Probe(device.to_owned(), serial), cx);
                }
                return;
            }
            told => told,
        };
        let Some(probe) = self.probes.get_mut(device).filter(|p| p.serial == serial) else {
            return;
        };
        match told {
            Told::List { spaces, threads } => {
                probe.model = spaces
                    .into_iter()
                    .find(|s| s.id == probe.space)
                    .map(|s| s.model);
                probe.busy = threads
                    .into_iter()
                    .filter(|t| !t.archived)
                    .map(|t| (t.id, busy(&t.state)))
                    .collect();
                probe.health = Health::Ready;
            }
            Told::Space(space) if space.id == probe.space => probe.model = Some(space.model),
            Told::SpaceGone(id) if id == probe.space => probe.model = None,
            Told::Thread(thread) => {
                if thread.archived {
                    probe.busy.remove(&thread.id);
                } else {
                    probe.busy.insert(thread.id, busy(&thread.state));
                }
            }
            Told::ThreadGone(id) => {
                probe.busy.remove(&id);
            }
            _ => {}
        }
        cx.notify();
    }

    fn prune_probes(&mut self) {
        let wanted = self.bound_elsewhere();
        let starting = self
            .launch
            .as_ref()
            .and_then(|l| l.pending.as_ref())
            .map(|p| p.device.clone());
        self.probes.retain(|device, probe| {
            starting.as_ref() == Some(device)
                || wanted.iter().any(|(d, s)| d == device && *s == probe.space)
        });
    }

    /// Bound computers are read only while the new thread panel shows and
    /// balancing is on, and only if the membership list approves them now.
    fn refresh_probes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.bound_elsewhere();
        self.prune_probes();
        for (device, space) in wanted {
            if self.probes.contains_key(&device) {
                continue;
            }
            self.probe += 1;
            let carrier = (self.dial.open)(&device);
            let route = Route::Probe(device.clone(), self.probe);
            let probe = Probe {
                serial: self.probe,
                link: Some(Link::new(carrier, route, window, cx)),
                space,
                health: Health::Checking,
                model: None,
                busy: HashMap::new(),
            };
            self.probes.insert(device, probe);
        }
    }

    fn bound_elsewhere(&self) -> Vec<(String, SpaceId)> {
        let (Some(launch), Saved::Ready(settings)) = (&self.launch, &self.saved) else {
            return Vec::new();
        };
        if !settings.enabled || !allowed() {
            return Vec::new();
        }
        let Some(group) = settings.group(&self.device, launch.space.as_str()) else {
            return Vec::new();
        };
        group
            .members
            .iter()
            .filter(|m| m.device != self.device)
            .filter(|m| {
                self.status
                    .devices
                    .iter()
                    .find(|d| d.id == m.device)
                    .is_some_and(|d| Self::can_open(&self.status, d))
            })
            .filter_map(|m| Some((m.device.clone(), SpaceId::try_from(m.space.clone()).ok()?)))
            .collect()
    }

    /// Every host with what Globe knows about it, or nothing when balancing is off.
    pub(super) fn plan(&self) -> Option<Plan<String>> {
        let (Some(launch), Saved::Ready(settings)) = (&self.launch, &self.saved) else {
            return None;
        };
        if !settings.enabled {
            return None;
        }
        let running = self
            .threads
            .values()
            .filter(|t| !t.archived && busy(&t.state))
            .count();
        let mut candidates = vec![Candidate {
            host: self.device.clone(),
            label: self.name.clone(),
            bound: self.spaces.contains_key(&launch.space),
            granted: allowed(),
            supported: true,
            health: if matches!(self.stage, Stage::Online) {
                Health::Ready
            } else {
                Health::Unreachable
            },
            load: Load::Running(u32::try_from(running).unwrap_or(u32::MAX)),
            preference: settings.computer(&self.device),
        }];
        let group = settings.group(&self.device, launch.space.as_str());
        for member in group
            .into_iter()
            .flat_map(|g| &g.members)
            .filter(|m| m.device != self.device)
        {
            let device = self.status.devices.iter().find(|d| d.id == member.device);
            let probe = self
                .probes
                .get(&member.device)
                .filter(|p| p.space.as_str() == member.space.as_str());
            candidates.push(Candidate {
                host: member.device.clone(),
                label: device.map_or_else(|| visible(&member.label).into_owned(), name),
                bound: probe.is_some_and(|p| p.model.is_some()),
                granted: allowed() && device.is_some_and(|d| Self::approved(&self.status, d)),
                supported: true,
                health: probe.map_or(Health::Unreachable, |p| p.health),
                load: probe
                    .filter(|p| p.health == Health::Ready)
                    .map_or(Load::Unknown, |p| Load::Running(p.running())),
                preference: settings.computer(&member.device),
            });
        }
        Some(Plan::new(candidates))
    }

    /// Where Start sends the thread now. Without balancing that is this
    /// computer. With it, the user's pick, else the preview's.
    fn target(&self, plan: Option<&Plan<String>>) -> Result<String, &'static str> {
        if matches!(self.saved, Saved::Loading) {
            return Err("Reading load balancing settings…");
        }
        let launch = self.launch.as_ref().ok_or("Open a space first.")?;
        let host = match (plan, &launch.choice) {
            (None, Some(picked)) if picked != &self.device => {
                return Err(
                    "Load balancing is off or couldn’t be saved. Choose this computer to start here.",
                );
            }
            (None, _) => self.device.clone(),
            (Some(_), Some(host)) => host.clone(),
            (Some(plan), None) => plan
                .selected()
                .map(|row| row.host.clone())
                .ok_or("No computer can take this thread now. Pick one below.")?,
        };
        self.startable(&host).map(|_| host)
    }

    /// The space there and the model that a new thread in it starts with.
    fn startable(&self, host: &str) -> Result<(SpaceId, wire::ModelRef), &'static str> {
        let launch = self.launch.as_ref().ok_or("Open a space first.")?;
        if !allowed() {
            return Err("Managed policy on this computer prevents this action.");
        }
        if host == self.device {
            let space = self
                .spaces
                .get(&launch.space)
                .ok_or("This space is no longer available.")?;
            return match self.stage {
                Stage::Online => Ok((launch.space.clone(), space.model.clone())),
                _ => Err("Waiting for the other computer."),
            };
        }
        let probe = self
            .probes
            .get(host)
            .ok_or("That computer isn’t connected.")?;
        let model = match probe.health {
            Health::Ready => probe
                .model
                .clone()
                .ok_or("Its bound space is no longer available.")?,
            Health::Checking => return Err("Still checking that computer."),
            _ => return Err("That computer can’t be reached."),
        };
        let device = self.status.devices.iter().find(|d| d.id == host);
        if !device.is_some_and(|d| Self::approved(&self.status, d)) {
            return Err("That computer is no longer approved.");
        }
        Ok((probe.space.clone(), model))
    }

    pub(super) fn new_thread(
        &mut self,
        (_, space): &(EntityId, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.thread.is_some()
            || self.launch.is_some()
            || !matches!(self.stage, Stage::Online)
            || !allowed()
        {
            return;
        }
        let Some(space) = self
            .space
            .clone()
            .filter(|id| id.as_str() == space.as_str())
        else {
            return;
        };
        let draft = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder("Write the first message")
        });
        cx.subscribe(&draft, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(launch) = &mut this.launch {
                    launch.discard = false;
                }
                cx.notify();
            }
        })
        .detach();
        draft.focus_handle(cx).focus(window, cx);
        self.started = None;
        self.launch = Some(Launch {
            space,
            draft,
            choice: None,
            pending: None,
            unconfirmed: HashSet::new(),
            notice: None,
            discard: false,
        });
        self.reload_settings(window, cx);
        cx.notify();
    }

    fn start(
        &mut self,
        (host, text): &(String, SharedString),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plan = self.plan();
        let Some(launch) = &self.launch else {
            return;
        };
        if launch.pending.is_some()
            || launch.unconfirmed.contains(host)
            || launch.draft.read(cx).value() != *text
            || text.trim().is_empty()
            || invalid_text(text)
            || self.target(plan.as_ref()).ok().as_ref() != Some(host)
        {
            return;
        }
        let Ok((space, model)) = self.startable(host) else {
            return;
        };
        let label = plan
            .as_ref()
            .and_then(|plan| plan.rows().iter().find(|row| &row.host == host))
            .map_or_else(|| self.name.clone(), |row| row.label.clone());
        let id = globe_client::new_id();
        let command = Command::Start {
            id: id.clone(),
            op: Box::new(Op::StartThread {
                space,
                text: text.to_string(),
                settings: wire::Settings {
                    model,
                    effort: None,
                    permissions: wire::Permissions::Manual,
                },
            }),
        };
        let link = if *host == self.device {
            self.link.as_ref()
        } else {
            self.probes.get(host).and_then(|p| p.link.as_ref())
        };
        if !link.is_some_and(|link| link.live() && link.commands.try_send(command).is_ok()) {
            if *host == self.device {
                return self.disconnected(cx);
            }
            if let Some(launch) = &mut self.launch {
                launch.notice =
                    Some("Nothing was sent. That computer closed the connection.".into());
            }
            return cx.notify();
        }
        if let Some(launch) = &mut self.launch {
            launch.pending = Some(Starting {
                id,
                device: host.clone(),
                label,
                text: text.clone(),
            });
            launch.notice = None;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Reports what became of a start. An unknown result is never sent again,
    /// here or to another computer.
    pub(super) fn finish_start(
        &mut self,
        device: &str,
        id: &MessageId,
        outcome: Outcome,
        cx: &mut Context<Self>,
    ) {
        let Some(launch) = &mut self.launch else {
            return;
        };
        let Some(pending) = launch
            .pending
            .take_if(|p| p.id == *id && p.device == device)
        else {
            return;
        };
        let started = matches!(outcome, Outcome::ThreadStarted(_));
        let unknown = !started && !matches!(outcome, Outcome::Refused(_) | Outcome::NotSent);
        let notice: SharedString = match outcome {
            Outcome::ThreadStarted(_) if device == self.device => {
                format!("Started on {}.", pending.label).into()
            }
            Outcome::ThreadStarted(_) => format!(
                "Started on {}. Open that computer from Devices to follow it.",
                pending.label
            )
            .into(),
            Outcome::Refused(error) => match error.code {
                ErrorCode::DeviceRemoved => "That computer no longer has access.",
                code => code.message(),
            }
            .into(),
            Outcome::NotSent => "Nothing was sent. Review the details and start again.".into(),
            _ => UNKNOWN.into(),
        };
        if started && launch.draft.read(cx).value() == pending.text {
            self.launch = None;
            self.probes.clear();
            self.started = Some(notice);
        } else {
            if unknown {
                launch.choice = Some(pending.device.clone());
                launch.unconfirmed.insert(pending.device);
            }
            launch.notice = Some(notice);
        }
        cx.notify();
    }

    fn change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        restore_choice: Option<String>,
        change: impl FnOnce(&mut Settings) -> bool,
    ) -> bool {
        let Saved::Ready(settings) = &mut self.saved else {
            return false;
        };
        let before = settings.clone();
        if !change(settings) {
            return false;
        }
        self.saved_epoch += 1;
        let epoch = self.saved_epoch;
        let snapshot = settings.clone();
        let data = self.dial.data.clone();
        let handle = window.window_handle();
        let previous = self.saving.take();
        // Each save waits for the one before, so the file ends as the screen does.
        self.saving = Some(cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let saved = cx
                .background_executor()
                .spawn(async move {
                    match snapshot.save(&data, &before) {
                        Ok(()) => Ok(()),
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                            Err((true, Settings::read(&data)))
                        }
                        Err(_) => Err((false, Err(io::ErrorKind::Other.into()))),
                    }
                })
                .await;
            let mut reload = false;
            let _ = this.update(cx, |peer, cx| {
                if peer.saved_epoch != epoch {
                    return;
                }
                let Err((conflict, fresh)) = saved else {
                    return;
                };
                if conflict {
                    match fresh {
                        Ok(settings) => {
                            if let Some(prior) = restore_choice
                                && let Some(launch) = &mut peer.launch
                                && launch.choice.is_none()
                            {
                                launch.choice = Some(prior);
                            }
                            let note = if !settings.enabled
                                && peer
                                    .launch
                                    .as_ref()
                                    .and_then(|l| l.choice.as_deref())
                                    .is_some_and(|h| h != peer.device)
                            {
                                "Load balancing settings changed in another window. Start won’t switch automatically."
                            } else {
                                "Load balancing settings changed in another window. Loaded the saved choices."
                            };
                            peer.apply_reloaded(Ok(settings), Some(note), cx);
                            reload = true;
                        }
                        Err(_) => {
                            peer.apply_save_failed(restore_choice, cx);
                        }
                    }
                } else {
                    peer.apply_save_failed(restore_choice, cx);
                }
            });
            if reload {
                cx.update(|cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |peer, cx| {
                            if peer.saved_epoch == epoch {
                                peer.refresh_probes(window, cx);
                                cx.notify();
                            }
                        });
                    });
                });
            }
            let _ = this.update(cx, |peer, _| {
                if peer.saved_epoch == epoch {
                    peer.saving = None;
                }
            });
        }));
        self.refresh_probes(window, cx);
        cx.notify();
        true
    }

    fn member(&self, space: &SpaceId) -> Option<Member> {
        let name = &self.spaces.get(space)?.name;
        let label = format!("{} · {name}", self.name)
            .chars()
            .take(200)
            .collect();
        Some(Member {
            device: self.device.clone(),
            space: space.as_str().to_owned(),
            label,
        })
    }

    pub(super) fn launcher(&self, launch: &Launch, cx: &mut Context<Self>) -> Div {
        let plan = self.plan();
        let target = self.target(plan.as_ref());
        let text = launch.draft.read(cx).value();
        let space = self
            .spaces
            .get(&launch.space)
            .map_or("this space", |s| s.name.as_str());
        let view = cx.weak_entity();
        let mut panel = column()
            .id("peer-launcher")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .gap(px(8.))
            .p(px(12.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("New thread in {space}")),
            )
            .children(
                launch
                    .notice
                    .clone()
                    .map(|notice| small(notice).text_color(ui::WARNING)),
            )
            .child(
                div()
                    .debug_selector(|| "peer-launch-draft".into())
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(ui::RAISED)
                    .child(
                        Textarea::new(&launch.draft)
                            .aria_label("First message of the new thread")
                            .on_paste(move |item, _, cx| {
                                let why = if item
                                    .entries()
                                    .iter()
                                    .any(|e| matches!(e, ClipboardEntry::ExternalPaths(_)))
                                {
                                    "Paste text only. Files stay on this computer."
                                } else if item.text().as_deref().is_some_and(invalid_text) {
                                    TEXT_LIMIT
                                } else {
                                    return false;
                                };
                                let _ = view.update(cx, |peer, cx| {
                                    if let Some(launch) = &mut peer.launch {
                                        launch.notice = Some(why.into());
                                        cx.notify();
                                    }
                                });
                                true
                            })
                            .w_full()
                            .bordered(false)
                            .appearance(false),
                    ),
            );
        if invalid_text(&text) {
            panel = panel.child(small(TEXT_LIMIT).text_color(ui::WARNING));
        }
        panel = panel.child(self.hosts(launch, plan.as_ref(), target.as_ref().ok(), cx));
        let label = target
            .as_ref()
            .ok()
            .and_then(|host| {
                plan.as_ref()
                    .and_then(|plan| plan.rows().iter().find(|row| &row.host == host))
                    .map(|row| row.label.clone())
                    .or_else(|| (host == &self.device).then(|| self.name.clone()))
            })
            .map_or_else(|| "Start".to_owned(), |label| format!("Start on {label}"));
        let unconfirmed = target
            .as_ref()
            .ok()
            .is_some_and(|host| launch.unconfirmed.contains(host));
        let why = if launch.pending.is_some() {
            Some("Waiting for the other computer.")
        } else if unconfirmed {
            Some("Check that computer before starting another thread there.")
        } else if text.trim().is_empty() {
            Some("Write the first message.")
        } else if invalid_text(&text) {
            Some(TEXT_LIMIT)
        } else {
            target.as_ref().err().copied()
        };
        let copy_draft = (!launch.unconfirmed.is_empty() && !text.is_empty()).then(|| {
            button("peer-launch-copy", "Copy draft")
                .small()
                .quiet()
                .acts_on((launch.space.as_str().to_owned(), text.clone()))
                .on_click(
                    cx.listener(|peer, (space, text): &(String, SharedString), _, cx| {
                        if peer
                            .launch
                            .as_ref()
                            .is_some_and(|l| l.space.as_str() == space.as_str())
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                        }
                    }),
                )
        });
        let resolve = (unconfirmed && launch.pending.is_none()).then(|| {
            let host = target.as_ref().ok().cloned().unwrap_or_default();
            button("peer-launch-resolve", "I checked, allow start")
                .small()
                .quiet()
                .acts_on((host, launch.space.as_str().to_owned()))
                .on_click(
                    cx.listener(|peer, (host, space): &(String, String), window, cx| {
                        if let Some(launch) = &mut peer.launch
                            && launch.space.as_str() == space.as_str()
                            && launch.pending.is_none()
                            && launch.unconfirmed.remove(host)
                        {
                            launch.notice =
                                Some("Starting again sends a new thread request.".into());
                            window.focus(&peer.focus, cx);
                            cx.notify();
                        }
                    }),
                )
        });
        let panel = panel.child(
            row()
                .flex_wrap()
                .child(
                    button("peer-launch-cancel", "Cancel")
                        .small()
                        .acts_on(launch.space.as_str().to_owned())
                        .on_click(cx.listener(|peer, space: &String, window, cx| {
                            if peer
                                .launch
                                .as_ref()
                                .is_some_and(|l| l.space.as_str() == space.as_str())
                            {
                                peer.back(window, cx);
                            }
                        })),
                )
                .child(
                    button("peer-start", label)
                        .small()
                        .main()
                        .when_some(why, ui::Button::off)
                        .acts_on((target.clone().unwrap_or_default(), text))
                        .on_click(cx.listener(PeerComputer::start)),
                )
                .children(copy_draft)
                .children(resolve)
                .children(
                    launch
                        .pending
                        .is_some()
                        .then(|| small("Waiting for confirmation…")),
                ),
        );
        column().min_h_0().flex_1().child(panel)
    }

    fn hosts(
        &self,
        launch: &Launch,
        plan: Option<&Plan<String>>,
        target: Option<&String>,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut section = column().gap(px(6.));
        let settings = match &self.saved {
            Saved::Loading => return section.child(small("Reading load balancing settings…")),
            Saved::Damaged => {
                if launch.choice.as_deref().is_some_and(|h| h != self.device) {
                    return section
                        .child(
                            small(
                                "Globe can’t read its load balancing settings and won’t change them.",
                            )
                            .text_color(ui::WARNING),
                        )
                        .child(self.local_fallback_button(cx));
                }
                return section.child(small("Starts on this computer.")).child(
                    small("Globe can’t read its load balancing settings and won’t change them.")
                        .text_color(ui::WARNING),
                );
            }
            Saved::Ready(settings) => settings,
        };
        let Some(plan) = plan else {
            if launch.choice.as_deref().is_some_and(|h| h != self.device) {
                return section
                    .child(
                        small("Load balancing is off. Start won’t switch automatically.")
                            .text_color(ui::WARNING),
                    )
                    .child(self.local_fallback_button(cx))
                    .child(Self::toggle(false, cx));
            }
            return section
                .child(small(format!("Starts on {}.", self.name)))
                .child(Self::toggle(false, cx));
        };
        section = section.child(small(match (&launch.choice, plan.reason()) {
            (Some(_), _) => "You picked the host. Balancing won’t change it.",
            (None, Some(reason)) => reason,
            (None, None) => "No computer can take this thread now.",
        }));
        for (index, row_data) in plan.rows().iter().enumerate() {
            let chosen = target == Some(&row_data.host);
            let recommended = index == 0 && row_data.excluded.is_none();
            let mut tag = Vec::new();
            if recommended {
                tag.push("Recommended");
            }
            if chosen {
                tag.push("Starts here");
            }
            let preference = settings.computer(&row_data.host);
            let host = row_data.host.clone();
            section = section.child(
                row()
                    .debug_selector(move || format!("peer-host-{index}"))
                    .py(px(4.))
                    .border_b_1()
                    .border_color(ui::BORDER)
                    .child(
                        column()
                            .flex_1()
                            .child(
                                div()
                                    .truncate()
                                    .when(chosen, |d| d.font_weight(FontWeight::SEMIBOLD))
                                    .child(row_data.label.clone()),
                            )
                            .child(small(if tag.is_empty() {
                                row_data.status()
                            } else {
                                format!("{} · {}", tag.join(" · "), row_data.status())
                            })),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("peer-host-preference-{index}"))
                            .child(
                                button(("peer-host-preference", index), preference.name())
                                    .small()
                                    .quiet()
                                    .name(format!(
                                        "Balancing preference for {}: {}",
                                        row_data.label,
                                        preference.name()
                                    ))
                                    .acts_on((host.clone(), preference.name()))
                                    .on_click(cx.listener(
                                        |peer,
                                         (host, shown): &(String, &'static str),
                                         window,
                                         cx| {
                                            peer.change(window, cx, None, |settings| {
                                                let now = settings.computer(host);
                                                if now.name() != *shown {
                                                    return false;
                                                }
                                                settings.set_computer(host, now.next());
                                                true
                                            });
                                        },
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("peer-host-use-{index}"))
                            .child(
                                button(("peer-host-use", index), "Use")
                                    .small()
                                    .name(format!("Start the thread on {}", row_data.label))
                                    .when(launch.choice.as_ref() == Some(&host), |b| {
                                        b.off("This computer is already picked.")
                                    })
                                    .acts_on(host)
                                    .on_click(cx.listener(|peer, host: &String, _, cx| {
                                        if let Some(launch) = &mut peer.launch
                                            && launch.pending.is_none()
                                        {
                                            launch.choice = Some(host.clone());
                                            cx.notify();
                                        }
                                    })),
                            ),
                    ),
            );
        }
        if launch.choice.is_some() {
            section = section.child(
                button("peer-host-auto", "Let balancing choose")
                    .small()
                    .quiet()
                    .acts_on(launch.space.as_str().to_owned())
                    .on_click(cx.listener(|peer, _, _, cx| {
                        if let Some(launch) = &mut peer.launch
                            && launch.pending.is_none()
                        {
                            launch.choice = None;
                            cx.notify();
                        }
                    })),
            );
        }
        section
            .child(self.bindings(launch, settings, cx))
            .child(Self::toggle(true, cx))
    }

    fn local_fallback_button(&self, cx: &mut Context<Self>) -> ui::Button {
        button("peer-host-local", format!("Use {}", self.name))
            .small()
            .name(format!("Start the thread on {}", self.name))
            .acts_on(self.device.clone())
            .on_click(cx.listener(|peer, device: &String, _, cx| {
                if device == &peer.device
                    && let Some(launch) = &mut peer.launch
                    && launch.pending.is_none()
                {
                    launch.choice = None;
                    cx.notify();
                }
            }))
    }

    fn toggle(enabled: bool, cx: &mut Context<Self>) -> ui::Button {
        button(
            "peer-balance",
            if enabled {
                "Turn off load balancing"
            } else {
                "Turn on load balancing"
            },
        )
        .small()
        .quiet()
        .acts_on(if enabled { "turn-off" } else { "turn-on" })
        .on_click(cx.listener(move |peer, _, window, cx| {
            let restore_choice = if enabled {
                peer.launch
                    .as_ref()
                    .filter(|l| l.pending.is_none())
                    .and_then(|l| l.choice.clone())
            } else {
                None
            };
            let changed = peer.change(window, cx, restore_choice, |settings| {
                if settings.enabled != enabled {
                    return false;
                }
                settings.enabled = !enabled;
                true
            });
            if changed
                && enabled
                && let Some(launch) = &mut peer.launch
                && launch.pending.is_none()
            {
                launch.choice = None;
            }
        }))
    }

    /// The user binds spaces by hand. Names are shown and never matched.
    fn bindings(&self, launch: &Launch, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let space = launch.space.as_str().to_owned();
        let mut section = column().gap(px(4.));
        if let Some(group) = settings.group(&self.device, &space) {
            let others: Vec<_> = group
                .members
                .iter()
                .filter(|m| m.device != self.device)
                .map(|m| visible(&m.label).into_owned())
                .collect();
            return section
                .child(small(if others.is_empty() {
                    "Bound for balancing. Join this group from a space on another computer."
                        .to_owned()
                } else {
                    format!("Bound with {}.", others.join(", "))
                }))
                .child(
                    button("peer-unbind", "Unbind this space")
                        .small()
                        .quiet()
                        .acts_on((self.device.clone(), space))
                        .on_click(cx.listener(
                            |peer, (device, space): &(String, String), window, cx| {
                                peer.change(window, cx, None, |settings| {
                                    if settings.group(device, space).is_none() {
                                        return false;
                                    }
                                    settings.unbind(device, space);
                                    true
                                });
                            },
                        )),
                );
        }
        section = section
            .child(small(
                "Bind this space to spaces on other computers to balance between them.",
            ))
            .child(
                button("peer-bind", "Start a group with this space")
                    .small()
                    .quiet()
                    .acts_on(space.clone())
                    .on_click(cx.listener(|peer, space: &String, window, cx| {
                        let Some(member) = peer
                            .launch
                            .as_ref()
                            .filter(|l| l.space.as_str() == space.as_str())
                            .and_then(|l| peer.member(&l.space))
                        else {
                            return;
                        };
                        let mut refused = false;
                        peer.change(window, cx, None, |settings| {
                            let ok = settings.bind(member, None);
                            refused = !ok;
                            ok
                        });
                        if refused && let Some(launch) = &mut peer.launch {
                            launch.notice = Some(
                                "Couldn’t bind this space. Check group limits or unbind it first."
                                    .into(),
                            );
                            cx.notify();
                        }
                    })),
            );
        let open = settings
            .groups
            .iter()
            .filter(|g| g.members.iter().all(|m| m.device != self.device));
        for (index, group) in open.enumerate() {
            let labels: Vec<_> = group
                .members
                .iter()
                .map(|m| visible(&m.label).into_owned())
                .collect();
            section = section.child(
                div()
                    .debug_selector(move || format!("peer-join-{index}"))
                    .child(
                        button(("peer-join", index), format!("Join {}", labels.join(", ")))
                            .small()
                            .quiet()
                            .acts_on((group.id.clone(), space.clone()))
                            .on_click(cx.listener(
                                |peer, (group, space): &(String, String), window, cx| {
                                    let Some(member) = peer
                                        .launch
                                        .as_ref()
                                        .filter(|l| l.space.as_str() == space.as_str())
                                        .and_then(|l| peer.member(&l.space))
                                    else {
                                        return;
                                    };
                                    let mut refused = false;
                                    peer.change(window, cx, None, |settings| {
                                        let ok = settings.bind(member, Some(group.as_str()));
                                        refused = !ok;
                                        ok
                                    });
                                    if refused && let Some(launch) = &mut peer.launch {
                                        launch.notice = Some(
                                            "Couldn’t bind this space. Check group limits or unbind it first."
                                                .into(),
                                        );
                                        cx.notify();
                                    }
                                },
                            )),
                    ),
            );
        }
        section
    }
}
