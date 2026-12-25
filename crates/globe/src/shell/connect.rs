//! Globe Connect on screen: signing in, joining, the devices that belong
//! together, and leaving. It shows what [`globe_host::connect`] reports and asks
//! it for changes, both across the link to the host. Phone access over Tailscale
//! is folded below it, as the second way.

mod asking;
mod text;

use super::{
    phone::{PhoneAccess, line, switch, warning},
    settings::button,
};
use crate::press::{Fixed, Press, Serial};
pub(super) use asking::Asking;
use globe_connect::relay::{Relay, Ticket};
use globe_engine::engine::Engine;
use globe_host::connect::{Ask, Device, Message, State, Status};
use gpui::{prelude::*, *};
use text::Step;

/// What the page asks before it does something that can't be taken back.
#[derive(Clone, Debug, PartialEq)]
enum Question {
    Stop,
    StartAgain,
    Remove(String),
    Leave,
    Delete,
}

/// The devices that a button removes, and how long the list was that it was
/// drawn from.
type Going = (Vec<String>, Serial);

fn remove((devices, Serial(entries)): &Going) -> Ask {
    let (devices, entries) = (devices.clone(), *entries);
    Ask::Remove { devices, entries }
}

/// The person wants to see the request of this device.
pub(super) struct Look(String);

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

/// A button that also works with the keyboard and says its name.
fn control(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    let label = label.into();
    reachable(
        button(id, label.clone()).debug_selector(move || id.into()),
        label,
    )
}

/// The same for one of many, of which `name` tells it from the others.
fn control_of(id: &'static str, index: usize, label: &'static str, name: &str) -> Stateful<Div> {
    let one = button((id, index), label).debug_selector(move || format!("{id}-{index}"));
    reachable(one, format!("{label} {name}").into())
}

fn reachable(button: Stateful<Div>, label: SharedString) -> Stateful<Div> {
    button
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .border_1()
        .border_color(rgba(0x00000000))
        .focus_visible(|s| s.border_color(rgb(0xc1b4f3)))
}

fn danger(button: Stateful<Div>) -> Stateful<Div> {
    button.text_color(rgb(0xffb6b0))
}

fn bright(text: impl Into<SharedString>) -> Div {
    line(text).text_color(rgb(0xf2f1f7))
}

