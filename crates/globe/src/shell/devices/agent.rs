//! A device request belongs to one panel, thread, provider and turn. Scanning
//! does not open a target, and capturing does not grant permission to send it.
use super::*;
use access::{Access, Opened};
use globe_engine::engine::cli::devices::{self, Action as RequestAction, Open, Owner, Request};
use serde_json::{Value, json};

const EXPIRED: &str = "The device request expired or the active chat changed.";
const REFUSED: &str = "The user declined the device request. Do not retry without asking.";
const MISSING: &str = "No matching device is available. Call device_list for current ids.";
const WINDOW: Duration = Duration::from_secs(270);

pub(super) struct Pending {
    pub id: String,
    pub origin: String,
    pub stage: Stage,
    expires: Instant,
    _timeout: Task<()>,
}

pub(super) enum Stage {
    Find(Option<Open>),
    Inventory,
    Choose(Open),
    Capture(Opened),
    Review(Opened, Screen),
    Close(Vec<Opened>, bool),
}

impl Session {
    fn offer(&self, action: RequestAction) -> Result<Stage, &'static str> {
        let access = self.access.as_ref().ok_or(EXPIRED)?;
        match action {
            RequestAction::List => Ok(Stage::Find(None)),
            RequestAction::Open(input) => {
                if self.service.is_none() || self.listing.targets.is_empty() {
                    Ok(Stage::Find(Some(input)))
                } else if self
                    .listing
                    .targets
                    .iter()
                    .any(|t| access.matches(t, &input))
                {
                    Ok(Stage::Choose(input))
                } else {
                    Err(MISSING)
                }
            }
            RequestAction::Screenshot(input) => access
                .capture(input.device_id.as_deref())
                .map(Stage::Capture),
            RequestAction::Close(input) => {
                let devices = access.closing(input.device_id.as_deref(), input.shutdown)?;
                Ok(Stage::Close(devices, input.shutdown))
            }
        }
    }
}

impl Shell {
    fn active_device_owner(&self, owner: &Owner, cx: &App) -> bool {
        self.device_origin(&owner.thread, cx).as_ref() == Some(&owner.project)
            && self
                .engine
                .thread(&owner.thread)
                .is_some_and(|t| t.read(Owner::current).as_ref() == Some(owner))
    }

