use super::*;
use crate::{
    press::Fixed,
    ui::{self, button},
};
use gpui_component::input::Input;
use service::{Key, is_emulator};
use std::{cell::Cell, rc::Rc};

fn column() -> Div {
    div().flex().flex_col().gap(px(10.)).min_w_0()
}
fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(8.))
}
fn card() -> Div {
    column().w_full().bg(ui::RAISED).rounded(px(12.)).p(px(16.))
}
fn title(value: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::STRONG)
        .child(value.into())
}
fn note(value: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(ui::MUTED)
        .child(value.into())
}

impl Device {
    fn label(&self) -> &'static str {
        match self {
            Self::Simulator(_) => "iOS Simulator",
            Self::Avd(_) => "Android virtual device",
            Self::Android(serial) if is_emulator(serial) => "Android Emulator",
            Self::Android(_) => "Android device",
        }
    }
    fn key(&self) -> String {
        match self {
            Self::Simulator(value) => format!("ios:{value}"),
            Self::Android(value) => format!("adb:{value}"),
            Self::Avd(value) => format!("avd:{value}"),
        }
    }
}

impl Shell {
    pub(in crate::shell) fn devices_panel(&self, cx: &mut Context<Self>) -> Div {
        if let Some(pairing) = &self.devices.pairing {
            return pairing.view(cx);
        }
        let Some(state) = self.devices.session.as_ref() else {
            return card().child(title("Local devices")).child(note(
                "Open a project on this computer to use its local simulators and Android devices.",
            ));
        };
        if let Some(request) = &state.request {
            return request.view(state, cx);
        }
        let locked = state.movie.is_some() || state.busy();
        let scanning = state.phase() == Some(Phase::Scan);
        let mut page=column().w_full().gap(px(16.))
            .child(card().child(row().justify_between()
                .child(title(self.spaces[self.active].project.name()))
                .child(button("device-scan",if scanning{"Searching…"}else if state.service.is_some(){"Refresh devices"}else{"Find devices"})
                    .main().when(locked,|b|b.off("Wait for the request or finish the recording first."))
                    .acts_on(Fixed).on_click(cx.listener(|shell,_,_,cx|shell.scan_devices(cx)))))
                .child(note("Find iOS simulators and Android devices on this computer. Searching can start ADB. Choose a device before capturing its screen.")));
        if let Some(message) = &state.message {
            page = page.child(match message {
                Ok(text) => note(text.clone()).text_color(ui::GOOD),
                Err(why) => note(*why).text_color(ui::DANGER),
            });
        }
        if let Some(access) = &state.access
            && !access.opened.is_empty()
        {
            let mut grants = card()
                .child(title("Open for this chat"))
                .child(note("Each screenshot needs your approval. Removing a device leaves it running. Closing Devices or ending this turn removes them all."));
            for (index, opened) in access.opened.iter().enumerate() {
                grants = grants.child(
                    row()
                        .justify_between()
                        .child(div().child(opened.display_name()))
                        .child(
                            button(("device-revoke", index), "Remove")
                                .quiet()
                                .small()
                                .name(format!("Remove {} from this chat", opened.display_name()))
                                .acts_on(opened.id.clone())
                                .on_click(cx.listener(|shell, id: &String, _, cx| {
                                    if let Some(access) = shell
                                        .devices
                                        .session
                                        .as_mut()
                                        .filter(|s| s.request.is_none())
                                        .and_then(|s| s.access.as_mut())
                                    {
                                        access.remove(id);
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
            page = page.child(grants);
        }
        if state.busy() {
            page = page.child(
                row()
                    .child(note(if scanning {
                        "Checking local developer tools…"
                    } else {
                        "Waiting for the device…"
                    }))
                    .child(
                        button("device-cancel", "Cancel")
                            .quiet()
                            .small()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(session) = &mut s.devices.session {
                                    session.job = None;
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        if let Some(target) = self.devices.selected() {
            page = page.child(state.inspector(target, cx));
        }
        let mut list = card().child(title("Available devices"));
        if state.service.is_some() && state.listing.targets.is_empty() && state.message.is_none() {
            list=list.child(note("No devices found. Add a simulator in Xcode, create a virtual device in Android Studio or connect a phone with USB debugging enabled."));
        }
        for (index, target) in state.listing.targets.iter().enumerate() {
            let id = target.device.clone();
            let selected = self.devices.choices.get(&state.project) == Some(&id);
            let status = match target.state {
                State::Running => "Running",
                State::Stopped => "Stopped",
                State::Unauthorized => "Needs authorization",
                State::Offline => "Unavailable",
            };
            list = list.child(
                row()
                    .justify_between()
                    .child(
                        column()
                            .gap(px(2.))
                            .child(div().child(target.display_name()))
                            .child(note(format!("{} · {status}", id.label()))),
                    )
                    .child(
                        button(
                            format!("select-device-{index}"),
                            if selected { "Selected" } else { "Choose" },
                        )
                        .selected(selected)
                        .small()
                        .name(format!("Choose {}", target.display_name()))
                        .when(locked || selected, |b| {
                            b.off(if selected {
                                "Already selected"
                            } else {
                                "Finish the current request or recording first."
                            })
                        })
                        .acts_on(id.key())
                        .on_click(cx.listener(
                            move |shell, _, window, cx| {
                                shell.devices.select(&id, window, cx);
                                cx.notify();
                            },
                        )),
                    ),
            );
        }
        for issue in &state.listing.issues {
            list = list.child(note(*issue).text_color(ui::WARNING));
        }
        if state.service.is_some() {
            page = page.child(list);
        }
        page.child(self.pool_view(state, cx))
    }
}

impl agent::Pending {
    fn view(&self, state: &Session, cx: &mut Context<Shell>) -> Div {
        use agent::Stage;
        let mut panel = card().child(note(self.origin.clone()));
        let mut actions = row();
        if let Some(phase) = state.phase() {
            panel = panel.child(title(match phase {
                Phase::Scan => "Finding local devices…",
                Phase::Snapshot => "Preparing a private preview…",
                _ => "Waiting for the device…",
            }));
        } else if let Some(access) = &state.access {
            let accept = |button: ui::Button, cx: &mut Context<Shell>| {
                button
                    .acts_on(self.id.clone())
                    .on_click(cx.listener(|s, id: &String, w, cx| {
                        s.accept_device(id, None, w, cx);
                    }))
            };
            match &self.stage {
                Stage::Find(input) => {
                    panel = panel.child(title("Find devices for this chat?"))
                        .child(note("Globe will check local developer tools and may start Android Debug Bridge. Nothing leaves this computer until you confirm."))
                        .child(note(if input.is_some() {
                            "You’ll choose which device to open after the scan."
                        } else {
                            "You’ll review the device list before sharing it."
                        }));
                    actions = actions.child(accept(
                        button("device-request-scan", "Find devices").main(),
                        cx,
                    ));
                }
                Stage::Inventory => {
                    panel = panel.child(title("Share this device list?"))
                        .child(note("The agent receives the names, versions, IDs, availability and open status shown here. Connected phones get temporary IDs. No screenshots are included."));
                    let mut count = 0;
                    for target in &state.listing.targets {
                        if !matches!(target.state, State::Running | State::Stopped) {
                            continue;
                        }
                        count += 1;
                        let id = access.id(&target.device);
                        let status = if access.opened.iter().any(|d| d.id == id) {
                            "Open in this chat"
                        } else if target.state == State::Running {
                            "Running"
                        } else {
                            "Stopped"
                        };
                        panel = panel.child(
                            column()
                                .gap(px(2.))
                                .child(div().child(format!(
                                    "{} · {} · {status}",
                                    target.name,
                                    target.device.label()
                                )))
                                .child(note(format!("{} {id}", target.version))),
                        );
                    }
                    if count == 0 {
                        panel = panel.child(note("No available devices found."));
                    }
                    for issue in &state.listing.issues {
                        panel = panel.child(note(*issue).text_color(ui::WARNING));
                    }
                    actions = actions.child(accept(
                        button("device-request-share-list", "Share list").main(),
                        cx,
                    ));
                }
                Stage::Choose(input) => {
                    panel = panel.child(title("Choose a device for this chat"))
                        .child(note("Opening shares its name, version and ID for this turn. The agent can request screenshots, each with your approval. Only you can control the device."));
                    for (index, target) in state.listing.targets.iter().enumerate() {
                        if !access.matches(target, input) {
                            continue;
                        }
                        let label = if target.state == State::Stopped {
                            "Start and open"
                        } else {
                            "Open"
                        };
                        let id = access.id(&target.device);
                        panel = panel.child(
                            row()
                                .justify_between()
                                .child(
                                    column()
                                        .gap(px(2.))
                                        .child(div().child(target.display_name()))
                                        .child(note(format!("{} · {id}", target.device.label()))),
                                )
                                .child(
                                    button(("device-request-open", index), label)
                                        .name(format!("{label} {}", target.display_name()))
                                        .acts_on((self.id.clone(), id))
                                        .on_click(cx.listener(
                                            |s, (ticket, id): &(String, String), w, cx| {
                                                s.accept_device(ticket, Some(id), w, cx);
                                            },
                                        )),
                                ),
                        );
                    }
                }
                Stage::Capture(opened) => {
                    panel = panel.child(title("Capture one screenshot for review?"))
                        .child(div().child(opened.display_name()))
                        .child(note("Hide notifications and private information first. You’ll see the image before deciding whether to share it with this agent."));
                    actions = actions.child(accept(
                        button("device-request-capture", "Capture for review").main(),
                        cx,
                    ));
                }
                Stage::Review(opened, shot) => {
                    panel = panel.child(title("Share this screenshot with the agent?"))
                        .child(note(format!("{} · {} × {} pixels",opened.display_name(),shot.size.0,shot.size.1)))
                        .child(shot.display(false,cx))
                        .child(note("Only this image will be sent. The agent’s provider may keep it in the conversation."));
                    actions = actions.child(accept(
                        button("device-request-share", "Share this image").main(),
                        cx,
                    ));
                }
                Stage::Close(targets, shutdown) => {
                    panel = panel.child(title(if *shutdown {
                        "Shut down this device?"
                    } else {
                        "Remove from this chat?"
                    }));
                    for item in targets {
                        panel = panel.child(div().child(item.display_name()));
                    }
                    let confirm = if *shutdown {
                        panel = panel.child(
                            note("Open apps will stop. Unsaved changes may be lost.")
                                .text_color(ui::WARNING),
                        );
                        button("device-request-close", "Shut down and remove").danger()
                    } else {
                        panel = panel.child(note("The devices will keep running."));
                        button("device-request-close", "Remove")
                    };
                    actions = actions.child(accept(confirm, cx));
                }
            }
        }
        let cancel = if state.job.is_some() {
            "Cancel"
        } else if matches!(self.stage, Stage::Review(..)) {
            "Discard"
        } else {
            "Decline"
        };
        panel.child(
            actions.child(
                button("device-request-decline", cancel)
                    .quiet()
                    .acts_on(self.id.clone())
                    .on_click(cx.listener(|s, id: &String, _, cx| s.decline_device(id, cx))),
            ),
        )
    }
}

impl Session {
    fn inspector(&self, target: &Target, cx: &mut Context<Shell>) -> Div {
        let id = &target.device;
        let live = self.phase() == Some(Phase::Live);
        let reading = self.phase() == Some(Phase::Snapshot);
        let mut panel = card().child(
            row()
                .justify_between()
                .child(title(target.display_name()))
                .child(note(id.label())),
        );
        match target.state {
            State::Unauthorized => {
                return panel.child(note(
                    "Unlock the Android device and review the USB debugging prompt, then refresh.",
                ));
            }
            State::Offline => {
                return panel.child(note(
                    "Wait for the device to start or reconnect it, then refresh.",
                ));
            }
            State::Stopped => return panel
                .child(row().child(self.control(id, "device-start", "Start", Action::Start, cx)))
                .child(note(
                    "Starting a simulator or emulator leaves it running when you close Devices.",
                )),
            State::Running => {}
        }
        let mut preview = row()
            .child(
                button(
                    "device-preview",
                    if reading {
                        "Capturing…"
                    } else {
                        "Preview once"
                    },
                )
                .when(self.busy() || reading || live, |b| {
                    b.off("Pause the live preview or finish the pending action first.")
                })
                .acts_on(id.key())
                .on_click(cx.listener(|s, _, _, cx| s.capture_device(false, cx))),
            )
            .child(
                button(
                    "device-live",
                    if live {
                        "Pause preview"
                    } else {
                        "Live preview"
                    },
                )
                .main()
                .when(self.busy() || reading, |b| {
                    b.off("Wait for this action to finish.")
                })
                .acts_on((id.key(), if live { "pause" } else { "start" }))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if live {
                        if let Some(state) = &mut s.devices.session {
                            state.job = None;
                            cx.notify();
                        }
                    } else {
                        s.capture_device(true, cx);
                    }
                })),
            );
        if self.screen.is_some() {
            preview = preview
                .child(
                    button("device-attach", "Add to draft")
                        .when(self.thread.is_none(), |b| {
                            b.off("Open Devices from a local chat.")
                        })
                        .when(
                            live || reading || self.busy() || self.movie.is_some(),
                            |b| b.off("Pause preview and finish recording to attach this frame."),
                        )
                        .acts_on((id.key(), self.thread))
                        .on_click(cx.listener(|shell, _, window, cx| {
                            if let Err(why) = shell.attach_device(window, cx)
                                && let Some(stage) = &mut shell.devices.session
                            {
                                stage.message = Some(Err(why));
                                cx.notify();
                            }
                        })),
                )
                .child(
                    button("device-copy", "Copy screenshot")
                        .small()
                        .when(live || reading || self.busy(), |b| {
                            b.off("Pause preview to copy the current screen.")
                        })
                        .acts_on(id.key())
                        .on_click(cx.listener(|shell, _, _, cx| {
                            if let Some(state) = &mut shell.devices.session
                                && state.job.is_none()
                                && let Some(frame) = &state.screen
                            {
                                let image = Image::from_bytes(ImageFormat::Png, frame.png.clone());
                                cx.write_to_clipboard(ClipboardItem::new_image(&image));
                                state.message = Some(Ok("Screenshot copied.".into()));
                                cx.notify();
                            }
                        })),
                )
                .child(
                    button("device-clear", "Clear screen")
                        .quiet()
                        .small()
                        .when(self.busy(), |b| b.off("Wait for the current command."))
                        .acts_on(id.key())
                        .on_click(cx.listener(|s, _, _, cx| {
                            if let Some(state) = &mut s.devices.session {
                                state.job = None;
                                state.clear_screen(cx);
                                cx.notify();
                            }
                        })),
                );
        }
        panel = panel.child(preview);
        if let Some(movie) = &self.movie {
            let saving = movie.recording.saving();
            panel = panel.child(
                row()
                    .child(
                        note(if saving {
                            "Saving recording…"
                        } else {
                            "● Recording · up to 30 seconds"
                        })
                        .text_color(ui::DANGER),
                    )
                    .child(
                        button("device-finish-recording", "Stop & save")
                            .small()
                            .when(saving, |b| b.off("Saving…"))
                            .acts_on(id.key())
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(movie) = s
                                    .devices
                                    .session
                                    .as_ref()
                                    .and_then(|state| state.movie.as_ref())
                                {
                                    movie.recording.finish();
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        button("device-discard", "Discard")
                            .quiet()
                            .small()
                            .acts_on(id.key())
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(state) = &mut s.devices.session {
                                    state.movie = None;
                                    state.message = Some(Ok("Recording discarded.".into()));
                                    cx.notify();
                                }
                            })),
                    ),
            );
        } else {
            let format = if matches!(id, Device::Simulator(_)) {
                "MOV"
            } else {
                "raw H.264"
            };
            panel=panel.child(row()
                .child(button("device-record","Record screen").small().when(self.busy(),|b|b.off("Wait for the pending action."))
                    .acts_on(id.key()).on_click(cx.listener(|s,_,_,cx|s.record_device(cx))))
                .child(note(format!("Up to 30 seconds · {format} in Downloads · closing discards an active recording"))));
        }
        let mut body = row().items_start().gap(px(14.));
        if let Some(frame) = &self.screen {
            body = body.child(frame.display(matches!(id, Device::Android(_)) && !self.busy(), cx));
        }
        let mut controls = column().flex_1().min_w(px(218.));
        if matches!(id, Device::Android(_)) {
            controls=controls.child(note("Click to tap or drag to swipe on a preview. Live preview refreshes about once a second."))
                .child(row()
                    .child(self.control(id,"device-back","Back",Action::Key(Key::Back),cx))
                    .child(self.control(id,"device-home","Home",Action::Key(Key::Home),cx))
                    .child(self.control(id,"device-recents","Recents",Action::Key(Key::Recents),cx)))
                .child(Input::new(&self.text).aria_label("Text for Android").disabled(self.busy()).w_full())
                .child(row()
                    .child(button("device-type","Type on device").small().when(self.busy(),|b|b.off("Wait for the pending action."))
                        .acts_on(id.key()).on_click(cx.listener(|s,_,w,cx|{
                            if let Some(state)=&s.devices.session{
                                let text=state.text.read(cx).value().to_string();
                                s.device_action(Action::Text(text),w,cx);
                            }
                        })))
                    .child(self.control(id,"device-enter","Enter",Action::Key(Key::Enter),cx))
                    .child(self.control(id,"device-delete","Delete",Action::Key(Key::Delete),cx)))
                .child(note("Use test text only. Android passes typed text through ADB."))
                .child(row()
                    .child(self.control(id,"device-portrait","Portrait",Action::Rotation(Some(0)),cx))
                    .child(self.control(id,"device-landscape","Landscape",Action::Rotation(Some(1)),cx))
                    .child(self.control(id,"device-rotate","Auto-rotate",Action::Rotation(None),cx)));
        } else {
            controls=controls.child(note("Use Simulator for taps and typing. Globe captures its screen and controls the display settings."))
                .child(row().child(self.control(id,"device-simulator","Open Simulator",Action::ShowSimulator,cx)))
                .child(row().child(self.control(id,"device-contrast","High contrast",Action::Contrast(true),cx))
                    .child(self.control(id,"device-normal","Normal contrast",Action::Contrast(false),cx)));
        }
        controls = controls.child(
            row()
                .child(self.control(id, "device-light", "Light mode", Action::Dark(false), cx))
                .child(self.control(id, "device-dark", "Dark mode", Action::Dark(true), cx)),
        );
        if !id.physical() {
            if self.confirming {
                controls = controls
                    .child(note("Shut down this virtual device? Open apps will stop."))
                    .child(
                        row()
                            .child(self.control(
                                id,
                                "device-shutdown-confirm",
                                "Shut down now",
                                Action::ShutDown,
                                cx,
                            ))
                            .child(
                                button("device-keep-running", "Keep running")
                                    .quiet()
                                    .small()
                                    .acts_on(id.key())
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        if let Some(state) = &mut s.devices.session {
                                            state.confirming = false;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    );
            } else {
                controls = controls.child(
                    row().child(
                        button("device-shutdown", "Shut down…")
                            .quiet()
                            .small()
                            .when(self.busy() || self.movie.is_some(), |b| {
                                b.off("Finish the recording or request first.")
                            })
                            .acts_on(id.key())
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(state) = &mut s.devices.session {
                                    state.confirming = true;
                                    cx.notify();
                                }
                            })),
                    ),
                );
            }
        }
        panel.child(body.child(controls))
    }

    fn control(
        &self,
        id: &Device,
        key: &'static str,
        label: &'static str,
        action: Action,
        cx: &mut Context<Shell>,
    ) -> impl IntoElement + use<> {
        button(key, label)
            .small()
            .when(self.busy(), |b| b.off("Wait for this action to finish."))
            .acts_on(id.key())
            .on_click(cx.listener(move |s, _, w, cx| s.device_action(action.clone(), w, cx)))
    }
}

impl Screen {
    pub(super) fn display(
        &self,
        interactive: bool,
        cx: &mut Context<Shell>,
    ) -> impl IntoElement + use<> {
        let pixels = self.size;
        let scale = (330. / pixels.0 as f32).min(374. / pixels.1 as f32);
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let begin = bounds.clone();
        let end = bounds.clone();
        div()
            .id("device-screen")
            .debug_selector(|| "device-screen".into())
            .w(px(pixels.0 as f32 * scale))
            .h(px(pixels.1 as f32 * scale))
            .flex_shrink_0()
            .relative()
            .child(img(ImageSource::Render(self.image.clone())).size_full())
            .child(
                canvas(move |rect, _, _| bounds.set(rect), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .when(interactive, |surface| {
                surface
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
                            if let Some(state) = &mut shell.devices.session {
                                state.drag =
                                    map_point(begin.get(), pixels, event.position).map(|start| {
                                        Drag {
                                            start,
                                            size: pixels,
                                            at: Instant::now(),
                                        }
                                    });
                                cx.stop_propagation();
                            }
                        }),
                    )
                    .on_hover(cx.listener(|s, over: &bool, _, _| {
                        if !over && let Some(state) = &mut s.devices.session {
                            state.drag = None;
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |shell, event: &MouseUpEvent, w, cx| {
                            let Some(drag) = shell
                                .devices
                                .session
                                .as_mut()
                                .and_then(|state| state.drag.take())
                            else {
                                return;
                            };
                            if drag.size != pixels {
                                return;
                            }
                            let Some(mut to) = map_point(end.get(), pixels, event.position) else {
                                return;
                            };
                            if to.0.abs_diff(drag.start.0).max(to.1.abs_diff(drag.start.1)) as f32
                                * scale
                                < 4.
                            {
                                to = drag.start;
                            }
                            let millis = drag.at.elapsed().as_millis().min(1800) as u32;
                            shell.device_action(
                                Action::Gesture {
                                    size: pixels,
                                    from: drag.start,
                                    to,
                                    millis,
                                },
                                w,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
            })
    }
}

fn map_point(bounds: Bounds<Pixels>, pixels: (u32, u32), at: Point<Pixels>) -> Option<(u32, u32)> {
    let local = at - bounds.origin;
    let x = f32::from(local.x) / f32::from(bounds.size.width);
    let y = f32::from(local.y) / f32::from(bounds.size.height);
    if !(0.0..1.).contains(&x) || !(0.0..1.).contains(&y) {
        return None;
    }
    Some(((pixels.0 as f32 * x) as u32, (pixels.1 as f32 * y) as u32))
}