fn small(text: impl Into<SharedString>) -> Div {
    line(text).text_size(px(12.))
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
fn code_view(code: &str) -> Stateful<Div> {
    let shown = text::code(code);
    div()
        .id("connect-code")
        .debug_selector(|| "connect-code".into())
        .role(Role::Label)
        .aria_label(text::spoken(code))
        .font_family("Menlo")
        .text_size(px(30.))
        .line_height(px(40.))
        .text_color(rgb(0xf2f1f7))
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
        .border_color(rgba(0xffffff16))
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
            Question::Remove(id) => devices.iter().any(|one| one.id == *id && !one.removing),
            Question::Leave => text::standing(state).is_some(),
            Question::Delete => text::can_delete(state),
        }
    }

    fn ask(&self, ask: Ask) {
        if let Ok(ask) = serde_json::to_value(Message { connect: ask }) {
            self.engine.ask_host(ask);
        }
    }

    /// Has the host say how things are, as after linking to it.
    pub fn report_again(&self) {
        self.ask(Ask::Report);
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Whether this build has Globe Connect at all.
    pub fn is_set_up(&self) -> bool {
        self.status.state != State::NotSetUp
    }

    /// Whether the host says Globe Connect is switched on.
    pub fn is_on(&self) -> Option<bool> {
        self.reported
            .then(|| text::standing(&self.status.state).is_some_and(|standing| standing.on))
    }

    /// The page closed, and what it asked with it.
    pub fn close(&mut self, cx: &mut Context<Self>) {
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
    ) -> Stateful<Div> {
        control(id, label)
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
    ) -> Stateful<Div> {
        control(id, label)
            .acts_on(label)
            .on_click(cx.listener(move |this, _, _, cx| this.put(Some(question.clone()), cx)))
    }

    fn cancel(&self, label: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        control("connect-cancel", label)
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, cx| this.put(None, cx)))
    }

    fn asked(&self, question: &Question) -> bool {
        self.question.as_ref() == Some(question)
    }

    fn sign_in_button(&self, label: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        control("connect-sign-in", label)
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
                    control("connect-browser", "Open the browser again")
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
                let same = control("connect-same", "It is the same")
                    .acts_on(shown.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.answer(Ask::CodesMatch(round), cx);
                    }));
                let different = control("connect-different", "It is different")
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
            let copy = control("connect-copy", "Copy the address")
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
                        .font_family("Menlo")
                        .text_size(px(12.))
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
                        .child(danger(self.asks(
                            "connect-confirm",
                            "Stop",
                            Ask::Cancel,
                            cx,
                        )))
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
                        .child(danger(self.asks(
                            "connect-confirm",
                            "Start again",
                            Ask::StartAgain,
                            cx,
                        )))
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
                    .child(around("Signed in as ", who, "").text_color(rgb(0xf2f1f7)))
                    .child(small("If that isn’t you, stop here."))
            }))
            .child(title(step.title))
            .child(div().w_full().children(named).child(line(step.text)))
            .children(step.code.map(code_view))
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
            .tab_index(0)
            .border_1()
            .border_color(rgba(0x00000000))
            .focus_visible(|s| s.border_color(rgb(0xf2f1f7)))
            .acts_on(if on { "turn off" } else { "turn on" })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.status.state = if on { State::Off } else { State::Connecting };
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
                .acts_on(one.device.clone())
                .on_click(cx.listener(|_, device: &String, _, cx| cx.emit(Look(device.clone()))));
            row()
                .child(about(name, "Wants to join your devices."))
                .child(look)
        });
        let rows: Vec<Div> = rows.collect();
        (!rows.is_empty()).then(|| section("Asking to join").children(rows))
    }

    fn device_view(&self, index: usize, device: &Device, cx: &mut Context<Self>) -> Div {
        let one = row().debug_selector(move || format!("connect-device-{index}"));
        if self.asked(&Question::Remove(device.id.clone()))
            && let Some(removal) = text::removal(&device.id, &self.status.devices)
        {
            let entries = Serial(self.status.entries);
            let button = |id, label: String, devices: Vec<String>, cx: &mut Context<Self>| {
                danger(control(id, label))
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
                button("connect-remove-all", label, devices, cx)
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
                            .child(button(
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
                    this.put(Some(Question::Remove(id.clone())), cx);
                }))
        });
        let status = text::device_status(device, &self.status.state);
        one.child(about(name, status)).children(remove)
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
                        .child(danger(self.asks("connect-confirm", label, ask, cx)))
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
                        .child(around("Signed in as ", &who, "").text_color(rgb(0xb5b4bf))),
                )
                .child(choices),
        )
    }

    /// Phone access over Tailscale, folded unless it is in use.
    fn phone_view(&self, cx: &mut Context<Self>) -> Div {
        let open = self.unfolded.unwrap_or(self.phone.read(cx).in_use());
        let heading = div()
            .id("connect-tailscale")
            .debug_selector(|| "connect-tailscale".into())
            .role(Role::Button)
            .aria_label("Pair a phone over Tailscale")
            .aria_expanded(open)
            .tab_index(0)
            .border_1()
            .border_color(rgba(0x00000000))
            .focus_visible(|s| s.border_color(rgb(0xc1b4f3)))
            .rounded(px(6.))
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .hover(|s| s.text_color(white()))
            .child(format!(
                "{}  Pair a phone over Tailscale",
                if open { "⌄" } else { "›" }
            ))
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
                    .child(small("The second way, without an account.")),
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
            .children(
                self.status
                    .notice
                    .as_deref()
                    .map(|notice| warning(notice).debug_selector(|| "connect-notice".into())),
            )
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
