//! Globe Connect on screen: signing in, joining, the devices that belong
//! together, and leaving. It shows what [`globe_host::connect`] reports and asks
//! it for changes, both across the link to the host. Phone access over Tailscale
//! is folded below it, as the second way.

mod asking;
mod text;

use super::{
    Panel, Shell,
    peer_computer::PeerComputer,
    phone::{PhoneAccess, line, warning},
};
use crate::{
    glyph,
    press::{Fixed, Serial, Subject},
    ui::{self, Button, button, code, pt, switch},
};
pub(super) use asking::Asking;
use globe_connect::relay::{Relay, Ticket};
use globe_engine::engine::Engine;
use globe_host::{
    Ask as HostAsk,
    connect::{Ask, Device, State, Status},
};
use gpui::{prelude::*, *};
use text::Step;

/// What the page asks before it does something that can't be taken back.
#[derive(Clone, Debug, PartialEq)]
enum Question {
    Stop,
    StartAgain,
    /// The device, and how long the list was when the person was asked.
    Remove(String, usize),
    Leave,
    Delete,
}

/// The devices that a button removes, and how long the list was when the
/// person was asked.
type Going = (Vec<String>, Serial);

fn remove((devices, Serial(entries)): &Going) -> Ask {
    let (devices, entries) = (devices.clone(), *entries);
    Ask::Remove { devices, entries }
}

/// One request, even if the same device starts a new one during a click.
#[derive(Clone, Hash)]
pub(super) struct Look(String, u64);

impl Subject for Look {}

pub(super) struct GlobeConnect {
    /// Across the link is the host, which does all of it.
    engine: Engine,
    status: Status,
    reported: bool,
    /// Where the sign-in of this build is, up to its `?`.
    page: Option<String>,
    /// The person pressed the button to sign in, so the browser opens once.
    signing_in: bool,
    question: Option<Question>,
    phone: Entity<PhoneAccess>,
    /// Whether phone access is unfolded, once the person has chosen.
    unfolded: Option<bool>,
}

impl EventEmitter<Look> for GlobeConnect {}

/// The list can change while a device button is held. The same account
/// name can also sign in again with a different local membership.
#[derive(Clone, Hash, PartialEq, Eq)]
pub(super) struct OpenComputer {
    device: String,
    local: String,
    who: Option<String>,
    entries: usize,
}

impl Subject for OpenComputer {}
impl EventEmitter<OpenComputer> for GlobeConnect {}

impl OpenComputer {
    fn new(status: &Status, device: &Device) -> Option<Self> {
        if !PeerComputer::can_open(status, device) {
            return None;
        }
        let local = status.devices.iter().find(|d| d.this && !d.removing)?;
        Some(Self {
            device: device.id.clone(),
            local: local.id.clone(),
            who: status.who.clone(),
            entries: status.entries,
        })
    }

    fn current(&self, status: &Status) -> bool {
        status
            .devices
            .iter()
            .find(|d| d.id == self.device)
            .and_then(|d| Self::new(status, d))
            .as_ref()
            == Some(self)
    }
}

/// Name the device for screen readers as well as the action.
fn control_of(id: &'static str, index: usize, label: &'static str, name: &str) -> Button {
    button((id, index), label).name(format!("{label} {name}"))
}

fn bright(text: impl Into<SharedString>) -> Div {
    line(text).text_color(ui::STRONG)
}

fn small(text: impl Into<SharedString>) -> Div {
    line(text).text_size(pt(12.))
}

fn column() -> Div {
    div().w_full().flex().flex_col().gap(px(10.))
}

fn buttons() -> Div {
    div().flex().flex_wrap().gap(px(8.))
}

fn title(text: impl IntoElement) -> Div {
    div()
        .w_full()
        .min_w_0()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// A name from another device between words of ours. It is cut to fit.
fn around(before: &'static str, name: &str, after: &'static str) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .whitespace_nowrap()
        .children((!before.is_empty()).then(|| div().flex_shrink_0().child(before)))
        .child(div().min_w_0().truncate().child(name.to_owned()))
        .child(div().flex_shrink_0().child(after))
}

