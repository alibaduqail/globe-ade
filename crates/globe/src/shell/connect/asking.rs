//! A device that wants to join. A card says so wherever the person is, and takes
//! neither the screen nor the keyboard. It opens a sheet with the code. Only
//! that makes a code, because each opening makes one.

use super::{
    GlobeConnect, Going, Look, around, bright, buttons, code_view, column, control, danger, remove,
    text, title,
};
use crate::{
    press::{Fixed, Serial},
    shell::{
        SIDEBAR_TOP,
        phone::{line, warning},
    },
};
use globe_host::connect::{Ask, Request, State};
use gpui::{prelude::*, *};
use gpui_component::FocusTrapElement;
use std::collections::HashSet;

const EDGE: Pixels = px(16.);

/// The sheet, which is about one device. Its request has another number when it
/// asks again.
struct Sheet {
    device: String,
    /// The person approved this request, and the host hasn't said that it is in.
    approving: Option<u64>,
    /// What had the keyboard before.
    previous: FocusHandle,
}

pub(in crate::shell) struct Asking {
    connect: Entity<GlobeConnect>,
    /// As they were drawn.
    requests: Vec<Request>,
    /// The devices that the person has seen. They stay in the settings for as
    /// long as they ask.
    later: HashSet<String>,
    sheet: Option<Sheet>,
    pub(in crate::shell) focus: FocusHandle,
    /// Has the keyboard when nothing else does.
    shell: FocusHandle,
}

impl Asking {
    pub fn new(
        connect: Entity<GlobeConnect>,
        shell: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe_in(&connect, window, Self::hear).detach();
        cx.subscribe_in(&connect, window, |this, _, look: &Look, window, cx| {
            this.look(&look.0, window, cx);
        })
        .detach();
        Self {
            connect,
            requests: Vec::new(),
            later: HashSet::new(),
            sheet: None,
            focus: cx.focus_handle(),
            shell,
        }
    }

    /// Whether the sheet is open, over everything else.
    pub fn is_open(&self) -> bool {
        self.sheet.is_some()
    }

    fn hear(&mut self, connect: Entity<GlobeConnect>, window: &mut Window, cx: &mut Context<Self>) {
        let requests = &connect.read(cx).status.requests;
        let changed = self.requests != *requests;
        if !changed && self.sheet.is_none() {
            return;
        }
        if changed {
            let next = self.next().map(|one| one.device.clone());
            let old = std::mem::replace(&mut self.requests, requests.clone());
            let known = |one: &Request| old.iter().any(|old| old.device == one.device);
            if self.requests.iter().any(|one| !one.approved && !known(one))
                && !window.is_window_active()
            {
                window.request_attention();
            }
            if self.next().map(|one| &one.device) != next.as_ref() {
                self.release(window, cx);
            }
        }
        cx.notify();
    }

    fn request(&self, device: &str) -> Option<&Request> {
        self.requests.iter().find(|one| one.device == device)
    }

    /// The one that the card is about.
    fn next(&self) -> Option<&Request> {
        let new = |one: &&Request| !self.later.contains(&one.device);
        self.requests.iter().find(new)
    }

    fn ask(&self, ask: Ask, cx: &App) {
        self.connect.read(cx).ask(ask);
    }