    pub(in crate::shell) fn request_device(
        &mut self,
        id: String,
        thread: String,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_device_request(cx);
        let owner = request.owner;
        if thread != owner.thread
            || !self.active_device_owner(&owner, cx)
            || self
                .chat_in_front(window, cx)
                .is_none_or(|c| c.read(cx).id() != thread)
        {
            self.engine.answer_desktop_tool(
                id,
                Err("Return to the requesting local chat before using Devices.".into()),
            );
            return;
        }
        if self.devices.pairing.is_some()
            || self
                .devices
                .session
                .as_ref()
                .is_some_and(|s| s.request.is_some() || s.movie.is_some() || s.job.is_some())
        {
            self.engine.answer_desktop_tool(
                id,
                Err("Finish the current device request, preview or recording first.".into()),
            );
            return;
        }
        if self.panel != Some(Panel::Devices) {
            match &request.action {
                RequestAction::List | RequestAction::Open(_) => {}
                RequestAction::Close(input) if input.device_id.is_none() && !input.shutdown => {
                    self.engine.answer_desktop_tool(id, Ok(json!({})));
                    return;
                }
                _ => {
                    self.engine
                        .answer_desktop_tool(id, Err(access::NOT_OPEN.into()));
                    return;
                }
            }
            self.open_panel(Panel::Devices, window, cx);
        }
        let space = &self.spaces[self.active];
        let chat = &space.threads[space.selected];
        let Some(state) = self
            .devices
            .session
            .as_mut()
            .filter(|s| s.project == owner.project && s.thread == Some(chat.entity_id()))
        else {
            self.engine.answer_desktop_tool(id, Err(EXPIRED.into()));
            return;
        };
        if state.access.as_ref().is_none_or(|a| a.owner != owner) {
            state.access = Some(Access::new(owner));
        }
        let stage = match state.offer(request.action) {
            Ok(Stage::Close(devices, false)) if devices.is_empty() => {
                self.engine.answer_desktop_tool(id, Ok(json!({})));
                return;
            }
            Ok(stage) => stage,
            Err(error) => {
                self.engine.answer_desktop_tool(id, Err(error.into()));
                return;
            }
        };
        let summary = chat.read(cx).summary();
        let origin = format!(
            "{} · {} · {}",
            space.project.name(),
            summary.model.provider.name(),
            summary.title
        );
        let ticket = id.clone();
        let timeout = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WINDOW).await;
            let _ = this.update(cx, |shell, cx| shell.cancel_device_request(&ticket, cx));
        });
        state.confirming = false;
        state.drag = None;
        state.message = None;
        state.request = Some(Pending {
            id,
            origin: globe_core::readable::visible(&origin).replace(['\n', '\t'], " "),
            stage,
            expires: Instant::now() + WINDOW,
            _timeout: timeout,
        });
        self.page_scroll = ScrollHandle::new();
        cx.notify();
    }

    pub(super) fn finish_device(&mut self, result: Result<Value, &'static str>, cx: &mut App) {
        let Some(state) = &mut self.devices.session else {
            return;
        };
        let Some(pending) = state.request.take() else {
            return;
        };
        state.job = None;
        if let Stage::Review(_, shot) = pending.stage {
            cx.drop_image(shot.image, None);
        }
        state.message = match result.as_ref().err().copied() {
            Some(REFUSED) => None,
            error => error.map(Err),
        };
        self.engine
            .answer_desktop_tool(pending.id, result.map_err(str::to_owned));
    }

    pub(in crate::shell) fn cancel_device_request(&mut self, id: &str, cx: &mut Context<Self>) {
        self.dismiss_request(id, EXPIRED, cx);
    }

    pub(super) fn decline_device(&mut self, id: &str, cx: &mut Context<Self>) {
        self.dismiss_request(id, REFUSED, cx);
    }

    fn dismiss_request(&mut self, id: &str, reason: &'static str, cx: &mut Context<Self>) {
        if self
            .devices
            .session
            .as_ref()
            .and_then(|s| s.request.as_ref())
            .is_some_and(|r| r.id == id)
        {
            self.finish_device(Err(reason), cx);
            cx.notify();
        }
    }

    pub(in crate::shell) fn refresh_device_request(&mut self, cx: &mut Context<Self>) {
        let Some(state) = &self.devices.session else {
            return;
        };
        let Some(access) = &state.access else { return };
        let active = self.panel == Some(Panel::Devices)
            && self.active_device_owner(&access.owner, cx)
            && self.spaces[self.active]
                .threads
                .get(self.spaces[self.active].selected)
                .is_some_and(|chat| Some(chat.entity_id()) == state.thread);
        if !active
            || state
                .request
                .as_ref()
                .is_some_and(|r| Instant::now() >= r.expires)
        {
            self.finish_device(Err(EXPIRED), cx);
            if !active && let Some(state) = &mut self.devices.session {
                state.access = None;
            }
            cx.notify();
        }
    }

    pub(super) fn accept_device(
        &mut self,
        id: &str,
        choice: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_device_request(cx);
        let Some(state) = self.devices.session.as_ref() else {
            return;
        };
        let Some(request) = state
            .request
            .as_ref()
            .filter(|r| r.id == id && state.job.is_none())
        else {
            return;
        };
        let Some(access) = &state.access else { return };
        match &request.stage {
            Stage::Find(_) => {
                let roots = self
                    .spaces
                    .iter()
                    .map(|s| s.project.root.clone())
                    .collect::<Vec<_>>();
                let sdk = state.service.clone();
                self.device_job(
                    Phase::Scan,
                    window,
                    cx,
                    move |stop| {
                        let sdk = sdk.unwrap_or_else(|| Service::locate(&roots));
                        let listing = sdk.discover(stop);
                        Ok((sdk, listing))
                    },
                    |shell, (sdk, listing), _, cx| {
                        let Some(state) = &mut shell.devices.session else {
                            return;
                        };
                        state.clear_screen(cx);
                        let Some(request) = &mut state.request else {
                            return;
                        };
                        let Stage::Find(query) = &mut request.stage else {
                            return;
                        };
                        let Some(access) = &mut state.access else {
                            return;
                        };
                        access.refresh(&listing);
                        state.service = Some(sdk);
                        state.listing = listing;
                        if let Some(input) = query.take() {
                            if state
                                .listing
                                .targets
                                .iter()
                                .any(|t| access.matches(t, &input))
                            {
                                request.stage = Stage::Choose(input);
                            } else {
                                shell.finish_device(Err(MISSING), cx);
                            }
                        } else {
                            request.stage = Stage::Inventory;
                        }
                    },
                );
            }
            Stage::Inventory => {
                self.finish_device(Ok(access.inventory(&state.listing)), cx);
            }
            Stage::Choose(input) => {
                let Some(target) = state
                    .listing
                    .targets
                    .iter()
                    .find(|t| {
                        choice == Some(access.id(&t.device).as_str()) && access.matches(t, input)
                    })
                    .cloned()
                else {
                    return;
                };
                let selected = target.device.clone();
                if target.state == State::Running {
                    self.device_opened(&selected, target, window, cx);
                } else if let Some(sdk) = state.service.clone() {
                    self.device_job(
                        Phase::Command,
                        window,
                        cx,
                        move |stop| {
                            let (listing, running) = sdk.boot(&selected, stop)?;
                            Ok((selected, listing, running))
                        },
                        |shell, (selected, listing, running), window, cx| {
                            if let Some(state) = &mut shell.devices.session {
                                if let Some(access) = &mut state.access {
                                    access.refresh(&listing);
                                }
                                state.listing = listing;
                            }
                            shell.device_opened(&selected, running, window, cx);
                        },
                    );
                }
            }
            Stage::Capture(opened) => {
                let Some(sdk) = state.service.clone() else {
                    return;
                };
                let opened = opened.clone();
                self.device_job(
                    Phase::Snapshot,
                    window,
                    cx,
                    move |stop| {
                        let frame = sdk.shareable_frame(&opened.target, stop)?;
                        Ok((
                            opened,
                            Screen {
                                png: frame.png,
                                size: frame.size,
                                image: pictures::drawn(frame.preview),
                            },
                        ))
                    },
                    |shell, (opened, screen), _, _| {
                        if let Some(request) = shell
                            .devices
                            .session
                            .as_mut()
                            .and_then(|s| s.request.as_mut())
                        {
                            request.stage = Stage::Review(opened, screen);
                        }
                    },
                );
            }
            Stage::Review(opened, screen) => {
                let reply =
                    devices::screenshot(access.summary(&opened.target), &screen.png, screen.size);
                self.finish_device(Ok(reply), cx);
            }
            Stage::Close(targets, shutdown) => {
                let targets = targets.clone();
                if *shutdown {
                    let Some(sdk) = state.service.clone() else {
                        return;
                    };
                    let [opened] = targets.as_slice() else { return };
                    let target = opened.target.clone();
                    self.device_job(
                        Phase::Command,
                        window,
                        cx,
                        move |stop| {
                            sdk.shutdown(&target, stop)?;
                            Ok(targets)
                        },
                        |shell, targets, _, cx| shell.devices_closed(&targets, true, cx),
                    );
                } else {
                    self.devices_closed(&targets, false, cx);
                }
            }
        }
        cx.notify();
    }

    fn device_job<T: Send + 'static>(
        &mut self,
        phase: Phase,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(&AtomicBool) -> Result<T, &'static str> + Send + 'static,
        finish: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(state) = &mut self.devices.session else {
            return;
        };
        let Some(request) = &state.request else {
            return;
        };
        let id = request.id.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { work(&stop) }).await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.refresh_device_request(cx);
                let Some(state) = shell
                    .devices
                    .session
                    .as_mut()
                    .filter(|s| s.request.as_ref().is_some_and(|r| r.id == id))
                else {
                    return;
                };
                state.job = None;
                match result {
                    Ok(value) => finish(shell, value, window, cx),
                    Err(error) => shell.finish_device(Err(error), cx),
                }
                cx.notify();
            });
        });
        state.job = Some(Job {
            phase,
            cancel,
            _task: task,
        });
    }

    fn device_opened(
        &mut self,
        choice: &Device,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = &mut self.devices.session else {
            return;
        };
        let Some(access) = &mut state.access else {
            return;
        };
        let result = access.open(choice, &target);
        if result.is_ok() {
            self.devices.select(&target.device, window, cx);
        }
        self.finish_device(result, cx);
    }

    fn devices_closed(&mut self, targets: &[Opened], shutdown: bool, cx: &mut Context<Self>) {
        let Some(state) = &mut self.devices.session else {
            return;
        };
        for item in targets {
            if let Some(access) = &mut state.access {
                access.remove(&item.id);
            }
            if self.devices.choices.get(&state.project) == Some(&item.target.device) {
                self.devices.choices.remove(&state.project);
                state.clear_screen(cx);
            }
            if shutdown {
                state
                    .listing
                    .targets
                    .retain(|t| t.device != item.target.device);
            }
        }
        self.finish_device(Ok(json!({})), cx);
    }
}