/// The digits that both sides have to show.
fn code_view(digits: &str, cx: &App) -> Stateful<Div> {
    let shown = text::code(digits);
    div()
        .id("connect-code")
        .debug_selector(|| "connect-code".into())
        .role(Role::Label)
        .aria_label(text::spoken(digits))
        .font_family(code(cx))
        .text_size(pt(30.))
        .line_height(pt(40.))
        .text_color(ui::STRONG)
        .child(shown)
}

fn section(name: &'static str) -> Div {
    column()
        .gap(px(0.))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
}

fn row() -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(10.))
        .py(px(12.))
        .border_b_1()
        .border_color(ui::BORDER)
}

fn about(name: String, detail: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(div().truncate().child(name))
        .child(small(detail).truncate())
}

impl Shell {
    pub(super) fn open_computer(
        &mut self,
        source: &Entity<GlobeConnect>,
        choice: &OpenComputer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panel != Some(Panel::Phone)
            || self.question.is_some()
            || self.asking.read(cx).is_open()
            || self.peer_computer.is_some()
            || source != &self.connect
        {
            return;
        }
        let Some(address) = self.host.share_address() else {
            return;
        };
        let status = source.read(cx).status().clone();
        if !choice.current(&status) {
            return;
        }
        let Some(peer) = PeerComputer::open(address, &status, &choice.device, window, cx) else {
            return;
        };
        cx.subscribe_in(&peer, window, |shell, peer, _: &DismissEvent, w, cx| {
            if shell.peer_computer.as_ref() == Some(peer) {
                shell.peer_computer = None;
                shell.focus_page(w, cx);
                cx.notify();
            }
        })
        .detach();
        self.peer_computer = Some(peer);
        cx.notify();
    }

    pub(super) fn close_computer(&mut self, cx: &mut Context<Self>) {
        if let Some(peer) = self.peer_computer.take() {
            peer.update(cx, |peer, cx| peer.dismiss(cx));
        }
    }

    pub(super) fn hear_connect(&mut self, status: Status, cx: &mut Context<Self>) {
        if let Some(peer) = &self.peer_computer {
            peer.update(cx, |view, cx| view.report(&status, cx));
        }
        let was = self.connect.read(cx).is_set_up();
        self.connect
            .update(cx, |connect, cx| connect.report(status, cx));
        if self.question.is_some()
            || (self.panel.is_some() && was != self.connect.read(cx).is_set_up())
            || (self.panel == Some(Panel::Phone) && !was)
        {
            cx.notify();
        }
    }

    /// A focused approval must not trigger shortcuts in the page beneath it.
    pub(super) fn connect_view(&self, content: Div, cx: &App) -> Div {
        div()
            .relative()
            .size_full()
            .font_family(ui::text_font(cx))
            .text_color(ui::TEXT)
            .child(content)
            .when(self.question.is_none(), |root| {
                root.child(self.asking.clone())
            })
    }

    pub(super) fn refocus_connect(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.question.is_some() {
            return false;
        }
        if self.asking.read(cx).is_open() {
            self.asking.read(cx).focus.clone().focus(window, cx);
        } else if let Some(peer) = &self.peer_computer {
            peer.read(cx).focus_handle(cx).focus(window, cx);
        } else if self.panel == Some(Panel::Phone) {
            self.focus_page(window, cx);
        } else {
            return false;
        }
        true
    }
}

impl GlobeConnect {
    pub fn new(engine: Engine, phone: Entity<PhoneAccess>, cx: &mut Context<Self>) -> Self {
        // It unfolds when a phone is paired.
        cx.observe(&phone, |_, _, cx| cx.notify()).detach();
        let page = Relay::of_this_build().and_then(|relay| {
            let page = relay.sign_in_page(&Ticket::new().ok()?, "");
            Some(page.split_once('?')?.0.to_owned())
        });
        Self {
            engine,
            status: Status::default(),
            reported: false,
            page,
            signing_in: false,
            question: None,
            phone,
            unfolded: None,
        }
    }