    pub(super) fn look(&mut self, device: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.request(device) else {
            return;
        };
        if !request.open && !request.approved {
            self.ask(Ask::Open(request.join), cx);
        }
        let previous = match self.sheet.take() {
            Some(sheet) => sheet.previous,
            None => window.focused(cx).unwrap_or_else(|| self.shell.clone()),
        };
        self.sheet = Some(Sheet {
            device: device.into(),
            approving: None,
            previous,
        });
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The card is going. Whoever reached it with the keyboard goes on behind it.
    fn release(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_none() && self.focus.contains_focused(window, cx) {
            window.focus(&self.shell, cx);
        }
    }

    /// The card goes, and the request stays in the settings.
    fn hide(&mut self, device: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.later.insert(device.into());
        self.release(window, cx);
        cx.notify();
    }

    /// Leaves the sheet without deciding, or done with a device that is in.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.sheet.take() else {
            return;
        };
        if let Some(request) = self.request(&sheet.device) {
            self.ask(Ask::Close(request.join), cx);
        }
        // One that is approved but not in yet shows its code once more.
        if self.approving(&sheet).is_none() {
            self.later.insert(sheet.device);
        }
        window.focus(&sheet.previous, cx);
        cx.notify();
    }

    /// The request whose approval is on its way. A notice says that it failed.
    fn approving(&self, sheet: &Sheet) -> Option<u64> {
        let request = self.request(&sheet.device)?;
        let waits = sheet.approving == Some(request.join) && !request.approved;
        waits.then_some(request.join)
    }

    fn approve(&mut self, join: u64, cx: &mut Context<Self>) {
        self.ask(Ask::Approve(join), cx);
        if let Some(sheet) = &mut self.sheet {
            sheet.approving = Some(join);
        }
        cx.notify();
    }

    fn refuse(&mut self, join: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(Ask::Refuse(join), cx);
        self.close(window, cx);
    }

    /// The person saw too late that the codes differ.
    fn take_back(&mut self, going: &Going, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(remove(going), cx);
        self.close(window, cx);
    }

    fn card(&self, request: &Request, viewport: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let name = text::name(&request.name, request.kind);
        let says = match request.approved {
            true => "is in.",
            false => "wants to join your devices.",
        };
        let device = &request.device;
        let card = div()
            .id("asks-to-join")
            .debug_selector(|| "asks-to-join".into())
            .role(Role::Alert)
            .aria_label(format!("{name} {says}"))
            .track_focus(&self.focus)
            // A click here leaves the keyboard where the person types.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .occlude()
            .w((viewport.width - EDGE * 2.).min(px(340.)))
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgba(0xffffff23))
            .bg(rgb(0x24242d))
            .shadow_lg()
            .text_size(px(14.))
            .child(
                div()
                    .w_full()
                    .child(title(name).truncate())
                    .child(line(says)),
            )
            .child(
                buttons()
                    .justify_end()
                    .child(
                        control("join-later", "Not now")
                            .acts_on(device.clone())
                            .on_click(cx.listener(|this, device: &String, window, cx| {
                                this.hide(device, window, cx);
                            })),
                    )
                    .child(
                        control("join-look", "Look")
                            .acts_on(device.clone())
                            .on_click(cx.listener(|this, device: &String, window, cx| {
                                this.look(device, window, cx);
                            })),
                    ),
            );
        // Under the title bar, which stays free.
        div()
            .absolute()
            .top(SIDEBAR_TOP + px(8.))
            .right(EDGE)
            .child(card)
    }

    fn sheet(&self, sheet: &Sheet, viewport: Size<Pixels>, cx: &mut Context<Self>) -> Div {
        let (name, body) = match self.request(&sheet.device) {
            Some(request) => self.request_view(sheet, request, cx),
            None => (
                "It isn’t asking any more".into(),
                column()
                    .child(title("It isn’t asking any more"))
                    .child(line(
                        "The device stopped, or lost its connection. It can ask again.",
                    ))
                    .child(buttons().child(self.close_button("Close", cx))),
            ),
        };
        let card = div()
            .id("join-sheet")
            .debug_selector(|| "join-sheet".into())
            .role(Role::Dialog)
            .aria_label(name)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close(window, cx);
                }
                // What is behind it hears nothing.
                cx.stop_propagation();
            }))
            .occlude()
            .w((viewport.width - EDGE * 2.).min(px(440.)))
            .max_h(viewport.height - EDGE * 2.)
            .overflow_y_scroll()
            .p(px(22.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgba(0xffffff23))
            .bg(rgb(0x24242d))
            .shadow_lg()
            .text_size(px(14.))
            .child(body)
            .focus_trap("join-sheet", &self.focus);
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(rgba(0x07070c88))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }

    fn close_button(&self, label: &'static str, cx: &mut Context<Self>) -> crate::ui::Button {
        control("join-close", label)
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)))
    }

    /// The sheet's name and what it shows.
    fn request_view(
        &self,
        sheet: &Sheet,
        request: &Request,
        cx: &mut Context<Self>,
    ) -> (SharedString, Div) {
        let connect = self.connect.read(cx);
        let says = text::request(request);
        let name = text::name(&request.name, request.kind);
        let trouble = match &connect.status.state {
            State::Trouble { why, .. } => Some(why.clone()),
            _ => None,
        };
        let notice = connect.status.notice.clone();
        let removal = text::removal(&request.device, &connect.status.devices);
        let had = removal.as_ref().filter(|removal| !removal.also.is_empty());
        let had = had.filter(|_| request.approved).map(|removal| {
            let names = removal
                .also
                .iter()
                .map(|(_, name)| bright(name.clone()).truncate());
            div().w_full().child(line(removal.had)).children(names)
        });
        let join = request.join;
        let waits = self.approving(sheet).is_some() && notice.is_none();
        let choices = match &request.code {
            _ if waits => buttons().child(line("One moment…")),
            Some(_) if request.approved => {
                let devices = match &removal {
                    Some(removal) => removal.all(&request.device),
                    None => vec![request.device.clone()],
                };
                let label = match devices.len() {
                    1 => "It was different: remove it".into(),
                    all => format!("It was different: remove all {all}"),
                };
                let entries = Serial(connect.status.entries);
                let back = danger(control("join-take-back", label))
                    .acts_on((devices, entries))
                    .on_click(cx.listener(|this, going: &Going, window, cx| {
                        this.take_back(going, window, cx);
                    }));
                buttons().child(self.close_button("Done", cx)).child(back)
            }
            // A click counts only for the code that it was drawn with.
            Some(code) => {
                let shown = format!("{join} {code}");
                buttons()
                    .child(
                        control("join-approve", "It is the same: approve")
                            .acts_on(shown.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.approve(join, cx))),
                    )
                    .child(
                        danger(control("join-refuse", "It is different: refuse"))
                            .acts_on(shown)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.refuse(join, window, cx);
                            })),
                    )
                    .child(self.close_button("Not now", cx))
            }
            None => {
                let device = request.device.clone();
                let again = (!request.open).then(|| {
                    control("join-again", "Show a new code")
                        .acts_on(device.clone())
                        .on_click(cx.listener(|this, device: &String, window, cx| {
                            this.look(device, window, cx);
                        }))
                });
                let refuse = danger(control("join-refuse", "Refuse"))
                    .acts_on(join.to_string())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.refuse(join, window, cx);
                    }));
                buttons()
                    .children(again)
                    .child(refuse)
                    .child(self.close_button("Not now", cx))
            }
        };
        let careful = (request.code.is_some() && !request.approved).then(|| {
            super::small("Approve only a device that is in front of you or that you just set up.")
        });
        let whole = format!("{}{name}{}", says.before, says.after);
        let body = column()
            .child(title(around(says.before, &name, says.after)))
            .children((!request.approved).then(|| warning(text::powers(request.kind))))
            .children(trouble.map(warning))
            .children(notice.map(warning))
            .child(line(says.text))
            .children(request.code.as_deref().map(|digits| code_view(digits, cx)))
            .children(had)
            .child(choices)
            .children(careful);
        (whole.into(), body)
    }
}

impl Render for Asking {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        if let Some(sheet) = &self.sheet {
            return self.sheet(sheet, viewport, cx);
        }
        match self.next() {
            Some(request) => self.card(request, viewport, cx),
            None => div().absolute(),
        }
    }
}