    /// Shows how things are now.
    pub fn report(&mut self, status: Status, cx: &mut Context<Self>) {
        if self.status.who != status.who {
            self.question = None;
        }
        self.status = status;
        self.reported = true;
        if std::mem::take(&mut self.signing_in)
            && let Some(link) = self.link()
        {
            cx.open_url(link);
        }
        if let Some(question) = &self.question
            && !self.still_asks(question)
        {
            self.question = None;
        }
        cx.notify();
    }

    /// Whether the question is still about something.
    fn still_asks(&self, question: &Question) -> bool {
        let Status { state, devices, .. } = &self.status;
        match question {
            Question::Stop => matches!(state, State::Compare { .. } | State::Confirmed { .. }),
            Question::StartAgain => *state == State::Waiting,
            Question::Remove(id, _) => devices
                .iter()
                .any(|one| one.id == *id && !one.this && !one.removing),
            Question::Leave => text::standing(state).is_some(),
            Question::Delete => text::can_delete(state),
        }
    }

    fn ask(&self, ask: Ask) {
        if (self.is_set_up() || ask == Ask::Report)
            && let Ok(ask) = serde_json::to_value(HostAsk::Connect(ask))
        {
            self.engine.ask_host(ask);
        }
    }

    /// Has the host say how things are, as after linking to it.
    pub fn report_again(&self) {
        self.ask(Ask::Report);
    }

    pub(super) fn status(&self) -> &Status {
        &self.status
    }

    /// A replacement host must report before any old code or request can be used.
    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.reported = false;
        self.status = Status::default();
        self.close(cx);
    }

    /// Whether this build has Globe Connect at all.
    pub fn is_set_up(&self) -> bool {
        self.status.state != State::NotSetUp
    }

    pub(super) fn notice(&self) -> Option<Div> {
        self.status
            .notice
            .as_deref()
            .map(|notice| warning(notice).debug_selector(|| "connect-notice".into()))
    }

    /// Whether the host says Globe Connect is switched on.
    pub fn is_on(&self) -> Option<bool> {
        self.reported
            .then(|| text::standing(&self.status.state).is_some_and(|standing| standing.on))
    }

    /// The page closed, and what it asked with it.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.signing_in = false;
        self.question = None;
        cx.notify();
    }

    /// The address to sign in, if a browser may open it.
    fn link(&self) -> Option<&str> {
        let State::SigningIn { link } = &self.status.state else {
            return None;
        };
        text::may_open(link, self.page.as_deref()).then_some(link)
    }

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        self.signing_in = true;
        self.ask(Ask::SignIn);
        cx.notify();
    }

    fn put(&mut self, question: Option<Question>, cx: &mut Context<Self>) {
        self.question = question;
        cx.notify();
    }

    fn answer(&mut self, ask: Ask, cx: &mut Context<Self>) {
        self.ask(ask);
        self.put(None, cx);
    }

    /// A button that asks the host for the same thing each time.
    fn asks(
        &self,
        id: &'static str,
        label: &'static str,
        ask: Ask,
        cx: &mut Context<Self>,
    ) -> Button {
        button(id, label)
            .acts_on(label)
            .on_click(cx.listener(move |this, _, _, cx| this.answer(ask.clone(), cx)))
    }

    /// A button that puts a question first.
    fn puts(
        &self,
        id: &'static str,
        label: &'static str,
        question: Question,
        cx: &mut Context<Self>,
    ) -> Button {
        button(id, label)
            .acts_on(label)
            .on_click(cx.listener(move |this, _, _, cx| this.put(Some(question.clone()), cx)))
    }

    fn cancel(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        button("connect-cancel", label)
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, cx| this.put(None, cx)))
    }

    fn asked(&self, question: &Question) -> bool {
        self.question.as_ref() == Some(question)
    }

    fn sign_in_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        button("connect-sign-in", label)
            .acts_on(label)
            .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)))
    }

    fn state_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.status.state;
        if let Some(step) = text::joining(state) {
            return self.joining_view(&step, cx);
        }
        if text::standing(state).is_some() {
            return self.switch_view(cx);
        }
        match state {
            State::Leaving => column().child(line(
                "Telling your other devices that this computer leaves…",
            )),
            _ => column()
                .items_start()
                .child(line(
                    "You sign in with GitHub or Apple in the browser. Use the same account on \
                     every device.",
                ))
                .child(self.sign_in_button("Sign in", cx)),
        }
    }

    /// The buttons of a step of joining.
    fn choices(&self, cx: &mut Context<Self>) -> Div {
        let stop = self.asks("connect-stop", "Stop", Ask::Cancel, cx);
        match &self.status.state {
            State::SigningIn { .. } => {
                let link = self.link().map(str::to_owned);
                let open = link.map(|link| {
                    button("connect-browser", "Open the browser again")
                        .acts_on(link)
                        .on_click(|link: &String, _, cx| cx.open_url(link))
                });
                buttons().children(open).child(stop)
            }
            State::Waiting => buttons()
                .child(self.puts(
                    "connect-none-left",
                    "I have none of them any more",
                    Question::StartAgain,
                    cx,
                ))
                .child(stop),
            // A click counts only for the code that it was drawn with.
            State::Compare { round, code, .. } => {
                let (round, shown) = (*round, format!("{round} {code}"));
                let same = button("connect-same", "It is the same")
                    .acts_on(shown.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.answer(Ask::CodesMatch(round), cx);
                    }));
                let different = button("connect-different", "It is different")
                    .acts_on(shown)
                    .on_click(cx.listener(|this, _, _, cx| this.answer(Ask::CodesDiffer, cx)));
                buttons().child(same).child(different).child(self.puts(
                    "connect-stop",
                    "Stop",
                    Question::Stop,
                    cx,
                ))
            }
            _ => buttons().child(self.puts("connect-stop", "Stop", Question::Stop, cx)),
        }
    }

    fn joining_view(&self, step: &Step, cx: &mut Context<Self>) -> Div {
        let who = self.status.who.as_deref().filter(|who| !who.is_empty());
        let named = step.name.map(|name| bright(name.to_owned()).truncate());
        let address = matches!(self.status.state, State::SigningIn { .. }).then(|| {
            let Some(link) = self.link() else {
                return column().child(warning(
                    "The address to sign in isn’t one that Globe knows, so it wasn’t opened. \
                     Stop, and update Globe.",
                ));
            };
            let copy = button("connect-copy", "Copy the address")
                .acts_on(link.to_owned())
                .on_click(|link: &String, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                });
            column()
                .items_start()
                .child(small("Or open this address in a browser on this computer:"))
                .child(
                    div()
                        .debug_selector(|| "connect-link".into())
                        .w_full()
                        .font_family(code(cx))
                        .text_size(pt(12.))
                        .child(link.to_owned()),
                )
                .child(copy)
        });
        let doubt = matches!(self.status.state, State::Compare { .. }).then(|| {
            small("If it is different, somebody else may be trying to get between your devices.")
        });
        let choices = if self.asked(&Question::Stop) {
            column()
                .child(title("Stop joining?"))
                .child(line(
                    "If you approved this computer on the other device, remove it there.",
                ))
                .child(
                    buttons()
                        .child(
                            self.asks("connect-confirm", "Stop", Ask::Cancel, cx)
                                .danger(),
                        )
                        .child(self.cancel("Go on", cx)),
                )
        } else if self.asked(&Question::StartAgain) {
            column()
                .child(title("Start the account again?"))
                .child(line(
                    "This cuts off every other device on it, servers too. Each one has to join \
                     again.",
                ))
                .child(
                    buttons()
                        .child(
                            self.asks("connect-confirm", "Start again", Ask::StartAgain, cx)
                                .danger(),
                        )
                        .child(self.cancel("Cancel", cx)),
                )
        } else {
            self.choices(cx)
        };
        column()
            .debug_selector(|| "connect-joining".into())
            .children(who.map(|who| {
                div()
                    .debug_selector(|| "connect-who".into())
                    .w_full()
                    .child(around("Signed in as ", who, "").text_color(ui::STRONG))
                    .child(small("If that isn’t you, stop here."))
            }))
            .child(title(step.title))
            .child(div().w_full().children(named).child(line(step.text)))
            .children(step.code.map(|digits| code_view(digits, cx)))
            .child(choices)
            .children(doubt)
            .children(address)
    }

    fn switch_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(standing) = text::standing(&self.status.state) else {
            return column();
        };
        let on = standing.on;
        let says = match standing.warning {
            true => warning(standing.text),
            false => line(standing.text),
        };
        let toggle = switch("connect-switch", "Globe Connect", on)
            .acts_on(if on { "turn off" } else { "turn on" })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.answer(Ask::Switch(!on), cx);
            }));
        let next = standing.next.map(|(label, ask)| match ask {
            Ask::SignIn => self.sign_in_button(label, cx),
            ask => self.asks("connect-next", label, ask, cx),
        });
        column()
            .items_start()
            .child(
                row()
                    .gap(px(14.))
                    .py(px(14.))
                    .border_t_1()
                    .child(
                        div()
                            .debug_selector(|| "connect-state".into())
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(title("Let your devices connect"))
                            .child(says),
                    )
                    .child(toggle),
            )
            .children(next)
    }

    fn requests_view(&self, cx: &mut Context<Self>) -> Option<Div> {
        let asking = self.status.requests.iter().filter(|one| !one.approved);
        let rows = asking.enumerate().map(|(index, one)| {
            let name = text::name(&one.name, one.kind);
            let look = control_of("connect-look", index, "Look", &name)
                .acts_on(Look(one.device.clone(), one.join))
                .on_click(cx.listener(|_, look: &Look, _, cx| cx.emit(look.clone())));
            row()
                .child(about(name, "Wants to join your devices."))
                .child(look)
        });
        let rows: Vec<Div> = rows.collect();
        (!rows.is_empty()).then(|| section("Asking to join").children(rows))
    }

    fn device_view(&self, index: usize, device: &Device, cx: &mut Context<Self>) -> Div {
        let one = row().debug_selector(move || format!("connect-device-{index}"));
        if let Some(Question::Remove(id, entries)) = &self.question
            && *id == device.id
            && let Some(removal) = text::removal(&device.id, &self.status.devices)
        {
            let entries = Serial(*entries);
            let remove_button =
                |id, label: String, devices: Vec<String>, cx: &mut Context<Self>| {
                    button(id, label)
                        .danger()
                        .acts_on((devices, entries))
                        .on_click(cx.listener(|this, going: &Going, _, cx| {
                            this.answer(remove(going), cx);
                        }))
                };
            let all = removal.all_label();
            let only = match all {
                Some(_) => "Remove only this one",
                None => "Remove",
            };
            let all = all.map(|label| {
                let devices = removal.all(&device.id);
                remove_button("connect-remove-all", label, devices, cx)
            });
            let had = (!removal.also.is_empty()).then(|| {
                let names = removal
                    .also
                    .iter()
                    .map(|(_, name)| bright(name.clone()).truncate());
                div().w_full().child(line(removal.had)).children(names)
            });
            return one.child(
                column()
                    .child(title(around("Remove ", &removal.name, "?")))
                    .child(line(removal.text))
                    .children(had)
                    .child(
                        buttons()
                            .child(remove_button(
                                "connect-confirm",
                                only.into(),
                                vec![device.id.clone()],
                                cx,
                            ))
                            .children(all)
                            .child(self.cancel("Cancel", cx)),
                    ),
            );
        }
        let name = text::name(&device.name, device.kind);
        let remove = (!device.this && !device.removing).then(|| {
            control_of("connect-remove", index, "Remove", &name)
                .acts_on(device.id.clone())
                .on_click(cx.listener(|this, id: &String, _, cx| {
                    let question = Question::Remove(id.clone(), this.status.entries);
                    this.put(Some(question), cx);
                }))
        });
        let status = text::device_status(device, &self.status.state);
        let open = OpenComputer::new(&self.status, device).map(|choice| {
            control_of("connect-open", index, "Open", &name)
                .acts_on(choice)
                .on_click(cx.listener(|_, choice: &OpenComputer, _, cx| cx.emit(choice.clone())))
        });
        one.child(about(name, status))
            .children(open)
            .children(remove)
    }

    fn devices_view(&self, cx: &mut Context<Self>) -> Option<Div> {
        let devices = &self.status.devices;
        if devices.is_empty() {
            return None;
        }
        let rows = devices.iter().enumerate();
        let rows: Vec<Div> = rows
            .map(|(index, device)| self.device_view(index, device, cx))
            .collect();
        Some(
            section("Your devices")
                .children(rows)
                .child(small("To add one, sign in to Globe there.").pt(px(10.))),
        )
    }

    fn account_view(&self, cx: &mut Context<Self>) -> Option<Div> {
        let state = &self.status.state;
        text::standing(state)?;
        let who = self.status.who.clone().unwrap_or_default();
        let question = |title: &'static str, text: String, label, ask, cx: &mut Context<Self>| {
            column()
                .pt(px(10.))
                .child(self::title(title))
                .child(line(text))
                .child(
                    buttons()
                        .child(self.asks("connect-confirm", label, ask, cx).danger())
                        .child(self.cancel("Cancel", cx)),
                )
        };
        let leaving = text::leaving(&self.status.devices);
        let choices = if self.asked(&Question::Leave) {
            question("Leave Globe Connect?", leaving, "Leave", Ask::Leave, cx)
        } else if self.asked(&Question::Delete) {
            question(
                "Delete the account?",
                "Every device is signed out and has to join again.".into(),
                "Delete",
                Ask::DeleteAccount,
                cx,
            )
        } else {
            let leave = self.puts(
                "connect-leave",
                "Leave with this computer",
                Question::Leave,
                cx,
            );
            let delete = text::can_delete(state)
                .then(|| self.puts("connect-delete", "Delete the account", Question::Delete, cx));
            buttons().pt(px(10.)).child(leave).children(delete)
        };
        Some(
            section("Account")
                .child(
                    div()
                        .debug_selector(|| "connect-who".into())
                        .w_full()
                        .child(around("Signed in as ", &who, "").text_color(ui::MUTED)),
                )
                .child(choices),
        )
    }

    /// Phone access over Tailscale, folded unless it is in use.
    fn phone_view(&self, cx: &mut Context<Self>) -> Div {
        let open = self.unfolded.unwrap_or(self.phone.read(cx).in_use());
        let icon = if open { glyph::OPEN } else { glyph::CLOSED };
        let label = "Pair a phone over Tailscale";
        let heading = button("connect-tailscale", label)
            .quiet()
            .gap(px(6.))
            .name(if open {
                "Hide Tailscale pairing"
            } else {
                label
            })
            .child(icon.draw(pt(16.), ui::STRONG))
            .child(label)
            .acts_on(if open { "fold" } else { "unfold" })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.unfolded = Some(!open);
                // No code stays behind where nobody sees it.
                if open {
                    this.phone.update(cx, |phone, cx| phone.cancel_pairing(cx));
                }
                cx.notify();
            }));
        column()
            .gap(px(18.))
            .items_start()
            .child(
                column()
                    .gap(px(3.))
                    .items_start()
                    .child(heading)
                    .child(small(
                        "Pair directly over your Tailscale network without a Globe account.",
                    )),
            )
            .children(open.then(|| self.phone.clone()))
    }
}

impl Render for GlobeConnect {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        column()
            .debug_selector(|| "globe-connect".into())
            .gap(px(18.))
            .child(bright(
                "Sign in once, and every phone, computer and server that you own shows up here by \
                 itself. They stay connected when you close Globe’s window, and this computer has \
                 to be awake.",
            ))
            .child(line(
                "Each phone and computer here can read every thread and approve commands on every \
                 computer. A server can only be opened.",
            ))
            .child(self.state_view(cx))
            .children(self.notice())
            .children(self.requests_view(cx))
            .children(self.devices_view(cx))
            .children(self.account_view(cx))
            .child(self.phone_view(cx))
    }
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod pictures;
#[cfg(test)]
pub(super) mod tests;
